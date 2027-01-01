//! Blurs the downsampled image into separate background and foreground layers, as in [Jimenez14],
//! because only the foreground spreads over sharp surfaces. The noise is also from there. The idea
//! of filling in the background behind the foreground is from [Abadie18].
//!
//! [Abadie18]: https://advances.realtimerendering.com/s2018/
//! [Jimenez14]: http://www.iryoku.com/next-generation-post-processing-in-call-of-duty-advanced-warfare

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::utils::interleaved_gradient_noise;
import bevy_render::maths::{PI, PI_2};
import package::dof::layers::Layers;
import package::dof::utils::{
    DepthOfField, GOLDEN_ANGLE, MIN_BILINEAR_RADIUS, SMOOTHING_FADE_RADII, TILE_SIZE,
    aperture_edge_distance, disc_coverage, foreground_layer_weight, foreground_only_weight,
    min_layer_radius, sample_count,
};

@group(0) @binding(0) var<uniform> settings: DepthOfField;
@group(0) @binding(1) var image: texture_2d<f32>;
@group(0) @binding(2) var dilated_tiles: texture_2d<f32>;

fn load_clamped(position: vec2<f32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(image));
    return textureLoad(image, clamp(vec2<i32>(floor(position)), vec2(0), size - 1), 0);
}

fn nearest_object_weight(blur_radius: f32, largest: f32) -> f32 {
    // Values from 0.45 to 0.8 look the same. At 0.3, the error compared to a reference is 2%
    // higher.
    return step(0.6 * largest, blur_radius);
}

fn guess_background(position: vec2<f32>, object_radius: f32, noise: f32) -> vec3<f32> {
    let fallback = vec4(load_clamped(position).rgb, 1.0) * 1e-9;
    var sum = fallback;
    // More samples don't reduce the error of the guess.
    let samples = max(sample_count(settings, object_radius) / 2u, 1u);
    for (var i = 0u; i < samples; i++) {
        let angle = f32(i) * GOLDEN_ANGLE + noise * PI_2;
        let distance = (f32(i) + noise) / f32(samples) * object_radius;
        let offset = vec2(cos(angle), sin(angle)) * distance;
        let s = load_clamped(position + offset);
        // Without the falloff, the guess isn't continuous at the silhouette. Without its square,
        // the error compared to a reference is up to 4% higher. The factor of `distance`
        // compensates for the density of the samples, which is higher close to the center. Without
        // the blur radius of the sample, the guess is sharp next to a blurry background. With a
        // factor of 1.0 instead of 0.1, the error is up to 6% higher.
        let falloff = max(distance * distance, max(0.1 * s.a * abs(s.a), 1e-3));
        let weight = distance / (falloff * falloff);
        sum += vec4(s.rgb, 1.0) * weight * (1.0 - nearest_object_weight(-s.a, object_radius));
    }
    return sum.rgb / sum.a;
}

const BILINEAR_VARIANCE: f32 = 1.0 / 6.0;
const B_SPLINE_VARIANCE: f32 = 1.0 / 3.0;

/// Without accounting for the blur from the box filter in `downsample`, which has a variance of
/// 1/12, and from the upsampling in `composite`, small blurs are noticeably too wide. A disc has a
/// variance of a quarter of its squared radius.
fn without_resampling(radius: f32, upsampling_variance: f32) -> f32 {
    return sqrt(max(radius * radius - 4.0 * (1.0 / 12.0 + upsampling_variance), 0.0));
}

struct AperturePoint {
    /// Relative to the blur radius, with y pointing down.
    offset: vec2<f32>,
    /// The distance from the center, relative to the edge in the same direction.
    along: f32,
}

fn aperture_point(i: u32, samples: u32, noise: f32) -> AperturePoint {
    let angle = f32(i) * GOLDEN_ANGLE + noise * PI_2;
    let along = sqrt((f32(i) + noise) / f32(samples));
    let edge = aperture_edge_distance(settings, angle);
    return AperturePoint(vec2(cos(angle), -sin(angle)) * along * edge, along);
}

