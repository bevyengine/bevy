//! Extracts small bright lights from the image to draw them as sprites, as in [Abadie18], because
//! `gather` hits them in some pixels and misses them in others.
//!
//! [Abadie18]: https://advances.realtimerendering.com/s2018/

import bevy_render::maths::PI;
import package::dof::utils::{
    DepthOfField, LIGHT_CONTRAST, MIN_BRIGHTNESS, MIN_FULL_SIZE_RADIUS, luminance, sample_count,
};
import package::dof::light::Light;

/// Must match `DrawIndirectArgs` in wgpu.
struct DrawArguments {
    vertex_count: u32,
    instance_count: atomic<u32>,
    first_vertex: u32,
    first_instance: u32,
}

@group(0) @binding(0) var downsampled_image: texture_2d<f32>;
@group(0) @binding(1) var image_without_lights: texture_storage_2d<rgba16float, write>;
@group(0) @binding(2) var<storage, read_write> lights: array<Light>;
@group(0) @binding(3) var<storage, read_write> draw_arguments: DrawArguments;
@group(0) @binding(4) var<uniform> settings: DepthOfField;

/// The brightness of a single sample of a light in `gather`. The noise of fainter lights isn't
/// visible, but in a daylight scene, there are enough of them for their discs to cover the screen
/// more than once.
const VISIBLE_SAMPLE_BRIGHTNESS: vec2<f32> = vec2(0.01, 0.03);

struct LightExtent {
    center: vec2<f32>,
    width: f32,
}

/// Each pixel of a light draws its own disc. Without a shared center, these are offset from each
/// other, and their edges are visible as rings.
fn light_extent(pixel: vec2<i32>, size: vec2<i32>, around: vec3<f32>) -> LightExtent {
    var sum = vec4(0.0);
    for (var i = 0; i < 9; i++) {
        let offset = vec2(i % 3, i / 3) - 1;
        let s = textureLoad(downsampled_image, clamp(pixel + offset, vec2(0), size - 1), 0);
        let weight = luminance(max(s.rgb - around, vec3(0.0)));
        let at = vec2<f32>(offset);
        sum += vec4(at, dot(at, at), 1.0) * weight;
    }
    sum /= sum.w;
    // The variance of a uniform square, summed over both axes, is a sixth of its squared width.
    // Adding the variance of the pixels themselves increases the error at night by 48%.
    let width = max(sqrt(6.0 * max(sum.z - dot(sum.xy, sum.xy), 0.0)), 1.0);
    return LightExtent(vec2<f32>(pixel) + 0.5 + sum.xy, width);
}

@compute @workgroup_size(constants::TILE_SIZE, constants::TILE_SIZE, 1)
fn find_lights(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<i32>(textureDimensions(downsampled_image));
    let pixel = vec2<i32>(id.xy);
    if any(pixel >= size) {
        return;
    }
    let center = textureLoad(downsampled_image, pixel, 0);
    var kept = center.rgb;
    // This starts below `min_layer_radius`, because lights that remain in the downsampled image are
    // upsampled into visible squares.
    if abs(center.a) * f32(settings.downsampling) > MIN_FULL_SIZE_RADIUS {
        // At least 3 pixels, to stay outside of the light itself.
        let ring_radius = max(abs(center.a), 3.0);
        var sum = vec4(0.0);
        // With 4 samples, lights flicker 6% more.
        for (var i = 0; i < 8; i++) {
            let angle = f32(i) * PI / 4.0;
            let offset = vec2<i32>(round(vec2(cos(angle), sin(angle)) * ring_radius));
            let s = textureLoad(downsampled_image, clamp(pixel + offset, vec2(0), size - 1), 0);
            let bright = luminance(s.rgb);
            // Other lights on the ring would hide this one.
            sum += vec4(s.rgb, 1.0) / (1.0 + bright * bright);
        }
        let around = sum.rgb / sum.a;
        let excess = max(center.rgb - around, vec3(0.0));
        let contrast = luminance(excess) / max(luminance(around), MIN_BRIGHTNESS);
        var share = smoothstep(LIGHT_CONTRAST.x, LIGHT_CONTRAST.y, contrast);
        let sample_brightness = luminance(excess) * share / f32(sample_count(settings, center.a));
        share *= smoothstep(VISIBLE_SAMPLE_BRIGHTNESS.x, VISIBLE_SAMPLE_BRIGHTNESS.y, sample_brightness);
        if share > 0.0 {
            let index = atomicAdd(&draw_arguments.instance_count, 1u);
            if index < arrayLength(&lights) {
                let light = excess * share;
                kept -= light;
                let extent = light_extent(pixel, size, around);
                lights[index] = Light(light, center.a, extent.center, extent.width);
            } else {
                atomicSub(&draw_arguments.instance_count, 1u);
            }
        }
    }
    textureStore(image_without_lights, pixel, vec4(kept, center.a));
}
