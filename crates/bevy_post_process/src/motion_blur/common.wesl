import bevy_render::view::{frag_coord_to_uv, ndc_to_uv, uv_to_ndc};
import package::motion_blur::bindings::{
    neighbor_max_velocity, prepared, scene_texture, settings, view,
};

/// Must match `TILE_SIZE` in `mod.rs`.
const TILE_SIZE: i32 = 16;
@if(!QUARTER_RESOLUTION)
const RES_SCALE: i32 = 2;
@if(QUARTER_RESOLUTION)
const RES_SCALE: i32 = 4;
/// In full resolution pixels.
@if(!QUARTER_RESOLUTION)
const SOURCE_SPACING: i32 = 1;
@if(QUARTER_RESOLUTION)
const SOURCE_SPACING: i32 = RES_SCALE;
/// In pixels. The value that Guertin et al. 2014 use.
const MIN_BLUR_RADIUS: f32 = 0.5;
/// Guertin et al. 2014 use 1, which lets a fast background a few percent behind a static object
/// smear onto it.
const SOFT_DEPTH_EXTENT: f32 = 0.05;
const SAME_SURFACE_DEPTH: f32 = 0.02;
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

fn complex_div(a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    return vec2(dot(a, b), cross_2d(b, a)) / dot(b, b);
}

fn scene_color(coords: vec2<i32>) -> vec4<f32> {
    let color = textureLoad(scene_texture, coords, 0);
    // An infinite color times a weight of zero is NaN, which the blur would spread.
    return vec4(min(color.rgb, vec3(F16_MAX)), color.a);
}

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

fn source_color(coords: vec2<i32>) -> vec4<f32> {
    return scene_color(coords / SOURCE_SPACING);
}

fn source_prepared(coords: vec2<i32>) -> vec4<f32> {
    return textureLoad(prepared, coords / SOURCE_SPACING, 0);
}

fn block_pixel(block: vec2<i32>) -> vec2<i32> {
    // Interpolating the blur at the viewport's edge also reads the blocks just outside.
    return clamp_to_viewport(block * RES_SCALE);
}

fn block_near_viewport(block: vec2<i32>) -> bool {
    return all(abs(block * RES_SCALE - block_pixel(block)) <= vec2(RES_SCALE));
}

fn view_distance(ndc: vec3<f32>) -> f32 {
    // Takes all of the matrix, because a tilted near plane makes depth vary across the screen.
    let position = view.view_from_clip * vec4(ndc, 1.0);
    return -position.z / max(position.w, 1e-30);
}

struct DepthEncoding {
    origin: f32,
    scale: f32,
}

fn depth_encoding(view_from_clip: mat4x4<f32>, clip_from_view: mat4x4<f32>) -> DepthEncoding {
    let m = view_from_clip;
    if clip_from_view[3].w == 1.0 {
        // An orthographic near plane can be behind the camera, which would make depths negative.
        // The far plane goes at half of the largest `f16`.
        return DepthEncoding(-(m[2].z + m[3].z), 32768.0 / m[2].z);
    }
    // The nearest visible point of the near plane, which can be tilted, goes at the smallest `f16`
    // with full precision.
    let inverse_nearest = abs(m[0].w) + abs(m[1].w) + m[2].w + m[3].w;
    return DepthEncoding(0.0, exp2(-14.0) * max(inverse_nearest, 1e-30));
}

fn view_depth_encoding() -> DepthEncoding {
    return depth_encoding(view.view_from_clip, view.clip_from_view);
}

fn encode_depth(linear_depth: f32) -> f32 {
    return linear_depth * view_depth_encoding().scale;
}

fn to_linear_depth(ndc: vec3<f32>) -> f32 {
    let encoding = view_depth_encoding();
    return clamp(view_distance(ndc) - encoding.origin, 0.0, F16_MAX / encoding.scale);
}

fn view_position(pixel: vec2<f32>, linear_depth: f32) -> vec3<f32> {
    let ndc = uv_to_ndc(frag_coord_to_uv(pixel, view.viewport));
    let z = -(linear_depth + view_depth_encoding().origin);
    let m = view.clip_from_view;
    let w = m[2].w * z + m[3].w;
    return vec3(
        (ndc.x * w - m[2].x * z - m[3].x) / m[0].x,
        (ndc.y * w - m[2].y * z - m[3].y) / m[1].y,
        z,
    );
}

struct ScreenPosition {
    pixel: vec2<f32>,
    clip_w: f32,
}

fn screen_position(view_position: vec3<f32>) -> ScreenPosition {
    let clip = view.clip_from_view * vec4(view_position, 1.0);
    let pixel = ndc_to_uv(clip.xy / clip.w) * view.viewport.zw + view.viewport.xy;
    return ScreenPosition(pixel, clip.w);
}

/// Zero with perspective. Without it, size does not change with distance, so tolerances are
/// relative to this instead of to the depth.
fn orthographic_height() -> f32 {
    return select(0.0, 2.0 / view.clip_from_view[1].y, view.clip_from_view[3].w == 1.0);
}

