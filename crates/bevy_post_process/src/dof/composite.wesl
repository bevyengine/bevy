//! Puts the foreground over the background at full size. What is in focus is left alone, and what is
//! almost in focus is blurred here, at full resolution.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::dof::utils::{
    DepthOfField, TILE_SIZE, blur_radius, disc_coverage, finite, full_size_pixel,
    in_background, is_foreground_only, layers_start,
};

@group(0) @binding(0) var<uniform> settings: DepthOfField;
@group(0) @binding(1) var source: texture_2d<f32>;
@if(MULTISAMPLED)
@group(0) @binding(2) var depth: texture_depth_multisampled_2d;
@else
@group(0) @binding(2) var depth: texture_depth_2d;
@group(0) @binding(3) var dilated_tiles: texture_2d<f32>;
@group(0) @binding(4) var background: texture_2d<f32>;
@group(0) @binding(5) var foreground: texture_2d<f32>;
@group(0) @binding(6) var guessed: texture_2d<f32>;
@group(0) @binding(7) var linear_sampler: sampler;

/// The largest blur radius, in full size pixels, that stays within a pixel.
const UNNOTICED_RADIUS: f32 = 0.5;

/// Blurs what is almost in focus, by up to 2 pixels to each side, at full resolution.
fn slight_blur(pixel: vec2<i32>, radius: f32) -> vec3<f32> {
    let full_size_radius = abs(radius) * f32(settings.scale);
    if full_size_radius < UNNOTICED_RADIUS {
        return finite(textureLoad(source, full_size_pixel(settings, pixel), 0).rgb);
    }
    let reach = min(full_size_radius, 2.5);
    // The pixels within reach, so the full size image isn't read for more than that.
    let size = select(2, 1, reach <= 1.5);
    var sum = vec4(0.0);
    for (var y = -size; y <= size; y++) {
        for (var x = -size; x <= size; x++) {
            let distance = length(vec2(f32(x), f32(y)));
            if disc_coverage(reach, distance) == 0.0 {
                continue;
            }
            let at = full_size_pixel(settings, pixel + vec2(x, y));
            let color = finite(textureLoad(source, at, 0).rgb);
            let other = blur_radius(settings, textureLoad(depth, at, 0));
            let spread = min(abs(other) * f32(settings.scale), reach);
            // Something much nearer is in the foreground layer, which goes over this.
            let not_nearer = saturate(2.0 + other / max(-radius, 1.0));
            sum += vec4(color, 1.0) * disc_coverage(spread, distance) * not_nearer;
        }
    }
    return sum.rgb / sum.a;
}

/// The background at a position in the small image, interpolated without the texels that aren't
/// blurred: those are of something in focus.
fn blurred_background(position: vec2<f32>) -> vec3<f32> {
    let last = vec2<i32>(textureDimensions(background)) - 1;
    let corner = position - 0.5;
    let f = fract(corner);
    var sum = vec4(0.0);
    for (var i = 0; i < 4; i++) {
        let offset = vec2(i & 1, i >> 1);
        let s = textureLoad(background, clamp(vec2<i32>(floor(corner)) + offset, vec2(0), last), 0);
        let w = mix(1.0 - f, f, vec2<f32>(offset));
        // If none are blurred, all count.
        sum += vec4(s.rgb, 1.0) * (w.x * w.y + 1e-3) * (smoothstep(0.0, layers_start(settings), s.a) + 1e-3);
    }
    return sum.rgb / sum.a;
}

@fragment
fn composite(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let position = in.position.xy - vec2<f32>(settings.viewport.xy);
    let pixel = vec2<i32>(position);
    let tile = textureLoad(dilated_tiles, pixel / (TILE_SIZE * i32(settings.scale)), 0);
    if max(tile.x, tile.y) * f32(settings.scale) < UNNOTICED_RADIUS {
        return vec4(textureLoad(source, vec2<i32>(in.position.xy), 0).rgb, 1.0);
    }

    let small_position = position / f32(settings.scale);
    let small_uv = small_position / vec2<f32>(textureDimensions(background));
    // Where all is blurred, the full size image and its depth, by far the most to read, aren't
    // needed.
    let start = layers_start(settings);
    if tile.z >= 2.0 * start && tile.w <= start {
        return vec4(finite(textureSampleLevel(background, linear_sampler, small_uv, 0.0).rgb), 1.0);
    }

    let radius = blur_radius(settings, textureLoad(depth, vec2<i32>(in.position.xy), 0));
    // How much of the small background to use: where it is blurred, and where it is guessed.
    let blurred = max(
        max(in_background(settings, radius), is_foreground_only(settings, radius)),
        textureSampleLevel(guessed, linear_sampler, small_uv, 0.0).r,
    );
    // Most of what is blurred needs nothing from the full size image.
    var color = vec3(0.0);
    if blurred < 1.0 {
        color = slight_blur(pixel, radius);
    }
    if blurred > 0.0 {
        color = mix(color, blurred_background(small_position), blurred);
    }
    let front = textureSampleLevel(foreground, linear_sampler, small_uv, 0.0);
    // Opaque, as in Bevy's: what blurs past an object's edge would be lost where a camera's image is
    // blended over another's.
    return vec4(finite(color * (1.0 - front.a) + front.rgb), 1.0);
}