fn gather_background(position: vec2<f32>, center: vec4<f32>, noise: f32) -> vec3<f32> {
    var sum = vec4(center.rgb, 1.0) / (center.a * center.a);
    let samples = sample_count(settings, center.a);
    let is_bilinear = center.a >= MIN_BILINEAR_RADIUS;
    let upsampling_variance = select(B_SPLINE_VARIANCE, BILINEAR_VARIANCE, is_bilinear);
    let reach = without_resampling(center.a, upsampling_variance);
    for (var i = 0u; i < samples; i++) {
        let point = aperture_point(i, samples, noise);
        // The bokeh is flipped in front of the focal plane, so this has the opposite sign in
        // `gather_foreground`.
        let s = load_clamped(position - point.offset * reach);
        let radius = without_resampling(max(s.a, 0.0), upsampling_variance);
        // Smaller discs still cover a whole pixel.
        let disc_area = max(radius * radius, 1.0);
        let weight = disc_coverage(radius, point.along * reach) / disc_area;
        sum += vec4(s.rgb, 1.0) * weight * (1.0 - foreground_layer_weight(settings, s.a));
    }
    return sum.rgb / sum.a;
}

/// Both parts have premultiplied alpha. Without the split, slightly blurry surfaces are noisy
/// around a much blurrier object, and the edges of the tiles that it reaches are visible.
struct Foreground {
    nearest: vec4<f32>,
    farther: vec4<f32>,
}

fn gather_foreground(position: vec2<f32>, largest: f32, noise: f32) -> Foreground {
    // Without the 0.5, large uniform foreground objects don't reach full coverage, because of the
    // soft edge of `disc_coverage`, and what is behind them shows through.
    let reach = without_resampling(largest, B_SPLINE_VARIANCE) + 0.5;
    var out: Foreground;
    let samples = sample_count(settings, reach);
    for (var i = 0u; i < samples; i++) {
        let point = aperture_point(i, samples, noise);
        let s = load_clamped(position + point.offset * reach);
        // With a minimum of 1.0, the error compared to a reference is 2% higher.
        let radius = max(without_resampling(max(-s.a, 0.0), B_SPLINE_VARIANCE), 0.5);
        let coverage = disc_coverage(radius, point.along * reach)
            * foreground_layer_weight(settings, s.a);
        let scatter_weight = reach * reach / (radius * radius * f32(samples));
        let light = vec4(s.rgb, 1.0) * coverage * scatter_weight;
        let is_nearest = nearest_object_weight(-s.a, largest);
        out.nearest += light * is_nearest;
        out.farther += light * (1.0 - is_nearest);
    }
    out.nearest /= max(out.nearest.a, 1.0);
    // Multiplying by `1.0 - nearest.a` would leave holes in a continuous surface that has some of
    // each part.
    let visible = min(out.farther.a, 1.0 - out.nearest.a);
    out.farther *= visible / max(out.farther.a, 1e-6);
    return out;
}

/// The transition from the real background to the guess would be visible as a line at the
/// silhouette.
fn guessed_share_outside(nearest: f32, blur_radius: f32, largest_foreground: f32) -> f32 {
    let covered = nearest * (1.0 - nearest_object_weight(-blur_radius, largest_foreground));
    // With 0.7 instead of 0.4, the line is still visible. With 0.2, the error compared to a
    // reference is 2% higher.
    return smoothstep(0.0, 0.4, covered);
}

@fragment
fn gather(in: FullscreenVertexOutput) -> Layers {
    let pixel = vec2<i32>(in.position.xy);
    let center = textureLoad(image, pixel, 0);
    let largest_foreground = textureLoad(dilated_tiles, pixel / TILE_SIZE, 0).x;
    // Noise that changes every frame would flicker without TAA.
    let frame = 0u;
    let noise = interleaved_gradient_noise(in.position.xy, frame);

    var out: Layers;
    out.background = vec4(center.rgb, max(center.a, 0.0));
    if largest_foreground > min_layer_radius(settings) {
        let foreground = gather_foreground(in.position.xy, largest_foreground, noise);
        out.foreground = foreground.nearest + foreground.farther;
        let outside = guessed_share_outside(foreground.nearest.a, center.a, largest_foreground);
        out.guessed = max(outside, foreground_only_weight(settings, center.a));
        if out.guessed > 0.0 {
            let object_radius = mix(max(-center.a, 0.0), largest_foreground, outside);
            let guess = guess_background(in.position.xy, object_radius, noise);
            // Otherwise, `smooth_layers` skips the guess, which is visibly grainy.
            let min_radius = mix(SMOOTHING_FADE_RADII.x, SMOOTHING_FADE_RADII.y, out.guessed);
            out.background = vec4(guess, max(out.background.a, min_radius));
        }
    }
    if out.guessed < 1.0 {
        var color = center.rgb;
        if center.a > min_layer_radius(settings) {
            color = gather_background(in.position.xy, center, noise);
        }
        out.background = vec4(mix(color, out.background.rgb, out.guessed), out.background.a);
    }
    return out;
}