fn same_surface_tolerance(linear_depth: f32) -> f32 {
    let height = orthographic_height();
    return SAME_SURFACE_DEPTH * select(linear_depth, height, height > 0.0);
}

fn depth_in_front(center_depth: f32, tap_depth: f32) -> f32 {
    let height = encode_depth(orthographic_height());
    let size = select(max(min(center_depth, tap_depth), 1e-12), height, height > 0.0);
    let extent = SOFT_DEPTH_EXTENT * size;
    return clamp(0.5 + (center_depth - tap_depth) / extent, 0.0, 1.0);
}

/// What passes between a static center and a tap in front of it is hidden behind the tap, so
/// counting the tap would leave a dark line around the tap's surface.
fn not_in_front(center_depth: f32, tap_depth: f32) -> f32 {
    return saturate(2.0 - 2.0 * depth_in_front(center_depth, tap_depth));
}

/// At quarter resolution, slow pixels also count as static, because the blurred pixels are too far
/// apart to show such a short blur.
fn static_weight(velocity: vec2<f32>) -> f32 {
    return saturate(1.0 + MIN_BLUR_RADIUS - length(velocity) / f32(SOURCE_SPACING));
}

fn half_exposure() -> f32 {
    // Half, because the blur is centered on where things are rendered.
    return 0.5 * settings.shutter_angle;
}

fn kept_camera_motion(rotation: vec2<f32>, translation: vec2<f32>) -> vec2<f32> {
    return rotation * settings.camera_rotation_blur
        + translation * settings.camera_translation_blur;
}

/// Not `kept` itself: an object that the camera follows would get a large velocity opposite to the
/// part of the camera's motion that is not kept.
fn shorten_motion(on_screen: vec2<f32>, kept: vec2<f32>) -> vec2<f32> {
    return on_screen * min(length(kept) / max(length(on_screen), 1e-9), 1.0);
}

fn neighborhood_tile(p: vec2<i32>) -> vec2<i32> {
    return min(p / TILE_SIZE, vec2<i32>(textureDimensions(neighbor_max_velocity)) - 1);
}

struct CurvedVelocity {
    velocity: vec2<f32>,
    curvature: f32,
}

/// Turns around the point `perpendicular(direction) / curvature` away. The speed stays the same,
/// because it is the largest nearby and sets how far to look for blur.
fn velocity_at(velocity: vec2<f32>, curvature: f32, offset: vec2<f32>) -> CurvedVelocity {
    @if(VELOCITY_HISTORY) {
        let speed = length(velocity);
        let direction = velocity / max(speed, 1e-6) + curvature * perpendicular(offset);
        // At least a pixel from the center, where the curvature is infinite.
        let radius_ratio = max(max(length(direction), abs(curvature)), 1e-6);
        return CurvedVelocity(direction * (speed / radius_ratio), curvature / radius_ratio);
    }
    return CurvedVelocity(velocity, 0.0);
}

/// One direction for the whole tile would miss things that spin next to it.
fn tile_velocity_at(tile_data: vec4<f32>, tile: vec2<i32>, p: vec2<i32>) -> CurvedVelocity {
    let from_center = vec2<f32>(p - tile * TILE_SIZE) + 0.5 - 0.5 * f32(TILE_SIZE);
    return velocity_at(tile_data.xy, tile_data.z, from_center);
}

/// With fewer, the edges of slow things look like saw teeth.
const MIN_SAMPLES_PER_DIRECTION: u32 = 4u;
/// In pixels.
const MIN_SAMPLE_SPACING: f32 = 4.0;

fn gather_sample_count(v_max_length: f32) -> u32 {
    let samples_per_direction = u32(ceil(2.0 * v_max_length / MIN_SAMPLE_SPACING));
    return 2u * min(settings.samples, max(MIN_SAMPLES_PER_DIRECTION, samples_per_direction));
}

fn sample_spacing(blur_radius: f32, sample_count: f32) -> f32 {
    let samples_per_direction = 0.5 * sample_count;
    return 2.0 * blur_radius / samples_per_direction;
}

struct SmoothingPath {
    direction: vec2<f32>,
    blur_radius: f32,
    sample_spacing: f32,
    curvature: f32,
}

/// The dominant velocity can belong to something else, but pixels with little blur of their own
/// mostly show what passes over them.
fn smoothing_path(
    center: vec4<f32>,
    v_max: vec2<f32>,
    v_max_length: f32,
    curvature: f32,
    sample_count: f32,
) -> SmoothingPath {
    let dominant_spacing = sample_spacing(v_max_length, sample_count);
    let own_length = length(center.xy);
    if own_length - MIN_BLUR_RADIUS >= dominant_spacing {
        let own_spacing = sample_spacing(own_length, sample_count);
        return SmoothingPath(center.xy / own_length, own_length, own_spacing, center.w);
    }
    let direction = v_max / max(v_max_length, 1e-6);
    return SmoothingPath(direction, v_max_length, dominant_spacing, curvature);
}
