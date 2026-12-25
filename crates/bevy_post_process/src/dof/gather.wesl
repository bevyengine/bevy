//! Blurs the half size image into two layers, with what is nearer than the focus apart from the rest.
//!
//! This runs twice. The first, `QUARTER`, is of the quarter size image, at that size. The second is of
//! the half size image, and only does what is blurred too little to use the first instead.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::utils::interleaved_gradient_noise;
import bevy_render::maths::PI_2;
import package::dof::layers::Layers;
import package::dof::utils::{
    DepthOfField, FOREGROUND_START, GOLDEN_ANGLE, SMOOTHED_RADII, TILE_SIZE, aperture_edge,
    disc_coverage, in_foreground, is_foreground_only,
};

@group(0) @binding(0) var<uniform> settings: DepthOfField;
/// The half size image, or the quarter size one. The radii of both are in half size pixels.
@group(0) @binding(1) var image: texture_2d<f32>;
@group(0) @binding(2) var dilated_tiles: texture_2d<f32>;
@if(!QUARTER)
@group(0) @binding(3) var quarter_background: texture_2d<f32>;
@if(!QUARTER)
@group(0) @binding(4) var quarter_foreground: texture_2d<f32>;
@if(!QUARTER)
@group(0) @binding(5) var quarter_guess: texture_2d<f32>;
@if(!QUARTER)
@group(0) @binding(6) var linear_sampler: sampler;

/// Half size pixels in each pixel of this pass, to each side.
@if(QUARTER)
const SCALE: f32 = 2.0;
@else
const SCALE: f32 = 1.0;
/// What is blurred by at least this radius is from the quarter size pass.
const COARSE_RADIUS: f32 = 6.0;

/// The same every frame, as not every camera has temporal antialiasing to average it out.
fn noise(pixel: vec2<f32>) -> f32 {
    return interleaved_gradient_noise(pixel, 0u);
}

/// The image at a position in half size pixels, or its nearest pixel inside.
fn image_at(position: vec2<f32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(image));
    return textureLoad(image, clamp(vec2<i32>(floor(position / SCALE)), vec2(0), size - 1), 0);
}

/// Whether a blur radius in the foreground is large enough, next to the largest there, to be of
/// something as near.
fn is_nearer(radius: f32, largest: f32) -> f32 {
    return smoothstep(0.4, 0.8, radius / largest);
}

/// How many samples a blur of this radius takes. A small one has few pixels to sample, and the
/// quarter size pass needs fewer for as little noise, as each of its pixels is an average.
fn sample_count(radius: f32) -> u32 {
    let r = radius / SCALE;
    var most = settings.samples;
    @if(QUARTER) {
        most = (most * 2u + 2u) / 3u;
    }
    return min(most, u32(8.0 + 4.0 * r * r));
}

/// What is behind the foreground isn't in the image. This guesses it, as an average of the pixels
/// around, except those as near as `nearness`, their blur radius. The closest count the most, by far.
///
/// It is continuous in position, across the edges of what it leaves out too. So that no line shows
/// where the guess begins, the pixels outside such an edge fade to it before the edge.
fn continue_background(position: vec2<f32>, nearness: f32, turn: f32, jitter: f32) -> vec3<f32> {
    let own = image_at(position);
    var sum = vec4(own.rgb, 1.0) * 1e-9;
    // Half as many, as a guess has no detail.
    let samples = max(sample_count(nearness + 3.0) / 2u, 1u);
    for (var i = 0u; i < samples; i++) {
        let angle = f32(i) * GOLDEN_ANGLE + turn;
        // Evenly spread over distances, so denser near this pixel.
        let distance = (f32(i) + jitter) / f32(samples) * (nearness + 3.0);
        let offset = vec2(cos(angle), sin(angle)) * distance;
        let s = image_at(position + offset);
        // No finer than the blur of what is averaged.
        let softness = 2.0 + s.a * s.a;
        let falloff = softness + distance * distance;
        let weight = distance / (falloff * falloff);
        sum += vec4(s.rgb, 1.0) * weight * (1.0 - is_nearer(-s.a, nearness));
    }
    return sum.rgb / sum.a;
}

