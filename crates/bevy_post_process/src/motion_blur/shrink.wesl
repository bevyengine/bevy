//! Copies the pixels that are blurred at quarter resolution, and their `prepared` data, to small
//! textures for the gather and smoothing to read.
//!
//! Most of the cost of those passes is reading memory. Few samples of a blur are close together, so
//! in full resolution textures nearly every one has to fetch a different part of them, and blurring
//! fewer pixels hardly helps.

import package::motion_blur::{bindings::prepared, common::{block_pixel, scene_color}};

struct SmallCopies {
    @location(0) color: vec4<f32>,
    @location(1) prepared: vec4<f32>,
}

@fragment
fn shrink(@builtin(position) position: vec4<f32>) -> SmallCopies {
    let p = block_pixel(vec2<i32>(position.xy));
    return SmallCopies(scene_color(p), textureLoad(prepared, p, 0));
}
