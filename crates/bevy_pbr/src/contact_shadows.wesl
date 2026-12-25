//! Computes the contact shadows of a single directional light in screen space.
//!
//! In screen space, all rays towards a light lie on lines through the light's projected position, so
//! pixels on the same line need mostly the same depth samples. Each workgroup covers a stretch of one
//! line: it loads the depths along that line into workgroup memory once, and then marches the rays of
//! all pixels in the stretch using those.
//!
//! The idea of aligning workgroups with lines towards the light comes from Bend Studio's "Screen Space
//! Shadows" by Graham Aldridge, though this is a separate implementation:
//! <https://www.bendstudio.com/blog/inside-bend-screen-space-shadows/>
//!
//! The depth test matches the one in `raymarch.wesl`.

import package::render::mesh_view_types::ContactShadowsSettings;
@if(!BLUE_NOISE_TEXTURE)
import package::render::utils::interleaved_gradient_noise;
import bevy_render::{globals::Globals, view::View};

struct ContactShadowsLines {
    /// The clip space position of the light, which is at infinity.
    light_clip: vec4<f32>,
    /// The homogeneous position of the light in pixels, so `xy / z` is where it is on screen.
    ///
    /// If `z` is negative, the light is behind the camera, and lines converge away from it instead.
    light_pixel: vec3<f32>,
    /// The screen axis that lines are closest to: 0 for x, 1 for y.
    major_axis: u32,
    /// The direction along the major axis that leads towards the light: 1 or -1.
    direction: i32,
    first_line: i32,
    first_stretch: i32,
}

@group(0) @binding(0) var depth_texture: texture_depth_2d;
@if(USE_R16FLOAT)
@group(0) @binding(1) var shadow_mask: texture_storage_2d<r16float, write>;
@else
@group(0) @binding(1) var shadow_mask: texture_storage_2d<r32float, write>;
@group(0) @binding(2) var<uniform> view: View;
@group(0) @binding(3) var<uniform> globals: Globals;
@group(0) @binding(4) var<uniform> settings: ContactShadowsSettings;
@group(0) @binding(5) var<uniform> lines: ContactShadowsLines;
@if(BLUE_NOISE_TEXTURE)
@group(0) @binding(6) var blue_noise_texture: texture_2d_array<f32>;

/// The number of pixels along a line that each workgroup covers. Must match `contact_shadows.rs`.
const STRETCH: i32 = 128;
/// The distance between adjacent lines, in pixels. Must match `contact_shadows.rs`.
///
/// This is slightly less than one, so that rounding errors can't leave pixels uncovered.
const LINE_SPACING: f32 = 1.0 - 1.0 / 1024.0;
/// The number of depth samples that each invocation loads beyond the end of the stretch.
const FAR_LOADS: i32 = 2;
const FAR_SAMPLES: i32 = STRETCH * FAR_LOADS;

/// The further of the nearest-neighbor and linearly interpolated depths at each point along the line.
///
/// The first `STRETCH` samples are one pixel apart. The remaining ones are `stride` pixels apart.
var<workgroup> further_depths: array<f32, STRETCH + FAR_SAMPLES>;
/// Like `further_depths`, but the nearer of the two depths.
var<workgroup> nearer_depths: array<f32, STRETCH + FAR_SAMPLES>;
/// How many pixels the rays of this workgroup reach beyond the end of the stretch.
var<workgroup> reach: atomic<i32>;

/// Converts between `xy` and `(major, minor)` coordinates, where `major` is along `lines.major_axis`.
fn swap_axes(v: vec2<f32>) -> vec2<f32> {
    return select(v, v.yx, lines.major_axis == 1u);
}

/// Loads the depth of the pixel at `major_minor`, or returns `outside` if it isn't in the viewport.
fn load_depth(major_minor: vec2<f32>, outside: f32) -> f32 {
    let pixel = floor(swap_axes(major_minor));
    let origin = view.main_pass_viewport.xy;
    if any(pixel < origin) || any(pixel >= origin + view.main_pass_viewport.zw) {
        return outside;
    }
    return textureLoad(depth_texture, vec2<i32>(pixel), 0);
}

/// Loads the further and nearer depth of a point on the line, in that order.
fn load_line_depth(major_minor: vec2<f32>) -> vec2<f32> {
    // Treat everything outside of the viewport as infinitely far away.
    let nearest = load_depth(major_minor, 0.0);
    let offset = fract(major_minor.y) - 0.5;
    let neighbor = load_depth(major_minor + vec2(0.0, select(-1.0, 1.0, offset > 0.0)), nearest);
    let interpolated = mix(nearest, neighbor, abs(offset));
    return vec2(min(interpolated, nearest), max(interpolated, nearest));
}

