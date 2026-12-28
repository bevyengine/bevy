//! Combines the layers with the full-size image.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::dof::utils::{
    DepthOfField, MIN_BILINEAR_RADIUS, MIN_BRIGHTNESS, MIN_FULL_SIZE_RADIUS, TILE_SIZE,
    background_layer_weight, blur_radius, disc_coverage, finite, foreground_only_weight, luminance,
    min_layer_radius, viewport_to_texel,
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
@group(0) @binding(8) var nearest_sampler: sampler;

fn rotate_quarter_turns(offset: vec2<i32>, turns: i32) -> vec2<i32> {
    let turned = select(offset, vec2(-offset.y, offset.x), (turns & 1) == 1);
    return select(turned, -turned, turns >= 2);
}

/// At 8.0, a moving camera causes 3% more flicker. At 2.0, the error at night is 1% higher.
const MAX_FIREFLY_BRIGHTNESS_RATIO: f32 = 4.0;

struct SlightBlur {
    sum: vec4<f32>,
    /// Alpha is the weight of the sample.
    brightest: vec4<f32>,
    brightest_texel: vec2<i32>,
}

fn add_to_blur(blur: ptr<function, SlightBlur>, at: vec2<i32>, weight: f32) {
    let color = finite(textureLoad(source, at, 0).rgb);
    if weight > 0.0 && luminance(color) > luminance((*blur).brightest.rgb) {
        (*blur).sum += vec4((*blur).brightest.rgb, 1.0) * (*blur).brightest.a;
        (*blur).brightest = vec4(color, weight);
        (*blur).brightest_texel = at;
    } else {
        (*blur).sum += vec4(color, 1.0) * weight;
    }
}

/// TAA rejects fireflies that cover a single pixel. Blurring spreads them over their neighbors,
/// where TAA accepts them.
fn blur_average(blur: SlightBlur) -> vec3<f32> {
    let brightest = blur.brightest;
    if blur.sum.a <= 0.0 {
        return brightest.rgb;
    }
    let brightness = luminance(brightest.rgb);
    var others = max(luminance(blur.sum.rgb) / blur.sum.a, MIN_BRIGHTNESS);
    if brightness > MAX_FIREFLY_BRIGHTNESS_RATIO * others {
        let first = vec2<i32>(settings.viewport.xy);
        let last = first + vec2<i32>(settings.viewport.zw) - 1;
        // Small lights cover more than one pixel, and would be dimmed without this check.
        for (var i = 0; i < 4; i++) {
            let direction = rotate_quarter_turns(vec2(1, 0), i);
            let beside = clamp(blur.brightest_texel + direction, first, last);
            let is_clamped = all(beside == blur.brightest_texel);
            if !is_clamped {
                others = max(others, luminance(finite(textureLoad(source, beside, 0).rgb)));
            }
        }
    }
    let max_brightness = MAX_FIREFLY_BRIGHTNESS_RATIO * others;
    let kept = brightest.rgb * min(max_brightness / max(brightness, MIN_BRIGHTNESS), 1.0);
    return (blur.sum.rgb + kept * brightest.a) / (blur.sum.a + brightest.a);
}

/// If samples used the blur radius of the pixel itself, sharp surfaces would leak into blurry ones.
fn sample_spread(sample_radius: f32, full_size_reach: f32) -> f32 {
    return min(abs(sample_radius) * f32(settings.downsampling), full_size_reach);
}

/// Based on the "slight out of focus" pass in [Abadie18].
///
/// [Abadie18]: https://advances.realtimerendering.com/s2018/
fn slight_blur(pixel: vec2<i32>, radius: f32) -> vec3<f32> {
    let full_size_radius = abs(radius) * f32(settings.downsampling);
    if full_size_radius < MIN_FULL_SIZE_RADIUS {
        return finite(textureLoad(source, viewport_to_texel(settings, pixel), 0).rgb);
    }
    // The reach of 5x5 pixels. With 3x3 pixels, the error compared to a reference is up to 18%
    // higher.
    let full_size_reach = min(full_size_radius, 2.5);
    @if(!MULTISAMPLED)
    if full_size_reach > 1.5 {
        return wide_slight_blur(pixel, radius, full_size_reach);
    }
    let size = select(2, 1, full_size_reach <= 1.5);
    var blur: SlightBlur;
    for (var y = -size; y <= size; y++) {
        for (var x = -size; x <= size; x++) {
            let distance = length(vec2(f32(x), f32(y)));
            if disc_coverage(full_size_reach, distance) == 0.0 {
                continue;
            }
            let at = viewport_to_texel(settings, pixel + vec2(x, y));
            let other = blur_radius(settings, textureLoad(depth, at, 0));
            let spread = sample_spread(other, full_size_reach);
            add_to_blur(&blur, at, disc_coverage(spread, distance));
        }
    }
    return blur_average(blur);
}

