//! Draws the blurred image from `fft.wesl` over the view, through a cubic B-spline. It is much smaller
//! than the view, and bilinear filtering would show its texels around small lights.
//!
//! It is cheap because it takes four samples rather than sixteen: each is placed between four texels
//! so that bilinear filtering weighs them as the spline does.

@group(0) @binding(0) var blurred: texture_2d<f32>;
@group(0) @binding(1) var blurred_sampler: sampler;

@fragment
fn composite(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(blurred));
    let position = uv * size - 0.5;
    let base = floor(position);
    let f = position - base;
    // The spline's weights for the four texels along each axis.
    let w0 = (1.0 - f) * (1.0 - f) * (1.0 - f) / 6.0;
    let w1 = 2.0 / 3.0 - f * f * (1.0 - 0.5 * f);
    let w3 = f * f * f / 6.0;
    let w2 = 1.0 - w0 - w1 - w3;
    let low = (base - 0.5 + w1 / (w0 + w1)) / size;
    let high = (base + 1.5 + w3 / (w2 + w3)) / size;
    let weight = w2 + w3;
    let top = mix(
        textureSample(blurred, blurred_sampler, low).rgb,
        textureSample(blurred, blurred_sampler, vec2(high.x, low.y)).rgb,
        weight.x,
    );
    let bottom = mix(
        textureSample(blurred, blurred_sampler, vec2(low.x, high.y)).rgb,
        textureSample(blurred, blurred_sampler, high).rgb,
        weight.x,
    );
    return vec4(mix(top, bottom, weight.y), 1.0);
}
