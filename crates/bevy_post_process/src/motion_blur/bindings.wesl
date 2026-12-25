//! The bindings of every motion blur pass. Their indices are unique across all passes, so that each
//! pipeline can use its own layout.

import bevy_render::view::View;

/// Must match `MotionBlurUniform` in `settings.rs`.
struct MotionBlur {
    shutter_angle: f32,
    samples: u32,
    camera_rotation_blur: f32,
    camera_translation_blur: f32,
    /// The longest blur radius, as a fraction of the viewport's width.
    max_blur: f32,
    _padding_0: f32,
    _padding_1: f32,
    _padding_2: f32,
}

/// Must match `PreviousViewData` in `bevy_core_pipeline`.
struct PreviousViewUniforms {
    view_from_world: mat4x4<f32>,
    clip_from_world: mat4x4<f32>,
    unjittered_clip_from_world: mat4x4<f32>,
    clip_from_view: mat4x4<f32>,
    world_from_clip: mat4x4<f32>,
    view_from_clip: mat4x4<f32>,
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
// Not `texture_depth_2d`, which can't be read on WebGL2.
@if(!MULTISAMPLED)
@group(0) @binding(4) var depth: texture_2d<f32>;

/// Of the top left pixel of each 2x2 block, its motion over a frame in pixels (xy), its depth (z),
/// and its depth a frame before (w): zero if that is unknown, and negative if it was hidden.
/// `history_fit` reads the last frame's, and `prepare` this frame's.
@group(0) @binding(5) var history: texture_2d<f32>;
@group(0) @binding(6) var history_output: texture_storage_2d<rgba16float, write>;
/// Of each 2x2 block, how its path turns: the complex factor (a rotation and a scale) that takes
/// the velocity along its straight motion vector to that of its path (xy), and the path's curvature
/// (z). A factor rather than the velocity, so that it also applies to the block's other pixels, and
/// to motion whose camera part `prepare` scales.
@group(0) @binding(7) var turns: texture_2d<f32>;
@group(0) @binding(8) var turns_output: texture_storage_2d<rgba16float, write>;

/// Each pixel's blur velocity (xy), depth (z) and curvature (w). At quarter resolution, the gather
/// and smoothing get a small copy of it, and of `scene_texture` (see `shrink.wesl`).
@group(0) @binding(9) var prepared: texture_2d<f32>;
@group(0) @binding(10) var prepared_output: texture_storage_2d<rgba16float, write>;
/// The largest velocity in each tile (xy), the smallest speed in it (z), and the curvature of the
/// largest velocity (w).
@group(0) @binding(11) var tile_max_velocity: texture_2d<f32>;
@group(0) @binding(12) var tile_max_output: texture_storage_2d<rgba16float, write>;
/// The largest velocity whose blur reaches each tile (xy), and its curvature (z).
@group(0) @binding(13) var neighbor_max_velocity: texture_2d<f32>;
/// The same, among the velocities that move across `neighbor_max_velocity`.
@group(0) @binding(14) var cross_neighbor_max_velocity: texture_2d<f32>;

@group(0) @binding(15) var scene_texture: texture_2d<f32>;
/// What the pass before wrote: in the smoothing pass, the gathered blur, with coverage in alpha
/// below full resolution. In the upsample pass, `SmoothedBlur::blurred`.
@group(0) @binding(16) var blur_texture: texture_2d<f32>;
/// See `SmoothedBlur`.
@group(0) @binding(17) var smoothed_layer: texture_2d<f32>;
@group(0) @binding(18) var linear_sampler: sampler;