/// Reading 2x2 blocks with one bilinear sample and one gather each, instead of single pixels, makes
/// this pass about 20% faster on an Apple M5. The blocks skip a few partially covered pixels, which
/// increases the error by less than 2%.
@if(!MULTISAMPLED)
fn wide_slight_blur(pixel: vec2<i32>, radius: f32, full_size_reach: f32) -> vec3<f32> {
    let center = viewport_to_texel(settings, pixel);
    var blur: SlightBlur;
    add_to_blur(&blur, center, 1.0);
    let brightness = max(luminance(blur.brightest.rgb), MIN_BRIGHTNESS);
    let viewport = vec4<f32>(settings.viewport);
    for (var i = 0; i < 4; i++) {
        let block_center = vec2<f32>(rotate_quarter_turns(vec2(3, 1), i)) * 0.5;
        let position = clamp(vec2<f32>(pixel) + 0.5 + block_center, vec2(1.0), viewport.zw - 1.0);
        let uv = (viewport.xy + position) / vec2<f32>(textureDimensions(source));
        let depths = textureGather(depth, nearest_sampler, uv);
        // `textureGather` returns the texels counterclockwise from the bottom left.
        let x = block_center.x + vec4(-0.5, 0.5, 0.5, -0.5);
        let y = block_center.y + vec4(0.5, 0.5, -0.5, -0.5);
        let distances = sqrt(x * x + y * y);
        var weights: vec4<f32>;
        var alike = true;
        for (var j = 0; j < 4; j++) {
            let other = blur_radius(settings, depths[j]);
            let spread = sample_spread(other, full_size_reach);
            weights[j] = disc_coverage(spread, distances[j]);
            // Values from 0.5 to 0.9 look the same. Without the second condition, the error is 3%
            // higher at f/4.
            alike = alike && other * radius > 0.0 && spread > 0.75 * full_size_reach;
        }
        var average = vec3(0.0);
        if alike {
            average = finite(textureSampleLevel(source, linear_sampler, uv, 0.0).rgb);
        }
        if alike && luminance(average) < MAX_FIREFLY_BRIGHTNESS_RATIO * brightness {
            blur.sum += vec4(average, 1.0) * dot(weights, vec4(1.0));
        } else {
            // A bilinear sample would mix in fireflies and surfaces with a different blur.
            let corner = vec2<i32>(viewport.xy + position);
            for (var j = 0; j < 4; j++) {
                let at = corner - vec2(select(0, 1, j == 0 || j == 3), j >> 1);
                add_to_blur(&blur, at, weights[j]);
            }
        }
    }
    return blur_average(blur);
}

fn b_spline_weights(f: vec2<f32>) -> array<vec2<f32>, 4> {
    let g = 1.0 - f;
    let w0 = g * g * g / 6.0;
    let w1 = 2.0 / 3.0 - f * f * (2.0 - f) / 2.0;
    let w3 = f * f * f / 6.0;
    return array(w0, w1, 1.0 - w0 - w1 - w3, w3);
}

/// Blurs that are only a few texels wide look blocky with bilinear filtering. From Sigg and
/// Hadwiger, "Fast Third-Order Texture Filtering":
/// <https://developer.nvidia.com/gpugems/gpugems2/part-iii-high-quality-rendering/chapter-20-fast-third-order-texture-filtering>.
fn sample_b_spline(image: texture_2d<f32>, position: vec2<f32>) -> vec4<f32> {
    let corner = floor(position - 0.5);
    let w = b_spline_weights(position - 0.5 - corner);
    let size = vec2<f32>(textureDimensions(image));
    let before = (corner - 0.5 + w[1] / (w[0] + w[1])) / size;
    let after = (corner + 1.5 + w[3] / (w[2] + w[3])) / size;
    let lower_left = vec2(before.x, after.y);
    let above = textureSampleLevel(image, linear_sampler, before, 0.0) * (w[0].x + w[1].x)
        + textureSampleLevel(image, linear_sampler, vec2(after.x, before.y), 0.0) * (w[2].x + w[3].x);
    let below = textureSampleLevel(image, linear_sampler, lower_left, 0.0) * (w[0].x + w[1].x)
        + textureSampleLevel(image, linear_sampler, after, 0.0) * (w[2].x + w[3].x);
    return above * (w[0].y + w[1].y) + below * (w[2].y + w[3].y);
}

