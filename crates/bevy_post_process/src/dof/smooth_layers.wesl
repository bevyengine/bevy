//! Averages out the gather's noise.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::dof::layers::Layers;
import package::dof::utils::{SMOOTHED_RADII, TILE_SIZE};

@group(0) @binding(0) var dilated_tiles: texture_2d<f32>;
@group(0) @binding(1) var background: texture_2d<f32>;
@group(0) @binding(2) var foreground: texture_2d<f32>;
@group(0) @binding(3) var guessed: texture_2d<f32>;

/// How much to smooth something with this blur radius: small blurs have little noise, and would be
/// widened.
fn smoothing(radius: f32) -> f32 {
    return smoothstep(SMOOTHED_RADII.x, SMOOTHED_RADII.y, radius);
}

@fragment
fn smooth_layers(in: FullscreenVertexOutput) -> Layers {
    let pixel = vec2<i32>(in.position.xy);
    let last = vec2<i32>(textureDimensions(background)) - 1;
    var out: Layers;
    out.background = textureLoad(background, pixel, 0);
    out.foreground = textureLoad(foreground, pixel, 0);
    out.guessed = textureLoad(guessed, pixel, 0).r;

    if smoothing(out.background.a) > 0.0 {
        var sum = vec4(out.background.rgb, 1.0);
        for (var i = 0; i < 9; i++) {
            if i != 4 {
                let at = clamp(pixel + vec2(i % 3, i / 3) - 1, vec2(0), last);
                let s = textureLoad(background, at, 0);
                sum += vec4(s.rgb, 1.0) * smoothing(min(s.a, out.background.a));
            }
        }
        out.background = vec4(sum.rgb / sum.a, out.background.a);
    }

    let foreground_smoothing = smoothing(textureLoad(dilated_tiles, pixel / TILE_SIZE, 0).x);
    if foreground_smoothing > 0.0 {
        var front = vec4(0.0);
        var guess = 0.0;
        for (var i = 0; i < 9; i++) {
            let at = clamp(pixel + vec2(i % 3, i / 3) - 1, vec2(0), last);
            front += textureLoad(foreground, at, 0);
            guess += textureLoad(guessed, at, 0).r;
        }
        out.foreground = mix(out.foreground, front / 9.0, foreground_smoothing);
        out.guessed = mix(out.guessed, guess / 9.0, foreground_smoothing);
    }
    return out;
}
