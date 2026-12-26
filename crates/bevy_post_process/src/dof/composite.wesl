//! Puts the foreground over the background at full size. What is in focus is left alone, and what is
//! almost in focus is blurred here, at full resolution.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::dof::utils::{
    DepthOfField, TILE_SIZE, blur_radius, disc_coverage, finite, full_size_pixel,
    in_background, is_foreground_only, layers_start, luminance,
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
@if(!MULTISAMPLED)
@group(0) @binding(8) var nearest_sampler: sampler;

/// The largest blur radius, in full size pixels, that stays within a pixel.
const UNNOTICED_RADIUS: f32 = 0.5;

/// From this blur radius, in pixels of the small image, linear interpolation doesn't show its texels.
const SMOOTH_RADIUS: f32 = 4.0;

/// Turns an offset by this many quarters of a turn.
fn quarter_turns(offset: vec2<i32>, turns: i32) -> vec2<i32> {
    let turned = select(offset, vec2(-offset.y, offset.x), (turns & 1) == 1);
    return select(turned, -turned, turns >= 2);
}

/// How many times as bright as the others in the slight blur, or as the brightest beside it, a pixel
/// counts for at most.
const MAX_BRIGHTER: f32 = 4.0;

/// The pixels of a slight blur, but for the brightest of them.
struct SlightBlur {
    sum: vec4<f32>,
    /// With its weight in alpha.
    brightest: vec4<f32>,
    /// Where the brightest is in the full size image.
    brightest_at: vec2<i32>,
}

fn add_to_blur(blur: ptr<function, SlightBlur>, at: vec2<i32>, weight: f32) {
    let color = finite(textureLoad(source, at, 0).rgb);
    if weight > 0.0 && luminance(color) > luminance((*blur).brightest.rgb) {
        (*blur).sum += vec4((*blur).brightest.rgb, 1.0) * (*blur).brightest.a;
        (*blur).brightest = vec4(color, weight);
        (*blur).brightest_at = at;
    } else {
        (*blur).sum += vec4(color, 1.0) * weight;
    }
}

/// The average, without most of the brightest pixel if it is alone. A glint that is there for one frame
/// would otherwise cover all the pixels around it, and temporal antialiasing would take it for something
/// that lasts. Lights are more than a pixel wide.
fn blur_average(blur: SlightBlur) -> vec3<f32> {
    let brightest = blur.brightest;
    if blur.sum.a <= 0.0 {
        return brightest.rgb;
    }
    let brightness = luminance(brightest.rgb);
    var others = luminance(blur.sum.rgb) / blur.sum.a + 0.001;
    if brightness > MAX_BRIGHTER * others {
        let first = vec2<i32>(settings.viewport.xy);
        let last = first + vec2<i32>(settings.viewport.zw) - 1;
        for (var i = 0; i < 4; i++) {
            let beside = clamp(blur.brightest_at + quarter_turns(vec2(1, 0), i), first, last);
            // At the edge of the image, that is the pixel itself.
            if any(beside != blur.brightest_at) {
                others = max(others, luminance(finite(textureLoad(source, beside, 0).rgb)));
            }
        }
    }
    let kept = brightest.rgb * min(MAX_BRIGHTER * others / max(brightness, 1e-4), 1.0);
    return (blur.sum.rgb + kept * brightest.a) / (blur.sum.a + brightest.a);
}

/// Blurs what is almost in focus, by up to 2 pixels to each side, at full resolution.
fn slight_blur(pixel: vec2<i32>, radius: f32) -> vec3<f32> {
    let full_size_radius = abs(radius) * f32(settings.scale);
    if full_size_radius < UNNOTICED_RADIUS {
        return finite(textureLoad(source, full_size_pixel(settings, pixel), 0).rgb);
    }
    let reach = min(full_size_radius, 2.5);
    @if(!MULTISAMPLED)
    if reach > 1.5 {
        return wide_slight_blur(pixel, radius, reach);
    }
    // The pixels within reach, so the full size image isn't read for more than that.
    let size = select(2, 1, reach <= 1.5);
    var blur: SlightBlur;
    for (var y = -size; y <= size; y++) {
        for (var x = -size; x <= size; x++) {
            let distance = length(vec2(f32(x), f32(y)));
            if disc_coverage(reach, distance) == 0.0 {
                continue;
            }
            let at = full_size_pixel(settings, pixel + vec2(x, y));
            let other = blur_radius(settings, textureLoad(depth, at, 0));
            let spread = min(abs(other) * f32(settings.scale), reach);
            // Something much nearer is in the foreground layer, which goes over this.
            let not_nearer = saturate(2.0 + other / max(-radius, 1.0));
            add_to_blur(&blur, at, disc_coverage(spread, distance) * not_nearer);
        }
    }
    return blur_average(blur);
}