/// Texels that are in focus would leak a sharp object's color into the blur next to it.
fn sample_background(position: vec2<f32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(background));
    let radii = textureGather(3, background, linear_sampler, position / size);
    if all(radii >= vec4(MIN_BILINEAR_RADIUS)) {
        return textureSampleLevel(background, linear_sampler, position / size, 0.0).rgb;
    }
    var smallest = vec4(settings.max_radius);
    for (var i = 0; i < 4; i++) {
        let at = position + vec2(f32(i & 1), f32(i >> 1)) * 2.0 - 1.0;
        smallest = min(smallest, textureGather(3, background, linear_sampler, at / size));
    }
    let start = min_layer_radius(settings);
    if all(smallest >= vec4(start)) {
        return sample_b_spline(background, position).rgb;
    }
    // With only the closest four texels, the blur is sharper here, and the outline of the texels
    // around an object in focus is visible.
    let last = vec2<i32>(textureDimensions(background)) - 1;
    let corner = floor(position - 0.5);
    let w = b_spline_weights(position - 0.5 - corner);
    var sum = vec4(0.0);
    for (var i = 0; i < 16; i++) {
        let offset = vec2(i % 4, i / 4);
        let at = clamp(vec2<i32>(corner) + offset - 1, vec2(0), last);
        let s = textureLoad(background, at, 0);
        // The constant keeps the sum above zero if every texel is in focus.
        let weight = w[offset.x].x * w[offset.y].y * (smoothstep(0.0, start, s.a) + 1e-3);
        sum += vec4(s.rgb, 1.0) * weight;
    }
    return sum.rgb / sum.a;
}

@fragment
fn composite(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let full_size_position = in.position.xy - vec2<f32>(settings.viewport.xy);
    let pixel = vec2<i32>(full_size_position);
    let tile = textureLoad(dilated_tiles, pixel / (TILE_SIZE * i32(settings.downsampling)), 0);
    if max(tile.x, tile.y) * f32(settings.downsampling) < MIN_FULL_SIZE_RADIUS {
        return vec4(textureLoad(source, vec2<i32>(in.position.xy), 0).rgb, 1.0);
    }

    let downsampled_position = full_size_position / f32(settings.downsampling);
    let downsampled_uv = downsampled_position / vec2<f32>(textureDimensions(background));
    let start = min_layer_radius(settings);
    // Skipping the full-size color and depth makes this pass about 18% faster on an Apple M5.
    if tile.z >= 2.0 * start && tile.x <= start {
        var color = vec3(0.0);
        if tile.z >= MIN_BILINEAR_RADIUS {
            color = textureSampleLevel(background, linear_sampler, downsampled_uv, 0.0).rgb;
        } else {
            color = sample_b_spline(background, downsampled_position).rgb;
        }
        return vec4(finite(color), 1.0);
    }

    let radius = blur_radius(settings, textureLoad(depth, vec2<i32>(in.position.xy), 0));
    let background_weight = max(
        max(background_layer_weight(settings, radius), foreground_only_weight(settings, radius)),
        textureSampleLevel(guessed, linear_sampler, downsampled_uv, 0.0).r,
    );
    var color = vec3(0.0);
    if background_weight < 1.0 {
        color = slight_blur(pixel, radius);
    }
    if background_weight > 0.0 {
        color = mix(color, sample_background(downsampled_position), background_weight);
    }
    var foreground_color = vec4(0.0);
    if tile.x > start {
        foreground_color = sample_b_spline(foreground, downsampled_position);
    }
    // Blur that spreads past the edge of an object would be lost if the camera's output was blended
    // over another one with the original alpha.
    return vec4(finite(color * (1.0 - foreground_color.a) + foreground_color.rgb), 1.0);
}
