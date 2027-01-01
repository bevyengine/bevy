import package::render::mesh_view_types::ContactShadowsSettings;
import package::ssr::raymarch::{
    FAR_PLANE_DEPTH,
    SELF_SHADOWING_BIAS,
    contact_shadow_from_penetration,
    further_and_nearer_depth,
    ray_length_before_near_plane,
};
@if(!BLUE_NOISE_TEXTURE)
import package::render::utils::interleaved_gradient_noise;
import bevy_render::{globals::Globals, view::View};

struct ContactShadowsLines {
    light_clip: vec4<f32>,
    light_pixel: vec3<f32>,
    major_axis: u32,
    direction: i32,
    first_line: i32,
    first_stretch: i32,
    line_spacing: f32,
}

@group(0) @binding(0) var depth_texture: texture_depth_2d;
@group(0) @binding(1) var shadow_mask: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> view: View;
@group(0) @binding(3) var<uniform> globals: Globals;
@group(0) @binding(4) var<uniform> settings: ContactShadowsSettings;
@group(0) @binding(5) var<uniform> lines: ContactShadowsLines;
@if(BLUE_NOISE_TEXTURE)
@group(0) @binding(6) var blue_noise_texture: texture_2d_array<f32>;

const PIXELS_PER_WORKGROUP: i32 = constants::CONTACT_SHADOWS_PIXELS_PER_WORKGROUP;

const INVERSE_GOLDEN_RATIO: f32 = 0.618034;

var<workgroup> further_depths: array<f32, 2 * PIXELS_PER_WORKGROUP>;
var<workgroup> nearer_depths: array<f32, 2 * PIXELS_PER_WORKGROUP>;
var<workgroup> max_reach: atomic<i32>;

fn swap_axes(v: vec2<f32>) -> vec2<f32> {
    return select(v, v.yx, lines.major_axis == 1u);
}

fn load_depth(major_minor: vec2<f32>, outside: f32) -> f32 {
    let pixel = floor(swap_axes(major_minor));
    let viewport = view.main_pass_viewport;
    if any(pixel < viewport.xy) || any(pixel >= viewport.xy + viewport.zw) {
        return outside;
    }
    return textureLoad(depth_texture, vec2<i32>(pixel), 0);
}

