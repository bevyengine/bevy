//! Takes small bright things out of the image, for `draw_lights` to draw as images of the aperture.
//! The gather's few samples would hit them in some pixels and miss them in others.

import bevy_render::maths::PI;
import package::dof::utils::luminance;
import package::dof::light::Light;

/// The arguments of the draw of the lights.
struct DrawArguments {
    vertex_count: u32,
    /// How many lights there are.
    instance_count: atomic<u32>,
    first_vertex: u32,
    first_instance: u32,
}

@group(0) @binding(0) var half_image: texture_2d<f32>;
@group(0) @binding(1) var image_without_lights: texture_storage_2d<rgba16float, write>;
@group(0) @binding(2) var<storage, read_write> lights: array<Light>;
@group(0) @binding(3) var<storage, read_write> draw_arguments: DrawArguments;

/// Things with a blur radius under the first of these are left to the gather, which has many samples
/// for so few pixels, and all of a light is taken from the second.
const DRAWN_RADII: vec2<f32> = vec2(2.0, 3.0);
/// How much brighter than what is around it a light is, from the first, where some of it is taken,
/// to the second, where all is.
const CONTRAST: vec2<f32> = vec2(1.0, 3.0);

@compute @workgroup_size(constants::TILE_SIZE, constants::TILE_SIZE, 1)
fn find_lights(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<i32>(textureDimensions(half_image));
    let pixel = vec2<i32>(id.xy);
    if any(pixel >= size) {
        return;
    }
    let center = textureLoad(half_image, pixel, 0);
    var kept = center.rgb;
    let large_enough = smoothstep(DRAWN_RADII.x, DRAWN_RADII.y, abs(center.a));
    if large_enough > 0.0 {
        // What is around it, half a blur radius away. With 48 samples the gather's are about a
        // quarter of a radius apart, so anything small enough to give noise is well inside. This
        // doesn't count other bright things much, or things blurred differently unless there is
        // nothing else.
        let apart = max(abs(center.a) * 0.5, 3.0);
        var sum = vec4(0.0);
        for (var i = 0; i < 8; i++) {
            let angle = f32(i) * PI / 4.0;
            let offset = vec2<i32>(round(vec2(cos(angle), sin(angle)) * apart));
            let s = textureLoad(half_image, clamp(pixel + offset, vec2(0), size - 1), 0);
            let alike = saturate(1.5 - abs(s.a - center.a) / abs(center.a)) + 0.05;
            let bright = luminance(s.rgb);
            sum += vec4(s.rgb, 1.0) * alike / (1.0 + bright * bright);
        }
        let around = sum.rgb / sum.a;
        let excess = max(center.rgb - around, vec3(0.0));
        let contrast = luminance(excess) / (luminance(around) + 0.02);
        let share = large_enough * smoothstep(CONTRAST.x, CONTRAST.y, contrast);
        if share > 0.0 {
            let index = atomicAdd(&draw_arguments.instance_count, 1u);
            if index < arrayLength(&lights) {
                let light = excess * share;
                kept -= light;
                lights[index] = Light(light, center.a, vec2<f32>(pixel) + 0.5);
            } else {
                // No room: leave it to the gather.
                atomicSub(&draw_arguments.instance_count, 1u);
            }
        }
    }
    textureStore(image_without_lights, pixel, vec4(kept, center.a));
}
