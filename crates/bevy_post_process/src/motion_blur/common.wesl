//! What the passes of the motion blur share. See `mod.rs` for an overview of the passes.
//!
//! Velocities are "blur radius" vectors in pixels: half of the distance that something travels
//! while the shutter is open, because the blur is centered on where it is rendered.

import package::motion_blur::bindings::{neighbor_max_velocity, scene_texture, settings, view};

/// Must match `TILE_SIZE` in `mod.rs`.
const TILE_SIZE: i32 = 16;
/// How many full resolution pixels apart the blurred pixels are at half resolution.
const RES_SCALE: i32 = 2;
/// Blurs with a shorter radius than this, in pixels, are not visible.
const MIN_BLUR_RADIUS: f32 = 0.5;
/// The width of the soft depth comparison, relative to depth. Guertin et al. use 1, which lets a
/// fast background a few percent behind a static object, like the ground under a car, smear onto
/// it.
const SOFT_DEPTH_EXTENT: f32 = 0.05;
/// How far apart in depth points on the same surface can be, relative to their depth.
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

/// The full resolution pixel that stands for a 2x2 block when blurring at half resolution: its top
/// left one, or for blocks just outside the viewport, the nearest one inside. Interpolating the
/// blur at the viewport's edge reads those blocks too.
fn block_pixel(block: vec2<i32>) -> vec2<i32> {
    return clamp_to_viewport(block * RES_SCALE);
}

/// Whether a 2x2 block is in the viewport or borders it.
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

fn is_orthographic() -> bool {
    return view.clip_from_view[3].w == 1.0;
}

/// Where linear depth starts, as a distance in front of the camera. That of an orthographic camera
/// starts at its near plane, which can be behind the camera, so that depth is never negative.
fn depth_origin() -> f32 {
    if is_orthographic() {
        return view_distance(vec3(0.0, 0.0, 1.0));
    }
    return 0.0;
}

/// Depths are kept in `f16` textures. All comparisons of depths are relative, so the scale is free.
/// For a perspective camera, it puts the near plane at the smallest `f16` with full precision,
/// which leaves room for a billion times the near plane's distance. An orthographic camera's far
/// plane is finite, and is put near the largest `f16`.
fn depth_scale() -> f32 {
    let near = view_distance(vec3(0.0, 0.0, 1.0));
    if is_orthographic() {
        return 32768.0 / (view_distance(vec3(0.0)) - near);
    }
    return exp2(-14.0) / near;
}

fn encode_depth(linear_depth: f32) -> f32 {
    return linear_depth * depth_scale();
}

fn decode_depth(stored: f32) -> f32 {
    return stored / depth_scale();
}

/// The linear depth of a point: its distance in front of `depth_origin`, limited to what can be
/// encoded.
fn to_linear_depth(ndc: vec3<f32>) -> f32 {
    return clamp(view_distance(ndc) - depth_origin(), 0.0, F16_MAX / depth_scale());
}

/// How much `b` is in front of `a`: 1 when well in front, 0 when well behind, and 0.5 at the same
/// depth.
fn depth_in_front(a: f32, b: f32) -> f32 {
    let extent = SOFT_DEPTH_EXTENT * max(min(a, b), 1e-12);
    return clamp(0.5 + (a - b) / extent, 0.0, 1.0);
}

/// How much a static tap tells about what is blurred over a static center: nothing if it is in
/// front of it. What passes between the two is hidden behind the tap, and counting that would let
/// the sharp background through as a dark line around the tap's surface.
fn not_in_front(center_depth: f32, tap_depth: f32) -> f32 {
    return saturate(2.0 - 2.0 * depth_in_front(center_depth, tap_depth));
}

/// How much a pixel shows its own full resolution detail rather than its own blur.
fn static_weight(velocity: vec2<f32>) -> f32 {
    return saturate(1.5 - length(velocity));
}

/// The shutter angle is the fraction of the frame that the shutter is open.
fn half_exposure() -> f32 {
    return 0.5 * settings.shutter_angle;
}

/// The tile of `neighbor_max_velocity` that a pixel is in.
fn neighborhood_tile(p: vec2<i32>) -> vec2<i32> {
    return min(p / TILE_SIZE, vec2<i32>(textureDimensions(neighbor_max_velocity)) - 1);
}

/// The velocity (xy) and curvature (z) of a motion, `offset` pixels away from where they are
/// `velocity` and `curvature`. Something turning moves in a different direction at every point:
/// along circles around the center `perpendicular(direction) / curvature` away. The speed is kept,
/// because it is the largest nearby and sets how far to look for blur.
fn motion_at(velocity: vec2<f32>, curvature: f32, offset: vec2<f32>) -> vec3<f32> {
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

/// The motion of a neighborhood tile (see `motion_at`) at pixel `p`. One direction for the whole
/// tile would miss things that spin next to it.
fn tile_motion_at(tile_data: vec4<f32>, tile: vec2<i32>, p: vec2<i32>) -> vec3<f32> {
    let from_center = vec2<f32>(p - tile * TILE_SIZE) + 0.5 - 0.5 * f32(TILE_SIZE);
    return motion_at(tile_data.xy, tile_data.z, from_center);
}

/// How many samples the gather takes for a neighborhood whose longest blur radius is
/// `v_max_length`. Always even, to split them evenly between the two directions. At least four in
/// each direction: coverage estimated from fewer is so coarse that the edges of slow things break
/// up into streaks.
fn gather_sample_count(v_max_length: f32) -> u32 {
    return min(2u * settings.samples, max(8u, 2u * u32(ceil(v_max_length * 0.5))));
}

/// The path that the smoothing follows: its direction (xy), one stratum of the gather's samples
/// along it in pixels (z), and its curvature (w).
///
/// A pixel whose own blur is longer than a stratum along the dominant velocity is smoothed along
/// its own path, since the dominant velocity can belong to something else. Other pixels mostly show
/// the blur of something faster passing over them, which follows the dominant velocity.
fn smoothing_path(
    center: vec4<f32>,
    v_max: vec2<f32>,
    v_max_length: f32,
    curvature: f32,
    sample_count: f32,
) -> vec4<f32> {
    let tile_step = 4.0 * v_max_length / sample_count;
    let own_length = length(center.xy);
    return select(
        vec4(v_max / max(v_max_length, 1e-6), tile_step, curvature),
        vec4(center.xy / max(own_length, 1e-6), 4.0 * own_length / sample_count, center.w),
        own_length - MIN_BLUR_RADIUS >= tile_step,
    );
}