/// The same for a reach of more than 1.5 pixels, with a quarter of the reads: of the pixel, and of four
/// blocks of two by two pixels like a pinwheel around it, each with one of the color and one of the
/// depth.
@if(!MULTISAMPLED)
fn wide_slight_blur(pixel: vec2<i32>, radius: f32, reach: f32) -> vec3<f32> {
    let center = full_size_pixel(settings, pixel);
    var blur: SlightBlur;
    add_to_blur(&blur, center, 1.0);
    let brightness = luminance(blur.brightest.rgb);
    let viewport = vec4<f32>(settings.viewport);
    for (var i = 0; i < 4; i++) {
        // From the pixel's center to the block's.
        let offset = vec2<f32>(quarter_turns(vec2(3, 1), i)) * 0.5;
        let position = clamp(vec2<f32>(pixel) + 0.5 + offset, vec2(1.0), viewport.zw - 1.0);
        let uv = (viewport.xy + position) / vec2<f32>(textureDimensions(source));
        let depths = textureGather(depth, nearest_sampler, uv);
        // Counterclockwise from the bottom left.
        let x = offset.x + vec4(-0.5, 0.5, 0.5, -0.5);
        let y = offset.y + vec4(0.5, 0.5, -0.5, -0.5);
        let distances = sqrt(x * x + y * y);
        var weights: vec4<f32>;
        var alike = true;
        for (var j = 0; j < 4; j++) {
            let other = blur_radius(settings, depths[j]);
            let spread = min(abs(other) * f32(settings.scale), reach);
            weights[j] = disc_coverage(spread, distances[j]) * saturate(2.0 + other / max(-radius, 1.0));
            alike = alike && other * radius > 0.0 && spread > 0.75 * reach;
        }
        var average = vec3(0.0);
        if alike {
            average = finite(textureSampleLevel(source, linear_sampler, uv, 0.0).rgb);
        }
        if alike && luminance(average) < MAX_BRIGHTER * (brightness + 0.001) {
            blur.sum += vec4(average, 1.0) * dot(weights, vec4(1.0));
        } else {
            // Something sharp or a glint is in the block, and would leak into the rest of it.
            let corner = vec2<i32>(viewport.xy + position);
            for (var j = 0; j < 4; j++) {
                let at = corner - vec2(select(0, 1, j == 0 || j == 3), j >> 1);
                add_to_blur(&blur, at, weights[j]);
            }
        }
    }
    return blur_average(blur);
}

/// Samples a small image with a cubic B-spline, in four samples, after Sigg and Hadwiger, "Fast
/// Third-Order Texture Filtering" (GPU Gems 2). Linear interpolation would show its texels where the
/// blur is only a few of them wide.
fn sample_smoothly(image: texture_2d<f32>, position: vec2<f32>) -> vec4<f32> {
    let corner = floor(position - 0.5);
    let f = position - 0.5 - corner;
    let g = 1.0 - f;
    let w0 = g * g * g / 6.0;
    let w1 = 2.0 / 3.0 - f * f * (2.0 - f) / 2.0;
    let w3 = f * f * f / 6.0;
    let w2 = 1.0 - w0 - w1 - w3;
    // Each pair of texels is one linear sample between them.
    let size = vec2<f32>(textureDimensions(image));
    let before = (corner - 0.5 + w1 / (w0 + w1)) / size;
    let after = (corner + 1.5 + w3 / (w2 + w3)) / size;
    let above = textureSampleLevel(image, linear_sampler, before, 0.0) * (w0.x + w1.x)
        + textureSampleLevel(image, linear_sampler, vec2(after.x, before.y), 0.0) * (w2.x + w3.x);
    let below = textureSampleLevel(image, linear_sampler, vec2(before.x, after.y), 0.0) * (w0.x + w1.x)
        + textureSampleLevel(image, linear_sampler, after, 0.0) * (w2.x + w3.x);
    return above * (w0.y + w1.y) + below * (w2.y + w3.y);
}

/// The background at a position in the small image, interpolated without the texels that aren't
/// blurred: those are of something in focus.
fn blurred_background(position: vec2<f32>) -> vec3<f32> {
    // Where all around are, which is most often, the sampler can do it.
    let size = vec2<f32>(textureDimensions(background));
    if all(textureGather(3, background, linear_sampler, position / size) >= vec4(SMOOTH_RADIUS)) {
        return textureSampleLevel(background, linear_sampler, position / size, 0.0).rgb;
    }
    var smallest = vec4(settings.max_radius);
    for (var i = 0; i < 4; i++) {
        let at = position + vec2(f32(i & 1), f32(i >> 1)) * 2.0 - 1.0;
        smallest = min(smallest, textureGather(3, background, linear_sampler, at / size));
    }
    if all(smallest >= vec4(layers_start(settings))) {
        return sample_smoothly(background, position).rgb;
    }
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
        if tile.z >= SMOOTH_RADIUS {
            return vec4(finite(textureSampleLevel(background, linear_sampler, small_uv, 0.0).rgb), 1.0);
        }
        return vec4(finite(sample_smoothly(background, small_position).rgb), 1.0);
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
    var front = vec4(0.0);
    if tile.w > start {
        front = sample_smoothly(foreground, small_position);
    }
    // Opaque, as in Bevy's: what blurs past an object's edge would be lost where a camera's image is
    // blended over another's.
    return vec4(finite(color * (1.0 - front.a) + front.rgb), 1.0);
}
