//! Blends the flare over the full resolution image.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

const MAX_HALF_FLOAT: f32 = 65504.0;

@group(0) @binding(0) var linear_sampler: sampler;
// Alpha is the share of the image's light that is glare.
@group(0) @binding(1) var flare_texture: texture_2d<f32>;

// Bilinear upsampling makes small glows look square. Cubic B-spline in four bilinear taps from:
// <https://developer.nvidia.com/gpugems/gpugems2/part-iii-high-quality-rendering/chapter-20-fast-third-order-texture-filtering>
fn sample_cubic(texture: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(texture));
    let p = uv * size - 0.5;
    let base = floor(p);
    let f = p - base;
    let f2 = f * f;
    let f3 = f2 * f;
    let w0 = (1.0 - 3.0 * f + 3.0 * f2 - f3) / 6.0;
    let w1 = (4.0 - 6.0 * f2 + 3.0 * f3) / 6.0;
    let w2 = (1.0 + 3.0 * f + 3.0 * f2 - 3.0 * f3) / 6.0;
    let w3 = f3 / 6.0;
    let g0 = w0 + w1;
    let g1 = w2 + w3;
    let h0 = (base - 0.5 + w1 / g0) / size;
    let h1 = (base + 1.5 + w3 / g1) / size;
    return g0.y * (g0.x * textureSampleLevel(texture, linear_sampler, vec2(h0.x, h0.y), 0.0)
        + g1.x * textureSampleLevel(texture, linear_sampler, vec2(h1.x, h0.y), 0.0))
        + g1.y * (g0.x * textureSampleLevel(texture, linear_sampler, vec2(h0.x, h1.y), 0.0)
        + g1.x * textureSampleLevel(texture, linear_sampler, vec2(h1.x, h1.y), 0.0));
}

@fragment
fn composite(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let flare = sample_cubic(flare_texture, in.uv);
    // Ghosts without glare need headroom too. A sum past the largest half float is infinite, which
    // tonemaps to black. This dims the image by less than one step of an 8-bit display.
    let headroom = max(flare.a, 1.0 / 1024.0);
    return vec4(min(flare.rgb, vec3(headroom * MAX_HALF_FLOAT)), headroom);
}
