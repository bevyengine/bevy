//! Accumulates the downsampled image over multiple frames, because subpixel highlights would
//! otherwise flicker as entire discs.
//!
//! Limiting the history to the colors around each pixel, and weighting by inverse brightness, are
//! from [Karis14].
//!
//! [Karis14]: https://advances.realtimerendering.com/s2014/#_HIGH-QUALITY_TEMPORAL_SUPERSAMPLING

import package::dof::utils::{
    DepthOfField, LIGHT_CONTRAST, MIN_BRIGHTNESS, luminance, viewport_to_texel,
};

@group(0) @binding(0) var<uniform> settings: DepthOfField;
@group(0) @binding(1) var motion_vectors: texture_2d<f32>;
@group(0) @binding(2) var downsampled_image: texture_2d<f32>;
/// Alpha is the average brightness around each pixel, or 0.0 if there is no history, because new
/// textures are initialized to zero.
@group(0) @binding(3) var history: texture_2d<f32>;
@group(0) @binding(4) var linear_sampler: sampler;
@group(0) @binding(5) var filtered_image: texture_storage_2d<rgba16float, write>;
@group(0) @binding(6) var new_history: texture_storage_2d<rgba16float, write>;

/// At 0.8, a moving camera causes about 50% more flicker. At 0.95, moving lights leave trails.
const HISTORY_WEIGHT: f32 = 0.9;
/// Without this limit, the colors of a light allow its history to remain on the background next to
/// it, and a moving light is followed by a fainter copy of its disc. At 1.0, some copies are still
/// visible.
const SAME_SURFACE_RADIUS_DIFFERENCE: f32 = 0.25;
/// At 4.0, a moving camera causes about 15% more flicker. At 1.5, the error compared to a reference
/// starts to increase.
const MAX_FIREFLY_BRIGHTNESS_RATIO: f32 = 2.0;
/// Contrast alone would also exclude edges between black and white surfaces from the accumulation,
/// which then flicker. At four times these values, moving lights leave trails.
const LIGHT_BRIGHTNESS: vec2<f32> = vec2(4.0, 8.0);

/// With bilinear filtering, each reprojection would blur the history more, and moving lights would
/// flicker more. The filter is from Matt Pettineo,
/// <https://gist.github.com/TheRealMJP/c83b8c0f46b63f3a88a5986f4fa982b1>, without the corners like
/// in "Dynamic Temporal Antialiasing and Upsampling in Call of Duty":
/// <https://www.activision.com/cdn/research/Dynamic_Temporal_Antialiasing_and_Upsampling_in_Call_of_Duty_v4.pdf#page=68>.
fn sample_history_catmull_rom(uv: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(history));
    let position = uv * size;
    let center = floor(position - 0.5) + 0.5;
    let f = position - center;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let before = (center - 1.0) / size;
    let middle = (center + w2 / w12) / size;
    let after = (center + 2.0) / size;
    let sum = textureSampleLevel(history, linear_sampler, middle, 0.0) * w12.x * w12.y
        + textureSampleLevel(history, linear_sampler, vec2(before.x, middle.y), 0.0) * w0.x * w12.y
        + textureSampleLevel(history, linear_sampler, vec2(after.x, middle.y), 0.0) * w3.x * w12.y
        + textureSampleLevel(history, linear_sampler, vec2(middle.x, before.y), 0.0) * w12.x * w0.y
        + textureSampleLevel(history, linear_sampler, vec2(middle.x, after.y), 0.0) * w12.x * w3.y;
    return sum / (w12.x * w12.y + (w0.x + w3.x) * w12.y + w12.x * (w0.y + w3.y));
}

@compute @workgroup_size(constants::TILE_SIZE, constants::TILE_SIZE, 1)
fn temporal_filter(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<i32>(textureDimensions(downsampled_image));
    let texel = vec2<i32>(id.xy);
    if any(texel >= size) {
        return;
    }
    let center = textureLoad(downsampled_image, texel, 0);

    var low = vec4(center.rgb, luminance(center.rgb));
    var high = low;
    var brightness = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let at = clamp(texel + vec2(x, y), vec2(0), size - 1);
            let s = textureLoad(downsampled_image, at, 0);
            let bright = luminance(s.rgb);
            brightness += bright / 9.0;
            low.a = min(low.a, bright);
            high.a = max(high.a, bright);
            if abs(s.a - center.a) < SAME_SURFACE_RADIUS_DIFFERENCE {
                low = vec4(min(low.rgb, s.rgb), low.a);
                high = vec4(max(high.rgb, s.rgb), high.a);
            }
        }
    }

    let scale = i32(settings.downsampling);
    let pixel = viewport_to_texel(settings, texel * scale + scale / 2);
    let motion = textureLoad(motion_vectors, pixel, 0).xy;
    let uv = (vec2<f32>(texel) + 0.5) / vec2<f32>(size) - motion;
    let on_screen = all(uv >= vec2(0.0)) && all(uv <= vec2(1.0));
    let last_texel = clamp(vec2<i32>(uv * vec2<f32>(size)), vec2(0), size - 1);
    if settings.reset != 0u || !on_screen || textureLoad(history, last_texel, 0).a == 0.0 {
        textureStore(filtered_image, texel, center);
        textureStore(new_history, texel, vec4(center.rgb, max(brightness, MIN_BRIGHTNESS)));
        return;
    }

    let before = clamp(sample_history_catmull_rom(uv), low, high);
    let max_brightness = MAX_FIREFLY_BRIGHTNESS_RATIO * max(before.a, MIN_BRIGHTNESS);
    let center_brightness = max(luminance(center.rgb), MIN_BRIGHTNESS);
    let limited = center.rgb * min(max_brightness / center_brightness, 1.0);
    // Without weighting by inverse brightness, noisy reflections of lights are visible as discs.
    let weight = (1.0 - HISTORY_WEIGHT) / (1.0 + luminance(limited));
    let weight_before = HISTORY_WEIGHT / (1.0 + luminance(before.rgb));
    let color_average = (limited * weight + before.rgb * weight_before) / (weight + weight_before);
    let average = vec4(color_average, mix(brightness, before.a, HISTORY_WEIGHT));
    textureStore(new_history, texel, vec4(average.rgb, max(average.a, MIN_BRIGHTNESS)));

    // Reprojection smears small lights, which turns their bokeh into hazy blobs.
    let light = smoothstep(LIGHT_CONTRAST.x, LIGHT_CONTRAST.y, high.a / max(low.a, MIN_BRIGHTNESS))
        * smoothstep(LIGHT_BRIGHTNESS.x, LIGHT_BRIGHTNESS.y, high.a);
    let color = mix(average.rgb, center.rgb, light);
    textureStore(filtered_image, texel, vec4(color, center.a));
}
