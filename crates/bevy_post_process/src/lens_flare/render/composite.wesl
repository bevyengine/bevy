// Adds the flare to the full resolution image: the last step in `lens_flare.wesl`.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

@group(0) @binding(0) var linear_sampler: sampler;
// The flare. Its alpha is the fraction of the image's light that went into glare.
@group(0) @binding(1) var flare_texture: texture_2d<f32>;

// Reads `texture` at `uv` through a cubic B-spline instead of bilinearly. The glare comes from a
// grid coarser than the screen, and stretched bilinearly a small light's glow takes the grid's
// square shape; the B-spline is smooth across cells, and never overshoots. It takes four bilinear
// reads, each placed to blend a 2x2 block of texels with two of the spline's weights per axis.
fn sample_cubic(texture: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(texture));
    let p = uv * size - 0.5;
    let base = floor(p);
    let f = p - base;
    // The cubic B-spline's weights for the four texels along each axis.
    let f2 = f * f;
    let f3 = f2 * f;
    let w0 = (1.0 - 3.0 * f + 3.0 * f2 - f3) / 6.0;
    let w1 = (4.0 - 6.0 * f2 + 3.0 * f3) / 6.0;
    let w2 = (1.0 + 3.0 * f + 3.0 * f2 - 3.0 * f3) / 6.0;
    let w3 = f3 / 6.0;
    let g0 = w0 + w1;
    let g1 = w2 + w3;
    // Where to read between texels so the bilinear blend gives each pair's weights.
    let h0 = (base - 0.5 + w1 / g0) / size;
    let h1 = (base + 1.5 + w3 / g1) / size;
    return g0.y * (g0.x * textureSampleLevel(texture, linear_sampler, vec2(h0.x, h0.y), 0.0)
        + g1.x * textureSampleLevel(texture, linear_sampler, vec2(h1.x, h0.y), 0.0))
        + g1.y * (g0.x * textureSampleLevel(texture, linear_sampler, vec2(h0.x, h1.y), 0.0)
        + g1.x * textureSampleLevel(texture, linear_sampler, vec2(h1.x, h1.y), 0.0));
}

// Blended over the image, which keeps `1 - alpha` of its light.
@fragment
fn composite(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let flare = sample_cubic(flare_texture, in.uv);
    // The image holds at most 65504, the largest half float, so with this limit the sum does too.
    // Past it is infinity, which turns black in tonemapping. Ghosts need some room even when there is
    // no glare, so the image always gives up a little.
    let taken = max(flare.a, 1.0 / 1024.0);
    return vec4(min(flare.rgb, vec3(taken * 65504.0)), taken);
}
