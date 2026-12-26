//! What the passes of the motion blur share. See `mod.rs` for an overview of the passes.
//!
//! Terms:
//! - Motion: how far something moves on screen over a whole frame, in pixels.
//! - Velocity: a "blur radius" in pixels: half of the distance that something travels while the
//!   shutter is open, because the blur is centered on where it is rendered.
//! - Curvature: how fast a path turns, in radians per pixel along it, toward
//!   `perpendicular(velocity)`.
//! - Dominant velocity, or `v_max`: the largest velocity whose blur reaches a pixel's tile, from
//!   `neighbor_max_velocity`.
//! - Static: with a velocity too short to see (`MIN_BLUR_RADIUS`).
//! - Stratum: the gather splits each line that it samples into equal intervals, the strata, and
//!   takes one sample at a random place in each.

import package::motion_blur::bindings::{
    neighbor_max_velocity, prepared, scene_texture, settings, view,
};

/// Must match `TILE_SIZE` in `mod.rs`.
const TILE_SIZE: i32 = 16;
/// How many full resolution pixels apart the blurred pixels are, below full resolution.
@if(!QUARTER_RESOLUTION)
const RES_SCALE: i32 = 2;
@if(QUARTER_RESOLUTION)
const RES_SCALE: i32 = 4;
/// How many full resolution pixels apart the pixels are that the gather and smoothing read. At
/// quarter resolution they read small copies (see `shrink.wesl`).
@if(!QUARTER_RESOLUTION)
const SOURCE_SPACING: i32 = 1;
@if(QUARTER_RESOLUTION)
const SOURCE_SPACING: i32 = RES_SCALE;
/// Blurs with a shorter radius than this, in pixels, are not visible.
const MIN_BLUR_RADIUS: f32 = 0.5;
/// The width of the soft depth comparison, relative to depth (or see `orthographic_height`).
/// Guertin et al. use 1, which lets a fast background a few percent behind a static object, like
/// the ground under a car, smear onto it.
const SOFT_DEPTH_EXTENT: f32 = 0.05;
/// How far apart in depth points on the same surface can be, relative to their depth (or see
/// `orthographic_height`).
const SAME_SURFACE_DEPTH: f32 = 0.02;
/// The largest finite `f16`.
const F16_MAX: f32 = 65504.0;

fn perpendicular(v: vec2<f32>) -> vec2<f32> {
    return vec2(-v.y, v.x);
}

fn cross_2d(a: vec2<f32>, b: vec2<f32>) -> f32 {
    return a.x * b.y - a.y * b.x;
}

fn complex_mul(a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    return vec2(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x);
}

/// The scene's color. Finite, because an infinite color times a weight of zero is NaN, which would
/// spread over every pixel whose blur samples it.
fn scene_color(coords: vec2<i32>) -> vec4<f32> {
    let color = textureLoad(scene_texture, coords, 0);
    return vec4(min(color.rgb, vec3(F16_MAX)), color.a);
}

/// The viewport's first pixel (xy), and the one past its last (zw).
fn viewport_bounds() -> vec4<i32> {
    return vec4<i32>(vec4(view.viewport.xy, view.viewport.xy + view.viewport.zw));
}

fn in_viewport(coords: vec2<i32>) -> bool {
    let bounds = viewport_bounds();
    return all(coords >= bounds.xy) && all(coords < bounds.zw);
}

fn clamp_to_viewport(coords: vec2<i32>) -> vec2<i32> {
    let bounds = viewport_bounds();
    return clamp(coords, bounds.xy, bounds.zw - 1);
}

/// The nearest pixel in the viewport that the gather and smoothing can read.
fn source_pixel(coords: vec2<i32>) -> vec2<i32> {
    if SOURCE_SPACING == 1 {
        return clamp_to_viewport(coords);
    }
    let bounds = viewport_bounds();
    let texel = (coords + SOURCE_SPACING / 2) / SOURCE_SPACING;
    let first = bounds.xy / SOURCE_SPACING;
    let last = (bounds.zw - 1) / SOURCE_SPACING;
    return clamp_to_viewport(clamp(texel, first, last) * SOURCE_SPACING);
}

