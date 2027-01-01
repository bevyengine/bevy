//! Reading small copies more than halves the time of the quarter resolution gather. At half
//! resolution, it gains almost nothing.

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
