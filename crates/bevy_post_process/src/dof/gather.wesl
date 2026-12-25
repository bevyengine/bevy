//! Blurs the half size image into two layers, with what is nearer than the focus apart from the rest.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::utils::interleaved_gradient_noise;
import bevy_render::maths::PI_2;
import package::dof::layers::Layers;
import package::dof::utils::{
    DepthOfField, FOREGROUND_START, GOLDEN_ANGLE, SMOOTHED_RADII, TILE_SIZE, aperture_edge,
    disc_coverage, in_foreground, is_foreground_only,
};

@group(0) @binding(0) var<uniform> settings: DepthOfField;
@group(0) @binding(1) var half_image: texture_2d<f32>;
@group(0) @binding(2) var dilated_tiles: texture_2d<f32>;

/// The same every frame, as not every camera has temporal antialiasing to average it out.
fn noise(pixel: vec2<f32>) -> f32 {
    return interleaved_gradient_noise(pixel, 0u);
}

/// The half size image at a position, or its nearest pixel inside.
fn half_image_at(position: vec2<f32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(half_image));
    return textureLoad(half_image, clamp(vec2<i32>(floor(position)), vec2(0), size - 1), 0);
}

/// Whether a blur radius in the foreground is large enough, next to the largest there, to be of
/// something as near.
fn is_nearer(radius: f32, largest: f32) -> f32 {
    return smoothstep(0.4, 0.8, radius / largest);
}

/// What is behind the foreground isn't in the image. This guesses it, as an average of the pixels
/// around, except those as near as `nearness`, their blur radius. The closest count the most, by far.
///
/// It is continuous in position, across the edges of what it leaves out too. So that no line shows
/// where the guess begins, the pixels outside such an edge fade to it before the edge.
fn continue_background(position: vec2<f32>, nearness: f32, turn: f32, jitter: f32) -> vec3<f32> {
    let own = textureLoad(half_image, vec2<i32>(position), 0);
    var sum = vec4(own.rgb, 1.0) * 1e-9;
    for (var i = 0u; i < settings.samples; i++) {
        let angle = f32(i) * GOLDEN_ANGLE + turn;
        // Evenly spread over distances, so denser near this pixel.
        let distance = (f32(i) + jitter) / f32(settings.samples) * (nearness + 3.0);
        let offset = vec2(cos(angle), sin(angle)) * distance;
        let s = half_image_at(position + offset);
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

fn aperture_point(i: u32, turn: f32, jitter: f32) -> AperturePoint {
    let angle = f32(i) * GOLDEN_ANGLE + turn;
    let along = sqrt((f32(i) + jitter) / f32(settings.samples));
    let edge = aperture_edge(settings, angle);
    return AperturePoint(vec2(cos(angle), -sin(angle)) * along * edge, along, edge * edge);
}

/// Everything in focus or beyond, blurred by the pixel's own blur radius.
fn gather_background(position: vec2<f32>, center: vec4<f32>, turn: f32, jitter: f32) -> vec3<f32> {
    var sum = vec4(center.rgb, 1.0) / max(center.a * center.a, 0.5);
    for (var i = 0u; i < settings.samples; i++) {
        let point = aperture_point(i, turn, jitter);
        // The image of the aperture is upright beyond the focus, and upside down nearer than it.
        let s = half_image_at(position - point.offset * center.a);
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
    for (var i = 0u; i < settings.samples; i++) {
        let point = aperture_point(i, turn, jitter);
        let s = half_image_at(position + point.offset * reach);
        let radius = max(-s.a, 0.5);
        let reaches = disc_coverage(radius, point.along * reach) * in_foreground(s.a);
        // Its light is spread over its disc, and this point stands for a part of the kernel's.
        let spread = reach * reach / (radius * radius * f32(settings.samples));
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

@fragment
fn gather(in: FullscreenVertexOutput) -> Layers {
    let pixel = vec2<i32>(in.position.xy);
    let center = textureLoad(half_image, pixel, 0);
    let largest_foreground = textureLoad(dilated_tiles, pixel / TILE_SIZE, 0).x;
    let turn = noise(in.position.xy) * PI_2;
    // Unrelated to the turn.
    let jitter = noise(in.position.yx + 37.0);

    var out: Layers;
    out.background = vec4(center.rgb, max(center.a, 0.0));
    if largest_foreground > FOREGROUND_START {
        let foreground = gather_foreground(in.position.xy, largest_foreground, turn, jitter);
        out.foreground = foreground.nearer + foreground.farther;

        // Covered by something nearer than what this pixel shows, or showing the foreground itself.
        let covered = foreground.nearer.a * (1.0 - is_nearer(-center.a, largest_foreground));
        let outside = smoothstep(0.0, 0.4, covered);
        out.guessed = max(outside, is_foreground_only(center.a));
        if out.guessed > 0.0 {
            let nearness = max(mix(-center.a, largest_foreground, outside), 1.0);
            let guess = continue_background(in.position.xy, nearness, turn, jitter);
            // The guess is noisy too, so blurred enough to be smoothed.
            out.background = vec4(guess, max(out.background.a, out.guessed * SMOOTHED_RADII.y));
        }
    }
    if out.guessed < 1.0 {
        var color = center.rgb;
        if center.a > 0.5 {
            color = gather_background(in.position.xy, center, turn, jitter);
        }
        out.background = vec4(mix(color, out.background.rgb, out.guessed), out.background.a);
    }
    return out;
}