/// The scene's color at a `source_pixel`.
fn source_color(coords: vec2<i32>) -> vec4<f32> {
    return scene_color(coords / SOURCE_SPACING);
}

/// The `prepared` data of a `source_pixel`.
fn source_prepared(coords: vec2<i32>) -> vec4<f32> {
    return textureLoad(prepared, coords / SOURCE_SPACING, 0);
}

/// The pixel that is blurred for a block of `RES_SCALE` by `RES_SCALE` pixels: its top left one, or
/// for blocks just outside the viewport, the nearest one inside. Interpolating the blur at the
/// viewport's edge reads those blocks too.
fn block_pixel(block: vec2<i32>) -> vec2<i32> {
    return clamp_to_viewport(block * RES_SCALE);
}

/// Whether a block is in the viewport or borders it.
fn block_near_viewport(block: vec2<i32>) -> bool {
    return all(abs(block * RES_SCALE - block_pixel(block)) <= vec2(RES_SCALE));
}

/// The distance in front of the camera of a point, which is infinite or close to it for the
/// background. Uses all of the matrix, because a tilted near clip plane makes depth vary across the
/// screen.
fn view_distance(ndc: vec3<f32>) -> f32 {
    let position = view.view_from_clip * vec4(ndc, 1.0);
    return -position.z / max(position.w, 1e-30);
}

/// How linear depth is measured, and stored in `f16` textures.
struct DepthEncoding {
    /// The distance in front of the camera where linear depth starts, so that it is never negative.
    origin: f32,
    /// What it is multiplied by to store it. All comparisons of depths are relative, so this is
    /// free.
    scale: f32,
}

fn depth_encoding(view_from_clip: mat4x4<f32>, clip_from_view: mat4x4<f32>) -> DepthEncoding {
    let m = view_from_clip;
    if clip_from_view[3].w == 1.0 {
        // The near plane of an orthographic camera can be behind it. The far plane is finite, and
        // is put near the largest `f16`.
        return DepthEncoding(-(m[2].z + m[3].z), 32768.0 / m[2].z);
    }
    // The nearest visible point of the near plane, which can be tilted, goes at the smallest `f16`
    // with full precision. That leaves room for a billion times its distance.
    let inverse_nearest = abs(m[0].w) + abs(m[1].w) + m[2].w + m[3].w;
    return DepthEncoding(0.0, exp2(-14.0) * max(inverse_nearest, 1e-30));
}

fn view_depth_encoding() -> DepthEncoding {
    return depth_encoding(view.view_from_clip, view.clip_from_view);
}

fn encode_depth(linear_depth: f32) -> f32 {
    return linear_depth * view_depth_encoding().scale;
}

/// The linear depth of a point: its distance in front of the encoding's origin, limited to what can
/// be stored.
fn to_linear_depth(ndc: vec3<f32>) -> f32 {
    let encoding = view_depth_encoding();
    return clamp(view_distance(ndc) - encoding.origin, 0.0, F16_MAX / encoding.scale);
}

/// The height of what an orthographic camera sees, and zero with perspective. Things do not get
/// smaller with distance there, so it sets how large a difference in depth is, not the distance.
fn orthographic_height() -> f32 {
    return select(0.0, 2.0 / view.clip_from_view[1].y, view.clip_from_view[3].w == 1.0);
}

/// How far apart two linear depths can be on the same surface.
fn same_surface_tolerance(linear_depth: f32) -> f32 {
    let height = orthographic_height();
    return SAME_SURFACE_DEPTH * select(linear_depth, height, height > 0.0);
}

/// How much something at `other_depth` is in front of something at `depth`: 1 when well in front, 0
/// when well behind, and 0.5 at the same depth. Both are encoded.
fn depth_in_front(depth: f32, other_depth: f32) -> f32 {
    let height = encode_depth(orthographic_height());
    let size = select(max(min(depth, other_depth), 1e-12), height, height > 0.0);
    let extent = SOFT_DEPTH_EXTENT * size;
    return clamp(0.5 + (depth - other_depth) / extent, 0.0, 1.0);
}