fn load_further_and_nearer_depth(major_minor: vec2<f32>) -> vec2<f32> {
    let nearest = load_depth(major_minor, 0.0);
    let offset = fract(major_minor.y) - 0.5;
    let neighbor = load_depth(major_minor + vec2(0.0, select(-1.0, 1.0, offset > 0.0)), nearest);
    return further_and_nearer_depth(nearest, mix(nearest, neighbor, abs(offset)));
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

@compute @workgroup_size(PIXELS_PER_WORKGROUP)
fn march_lines(
    @builtin(workgroup_id) workgroup_id: vec3<u32>,
    @builtin(local_invocation_index) invocation: u32,
) {
    let index = i32(invocation);
    let direction = f32(lines.direction);
    let light = vec3(swap_axes(lines.light_pixel.xy), lines.light_pixel.z);

    let frame = globals.frame_count % 64u;
    let line_offset = fract(f32(frame) * INVERSE_GOLDEN_RATIO);

    let stretch = (lines.first_stretch + i32(workgroup_id.y)) * PIXELS_PER_WORKGROUP;
    let from_start = (light.z > 0.0) == (lines.direction > 0);
    let outer = vec2(
        f32(select(stretch + PIXELS_PER_WORKGROUP - 1, stretch, from_start)) + 0.5,
        (f32(lines.first_line + i32(workgroup_id.x)) + line_offset) * lines.line_spacing
    );
    let to_light = light.xy - outer * light.z;
    let slope = to_light.y / to_light.x;
    let slack = f32(constants::CONTACT_SHADOWS_DIAGONAL_SLACK) * abs(light.z);
    if abs(to_light.y) > abs(to_light.x) + slack || to_light.x * direction <= 0.0 {
        return;
    }

    let first = f32(select(stretch + PIXELS_PER_WORKGROUP - 1, stretch, lines.direction > 0)) + 0.5;
    let major = first + direction * f32(index);
    let start = vec2(major, outer.y + slope * (major - outer.x));

    if index == 0 {
        atomicStore(&max_reach, 0);
    }
    workgroupBarrier();

    let own_depth = load_depth(start, 0.0);
    let distance_ahead = (light.x - start.x * light.z) * direction;
    let is_marched = own_depth > FAR_PLANE_DEPTH && distance_ahead > 0.0;
    let above = load_depth(start + vec2(0.0, 1.0), own_depth);
    let below = load_depth(start - vec2(0.0, 1.0), own_depth);

    let offset = start.y - floor(start.y) - 0.5;
    let slopes = vec2(above - own_depth, own_depth - below);
    let surface_slope = select(
        0.0,
        sign(slopes.x) * min(abs(slopes.x), abs(slopes.y)),
        slopes.x * slopes.y > 0.0
    );
    let start_depth = own_depth + surface_slope * offset;

    let neighbor = select(below, above, offset > 0.0);
    let own_depths = further_and_nearer_depth(own_depth, mix(own_depth, neighbor, abs(offset)));
    further_depths[index] = own_depths.x;
    nearer_depths[index] = own_depths.y;

    var noise = 0.0;
    var depth_slope = 0.0;
    var ray_length = 0.0;
    if is_marched {
        let pixel = floor(swap_axes(start)) + 0.5;
        noise = load_noise(pixel);
        let viewport = view.main_pass_viewport;
        let uv = (swap_axes(start) - viewport.xy) / viewport.zw;
        let ndc = vec4(uv * vec2(2.0, -2.0) + vec2(-1.0, 1.0), start_depth, 1.0);
        let w = 1.0 / dot(vec4(
            view.world_from_clip[0].w,
            view.world_from_clip[1].w,
            view.world_from_clip[2].w,
            view.world_from_clip[3].w
        ), ndc);
        let world_length = ray_length_before_near_plane(settings.length, start_depth, w, lines.light_clip);
        ray_length = distance_ahead * world_length / (w + light.z * world_length);
        depth_slope = (lines.light_clip.z - start_depth * lines.light_clip.w) / distance_ahead;

        let viewport_start = swap_axes(viewport.xy).x;
        let viewport_end = viewport_start + swap_axes(viewport.zw).x;
        let edge = select(viewport_start, viewport_end, direction > 0.0);
        ray_length = min(ray_length, abs(edge - start.x));
        atomicMax(&max_reach, index + i32(ceil(ray_length)) - (PIXELS_PER_WORKGROUP - 1));
    }

    workgroupBarrier();

    let reach = atomicLoad(&max_reach);
    let stride = max(
        max(
            (reach + PIXELS_PER_WORKGROUP - 1) / PIXELS_PER_WORKGROUP,
            reach / i32(settings.linear_steps)
        ),
        1
    );
    let phase = floor(f32(stride) * fract(f32(workgroup_id.x + frame) * INVERSE_GOLDEN_RATIO));
    if (index - 1) * stride < reach {
        let far_major = first + direction * (f32(PIXELS_PER_WORKGROUP + index * stride) + phase);
        let depths = load_further_and_nearer_depth(vec2(far_major, outer.y + slope * (far_major - outer.x)));
        further_depths[PIXELS_PER_WORKGROUP + index] = depths.x;
        nearer_depths[PIXELS_PER_WORKGROUP + index] = depths.y;
    }

    workgroupBarrier();

    if !is_marched {
        if own_depth > FAR_PLANE_DEPTH && distance_ahead == 0.0 {
            textureStore(shadow_mask, vec2<i32>(floor(swap_axes(start))), vec4(1.0));
        }
        return;
    }

    let length_in_pixels = ray_length * sqrt(1.0 + slope * slope);
    let steps = max(2, min(i32(settings.linear_steps), i32(length_in_pixels)));
    let step_length = ray_length / f32(steps);
    let inverse_depth_thickness = settings.thickness / view.clip_from_view[3].z;
    let biased_depth = vec2(start_depth, depth_slope) * (1.0 + SELF_SHADOWING_BIAS);
    var shadow = 1.0;
    for (var step = 0; step < steps; step += 4) {
        let distances = (vec4(0.0, 1.0, 2.0, 3.0) + f32(step) + noise) * step_length;
        var ray_distances = round(distances);
        var samples = vec4<i32>(ray_distances) + index;
        let is_far = samples >= vec4(PIXELS_PER_WORKGROUP);
        let far_samples = clamp(
            round((vec4<f32>(samples - PIXELS_PER_WORKGROUP) - phase) / f32(stride)),
            vec4(0.0),
            vec4(f32(PIXELS_PER_WORKGROUP - 1))
        );
        let far_distances = far_samples * f32(stride) + phase + f32(PIXELS_PER_WORKGROUP - index);
        ray_distances = select(ray_distances, far_distances, is_far);
        samples = select(samples, vec4<i32>(far_samples) + PIXELS_PER_WORKGROUP, is_far);
        let further = vec4(
            further_depths[samples.x],
            further_depths[samples.y],
            further_depths[samples.z],
            further_depths[samples.w]
        );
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
            let penetrations = (1.0 / ray_depths - 1.0 / nearer) / inverse_depth_thickness;
            let is_hit = is_behind & (penetrations < vec4(1.0)) & (ray_depths > vec4(FAR_PLANE_DEPTH));
            if any(is_hit) {
                var penetration = select(penetrations.w, penetrations.z, is_hit.z);
                penetration = select(penetration, penetrations.y, is_hit.y);
                penetration = select(penetration, penetrations.x, is_hit.x);
                shadow = contact_shadow_from_penetration(penetration);
                break;
            }
        }
    }
    textureStore(shadow_mask, vec2<i32>(floor(swap_axes(start))), vec4(shadow));
}