/// A point of a spiral that is spread evenly over the aperture.
struct AperturePoint {
    /// From the aperture's center, with y down as on screen.
    offset: vec2<f32>,
    /// How far along from the center to the edge.
    along: f32,
    /// How much of the aperture it stands for, relative to the others: the spiral puts as many
    /// points in a narrow direction as in a wide one.
    share: f32,
}

fn aperture_point(i: u32, samples: u32, turn: f32, jitter: f32) -> AperturePoint {
    let angle = f32(i) * GOLDEN_ANGLE + turn;
    let along = sqrt((f32(i) + jitter) / f32(samples));
    let edge = aperture_edge(settings, angle);
    return AperturePoint(vec2(cos(angle), -sin(angle)) * along * edge, along, edge * edge);
}

/// Everything in focus or beyond, blurred by the pixel's own blur radius.
fn gather_background(position: vec2<f32>, center: vec4<f32>, turn: f32, jitter: f32) -> vec3<f32> {
    var sum = vec4(center.rgb, 1.0) / max(center.a * center.a, 0.5);
    let samples = sample_count(center.a);
    for (var i = 0u; i < samples; i++) {
        let point = aperture_point(i, samples, turn, jitter);
        // The image of the aperture is upright beyond the focus, and upside down nearer than it.
        let s = image_at(position - point.offset * center.a);
        // Light from something beyond this pixel is cut off by this pixel's own surface, so it
        // spreads here only as wide as this pixel's blur does.
        let radius = min(max(s.a, 0.0), center.a);
        let weight = disc_coverage(radius, point.along * center.a) / max(radius * radius, 0.5);
        sum += vec4(s.rgb, 1.0) * weight * point.share * (1.0 - in_foreground(s.a));
    }
    return sum.rgb / sum.a;
}

/// The foreground in two parts, multiplied by their coverage, so that the nearer can cover the
/// farther.
struct Foreground {
    nearer: vec4<f32>,
    farther: vec4<f32>,
}

fn gather_foreground(position: vec2<f32>, largest: f32, turn: f32, jitter: f32) -> Foreground {
    // To the outside of the half pixel that a disc's edge fades over.
    let reach = largest + 0.5;
    var out: Foreground;
    let samples = sample_count(reach);
    for (var i = 0u; i < samples; i++) {
        let point = aperture_point(i, samples, turn, jitter);
        let s = image_at(position + point.offset * reach);
        let radius = max(-s.a, 0.5);
        let reaches = disc_coverage(radius, point.along * reach) * in_foreground(s.a);
        // Its light is spread over its disc, and this point stands for a part of the kernel's.
        let spread = reach * reach / (radius * radius * f32(samples));
        let light = vec4(s.rgb, 1.0) * reaches * point.share * spread;
        let near = is_nearer(radius, largest);
        out.nearer += light * near;
        out.farther += light * (1.0 - near);
    }
    // One surface that passes from near to far has some of each, adding up to all of the pixel.
    // Past that, the farther part is covered.
    out.nearer /= max(out.nearer.a, 1.0);
    let left = min(out.farther.a, 1.0 - out.nearer.a);
    out.farther *= left / max(out.farther.a, 1e-6);
    return out;
}

/// How much of what is behind this pixel is a guess, from how much of the pixel is covered by
/// something nearer than `radius`, its own.
fn guessed_share(nearer: f32, radius: f32, largest_foreground: f32) -> f32 {
    let covered = nearer * (1.0 - is_nearer(-radius, largest_foreground));
    return smoothstep(0.0, 0.4, covered);
}

struct QuarterLayers {
    /// As in `Layers`, but not behind the foreground, and with 0 in alpha where there is none.
    @location(0) background: vec4<f32>,
    @location(1) foreground: vec4<f32>,
    /// The background behind the foreground, with how much of the pixel the nearer part of the
    /// foreground covers in alpha.
    @location(2) guess: vec4<f32>,
}

