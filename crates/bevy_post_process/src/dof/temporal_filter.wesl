//! Averages the half size image over the last frames, along its motion.
//!
//! A glint that is there in one frame and gone in the next would otherwise be a whole disc that
//! flickers. Lights that last are kept sharp.

import package::dof::utils::{DepthOfField, finite, full_size_pixel, luminance};

@group(0) @binding(0) var<uniform> settings: DepthOfField;
@group(0) @binding(1) var depth: texture_depth_2d;
/// How far each pixel moved since the last frame, as a fraction of the viewport.
@group(0) @binding(2) var motion_vectors: texture_2d<f32>;
@group(0) @binding(3) var half_image: texture_2d<f32>;
/// The average up to the last frame, with how bright it was around each pixel in alpha. That is 0
/// where there is none yet, and never where there is.
@group(0) @binding(4) var history: texture_2d<f32>;
@group(0) @binding(5) var linear_sampler: sampler;
@group(0) @binding(6) var filtered_image: texture_storage_2d<rgba16float, write>;
/// The average up to this frame.
@group(0) @binding(7) var new_history: texture_storage_2d<rgba16float, write>;

/// The share of the history in each new average, which makes it one over about ten frames.
const HISTORY_WEIGHT: f32 = 0.9;
/// The least brightness in the history, which half floats can still tell from 0.
const MIN_BRIGHTNESS: f32 = 1e-4;
/// A light is this much brighter than what is around it, from the first, where it starts to count as
/// one, to the second.
const LIGHT_CONTRAST: vec2<f32> = vec2(4.0, 8.0);
/// It is this bright too, where 1 is about white, as an edge between black and white isn't a light.
const LIGHT_BRIGHTNESS: vec2<f32> = vec2(4.0, 8.0);
/// It was there before if the history stands out from the darkest around by this share of how much it
/// stands out now. A speck that was there for one frame leaves much less, as bright colors count
/// little in the average. A light that moves leaves less than all of it, as the history is less
/// sharp.
const LASTING_SHARE: vec2<f32> = vec2(0.02, 0.08);
/// The most that a light is brightened to match how bright it was.
const MAX_GAIN: f32 = 2.0;

/// Samples the history with a Catmull-Rom filter, as a linear one would blur it a bit more every
/// frame. This leaves out the corners, which hardly count, after Jimenez, "Filmic SMAA" (SIGGRAPH
/// 2016).
fn sample_history(uv: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(history));
    let position = uv * size;
    let center = floor(position - 0.5) + 0.5;
    let f = position - center;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    // The middle two are one linear sample between them.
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

/// The motion of the nearest of the four pixels that a texel was made of.
fn motion_at(texel: vec2<i32>) -> vec2<f32> {
    var nearest = -1.0;
    var nearest_pixel = vec2(0);
    for (var i = 0; i < 4; i++) {
        let pixel = full_size_pixel(settings, texel * 2 + vec2(i & 1, i >> 1));
        let d = textureLoad(depth, pixel, 0);
        if d > nearest {
            nearest = d;
            nearest_pixel = pixel;
        }
    }
    return textureLoad(motion_vectors, nearest_pixel, 0).xy;
}

@compute @workgroup_size(constants::TILE_SIZE, constants::TILE_SIZE, 1)
fn temporal_filter(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<i32>(textureDimensions(half_image));
    let texel = vec2<i32>(id.xy);
    if any(texel >= size) {
        return;
    }
    let center = textureLoad(half_image, texel, 0);

    // The colors around, with their brightness in alpha.
    var low = vec4(center.rgb, luminance(center.rgb));
    var high = low;
    var brightness = 0.0;
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let at = clamp(texel + vec2(x, y), vec2(0), size - 1);
            let s = textureLoad(half_image, at, 0);
            let bright = luminance(s.rgb);
            brightness += bright / 25.0;
            low.a = min(low.a, bright);
            high.a = max(high.a, bright);
            // Closer, and at a like distance, as what is beside a thing isn't what it looks like.
            if max(abs(x), abs(y)) < 2 && abs(s.a - center.a) < max(abs(center.a) * 0.25, 1.0) {
                low = vec4(min(low.rgb, s.rgb), low.a);
                high = vec4(max(high.rgb, s.rgb), high.a);
            }
        }
    }

    let uv = (vec2<f32>(texel) + 0.5) / vec2<f32>(size) - motion_at(texel);
    let on_screen = all(uv >= vec2(0.0)) && all(uv <= vec2(1.0));
    let last_texel = clamp(vec2<i32>(uv * vec2<f32>(size)), vec2(0), size - 1);
    if settings.reset != 0u || !on_screen || textureLoad(history, last_texel, 0).a == 0.0 {
        textureStore(filtered_image, texel, center);
        textureStore(new_history, texel, vec4(center.rgb, max(brightness, MIN_BRIGHTNESS)));
        return;
    }

    // What isn't like anything here now has changed or was covered.
    let before = clamp(sample_history(uv), low, high);
    // The brighter a color is, the less it counts, after Karis, "High Quality Temporal
    // Supersampling" (SIGGRAPH 2014). Otherwise a speck that is there for one frame, as noisy
    // reflections of lights have, would still be a visible disc.
    let weight = (1.0 - HISTORY_WEIGHT) / (1.0 + luminance(center.rgb));
    let weight_before = HISTORY_WEIGHT / (1.0 + luminance(before.rgb));
    let color_average = (center.rgb * weight + before.rgb * weight_before) / (weight + weight_before);
    let average = vec4(color_average, mix(brightness, before.a, HISTORY_WEIGHT));
    textureStore(new_history, texel, vec4(average.rgb, max(average.a, MIN_BRIGHTNESS)));

    // The average is resampled every frame, which smears small things. So a light that was here
    // before too is left as it is now, but for how bright the area is.
    var color = average.rgb;
    let is_light = smoothstep(LIGHT_CONTRAST.x, LIGHT_CONTRAST.y, high.a / (low.a + 0.02))
        * smoothstep(LIGHT_BRIGHTNESS.x, LIGHT_BRIGHTNESS.y, high.a);
    if is_light > 0.0 {
        var brightest_before = 0.0;
        for (var y = -1; y <= 1; y++) {
            for (var x = -1; x <= 1; x++) {
                let at = uv + vec2(f32(x), f32(y)) * 1.5 / vec2<f32>(size);
                let s = textureSampleLevel(history, linear_sampler, at, 0.0);
                brightest_before = max(brightest_before, luminance(s.rgb));
            }
        }
        // Not from the average around, which has some of the light itself.
        let share = max(brightest_before - low.a, 0.0) / (high.a - low.a);
        let is_lasting = smoothstep(LASTING_SHARE.x, LASTING_SHARE.y, share);
        let gain = min(average.a / max(brightness, MIN_BRIGHTNESS), MAX_GAIN);
        color = mix(color, finite(center.rgb * gain), is_light * is_lasting);
    }
    textureStore(filtered_image, texel, vec4(color, center.a));
}
