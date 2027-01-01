//! The bindings of the motion blur passes. Indices are unique across passes, so that each can use
//! its own layout.
//!
//! Motion is in pixels per frame. A velocity is a blur radius in pixels: half of the distance
//! traveled while the shutter is open. A curvature is in radians per pixel along the path, toward
//! `perpendicular(velocity)`. Depths are encoded, see `depth_encoding`.

import bevy_pbr::prepass::bindings::PreviousViewUniforms;
import bevy_render::view::View;

/// Must match `MotionBlurUniform` in `settings.rs`.
struct MotionBlur {
    shutter_angle: f32,
    samples: u32,
    camera_rotation_blur: f32,
    camera_translation_blur: f32,
    max_blur: f32,
    _padding_0: f32,
    _padding_1: f32,
    _padding_2: f32,
}

@group(0) @binding(0) var<uniform> settings: MotionBlur;
@group(0) @binding(1) var<uniform> view: View;
@group(0) @binding(2) var<uniform> previous_view: PreviousViewUniforms;

@if(MULTISAMPLED)
@group(0) @binding(3) var motion_vectors: texture_multisampled_2d<f32>;
@if(!MULTISAMPLED)
@group(0) @binding(3) var motion_vectors: texture_2d<f32>;
@if(MULTISAMPLED)
@group(0) @binding(4) var depth: texture_multisampled_2d<f32>;
// Not `texture_depth_2d`, because `textureLoad` can't read those on WebGL2.
@if(!MULTISAMPLED)
@group(0) @binding(4) var depth: texture_2d<f32>;

// `rgba16float` must match `INTERMEDIATE_FORMAT` in `pipeline.rs`.

/// For the top left pixel of each 2x2 block: its motion (xy), depth (z) and depth a frame earlier
/// (w), see `PointHistory`. This is the last frame's in `history_fit`, and this frame's in
/// `prepare`.
@group(0) @binding(5) var history: texture_2d<f32>;
@group(0) @binding(6) var history_output: texture_storage_2d<rgba16float, write>;
/// For each 2x2 block: velocity on the curved path / velocity along the motion vector, as complex
/// numbers (xy), and the path's curvature (z). A ratio, so that it also fits the block's other
/// pixels.
@group(0) @binding(7) var turns: texture_2d<f32>;
@group(0) @binding(8) var turns_output: texture_storage_2d<rgba16float, write>;

/// Velocity (xy), depth (z) and curvature (w).
@group(0) @binding(9) var prepared: texture_2d<f32>;
@group(0) @binding(10) var prepared_output: texture_storage_2d<rgba16float, write>;
/// The largest velocity (xy) and its curvature (w), and the smallest speed (z).
@group(0) @binding(11) var tile_max_velocity: texture_2d<f32>;
@group(0) @binding(12) var tile_max_output: texture_storage_2d<rgba16float, write>;
/// Velocity (xy) and curvature (z), also in `cross_neighbor_max_velocity`.
@group(0) @binding(13) var neighbor_max_velocity: texture_2d<f32>;
@group(0) @binding(14) var cross_neighbor_max_velocity: texture_2d<f32>;

@group(0) @binding(15) var scene_texture: texture_2d<f32>;
@group(0) @binding(16) var gathered_blur: texture_2d<f32>;
@group(0) @binding(17) var smoothed_blur: texture_2d<f32>;
@group(0) @binding(18) var smoothed_layer: texture_2d<f32>;
@group(0) @binding(19) var linear_sampler: sampler;