fn load_noise(pixel: vec2<f32>) -> f32 {
    @if(BLUE_NOISE_TEXTURE) {
        let noise_size = vec2<i32>(textureDimensions(blue_noise_texture, 0));
        let noise_layers = textureNumLayers(blue_noise_texture);
        return textureLoad(
            blue_noise_texture,
            vec2<i32>(pixel) % noise_size,
            i32(globals.frame_count % noise_layers),
            0
        ).x;
    }
    @else {
        return interleaved_gradient_noise(pixel, globals.frame_count);
    }
}

@compute @workgroup_size(128)
fn march_lines(
    @builtin(workgroup_id) workgroup_id: vec3<u32>,
    @builtin(local_invocation_index) invocation: u32,
) {
    let index = i32(invocation);
    let direction = f32(lines.direction);
    let light = vec3(swap_axes(lines.light_pixel.xy), lines.light_pixel.z);

    // Lines can miss the centers of the pixels they cover by up to half a pixel, which makes the edges
    // of shadows uneven. Shift the lines every frame, so that temporal antialiasing smooths this out.
    let line_offset = fract(f32(globals.frame_count % 1024u) * 0.618034);

    // Space the lines evenly at the end of the stretch where they are furthest apart. They converge
    // towards the other end, so every pixel is covered by at least one line. If multiple lines cover the
    // same pixel, it doesn't matter which of them writes it last.
    let stretch = (lines.first_stretch + i32(workgroup_id.y)) * STRETCH;
    let from_start = (light.z > 0.0) == (lines.direction > 0);
    let outer = vec2(
        f32(select(stretch + STRETCH - 1, stretch, from_start)) + 0.5,
        (f32(lines.first_line + i32(workgroup_id.x)) + line_offset) * LINE_SPACING
    );
    let to_light = light.xy - outer * light.z;
    let slope = to_light.y / to_light.x;
    // Skip lines that belong to the dispatch of another axis or direction. Let the dispatches overlap a
    // bit, so that there are no gaps between them.
    let slack = 16.0 * abs(light.z);
    if abs(to_light.y) > abs(to_light.x) + slack || to_light.x * direction <= 0.0 {
        return;
    }

    // Order the invocations from the furthest to the nearest to the light, like the samples of a ray.
    let first = f32(select(stretch + STRETCH - 1, stretch, lines.direction > 0)) + 0.5;
    let major = first + direction * f32(index);
    let start = vec2(major, outer.y + slope * (major - outer.x));

    // Workgroup memory isn't zero initialized.
    if index == 0 {
        atomicStore(&reach, 0);
    }
    workgroupBarrier();

    let own_depth = load_depth(start, 0.0);
    let distance_ahead = (light.x - start.x * light.z) * direction;
    let is_marched = own_depth > 0.0 && distance_ahead > 0.0;
    let above = load_depth(start + vec2(0.0, 1.0), own_depth);
    let below = load_depth(start - vec2(0.0, 1.0), own_depth);

    // The line doesn't pass through the center of the pixel, so extrapolate the pixel's depth to where
    // the line is. Use the smaller of the slopes to both neighbors, to not extrapolate across edges.
    let offset = start.y - floor(start.y) - 0.5;
    let slopes = vec2(above - own_depth, own_depth - below);
    let surface_slope = select(
        0.0,
        sign(slopes.x) * min(abs(slopes.x), abs(slopes.y)),
        slopes.x * slopes.y > 0.0
    );
    let start_depth = own_depth + surface_slope * offset;

    // Same as `load_line_depth`, but reusing the depths from above.
    let neighbor = select(below, above, offset > 0.0);
    let interpolated = mix(own_depth, neighbor, abs(offset));
    further_depths[index] = min(interpolated, own_depth);
    nearer_depths[index] = max(interpolated, own_depth);

    var noise = 0.0;
    var depth_slope = 0.0;
    var ray_length = 0.0;
    if is_marched {
        let pixel = floor(swap_axes(start)) + 0.5;
        noise = load_noise(pixel);
        let uv = (swap_axes(start) - view.main_pass_viewport.xy) / view.main_pass_viewport.zw;
        let ndc = vec4(uv * vec2(2.0, -2.0) + vec2(-1.0, 1.0), start_depth, 1.0);
        let w = 1.0 / dot(vec4(
            view.world_from_clip[0].w,
            view.world_from_clip[1].w,
            view.world_from_clip[2].w,
            view.world_from_clip[3].w
        ), ndc);
        // Shorten rays that would pass through the plane of the camera.
        let world_length =
            min(max(settings.length, 0.0), 0.95 * w / max(-lines.light_clip.w, 1e-10));
        // The length of the projected ray along the major axis, in pixels.
        ray_length = distance_ahead * world_length / (w + light.z * world_length);
        // Depth is linear in screen space.
        depth_slope = (lines.light_clip.z - start_depth * lines.light_clip.w) / distance_ahead;

        // End the ray at the edge of the viewport.
        let viewport_start = swap_axes(view.main_pass_viewport.xy).x;
        let viewport_end = viewport_start + swap_axes(view.main_pass_viewport.zw).x;
        let edge = select(viewport_start, viewport_end, direction > 0.0);
        ray_length = min(ray_length, max(abs(edge - start.x), 1.0));
        atomicMax(&reach, index + i32(ceil(ray_length)) - (STRETCH - 1));
    }

    workgroupBarrier();

    let group_reach = atomicLoad(&reach);
    // Space the samples as far apart as possible, while still covering the full reach of the rays, and
    // having at least two samples for each step of the longest ray.
    let stride = max(
        max(
            (group_reach + FAR_SAMPLES - 1) / FAR_SAMPLES,
            group_reach / (2 * max(i32(settings.linear_steps), 1))
        ),
        1
    );
    // Vary which pixels are skipped per workgroup and per frame.
    let phase = floor(f32(stride) * fract(
        f32(workgroup_id.x + (globals.frame_count % 1024u) * 5u) * 0.618034
            + f32(workgroup_id.y) * 0.754878
    ));
    // Load one sample past the reach, because rays round to the nearest sample.
    for (
        var i = index;
        group_reach > 0 && i < FAR_SAMPLES && (i - 1) * stride < group_reach;
        i += STRETCH
    ) {
        let far_major = first + direction * (f32(STRETCH + i * stride) + phase);
        let depths = load_line_depth(vec2(far_major, outer.y + slope * (far_major - outer.x)));
        further_depths[STRETCH + i] = depths.x;
        nearer_depths[STRETCH + i] = depths.y;
    }

    workgroupBarrier();

    if !is_marched {
        if own_depth > 0.0 && distance_ahead == 0.0 {
            // The pixel is exactly at the light, so there is no direction to march in.
            textureStore(shadow_mask, vec2<i32>(floor(swap_axes(start))), vec4(1.0));
        }
        return;
    }

    let length_in_pixels = ray_length * sqrt(1.0 + slope * slope);
    let steps = max(2, min(i32(settings.linear_steps), i32(length_in_pixels)));
    let step_length = ray_length / f32(steps);
    // Convert the thickness to units of `1.0 / depth`, which is proportional to the view space distance.
    let thickness = max(settings.thickness, 0.0) / view.clip_from_view[3].z;
    // Bias the ray slightly towards the camera, to avoid self-shadowing from rounding errors.
    let biased_depth = vec2(start_depth, depth_slope) * (1.0 + 0.000002);
    let far_scale = 1.0 / f32(stride);
    var shadow = 1.0;
    // March four steps at a time, which is faster than one by one.
    for (var step = 0; step < steps; step += 4) {
        let distances = (vec4(0.0, 1.0, 2.0, 3.0) + f32(step) + noise) * step_length;
        // Snap to the positions of samples, but never to the pixel itself.
        var ray_distances = max(round(distances), vec4(1.0));
        var samples = vec4<i32>(ray_distances) + index;
        if stride > 1 {
            let is_far = samples >= vec4(STRETCH);
            let far_samples = clamp(
                round((vec4<f32>(samples - STRETCH) - phase) * far_scale),
                vec4(0.0),
                vec4(f32(FAR_SAMPLES - 1))
            );
            let far_distances = far_samples * f32(stride) + phase + f32(STRETCH - index);
            ray_distances = select(ray_distances, far_distances, is_far);
            samples = select(samples, vec4<i32>(far_samples) + STRETCH, is_far);
        }
        // The last steps may be past the end of the ray.
        samples = min(samples, vec4(STRETCH + FAR_SAMPLES - 1));
        let further = vec4(
            further_depths[samples.x],
            further_depths[samples.y],
            further_depths[samples.z],
            further_depths[samples.w]
        );
        // Rays have to be behind both the interpolated and the nearest-neighbor surface.
        let is_behind = (biased_depth.x + biased_depth.y * ray_distances < further)
            & (distances < vec4(ray_length));
        if any(is_behind) {
            let nearer = vec4(
                nearer_depths[samples.x],
                nearer_depths[samples.y],
                nearer_depths[samples.z],
                nearer_depths[samples.w]
            );
            let ray_depths = start_depth + depth_slope * ray_distances;
            let penetrations = (1.0 / ray_depths - 1.0 / nearer) / thickness;
            // Depth is negative beyond the far plane, where there is nothing to hit.
            let is_hit = is_behind & (penetrations < vec4(1.0)) & (ray_depths > vec4(0.0));
            if any(is_hit) {
                // Use the first hit along the ray.
                var penetration = select(penetrations.w, penetrations.z, is_hit.z);
                penetration = select(penetration, penetrations.y, is_hit.y);
                penetration = select(penetration, penetrations.x, is_hit.x);
                shadow = saturate(penetration * 2.0 - 1.0);
                break;
            }
        }
    }
    textureStore(shadow_mask, vec2<i32>(floor(swap_axes(start))), vec4(shadow));
}