@if(QUARTER)
@fragment
fn gather(in: FullscreenVertexOutput) -> QuarterLayers {
    let pixel = vec2<i32>(in.position.xy);
    let position = in.position.xy * SCALE;
    let center = textureLoad(image, pixel, 0);
    let last_tile = vec2<i32>(textureDimensions(dilated_tiles)) - 1;
    let tile = min(vec2<i32>(position) / TILE_SIZE, last_tile);
    let largest_foreground = textureLoad(dilated_tiles, tile, 0).x;
    let turn = noise(in.position.xy) * PI_2;
    let jitter = noise(in.position.yx + 37.0);

    var out: QuarterLayers;
    if center.a > 3.0 {
        out.background = vec4(gather_background(position, center, turn, jitter), center.a);
    }
    if largest_foreground > FOREGROUND_START {
        let foreground = gather_foreground(position, largest_foreground, turn, jitter);
        out.foreground = foreground.nearer + foreground.farther;
        let outside = guessed_share(foreground.nearer.a, center.a, largest_foreground);
        let nearness = max(mix(-center.a, largest_foreground, outside), 1.0);
        out.guess = vec4(
            continue_background(position, nearness, turn, jitter),
            foreground.nearer.a,
        );
    }
    return out;
}

@if(!QUARTER)
@fragment
fn gather(in: FullscreenVertexOutput) -> Layers {
    let pixel = vec2<i32>(in.position.xy);
    let center = textureLoad(image, pixel, 0);
    let largest_foreground = textureLoad(dilated_tiles, pixel / TILE_SIZE, 0).x;
    let turn = noise(in.position.xy) * PI_2;
    // Unrelated to the turn.
    let jitter = noise(in.position.yx + 37.0);
    let quarter_uv = in.position.xy / (vec2<f32>(textureDimensions(quarter_background)) * 2.0);

    var out: Layers;
    out.background = vec4(center.rgb, max(center.a, 0.0));
    if largest_foreground > FOREGROUND_START {
        let is_coarse = largest_foreground >= COARSE_RADIUS;
        var nearer: f32;
        var guess: vec4<f32>;
        if is_coarse {
            out.foreground = textureSampleLevel(quarter_foreground, linear_sampler, quarter_uv, 0.0);
            guess = textureSampleLevel(quarter_guess, linear_sampler, quarter_uv, 0.0);
            nearer = guess.a;
        } else {
            let foreground = gather_foreground(in.position.xy, largest_foreground, turn, jitter);
            out.foreground = foreground.nearer + foreground.farther;
            nearer = foreground.nearer.a;
        }

        // Covered by something nearer than what this pixel shows, or showing the foreground itself.
        let outside = guessed_share(nearer, center.a, largest_foreground);
        out.guessed = max(outside, is_foreground_only(center.a));
        if out.guessed > 0.0 {
            if !is_coarse {
                let nearness = max(mix(-center.a, largest_foreground, outside), 1.0);
                guess = vec4(continue_background(in.position.xy, nearness, turn, jitter), 0.0);
            }
            // The guess is noisy too, so blurred enough to be smoothed.
            out.background = vec4(guess.rgb, max(out.background.a, out.guessed * SMOOTHED_RADII.y));
        }
    }
    if out.guessed < 1.0 {
        var color = center.rgb;
        if center.a > 0.5 {
            // The quarter size pass can't be used at an edge between things blurred differently.
            let radii = textureGather(3, quarter_background, linear_sampler, quarter_uv);
            let alike = abs(radii - center.a) < vec4(center.a * 0.15 + 0.5);
            if center.a >= COARSE_RADIUS && all(alike) {
                color = textureSampleLevel(quarter_background, linear_sampler, quarter_uv, 0.0).rgb;
            } else {
                color = gather_background(in.position.xy, center, turn, jitter);
            }
        }
        out.background = vec4(mix(color, out.background.rgb, out.guessed), out.background.a);
    }
    return out;
}