/// How much a tap can tell about the blur over a static center: 1 up to the center's depth, fading
/// to 0 in front of it. What passes between the two is hidden behind such a tap, and counting it
/// would leave a dark line around the tap's surface.
fn not_in_front(center_depth: f32, tap_depth: f32) -> f32 {
    return saturate(2.0 - 2.0 * depth_in_front(center_depth, tap_depth));
}

/// How much a pixel shows its own full resolution detail rather than its own blur. At quarter
/// resolution, slow pixels do too: the blurred pixels are too far apart to show such a short blur,
/// and would only make it soft.
fn static_weight(velocity: vec2<f32>) -> f32 {
    return saturate(1.0 + MIN_BLUR_RADIUS - length(velocity) / f32(SOURCE_SPACING));
}

/// The shutter angle is the fraction of the frame that the shutter is open.
fn half_exposure() -> f32 {
    return 0.5 * settings.shutter_angle;
}

/// The tile of `neighbor_max_velocity` that a pixel is in.
fn neighborhood_tile(p: vec2<i32>) -> vec2<i32> {
    return min(p / TILE_SIZE, vec2<i32>(textureDimensions(neighbor_max_velocity)) - 1);
}

/// The velocity (xy) and curvature (z) `offset` pixels away from where they are
/// `velocity` and `curvature`. Something turning moves in a different direction at every point:
/// along circles around the center `perpendicular(direction) / curvature` away. The speed is kept,
/// because it is the largest nearby and sets how far to look for blur.
fn velocity_at(velocity: vec2<f32>, curvature: f32, offset: vec2<f32>) -> vec3<f32> {
    @if(VELOCITY_HISTORY) {
        let speed = length(velocity);
        let direction = velocity / max(speed, 1e-6) + curvature * perpendicular(offset);
        // How much farther from the center of the circle this is. The circle is kept to at least a
        // pixel in radius.
        let scale = max(max(length(direction), abs(curvature)), 1e-6);
        return vec3(direction * (speed / scale), curvature / scale);
    }
    return vec3(velocity, 0.0);
}

/// The velocity of a neighborhood tile (see `velocity_at`) at pixel `p`. One direction for the
/// whole tile would miss things that spin next to it.
fn tile_velocity_at(tile_data: vec4<f32>, tile: vec2<i32>, p: vec2<i32>) -> vec3<f32> {
    let from_center = vec2<f32>(p - tile * TILE_SIZE) + 0.5 - 0.5 * f32(TILE_SIZE);
    return velocity_at(tile_data.xy, tile_data.z, from_center);
}

/// How many samples the gather takes for a neighborhood whose longest blur radius is
/// `v_max_length`. Even, to split them between its two directions. At least four in each, if
/// `samples` allows: coverage estimated from fewer is so coarse that the edges of slow things break
/// up into streaks.
fn gather_sample_count(v_max_length: f32) -> u32 {
    return min(2u * settings.samples, max(8u, 2u * u32(ceil(v_max_length * 0.5))));
}

/// The path that the smoothing follows.
struct SmoothingPath {
    direction: vec2<f32>,
    /// The length of one of the gather's strata along it, in pixels.
    stratum: f32,
    curvature: f32,
}

/// A pixel whose own blur is longer than a stratum along the dominant velocity is smoothed along
/// its own path, since the dominant velocity can belong to something else. Other pixels mostly show
/// the blur of something faster passing over them, which follows the dominant velocity.
fn smoothing_path(
    center: vec4<f32>,
    v_max: vec2<f32>,
    v_max_length: f32,
    curvature: f32,
    sample_count: f32,
) -> SmoothingPath {
    // Half of the samples go along each of the gather's two directions, and cover the radius on
    // both sides of the pixel: `2 * v_max_length / (sample_count / 2)`.
    let dominant_stratum = 4.0 * v_max_length / sample_count;
    let own_length = length(center.xy);
    if own_length - MIN_BLUR_RADIUS >= dominant_stratum {
        return SmoothingPath(center.xy / own_length, 4.0 * own_length / sample_count, center.w);
    }
    return SmoothingPath(v_max / max(v_max_length, 1e-6), dominant_stratum, curvature);
}
