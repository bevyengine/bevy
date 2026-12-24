// Reconstruction-filter motion blur.
//
// This is a gather-based post process that is able to blur moving objects *outside* of their
// silhouette, over whatever is behind them, as well as reveal the background *inside* the
// silhouette of a fast moving object. It is built from three passes:
//
// 1. `prepare` (compute): packs each pixel's blur velocity and linear depth into one texture, so
//    that later passes need a single load to know how a pixel moves and how far away it is. With
//    MSAA, it takes both from the sample closest to the camera, so that the anti-aliased edges of
//    an object move with that object rather than with whatever is behind it. Each workgroup covers
//    one `TILE_SIZE`² tile and also reduces it to one dominant (largest magnitude) velocity, along
//    with the smallest speed in the tile. Without compute shaders, `prepare_fragment` and
//    `tile_max` do the same in two fragment passes.
// 2. `scatter_vertex`/`scatter_fragment`: dilates the tile velocities by rasterizing, for every
//    tile, a quad swept along its velocity into a tile-resolution target. Depth testing keeps the
//    largest velocity that reaches each tile. Unlike the classic fixed 3x3 "NeighborMax" pass,
//    this lets blur travel further than a single tile, and only dilates in the direction an object
//    actually moves. This is the "velocity scatter" approach used by Unreal Engine 5.
//    `cross_scatter_fragment` then scatters the same quads again, keeping instead the largest
//    velocity that sampling along the first one would miss, because it moves across it.
// 3. `gather`: the per-pixel reconstruction filter from Guertin, McGuire and Nowrouzezahrai,
//    "A Fast and Stable Feature-Aware Motion Blur Filter" (HPG 2014), which builds on McGuire et
//    al., "A Reconstruction Filter for Plausible Motion Blur" (I3D 2012). Samples are split
//    between the dominant neighborhood velocity and the pixel's own velocity, and each sample is
//    weighted by depth order, velocity magnitude, *and* velocity direction. Regions where
//    everything moves the same way take a cheaper path that only blurs color.
//
// With velocity history, `history_fit` (compute) runs before `prepare` at half resolution, and works
// out how the path of each 2x2 block curves from where its corner pixel was in the last frames.
//
// `gather` leaves sampling noise, which is then smoothed along the motion: by `smooth_full` at full
// resolution. With `half_resolution`, `gather` blurs a quarter of the pixels, `smooth_half` smooths
// those, and `upscale` fills in the others with the bilinear filter.
//
// All velocities in this file are "blur radius" vectors in pixels: half of the distance an object
// travels while the shutter is open, because the blur is centered on the object's position.

import bevy_render::view::View;

// Must match `TILE_SIZE` in `mod.rs`.
const TILE_SIZE: i32 = 16;

// Parameters from Guertin et al. 2014, section 5. `{N, r, τ, η, γ, φ}`.
// γ: velocity magnitude (pixels) above which a pixel's own velocity fully determines the center
// sampling direction.
const CENTER_DIRECTION_THRESHOLD: f32 = 1.5;
// τ: slope of the probability of jittering the tile lookup into a neighboring tile.
const TILE_JITTER_SLOPE: f32 = 1.0;
// Width of the soft depth comparison, relative to depth. Guertin et al. use 1 (100%), which lets a
// fast background a few percent behind a static object (like the ground under a car) smear onto
// it. A few percent still avoids hard edges between nearly coplanar surfaces.
const SOFT_DEPTH_EXTENT: f32 = 0.05;
// A tile takes the color-only fast path when the slowest pixel in it moves at least this fraction
// of the dominant neighborhood speed, in nearly the same direction.
const FAST_PATH_SPEED_RATIO: f32 = 0.9;
const FAST_PATH_MIN_COS: f32 = 0.98;
// How far, in pixels, a velocity's blur must stray from the line of the dominant velocity through
// its tile for the cross scatter to keep it: samples along that line would miss it.
const CROSS_MIN_OFFSET: f32 = 8.0;
/// How many full resolution pixels apart the blurred pixels are at half resolution.
const RES_SCALE: i32 = 2;
/// Taps on each side of the center in the smoothing pass.
// Most taps on each side of the smoothing filter. It places one tap every few pixels: a small
// bright object that only some of the gather samples hit needs many neighbors to average out.
const SMOOTH_TAPS: i32 = 8;
/// The same at half resolution, where the taps are a blurred pixel apart: enough for the longest
/// blurs, which would otherwise leave gaps between them.
const HALF_SMOOTH_TAPS: i32 = 16;

struct MotionBlur {
    shutter_angle: f32,
    samples: u32,
    camera_rotation_blur: f32,
    camera_translation_blur: f32,
    half_resolution: u32,
    // The largest blur radius, as a fraction of the screen width.
    max_blur: f32,
    velocity_history: u32,
    _padding_1: f32,
}

// Must match `PreviousViewData` in `bevy_core_pipeline`.
struct PreviousViewUniforms {
    view_from_world: mat4x4<f32>,
    clip_from_world: mat4x4<f32>,
    unjittered_clip_from_world: mat4x4<f32>,
    clip_from_view: mat4x4<f32>,
    world_from_clip: mat4x4<f32>,
    view_from_clip: mat4x4<f32>,
}

// Bindings are unique across all passes so that each pipeline can use its own layout while
// sharing this module.
@if(MULTISAMPLED)
@group(0) @binding(0) var motion_vectors: texture_multisampled_2d<f32>;
@if(!MULTISAMPLED)
@group(0) @binding(0) var motion_vectors: texture_2d<f32>;
@group(0) @binding(1) var<uniform> settings: MotionBlur;
@group(0) @binding(2) var tile_max_velocity: texture_2d<f32>;
@group(0) @binding(3) var screen_texture: texture_2d<f32>;
@if(MULTISAMPLED)
@group(0) @binding(4) var depth: texture_multisampled_2d<f32>;
@if(!MULTISAMPLED)
// Not `texture_depth_2d`, which can't be read on WebGL2.
@group(0) @binding(4) var depth: texture_2d<f32>;
@group(0) @binding(5) var neighbor_max_velocity: texture_2d<f32>;
// The largest velocity that reaches each tile across `neighbor_max_velocity`, from
// `cross_scatter_fragment`.
@group(0) @binding(19) var cross_neighbor_max_velocity: texture_2d<f32>;
@group(0) @binding(6) var<uniform> view: View;
// xy: blur velocity in pixels, z: linear depth.
@group(0) @binding(7) var prepared: texture_2d<f32>;
@group(0) @binding(9) var blue_noise: texture_2d_array<f32>;
@if(COMPUTE_PREPARE)
@group(0) @binding(10) var prepared_output: texture_storage_2d<rgba16float, write>;
@if(VELOCITY_HISTORY)
@group(0) @binding(15) var history: texture_2d<f32>;
@if(VELOCITY_HISTORY)
@group(0) @binding(16) var history_output: texture_storage_2d<rgba16float, write>;
// Each 2x2 block's turn: written by `history_fit` and read by `prepare`. `prepare` also has the
// history that `history_fit` just wrote bound as `history`, rather than the last frame's.
@if(VELOCITY_HISTORY)
@group(0) @binding(17) var turn_output: texture_storage_2d<rgba16float, write>;
@if(VELOCITY_HISTORY)
@group(0) @binding(18) var turns: texture_2d<f32>;
@if(COMPUTE_PREPARE)
@group(0) @binding(11) var tile_max_output: texture_storage_2d<rgba16float, write>;
@group(0) @binding(12) var half_resolution_blur: texture_2d<f32>;
// The smoothed half resolution blur: see `SmoothedBlur`.
@group(0) @binding(20) var smoothed_layer: texture_2d<f32>;
@group(0) @binding(14) var linear_sampler: sampler;
@if(CAMERA_BLUR)
@group(0) @binding(8) var<uniform> previous_view: PreviousViewUniforms;

// -------------------------------------------------------------------------------------------------
// Pass 1: Prepare, per pixel
// -------------------------------------------------------------------------------------------------

fn unclamped_linear_depth(ndc_depth: f32) -> f32 {
    // Only the z and w rows of the inverse projection matter for a point on the view axis.
    let z = view.view_from_clip[2].z * ndc_depth + view.view_from_clip[3].z;
    let w = view.view_from_clip[2].w * ndc_depth + view.view_from_clip[3].w;
    return -z / max(w, 1e-30);
}

// Depths are kept in `f16` textures, which hold numbers up to 65504 to three significant figures.
// Every comparison of depths is relative, so they are stored in units that put the near plane at
// the smallest `f16` with full precision: everything up to a billion times as far as the near
// plane keeps it. Farther, and where nothing is rendered, like the sky, depth is that limit. An
// orthographic camera's near plane can be at the camera or behind it, but its far plane is finite:
// there, the far plane is put at half the largest `f16`.
fn depth_scale() -> f32 {
    let near = unclamped_linear_depth(1.0);
    if near > 0.0 {
        return exp2(-14.0) / near;
    }
    return 32768.0 / unclamped_linear_depth(0.0);
}

fn encode_depth(linear_depth: f32) -> f32 {
    return linear_depth * depth_scale();
}

fn decode_depth(stored: f32) -> f32 {
    return stored / depth_scale();
}

fn to_linear_depth(ndc_depth: f32) -> f32 {
    return min(unclamped_linear_depth(ndc_depth), 65504.0 / depth_scale());
}

/// This pixel's motion over the frame in pixels (xy), with camera blur scaled, and its linear
/// depth (z).
fn pixel_motion(coords: vec2<i32>, screen_size: vec2<f32>) -> vec3<f32> {

    // Use the sample closest to the camera (reverse-Z: the largest depth). Motion vectors are not
    // resolved, and an edge pixel's color is dominated by the object in front, so taking another
    // sample would drag that object's edge along with the background.
    var sample_index = 0;
    var ndc_depth = 0.0;
    @if(MULTISAMPLED) {
        let sample_count = i32(textureNumSamples(depth));
        ndc_depth = -1.0;
        for (var i = 0; i < sample_count; i++) {
            let d = textureLoad(depth, coords, i).x;
            if d > ndc_depth {
                ndc_depth = d;
                sample_index = i;
            }
        }
    }
    @if(!MULTISAMPLED) {
        ndc_depth = textureLoad(depth, coords, 0).x;
    }
    var motion_vector = textureLoad(motion_vectors, coords, sample_index).rg;

    // Split the motion into the part caused by the camera moving, and the part caused by the
    // object moving, so that camera motion can be blurred less (or not at all). The camera's part
    // is how far the point under this pixel would have moved on screen if it were static: reproject
    // it with the previous frame's camera, like the motion vector prepass does for the background.
    // This is only compiled in when camera blur is scaled, so the default costs nothing.
    @if(CAMERA_BLUR) {
        let uv = (vec2<f32>(coords) + 0.5) / screen_size;
        let ndc = vec2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
        // Homogeneous, so that points at infinity (the sky) also reproject correctly.
        let world_position = view.world_from_clip * vec4(ndc, ndc_depth, 1.0);
        let current = view.unjittered_clip_from_world * world_position;
        let previous = previous_view.unjittered_clip_from_world * world_position;
        var camera_motion =
            (current.xy / current.w - previous.xy / previous.w) * vec2(0.5, -0.5);
        // The part of that caused by the camera turning: reproject the point as if the camera had
        // only turned, by moving the point along with the camera's change of position.
        let previous_rotation = transpose(mat3x3(
            previous_view.view_from_world[0].xyz,
            previous_view.view_from_world[1].xyz,
            previous_view.view_from_world[2].xyz,
        ));
        let previous_camera = -(previous_rotation * previous_view.view_from_world[3].xyz);
        let turned = previous_view.unjittered_clip_from_world * vec4(
            world_position.xyz + (previous_camera - view.world_position) * world_position.w,
            world_position.w,
        );
        var rotation_motion =
            (current.xy / current.w - turned.xy / turned.w) * vec2(0.5, -0.5);
        if ndc_depth <= 0.0 {
            // The background (at infinite distance in reversed Z) never moves on its own, and its
            // motion vectors are computed by a separate pass that does not exactly match the
            // reprojection above, so all of its motion is the camera's, and from turning alone.
            camera_motion = motion_vector;
            rotation_motion = motion_vector;
        }
        // Only ever reduce blur, and keep it along the pixel's motion on screen. Subtracting the
        // camera's part would be wrong for an object that the camera follows: it barely moves on
        // screen, so it should stay sharp, but subtracting would leave it a large velocity opposite
        // to the camera's. Instead, scale the motion on screen down to the length of the motion
        // with the camera's turning and moving scaled, which is never more than the motion on
        // screen.
        let translation_motion = camera_motion - rotation_motion;
        let kept = motion_vector - camera_motion
            + rotation_motion * settings.camera_rotation_blur
            + translation_motion * settings.camera_translation_blur;
        let screen_length = length(motion_vector);
        motion_vector *= min(length(kept) / max(screen_length, 1e-12), 1.0);
    }

    // Motion vectors are the UV-space distance traveled during an entire frame. Clamped so that an
    // infinite motion vector (an object whose previous position projects through the camera
    // plane) stays finite: scaling it down by its length would give 0 * inf.
    let motion = clamp(motion_vector * screen_size, vec2(-1e6), vec2(1e6));
    return vec3(motion, to_linear_depth(ndc_depth));
}

/// The shutter angle is the fraction of the frame that the shutter is open, and the blur radius
/// is half of that.
fn blur_radius() -> f32 {
    return 0.5 * settings.shutter_angle;
}

/// The blur path of a pixel with `motion` (xy) and linear depth (z), from the history of the point
/// under it. A pixel at the corner of a 2x2 block also stores its history for the next frame.
@if(VELOCITY_HISTORY)
fn history_path(coords: vec2<i32>, motion: vec3<f32>, screen_size: vec2<f32>) -> Path {
    let last = last_motion(coords, motion.xy, motion.z, screen_size);
    // The fourth channel keeps how deep the point was a frame before, for the next frame's
    // circle through three of its positions. Zero where that is unknown, and negative where
    // something in front hid it.
    // Kept at half resolution, from one pixel of each 2x2 block: motion and depth hardly change
    // within one, and at an outline the lookup searches the texels around.
    if all((coords & vec2(1)) == vec2(0)) {
        let previous = select(min(last.z, 0.0), last.z, last_found(last));
        textureStore(history_output, coords / 2, vec4(motion.xy, encode_depth(motion.z), encode_depth(previous)));
    }
    return turning_path(coords, motion.xy, motion.z, last, blur_radius(), screen_size);
}

/// The packed blur path of a pixel at linear depth `linear_depth`: its velocity (xy), depth (z)
/// and curvature (w), shortened to the longest blur allowed.
@if(VELOCITY_HISTORY)
fn pack_path(path_in: Path, linear_depth: f32, screen_size: vec2<f32>) -> vec4<f32> {
    var path = path_in;
    let max_len = settings.max_blur * screen_size.x;
    let len = length(path.a);
    if len > max_len {
        // Shrinking the whole path keeps its shape.
        path.a *= max_len / len;
        path.b *= max_len / len;
    }
    // The gather follows each path as a circular arc of this curvature, its bend at the rendered
    // instant. On a wheel seen at a slant, whose points sweep ellipses on screen, that differs
    // from the ellipse only toward the ends of a long blur, and keeping the rest of its shape
    // would take another full resolution texture.
    return vec4(path.a, encode_depth(linear_depth), path_curvature(path));
}

/// How fast a path turns, in radians per pixel along it, toward `perpendicular(path.a)`.
@if(VELOCITY_HISTORY)
fn path_curvature(path: Path) -> f32 {
    let a_length = length(path.a);
    if a_length > 1e-3 {
        return (path.a.x * path.b.y - path.a.y * path.b.x) / (a_length * a_length * a_length);
    }
    return 0.0;
}

/// The packed velocity of a pixel with `motion` (xy) and linear depth (z), without history: a
/// straight path.
fn pack_velocity(motion: vec3<f32>, screen_size: vec2<f32>) -> vec4<f32> {
    var velocity = motion.xy * blur_radius();
    let max_len = settings.max_blur * screen_size.x;
    let speed = length(velocity);
    if speed > max_len {
        velocity *= max_len / speed;
    }
    return vec4(velocity, encode_depth(motion.z), 0.0);
}

/// The packed velocity of the pixel at `coords`, without history.
fn prepare_pixel(coords: vec2<i32>, screen_size: vec2<f32>) -> vec4<f32> {
    return pack_velocity(pixel_motion(coords, screen_size), screen_size);
}

/// The linear depth rendered at `coords` this frame, of the sample closest to the camera.
@if(VELOCITY_HISTORY)
fn linear_depth_at(coords: vec2<i32>) -> f32 {
    var ndc_depth = 0.0;
    @if(MULTISAMPLED) {
        for (var i = 0; i < i32(textureNumSamples(depth)); i++) {
            ndc_depth = max(ndc_depth, textureLoad(depth, coords, i).x);
        }
    }
    @if(!MULTISAMPLED) {
        ndc_depth = textureLoad(depth, coords, 0).x;
    }
    return to_linear_depth(ndc_depth);
}

/// Whether a texel of the velocity history is on the surface at `linear_depth`, and moved far
/// enough to have a direction. `now` is the depth rendered where the texel is, this frame.
@if(VELOCITY_HISTORY)
fn same_surface(last: vec4<f32>, linear_depth: f32, source: vec2<i32>, reach: f32, speed: f32) -> bool {
    let depth_change = abs(last.z - linear_depth);
    let last_speed = length(last.xy);
    // Farther in depth only for a point that moved at a similar speed: that is what tells a point
    // turning toward the camera from whatever else is near it, like the ground passing under a
    // tire, where the tire barely moves. Loosely: on a circle seen at 70 degrees, the speed on
    // screen varies threefold around it. And not where the texel is in front of what is rendered
    // there now: a wheel or a tire turns within its own outline, so its points move but its
    // surface stays put, while something that passed in front of it a frame ago has moved on,
    // uncovering the wheel behind it. Taken as the wheel's past, its motion would bend the blur of the wheel
    // along the path of whatever passed in front of it.
    let tolerance = 0.02 * linear_depth;
    if last_speed < 0.5 {
        return false;
    }
    if depth_change <= tolerance {
        return true;
    }
    if depth_change > tolerance + reach || last_speed <= 0.3 * speed || last_speed >= 3.3 * speed {
        return false;
    }
    // Only now, for the few points this far off in depth, is what is rendered there read.
    return linear_depth_at(source) - last.z <= tolerance;
}

/// The direction of the motion at the rendered instant, from the motion over the frame that ended
/// there. A motion vector is the chord from where a point was a frame ago to where it is now, so
/// it points along the motion of half a frame ago: blurred about the rendered position, the
/// streak of a turning object leans outward ahead of it. The chord before it, read back from where
/// the point was a frame ago, says how fast the motion is turning, and turning the chord on by
/// half of that turn points it along the motion now. The chord is also shorter than the arc the
/// point sweeps, by `sin(turn / 2) / (turn / 2)`, so it is lengthened to the arc.
@if(VELOCITY_HISTORY)
fn last_found(last: vec4<f32>) -> bool {
    return last.z > 0.0;
}

/// A texel of the velocity history, with its depths in view space units.
@if(VELOCITY_HISTORY)
fn load_history(texel: vec2<i32>) -> vec4<f32> {
    let stored = textureLoad(history, texel, 0);
    return vec4(stored.xy, decode_depth(stored.z), decode_depth(stored.w));
}

/// The history texel where this pixel's point was a frame ago: its motion over that frame (xy),
/// its depth then (z), and its depth a frame before that (w). All zero if there is none.
@if(VELOCITY_HISTORY)
fn last_motion(coords: vec2<i32>, motion: vec2<f32>, linear_depth: f32, screen_size: vec2<f32>) -> vec4<f32> {
    // Where the point was a frame ago.
    let source = vec2<i32>(floor(vec2<f32>(coords) + 0.5 - motion));
    if any(source < vec2(0)) || any(vec2<f32>(source) >= screen_size) {
        return vec4(0.0);
    }
    if dot(motion, motion) < 0.25 {
        return vec4(0.0);
    }
    // Only from the same surface: not where this point was hidden, or the history is unset. And
    // only for motion long enough to have a direction. Anything turning toward the camera, like
    // a wheel seen from ahead of or behind its axle, changes depth by much more than a fixed
    // tolerance allows over a fast turn, and would lose its history: allow for a point that moved
    // up to four times as far in depth as across the screen, a path that leans up to 76 degrees
    // away from the screen.
    // The size of a pixel at this depth: `w` over the projection's vertical scale, across half the
    // screen's height.
    let w = view.clip_from_view[2].w * -linear_depth + view.clip_from_view[3].w;
    let reach = 4.0 * length(motion) * 2.0 * w / (view.clip_from_view[1].y * screen_size.y);
    let size = vec2<i32>(textureDimensions(history));
    let texel = min(source / 2, size - 1);
    var last = load_history(texel);
    if !same_surface(last, linear_depth, source, reach, length(motion)) {
        // At an object's silhouette, where it moves fastest, the point can land just outside its
        // outline a frame ago, on whatever was behind it. Take a neighbor on the same surface
        // instead: falling back to the unturned motion there, with no curvature, would give the
        // fastest pixels of a tile a direction half a turn off, which then spreads to every tile
        // their blur reaches.
        var found = false;
        for (var i = 0; i < 8; i++) {
            let offsets = array<vec2<i32>, 8>(
                vec2(1, 0), vec2(-1, 0), vec2(0, 1), vec2(0, -1),
                vec2(1, 1), vec2(-1, 1), vec2(1, -1), vec2(-1, -1),
            );
            let neighbor = clamp(texel + offsets[i], vec2(0), size - 1);
            let candidate = load_history(neighbor);
            if same_surface(candidate, linear_depth, source, reach, length(motion)) {
                last = candidate;
                found = true;
                break;
            }
        }
        if !found {
            // Hidden by something in front a frame ago: `z` says so, for the turn of the surface
            // around it to stand in for its history.
            let hidden = last.z > 0.0 && last.z < linear_depth - 0.02 * linear_depth;
            return vec4(0.0, 0.0, select(0.0, -1.0, hidden), 0.0);
        }
    }
    return last;
}

@if(VELOCITY_HISTORY)
fn centered_motion(motion: vec2<f32>, last: vec4<f32>) -> vec3<f32> {
    if !last_found(last) {
        return vec3(motion, 0.0);
    }
    let turn = atan2(last.x * motion.y - last.y * motion.x, dot(last.xy, motion));
    // A point turning steadily moves about as far each frame: two chords of very different
    // lengths are a bad match, so trust only a small turn from them, at most 15 degrees. A good
    // match is used in full: clamping it leaves the blur of anything turning faster than about
    // 30 degrees a frame pointing off its circle, and it smears out past the object's outline.
    let ratio = length(last.xy) / length(motion);
    let plausible = ratio > 0.67 && ratio < 1.5;
    let half = select(clamp(0.5 * turn, -0.26, 0.26), 0.5 * turn, plausible);
    let c = cos(half);
    let s = sin(half);
    // A chord of a circle subtending `turn` has length `2 r sin(turn / 2)`: the path bends by
    // `1 / r` radians per pixel, and the arc is `r turn` long.
    let stretch = select(1.0, half / sin(half), abs(half) > 1e-3);
    return vec3(
        (c * motion.x - s * motion.y) * stretch,
        (s * motion.x + c * motion.y) * stretch,
        2.0 * sin(half) / length(motion),
    );
}

/// The path a pixel's point sweeps over the blur, `s` from -1 to 1 across the exposure:
/// `a sin(theta s) / theta + b (1 - cos(theta s)) / theta^2`. A point turning steadily about an
/// axis moves on a circle, which the camera sees as an ellipse: this is that ellipse's arc, through
/// the pixel, with `a` its velocity there and `theta` the angle it turns through in half the
/// exposure. A circle on screen is the case where `b` is perpendicular to `a`, and as long as it is
/// turned by `theta`; a straight line is the limit as `theta` goes to zero.
struct Path {
    a: vec2<f32>,
    b: vec2<f32>,
    theta: f32,
}

/// A point in view space, from its position on screen in pixels and its linear depth.
fn view_position(pixel: vec2<f32>, linear_depth: f32, screen_size: vec2<f32>) -> vec3<f32> {
    let ndc = vec2(pixel.x / screen_size.x * 2.0 - 1.0, 1.0 - pixel.y / screen_size.y * 2.0);
    let z = -linear_depth;
    let m = view.clip_from_view;
    let w = m[2].w * z + m[3].w;
    return vec3(
        (ndc.x * w - m[2].x * z - m[3].x) / m[0].x,
        (ndc.y * w - m[2].y * z - m[3].y) / m[1].y,
        z,
    );
}

/// Where a point in view space lands on screen, in pixels; `w` of its clip position in `z`.
fn screen_position(position: vec3<f32>, screen_size: vec2<f32>) -> vec3<f32> {
    let clip = view.clip_from_view * vec4(position, 1.0);
    let ndc = clip.xy / clip.w;
    return vec3(vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * screen_size, clip.w);
}

/// Guards against bending the blur of something that bounced. A ball coming straight back off a wall
/// has the same last two motion vectors as a point on a wheel turning half way around every frame,
/// but the wheel's point now moves across its motion vector, and the ball along it: treated as a
/// wheel, the ball blurs sideways.
///
/// The surface right around the point tells them apart. All of a ball moves alike, but on a wheel,
/// motion changes from place to place just as it does over time: carried over the distance the point
/// moved, the difference to its neighbors comes to how much its own motion changed since the last
/// frame. That holds at any speed and seen from any angle, so it needs no tuning for either.
///
/// Extrapolated from the neighbors, not read from where the point was a frame ago: something else
/// can be there by now.
@if(VELOCITY_HISTORY)
fn curve_weight(
    coords: vec2<i32>,
    motion: vec2<f32>,
    linear_depth: f32,
    last: vec2<f32>,
    screen_size: vec2<f32>,
) -> f32 {
    let cos_turn = dot(last, motion) / max(length(last) * length(motion), 1e-6);
    // Things also curve without spinning, like a ball in flight, but only gently: the sharper the
    // turn, the more it takes a surface that agrees. Blended, as a cutoff would make the blur jump
    // from one frame to the next. Gone by 60 degrees, as bounces commonly turn things by about 90,
    // and any curve left there aims the blur off their motion. Reaches one just before no turn at
    // all, where most pixels are, to spare them the reads below.
    let gentle = smoothstep(0.5, 0.98, cos_turn);
    if gentle >= 1.0 {
        return 1.0;
    }
    let step_x = surface_neighbor(coords, vec2(2, 0), linear_depth, screen_size);
    let step_y = surface_neighbor(coords, vec2(0, 2), linear_depth, screen_size);
    if all(step_x == vec2(0)) || all(step_y == vec2(0)) {
        // Too thin to tell: trust the curve, for the sake of spokes and blades.
        return 1.0;
    }
    let change = (pixel_motion(coords + step_x, screen_size).xy - motion) * (motion.x / f32(step_x.x))
        + (pixel_motion(coords + step_y, screen_size).xy - motion) * (motion.y / f32(step_y.y));
    let spinning = smoothstep(0.25, 0.75, length(change) / max(length(last - motion), 1e-6));
    return mix(gentle, 1.0, spinning);
}

/// The pixel's path over the exposure, from its last three positions. Something spinning, like a
/// wheel, moves each of its points on a circle, but seen from any angle but straight on, that
/// circle is an ellipse on screen, which bends hardest at its ends and least at its sides. Fitting
/// a circle to its last three positions on screen gets the bend wrong everywhere but where it
/// happens to match, and the blur runs off the wheel. In view space, the three positions lie on
/// the point's actual circle, and projecting that gives the ellipse. Only when the three are on
/// the same surface, and turn by about as much each frame; otherwise, a circle on screen.
@if(VELOCITY_HISTORY)
fn turning_path(
    coords: vec2<i32>,
    motion: vec2<f32>,
    linear_depth: f32,
    last: vec4<f32>,
    half_exposure: f32,
    screen_size: vec2<f32>,
) -> Path {
    let curved = curved_path(coords, motion, linear_depth, last, half_exposure, screen_size);
    if !last_found(last) {
        return curved;
    }
    // The motion vector is measured and the curve is a guess, so only leave it with good reason.
    let weight = curve_weight(coords, motion, linear_depth, last.xy, screen_size);
    return Path(
        mix(motion * half_exposure, curved.a, weight),
        curved.b * weight,
        curved.theta * weight,
    );
}

/// The path if the point follows a curve through its last positions.
@if(VELOCITY_HISTORY)
fn curved_path(
    coords: vec2<i32>,
    motion: vec2<f32>,
    linear_depth: f32,
    last: vec4<f32>,
    half_exposure: f32,
    screen_size: vec2<f32>,
) -> Path {
    let pixel = vec2<f32>(coords) + 0.5;
    // A circle on screen, from the turn between the last two motion vectors.
    let centered = centered_motion(motion, last);
    let a = centered.xy * half_exposure;
    let a_length = length(a);
    let flat_path = Path(a, vec2(-a.y, a.x) * (centered.z * a_length), centered.z * a_length);
    // Something turning by under a degree over the blur is as good as straight, and most moving
    // pixels are: skip the circle for them.
    if last_found(last) && last.w > 0.0 && abs(flat_path.theta) > 0.02 {
        let p0 = view_position(pixel, linear_depth, screen_size);
        let p1 = view_position(pixel - motion, last.z, screen_size);
        let p2 = view_position(pixel - motion - last.xy, last.w, screen_size);
        // The circle through the three: its center, and its axis, the way the point turns.
        let e1 = p1 - p0;
        let e2 = p2 - p0;
        let normal = cross(e1, e2);
        let nn = dot(normal, normal);
        if nn > 1e-6 * dot(e1, e1) * dot(e2, e2) {
            let center = p0 + cross(dot(e1, e1) * e2 - dot(e2, e2) * e1, normal) / (2.0 * nn);
            let r0 = p0 - center;
            let r1 = p1 - center;
            let r2 = p2 - center;
            let turned = cross(r1, r0);
            let axis = turned / max(length(turned), 1e-30);
            let turn = atan2(length(turned), dot(r1, r0));
            let turn_before = atan2(dot(cross(r2, r1), axis), dot(r2, r1));
            let ratio = turn_before / max(turn, 1e-6);
            let theta = turn * half_exposure;
            if ratio > 0.8 && ratio < 1.25 && theta > 1e-3 {
                let side = cross(axis, r0);
                let ahead = screen_position(center + r0 * cos(theta) + side * sin(theta), screen_size);
                let behind = screen_position(center + r0 * cos(theta) - side * sin(theta), screen_size);
                if ahead.z > 0.0 && behind.z > 0.0 {
                    // Exact at the two ends of the blur and at the pixel, for an ellipse.
                    let path = Path(
                        (ahead.xy - behind.xy) * (0.5 * theta / sin(theta)),
                        (ahead.xy + behind.xy - 2.0 * pixel) * (0.5 * theta * theta / (1.0 - cos(theta))),
                        theta,
                    );
                    // Depths from the wrong surface, at a silhouette, can put the circle anywhere:
                    // only trust it where it moves about as fast as the motion vector says. A wild
                    // velocity would become its whole tile's, and blur its neighbors along it.
                    // Loosely: on a circle seen at 70 degrees, the speed on screen varies threefold
                    // around it. It should also head the way of the motion vector, but that is the
                    // chord of the whole last frame's turn, which on a circle seen at an angle can
                    // point more than 90 degrees away from where the point is heading now: from a
                    // turn of 106 degrees seen at 60 degrees, and of 40 seen at 80. Something
                    // spinning turns by nearly the same angle each frame, which a circle through a
                    // wrong depth rarely does, so only believe a path that heads back if it does.
                    let chord = length(motion) * half_exposure;
                    let speed = length(path.a);
                    let steady = abs(ratio - 1.0) < 0.05;
                    if speed > 0.3 * chord && speed < 3.3 * chord && (steady || dot(path.a, motion) > 0.0) {
                        return path;
                    }
                }
            }
        }
    }
    // Where something that passed in front of this surface has just uncovered it, and with it the
    // last two positions of this point, the turn of the surface around it. Not where the history
    // is missing for other reasons: a wheel spinning too fast for its motion vectors to follow
    // loses it every frame, and its turn from them would be wrong.
    let uncovered = last.z < 0.0 || (last_found(last) && last.w < 0.0);
    if uncovered {
        let local = plane_turn_path(coords, linear_depth, half_exposure, screen_size);
        if local.weight > 0.0 {
            // From the unscaled motion vectors: scaled like this pixel's motion.
            let raw_length = length(raw_motion(coords, screen_size));
            let path = local.path;
            let scale = length(motion) / max(raw_length, 1e-6);
            let chord = length(motion) * half_exposure;
            let speed = length(path.a) * scale;
            if speed > 0.3 * chord && speed < 3.3 * chord && dot(path.a, motion) > 0.0 {
                let t = local.weight;
                return Path(
                    mix(flat_path.a, path.a * scale, t),
                    mix(flat_path.b, path.b * scale, t),
                    mix(flat_path.theta, path.theta, t),
                );
            }
        }
    }
    return flat_path;
}

/// A pixel's motion vector over the last frame, in pixels, before any camera blur scaling.
@if(VELOCITY_HISTORY)
fn raw_motion(coords: vec2<i32>, screen_size: vec2<f32>) -> vec2<f32> {
    return clamp(textureLoad(motion_vectors, coords, 0).rg * screen_size, vec2(-1e6), vec2(1e6));
}

/// A path, and how much to trust it over the straight motion, from 0 to 1.
struct TurnPath {
    path: Path,
    weight: f32,
}

/// A neighbor of `coords` on the same surface, `step` pixels to one side or else the other:
/// its offset in pixels, or zero if neither is.
@if(VELOCITY_HISTORY)
fn surface_neighbor(coords: vec2<i32>, step: vec2<i32>, linear_depth: f32, screen_size: vec2<f32>) -> vec2<i32> {
    let size = vec2<i32>(screen_size);
    let tolerance = 0.02 * linear_depth;
    for (var side = 1; side >= -1; side -= 2) {
        let q = coords + step * side;
        if all(q >= vec2(0)) && all(q < size) && abs(linear_depth_at(q) - linear_depth) <= tolerance {
            return step * side;
        }
    }
    return vec2(0);
}

/// Where the ray through `pixel` meets the plane through `origin` with normal `normal`, in view
/// space.
@if(VELOCITY_HISTORY)
fn on_plane(pixel: vec2<f32>, origin: vec3<f32>, normal: vec3<f32>, screen_size: vec2<f32>) -> vec3<f32> {
    let near = view_position(pixel, 1.0, screen_size);
    let along = view_position(pixel, 2.0, screen_size) - near;
    return near + along * (dot(normal, origin - near) / dot(normal, along));
}

/// The path of a point on a surface that turns within its own plane, like a wheel or a disc, from
/// this frame alone: for where the velocity history is from something else, like a wheel just
/// uncovered by something that passed in front of it. The surface's plane comes from the depths
/// around the pixel; where the pixel and two neighbors were a frame ago, from their motion vectors,
/// back onto that plane; and how far the surface turned, from how the line to each neighbor turned.
/// `theta` is zero where the motion is not such a turn.
@if(VELOCITY_HISTORY)
fn plane_turn_path(coords: vec2<i32>, linear_depth: f32, half_exposure: f32, screen_size: vec2<f32>) -> TurnPath {
    let none = Path(vec2(0.0), vec2(0.0), 0.0);
    let step_x = surface_neighbor(coords, vec2(2, 0), linear_depth, screen_size);
    let step_y = surface_neighbor(coords, vec2(0, 2), linear_depth, screen_size);
    if all(step_x == vec2(0)) || all(step_y == vec2(0)) {
        return TurnPath(none, 0.0);
    }
    let pixel = vec2<f32>(coords) + 0.5;
    let qx = coords + step_x;
    let qy = coords + step_y;
    let p0 = view_position(pixel, linear_depth, screen_size);
    let px = view_position(vec2<f32>(qx) + 0.5, linear_depth_at(qx), screen_size);
    let py = view_position(vec2<f32>(qy) + 0.5, linear_depth_at(qy), screen_size);
    let normal = normalize(cross(px - p0, py - p0));
    // Where each was a frame ago, on the same plane.
    let raw = raw_motion(coords, screen_size);
    let q0 = on_plane(pixel - raw, p0, normal, screen_size);
    let qxp = on_plane(vec2<f32>(qx) + 0.5 - raw_motion(qx, screen_size), p0, normal, screen_size);
    let qyp = on_plane(vec2<f32>(qy) + 0.5 - raw_motion(qy, screen_size), p0, normal, screen_size);
    // The turn from then to now, about the normal, measured on both neighbors: a surface turning
    // in its plane turns both by as much, and keeps their distances.
    let ex = px - p0;
    let ex_before = qxp - q0;
    let ey = py - p0;
    let ey_before = qyp - q0;
    let turn_x = atan2(dot(cross(ex_before, ex), normal), dot(ex_before, ex));
    let turn_y = atan2(dot(cross(ey_before, ey), normal), dot(ey_before, ey));
    let stretch_x = length(ex_before) / length(ex);
    let stretch_y = length(ey_before) / length(ey);
    let turn = 0.5 * (turn_x + turn_y);
    // How far the two neighbors are from moving as one rigid surface turning in its plane. The
    // turn is trusted in full while they agree to within the noise of half float motion vectors,
    // and blends into the straight motion as they disagree more.
    let mismatch = max(abs(turn_x - turn_y), max(abs(stretch_x - 1.0), abs(stretch_y - 1.0)));
    let weight = 1.0 - smoothstep(0.05, 0.1, mismatch);
    if weight <= 0.0 {
        return TurnPath(none, 0.0);
    }
    // In the plane, as complex numbers about the turn's center: the point moved by
    // `d = (1 - e^(-i turn)) r` over the frame, and is `(e^(i phi) - 1) r` from where it is now
    // after a further turn by `phi`. So it is `d sin(phi / 2) / sin(turn / 2) e^(i (phi + turn) / 2)`
    // away, which needs no center, and is `d phi / turn` for a small turn: the straight motion.
    let u = normalize(ex);
    let w = cross(normal, u);
    let d = vec2(dot(p0 - q0, u), dot(p0 - q0, w));
    let theta = abs(turn) * half_exposure;
    var ends: array<vec2<f32>, 2>;
    for (var i = 0; i < 2; i++) {
        let side = select(-1.0, 1.0, i == 0) * half_exposure;
        let phi = side * turn;
        let k = side * sinc(0.5 * phi) / sinc(0.5 * turn);
        let spin = 0.5 * (phi + turn);
        let offset = k * vec2(cos(spin) * d.x - sin(spin) * d.y, sin(spin) * d.x + cos(spin) * d.y);
        let point = screen_position(p0 + u * offset.x + w * offset.y, screen_size);
        if point.z <= 0.0 {
            return TurnPath(none, 0.0);
        }
        ends[i] = point.xy;
    }
    // `a sin(theta s) / theta + b (1 - cos(theta s)) / theta^2` through both ends, in forms that
    // stay finite as `theta` goes to zero.
    let half_turn = 0.5 * theta;
    return TurnPath(
        Path(
            (ends[0] - ends[1]) * (0.5 / sinc(theta)),
            (ends[0] + ends[1] - 2.0 * pixel) * (1.0 / (sinc(half_turn) * sinc(half_turn))),
            theta,
        ),
        weight,
    );
}

/// `sin(x) / x`, and 1 at zero.
fn sinc(x: f32) -> f32 {
    return select(sin(x) / x, 1.0 - x * x / 6.0, abs(x) < 1e-3);
}

// -------------------------------------------------------------------------------------------------
// Pass 1 (compute): one workgroup per tile prepares its pixels, then reduces them to the tile's
// largest velocity and smallest speed in workgroup memory. Fusing the reduction into the prepare
// pass avoids reading the full resolution texture a second time.
// -------------------------------------------------------------------------------------------------

// The largest squared speed in the tile, as the bits of the float, which sort like the float does,
// with the index of its pixel in place of the lowest 8 bits.
@if(COMPUTE_PREPARE)
var<workgroup> tile_fastest: atomic<u32>;
// The complement of the bits of the smallest squared speed, so that it too is a maximum.
@if(COMPUTE_PREPARE)
var<workgroup> tile_slowest: atomic<u32>;

/// Pass 1a, with velocity history: fits the path of each 2x2 block's corner pixel from the history
/// of the point under it, and stores the history for the next frame. The history is kept at half
/// resolution, so this runs at half resolution too: the fit is most of the prepare pass's code,
/// and run for every pixel it made that pass several times slower, even though most pixels skip
/// most of it.
@if(COMPUTE_PREPARE && VELOCITY_HISTORY)
@compute @workgroup_size(16, 16, 1)
fn history_fit(@builtin(global_invocation_id) global_id: vec3<u32>) {
    let size = textureDimensions(motion_vectors);
    let screen_size = vec2<f32>(size);
    let corner = 2u * global_id.xy;
    if any(corner >= size) {
        return;
    }
    let motion = pixel_motion(vec2<i32>(corner), screen_size);
    let path = history_path(vec2<i32>(corner), motion, screen_size);
    let unturned = motion.xy * blur_radius();
    let n = dot(unturned, unturned);
    var turn = vec3(1.0, 0.0, 0.0);
    if n > 1e-12 {
        // path.a / unturned, as complex numbers.
        turn = vec3(
            vec2(dot(path.a, unturned), unturned.x * path.a.y - unturned.y * path.a.x) / n,
            path_curvature(path),
        );
    }
    // The complex factor taking the corner pixel's motion to the velocity of its path (xy), and the
    // path's curvature (z). The history just stored has the corner's motion and depth, for the
    // other pixels to tell whether they are on the same surface.
    textureStore(turn_output, vec2<i32>(global_id.xy), vec4(turn, 0.0));
}

/// The path of a pixel with `motion` (xy) and linear depth (z), from the turn of a 2x2 block's
/// corner pixel on the same surface: of its own block, or else of the nearest other one. That is
/// one at about its depth, and moving alike: their motions differ by under a pixel plus a tenth,
/// as across a block of anything turning less than half a turn a frame. Straight if none is.
@if(VELOCITY_HISTORY)
fn block_path(coords: vec2<i32>, motion: vec3<f32>) -> Path {
    let size = vec2<i32>(textureDimensions(turns));
    let block = coords / 2;
    // Toward the blocks nearest this pixel: those whose corners are a pixel away.
    let step = select(vec2(-1), vec2(1), (coords & vec2(1)) == vec2(1));
    var turn = vec3(1.0, 0.0, 0.0);
    for (var i = 0; i < 4; i++) {
        let offset = vec2(i & 1, i >> 1u) * step;
        let texel = clamp(block + offset, vec2(0), size - 1);
        let block_turn = textureLoad(turns, texel, 0).xyz;
        // Bound to this frame's history here, not the last's.
        let corner = load_history(texel);
        if abs(motion.z - corner.z) < 0.02 * motion.z
            && length(motion.xy - corner.xy) < 0.1 * length(motion.xy) + 1.0 {
            turn = block_turn;
            break;
        }
    }
    let a = vec2(turn.x * motion.x - turn.y * motion.y, turn.x * motion.y + turn.y * motion.x)
        * blur_radius();
    let a_length = length(a);
    return Path(a, vec2(-a.y, a.x) * (turn.z * a_length), turn.z * a_length);
}

/// Pass 1: packs each pixel's velocity and depth, and reduces them to the largest velocity of
/// each tile.
@if(COMPUTE_PREPARE)
@compute @workgroup_size(16, 16, 1)
fn prepare(
    @builtin(global_invocation_id) global_id: vec3<u32>,
    @builtin(local_invocation_index) local_index: u32,
    @builtin(workgroup_id) workgroup_id: vec3<u32>,
) {
    let size = textureDimensions(motion_vectors);
    let screen_size = vec2<f32>(size);
    let coords = vec2<i32>(global_id.xy);
    var velocity = vec2(0.0);
    var curvature = 0.0;
    var min_length_squared = 3.4e38;
    if all(global_id.xy < size) {
        let motion = pixel_motion(coords, screen_size);
        var packed: vec4<f32>;
        @if(VELOCITY_HISTORY) {
            packed = pack_path(block_path(coords, motion), motion.z, screen_size);
        }
        @if(!VELOCITY_HISTORY) {
            packed = pack_velocity(motion, screen_size);
        }
        textureStore(prepared_output, coords, packed);
        velocity = packed.xy;
        curvature = packed.w;
        min_length_squared = dot(velocity, velocity);
    }
    // The pipeline doesn't clear workgroup memory.
    if local_index == 0u {
        atomicStore(&tile_fastest, 0u);
        atomicStore(&tile_slowest, 0u);
    }
    workgroupBarrier();
    let length_bits = bitcast<u32>(dot(velocity, velocity));
    let key = (length_bits & 0xffffff00u) | local_index;
    atomicMax(&tile_fastest, key);
    atomicMax(&tile_slowest, ~bitcast<u32>(min_length_squared));
    workgroupBarrier();

    // The pixel with the largest velocity writes the tile's.
    if atomicLoad(&tile_fastest) == key {
        let slowest = sqrt(bitcast<f32>(~atomicLoad(&tile_slowest)));
        textureStore(tile_max_output, vec2<i32>(workgroup_id.xy), vec4(velocity, slowest, curvature));
    }
}

// -------------------------------------------------------------------------------------------------
// Pass 1 without compute shaders: `prepare_fragment` renders the packed velocity and depth, then
// `tile_max` reads them back to reduce each tile.
// -------------------------------------------------------------------------------------------------

@fragment
fn prepare_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return prepare_pixel(vec2<i32>(position.xy), vec2<f32>(textureDimensions(motion_vectors)));
}

@fragment
fn tile_max(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(prepared));
    let origin = vec2<i32>(position.xy) * TILE_SIZE;
    var max_velocity = vec2(0.0);
    var max_curvature = 0.0;
    var max_length_squared = 0.0;
    var min_length_squared = 3.4e38;
    for (var y = 0; y < TILE_SIZE; y++) {
        for (var x = 0; x < TILE_SIZE; x++) {
            let coords = origin + vec2(x, y);
            if any(coords >= size) {
                continue;
            }
            let data = textureLoad(prepared, coords, 0);
            let velocity = data.xy;
            let length_squared = dot(velocity, velocity);
            if length_squared > max_length_squared {
                max_velocity = velocity;
                max_curvature = data.w;
                max_length_squared = length_squared;
            }
            min_length_squared = min(min_length_squared, length_squared);
        }
    }
    return vec4(max_velocity, sqrt(min_length_squared), max_curvature);
}

// -------------------------------------------------------------------------------------------------
// Pass 2: Velocity scatter (tile dilation)
// -------------------------------------------------------------------------------------------------

struct ScatterOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) velocity: vec2<f32>,
    @location(1) @interpolate(flat) curvature: f32,
    // The center of the source tile, in tiles.
    @location(2) @interpolate(flat) source: vec2<f32>,
}

// Six vertices (two triangles) are drawn per tile.
@vertex
fn scatter_vertex(@builtin(vertex_index) vertex_index: u32) -> ScatterOutput {
    let tile_count = vec2<u32>(textureDimensions(tile_max_velocity));
    let tile_index = vertex_index / 6u;
    let tile = vec2(tile_index % tile_count.x, tile_index / tile_count.x);
    let tile_data = textureLoad(tile_max_velocity, tile, 0);
    let velocity = tile_data.xy;

    var out: ScatterOutput;
    out.velocity = velocity;
    out.curvature = tile_data.w;
    out.source = vec2<f32>(tile) + 0.5;

    let speed = length(velocity);
    if speed < 0.5 {
        // Nothing to blur, emit a degenerate triangle. The target is cleared to zero velocity.
        out.position = vec4(2.0, 2.0, 0.0, 1.0);
        return out;
    }

    // Build a quad, in tile units, that covers every tile that this tile's pixels can blur onto.
    // The blur is symmetric, so the tile is swept by `±velocity`. The quad is aligned with the
    // velocity, and padded by `s` so that every tile the swept area touches has its center covered,
    // as there is no conservative rasterization.
    let axis = velocity / speed;
    let perpendicular = vec2(-axis.y, axis.x);
    // One more tile on every side, because the gather near a tile border sometimes reads the
    // neighboring tile instead (`jittered_tile`): without it, that neighbor could be just outside
    // the dilated area, with no velocity, and clip the end of the blur.
    let s = abs(axis.x) + abs(axis.y) + 1.0;
    let along = speed / f32(TILE_SIZE) + s;

    var corners = array<vec2<f32>, 6>(
        vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
        vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0),
    );
    let corner = corners[vertex_index % 6u];
    let tile_space = vec2<f32>(tile) + 0.5 + axis * (corner.x * along) + perpendicular * (corner.y * s);
    let uv = tile_space / vec2<f32>(tile_count);

    // Depth testing keeps the largest velocity. Any monotonic mapping of speed into (0, 1) works.
    let depth = speed / (speed + 1.0);
    out.position = vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    return out;
}

/// The velocity (xy) and curvature (z) of a motion, `offset` pixels away from where it is `velocity`
/// and `curvature`. Something turning moves in a different direction at every point: along circles
/// around the center `perpendicular(direction) / curvature` away. The speed is kept, because it is the
/// largest nearby and sets how far to look for blur.
fn motion_at(velocity: vec2<f32>, curvature: f32, offset: vec2<f32>) -> vec3<f32> {
    @if(CURVED_MOTION) {
        let speed = length(velocity);
        let direction = velocity / max(speed, 1e-6) + curvature * vec2(-offset.y, offset.x);
        // How much farther from the center of the circle this is. The circle is kept to at least a
        // pixel in radius.
        let scale = max(max(length(direction), abs(curvature)), 1e-6);
        return vec3(direction * (speed / scale), curvature / scale);
    }
    return vec3(velocity, 0.0);
}

/// The motion that a scattered tile carries to the tile it covers.
fn scattered_motion(in: ScatterOutput) -> vec3<f32> {
    return motion_at(in.velocity, in.curvature, (in.position.xy - in.source) * f32(TILE_SIZE));
}

@fragment
fn scatter_fragment(in: ScatterOutput) -> @location(0) vec4<f32> {
    return vec4(scattered_motion(in), 1.0);
}

/// Samples follow the dominant velocity of their neighborhood, so the blur of anything moving
/// across it there is missed: a propeller next to a faster pillar keeps a hard edge where the
/// pillar's velocity takes over the background beside it, and its blur appears again only out of
/// the pillar's reach. This keeps, for each tile, the largest velocity whose blur strays from the
/// dominant velocity's line through it, as the second direction for pixels there that do not move
/// themselves.
@fragment
fn cross_scatter_fragment(in: ScatterOutput) -> @location(0) vec4<f32> {
    let motion = scattered_motion(in);
    let velocity = motion.xy;
    let dominant = textureLoad(neighbor_max_velocity, vec2<i32>(in.position.xy), 0).xy;
    let dominant_length = length(dominant);
    let offset = abs(dominant.x * velocity.y - dominant.y * velocity.x) / max(dominant_length, 1e-6);
    if dominant_length >= 0.5 && offset < CROSS_MIN_OFFSET {
        discard;
    }
    return vec4(motion, 1.0);
}

// -------------------------------------------------------------------------------------------------
// Pass 3: Gather
// -------------------------------------------------------------------------------------------------

/// The motion that a tile holds (see `motion_at`), at pixel `p`. One direction for the whole tile
/// would send the samples of most of its pixels past something spinning next to them, and break the
/// edge of its blur up into hairs.
fn tile_motion_at(tile_data: vec4<f32>, tile: vec2<i32>, p: vec2<i32>) -> vec3<f32> {
    let from_center = vec2<f32>(p - tile * TILE_SIZE) + 0.5 - 0.5 * f32(TILE_SIZE);
    return motion_at(tile_data.xy, tile_data.z, from_center);
}

/// Whether a blur of radius `radius` reaches distance `t`, with a one pixel transition so that
/// the edge of the blur is antialiased (Jimenez 2014).
fn reaches(t: f32, radius: f32) -> f32 {
    return clamp(radius - t + 1.0, 0.0, 1.0);
}

/// How much `b` is in front of `a`: 1 when well in front, 0 when well behind, and 0.5 at the same
/// depth. The transition region is relative to depth, so this behaves the same regardless of the
/// scale of the scene.
fn depth_in_front(a: f32, b: f32) -> f32 {
    return clamp(0.5 + (a - b) / (SOFT_DEPTH_EXTENT * min(a, b)), 0.0, 1.0);
}

/// How many samples the gather takes for a neighborhood whose fastest blur is `v_max_length`
/// pixels long: at most one pair per pixel of blur, always an even count so that samples are split
/// evenly between the two directions. But at least four in each direction: each direction's
/// samples estimate how much of the pixel something in front covers, and from fewer than four
/// that comes in steps of a third or more. Outside the silhouette of something moving slowly,
/// where the blur is only a few pixels long, neighboring pixels would then land on different
/// steps, and the edge would break up into hairs that the smoothing pass draws out along the blur.
fn gather_sample_count(v_max_length: f32) -> u32 {
    let max_samples = max(2u * settings.samples, 2u);
    return min(max_samples, max(8u, 2u * u32(ceil(v_max_length * 0.5))));
}

/// Picks the dilated velocity tile for this pixel. Near a tile border, the neighboring tile across
/// that border is chosen with a probability that grows as the border gets closer (but never a
/// diagonal tile). This trades the blocky discontinuities between tiles for noise (Guertin et al.
/// 2014, section 4.2).
fn jittered_tile(coords: vec2<i32>, noise: f32) -> vec2<i32> {
    let tile_count = vec2<i32>(textureDimensions(neighbor_max_velocity));
    let tile_position = (vec2<f32>(coords) + 0.5) / f32(TILE_SIZE);
    var tile = vec2<i32>(floor(tile_position));
    let in_tile = fract(tile_position);
    let border_distance = min(in_tile, 1.0 - in_tile);
    // Selected as floats: GLSL ES 3.0 (WebGL2) has no component-wise select of integer vectors.
    let toward_border = vec2<i32>(select(vec2(-1.0), vec2(1.0), in_tile > vec2(0.5)));

    let horizontal = border_distance.x < border_distance.y;
    let nearest_border = select(border_distance.y, border_distance.x, horizontal);
    let probability = max(0.0, 0.5 - TILE_JITTER_SLOPE * nearest_border);
    if noise < probability {
        tile += select(vec2(0, toward_border.y), vec2(toward_border.x, 0), horizontal);
    }
    return clamp(tile, vec2(0), tile_count - 1);
}

/// Whether every tile that the segment `p ± v_max` crosses moves uniformly with `v_max`: its
/// slowest pixel is nearly as fast, and its fastest pixel moves in nearly the same direction.
fn uniform_motion_along(p: vec2<i32>, v_max: vec2<f32>, v_max_length: f32) -> bool {
    let tile_count = vec2<i32>(textureDimensions(tile_max_velocity));
    // Step at most one tile at a time, so no tile along the segment is skipped.
    let steps = i32(ceil(v_max_length / f32(TILE_SIZE)));
    for (var i = -steps; i <= steps; i++) {
        let position = vec2<f32>(p) + v_max * (f32(i) / f32(steps));
        let tile = clamp(vec2<i32>(floor(position / f32(TILE_SIZE))), vec2(0), tile_count - 1);
        let tile_data = textureLoad(tile_max_velocity, tile, 0);
        if tile_data.z < FAST_PATH_SPEED_RATIO * v_max_length
            || dot(tile_data.xy, v_max) < FAST_PATH_MIN_COS * length(tile_data.xy) * v_max_length {
            return false;
        }
    }
    return true;
}

/// Interleaved gradient noise (Jimenez 2014): a cheap per-pixel value in [0, 1) whose 3x3
/// neighborhoods are well distributed, so it converges quickly under TAA like blue noise does.
fn interleaved_gradient_noise(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

/// The fraction of `multiplier * frame / 2^32`: an additive recurrence, which cycles through well
/// spread values over time. In wrapping integers, so that it stays exact for any frame count.
fn frame_offset(multiplier: u32) -> f32 {
    return f32((view.frame_count * multiplier) >> 8u) * (1.0 / 16777216.0);
}

/// Noise in [0, 1) that picks a tile (see `jittered_tile`): spatiotemporal blue noise, or without
/// that texture (a 1x1 placeholder), interleaved gradient noise.
fn tile_noise(p: vec2<i32>) -> f32 {
    let dimensions = textureDimensions(blue_noise);
    if all(dimensions > vec2(1u)) {
        let layer = view.frame_count % textureNumLayers(blue_noise);
        return textureLoad(blue_noise, vec2<u32>(p) % dimensions, layer, 0).y;
    }
    return fract(interleaved_gradient_noise(vec2<f32>(p)) + frame_offset(1779033704u));
}

/// Noise in [0, 1) that jitters the samples along the blur, for a pixel that is smoothed along
/// `direction`.
///
/// The smoothing averages a short line of pixels, so what matters is how evenly the values along
/// that line are spread. No single pattern is even along every line: interleaved gradient noise
/// hardly changes from pixel to pixel along some, and alternates between two values along others.
/// Every such line is off by a different amount, which combs the edges of anything that spins,
/// since its blur runs in every direction. So the pattern is picked by direction, from three that
/// advance by a well spread amount per pixel along the blur. They also differ between neighboring
/// lines: where the values only change along the blur, what the smoothing leaves lines up into
/// stripes across it.
fn sample_noise(p: vec2<f32>, direction: vec2<f32>) -> f32 {
    let d = abs(direction);
    let slope = min(d.x, d.y) / max(max(d.x, d.y), 1e-6);
    let side = select(-1.0, 1.0, direction.x * direction.y > 0.0);
    // By the golden ratio (0.618) from pixel to pixel along the rows or columns, and likewise along
    // the diagonal (0.5 + 0.118).
    let straight = select(vec2(0.5, 0.618034), vec2(0.618034, 0.5), d.x > d.y);
    let diagonal = vec2(0.5, 0.118034 * side);
    // Halfway between those, neither is even. This was the most even of all patterns in a search.
    let between = vec2(0.22, 0.22 * side);
    // Split at 11.25 and 33.75 degrees.
    let step = select(select(diagonal, between, slope < 0.668), straight, slope < 0.199);
    // 2^32 / golden ratio.
    return fract(dot(p, step) + frame_offset(2654435769u));
}

/// The point `distance` pixels (signed) along a path through the pixel that starts out along
/// `direction` and turns by `curvature` radians per pixel: the arc that a turning object follows,
/// so that the blur of something spinning follows its circle.
fn along_path(direction: vec2<f32>, distance: f32, curvature: f32) -> vec2<f32> {
    let a = curvature * distance;
    // Near zero turn, the parabola that the arc tends to, without dividing by the curvature. Past
    // that, the arc itself.
    if abs(a) < 1e-3 {
        return direction * distance + vec2(-direction.y, direction.x) * (0.5 * curvature * distance * distance);
    }
    // The parabola alone drifts off the arc by a tenth of the radius over a 100 degree turn, the
    // blur of a wheel turning 100 degrees a frame.
    return (direction * sin(a) + vec2(-direction.y, direction.x) * (1.0 - cos(a))) / curvature;
}

/// The direction (xy) and curvature (z) of the path of a pixel of `prepared`.
fn sample_path(data: vec4<f32>) -> vec3<f32> {
    var curvature = 0.0;
    @if(CURVED_MOTION) {
        curvature = data.w;
    }
    return vec3(data.xy / max(length(data.xy), 1e-6), curvature);
}

/// How far `q` is, in pixels, from the path through the origin that starts out along `path.xy` and
/// turns by `path.z` radians per pixel (see `sample_path`), negative on the side of
/// `perpendicular(path.xy)`: a circle of radius `r = 1 / curvature`, with its center at
/// `c = r * perpendicular(direction)`. That is `|q - c| - r`, written as
/// `(|q|^2 - 2 dot(q, c)) / (|q - c| + r)` and scaled by the curvature, so that it holds down to a
/// straight line, without a branch or dividing by the curvature.
fn arc_miss(path: vec3<f32>, q: vec2<f32>) -> f32 {
    let perpendicular = vec2(-path.y, path.x);
    return (path.z * dot(q, q) - 2.0 * dot(q, perpendicular)) / (length(path.z * q - perpendicular) + 1.0);
}

/// Something that may be blurred over a pixel: where it is, its `prepared` data, and how far its path
/// misses the pixel (see `arc_miss`).
struct Passing {
    coords: vec2<i32>,
    data: vec4<f32>,
    miss: f32,
}

/// Moves sideways from a point whose path misses pixel `p`, by as much as it misses, to a point
/// whose path should pass over it.
fn move_onto_path(from_point: Passing, p: vec2<i32>, screen_size: vec2<i32>) -> Passing {
    let direction = sample_path(from_point.data).xy;
    let sideways = vec2<i32>(round(vec2(-direction.y, direction.x) * from_point.miss));
    var to: Passing;
    to.coords = clamp(from_point.coords - sideways, vec2(0), screen_size - 1);
    to.data = textureLoad(prepared, to.coords, 0);
    // Something static there is not what moves over the pixel. Right beside the pixel it would count
    // as the surface the pixel is on, and leave a seam around the object's outline.
    to.miss = select(2.0, arc_miss(sample_path(to.data), vec2<f32>(p - to.coords)), length(to.data.xy) >= 0.5);
    return to;
}

/// Whether moving again could help: the path still misses, and there is a path to follow.
fn still_misses(point: Passing) -> bool {
    return abs(point.miss) > 1.0 && length(point.data.xy) >= 0.5;
}

/// The gather pass's output alpha. At half resolution it carries how much of the pixel is covered by
/// something in front blurred over it, from which the smoothing separates that from a static pixel's
/// own color. At full resolution it keeps the scene's alpha.
fn gather_alpha(alpha: f32, coverage: f32) -> f32 {
    @if(HALF_RESOLUTION) {
        return coverage;
    }
    return alpha;
}

@fragment
fn gather(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let screen_size = vec2<i32>(textureDimensions(screen_texture));
    var p = vec2<i32>(position.xy);
    @if(HALF_RESOLUTION) {
        // Each pixel of the half resolution target blurs the top left pixel of its 2x2 block.
        p = min(p * RES_SCALE, screen_size - 1);
    }
    let center_color = textureLoad(screen_texture, p, 0);

    // At half resolution, index the noise by the half resolution pixel: skipping every other texel
    // would lose how evenly it is spread.
    let tile = jittered_tile(p, tile_noise(vec2<i32>(position.xy)));
    let neighborhood = tile_motion_at(textureLoad(neighbor_max_velocity, tile, 0), tile, p);
    let v_max = neighborhood.xy;
    // Curvatures are only known with the velocity history: without it, sample along straight lines.
    var curvature_n = 0.0;
    @if(CURVED_MOTION) {
        curvature_n = neighborhood.z;
    }
    let v_max_length = length(v_max);
    if v_max_length < 0.5 {
        // Nothing in the neighborhood moves enough to be blurred.
        return vec4(center_color.rgb, gather_alpha(center_color.a, 0.0));
    }

    var sample_count = gather_sample_count(v_max_length);
    var n = f32(sample_count);
    // Each direction's samples are stratified: one sample in each of `n / 2` equal intervals of
    // the blur, at a random offset within it. Unlike evenly spaced samples with a small shared
    // jitter, this covers every distance with equal probability and treats both sides of the pixel
    // alike, so the blur fades symmetrically across the silhouette of an object. The two
    // directions are half an interval apart, so where they are the same, together they are evenly
    // spaced samples of twice as many intervals.
    var strata = 0.5 * n;
    let center = textureLoad(prepared, p, 0);
    let noise = sample_noise(floor(position.xy), smoothing_path(center, v_max, v_max_length, curvature_n, n).xy);
    let offsets = vec2(noise, fract(noise + 0.5));

    // Fast path: when every pixel that the samples can reach moves about as fast as, and in the
    // same direction as, the fastest velocity in the neighborhood, depth order and per-sample
    // velocity cannot change the result, so the blur is a plain average of colors along that
    // velocity. Checking only this pixel's own tile is not enough: samples reach into other tiles,
    // and a static object there (in front of a moving background) would be smeared.
    if uniform_motion_along(p, v_max, v_max_length) {
        var sum = center_color.rgb;
        for (var i = 0u; i < sample_count; i++) {
            let t = mix(-1.0, 1.0, (f32(i) + noise) / n);
            let offset = along_path(v_max / v_max_length, t * v_max_length, curvature_n);
            let sample_coords = clamp(p + vec2<i32>(round(offset)), vec2(0), screen_size - 1);
            sum += textureLoad(screen_texture, sample_coords, 0).rgb;
        }
        return vec4(sum / (n + 1.0), gather_alpha(center_color.a, 1.0));
    }

    // Choose the second sampling direction, `w_c` (Guertin et al. 2014, section 4.1). This is the
    // pixel's own velocity direction. A nearly static pixel takes instead the largest velocity
    // nearby that moves across the dominant one, whose blur the samples along the dominant
    // velocity would miss. With none there is nothing else to find, so all samples follow the
    // dominant velocity: twice as many for the blur that fades out next to a moving object.
    let w_n = v_max / v_max_length;
    let v_c = center.xy;
    let v_c_length = max(length(v_c), 0.5);
    let center_moving = clamp((v_c_length - 0.5) / CENTER_DIRECTION_THRESHOLD, 0.0, 1.0);
    let across = tile_motion_at(textureLoad(cross_neighbor_max_velocity, tile, 0), tile, p);
    let across_length = length(across.xy);
    // The blur that fades out over a static background is where noise shows most: the streaks it
    // leaves comb the edge of the blur, with no detail to hide them. These pixels are few, only those
    // beside something moving, so take twice the samples there. The smoothing still spans the
    // intervals of the usual count, so it averages twice as many as well.
    if center_moving < 0.5 {
        sample_count *= 2u;
        n = f32(sample_count);
        strata = 0.5 * n;
    }
    let has_across = across_length >= 0.5;
    var w_p = select(w_n, across.xy / max(across_length, 1e-6), has_across);
    var curvature_c = 0.0;
    @if(CURVED_MOTION) {
        curvature_c = select(select(curvature_n, across.z, has_across), center.w, center_moving > 0.5);
    }
    if dot(w_p, v_c) < 0.0 {
        w_p = -w_p;
        curvature_c = select(-curvature_c, curvature_c, center_moving > 0.5);
    }
    let w_c = normalize(mix(w_p, v_c / v_c_length, center_moving));
    // Samples along the center direction cover the center pixel's own blur, so they spread over its
    // own velocity rather than the neighborhood's. Spread over the dominant velocity, few of them
    // would land within the center's reach next to a much faster object, and the background there
    // would stay sharp. A nearly static pixel spreads them over the velocity across, or the full
    // dominant velocity.
    let static_extent = select(v_max_length, across_length, has_across);
    let center_extent = mix(static_extent, min(v_c_length, v_max_length), center_moving);
    let center_direction = center.xy / max(length(center.xy), 1e-6);

    // Samples are split into two layers. The foreground layer is made of samples in front of the
    // center pixel whose blur passes over it, and covers the pixel by the fraction of samples that
    // do, so that a blurred object fades out by how much of the blur it covers (Jimenez 2014). The
    // rest of the pixel is the background layer: the center pixel blurred with the samples at its
    // depth or behind it, normalized by their own weight. Normalizing everything by the total
    // weight instead (Guertin et al. 2014) makes the result jump at the silhouette of a blurred
    // object, where the balance between its samples and the background's flips.
    var foreground_sum = vec3(0.0);
    var foreground_weight = 0.0;
    // Foreground weight found along each of the two directions.
    var foreground_coverage = vec2(0.0);
    // The center itself only fills in when no sample reaches it. Counted as a sample, it would
    // always land on the center's own object: on a moving object, whose blur covers each pixel only
    // partly, that one extra hit makes the inside of the silhouette visibly stronger than the
    // blur outside it, where the center is background and does not count toward coverage.
    var background_sum = center_color.rgb * 1e-3;
    var background_weight = 1e-3;
    let center_depth = center.z;

    for (var i = 0u; i < sample_count; i++) {
        // Alternate between the dominant direction and the center direction.
        let along_center = (i & 1u) == 1u;
        let t = mix(-1.0, 1.0, (f32(i / 2u) + select(offsets.x, offsets.y, along_center)) / strata);
        let direction = select(w_n, w_c, along_center);
        let extent = select(v_max_length, center_extent, along_center);
        let curvature = select(curvature_n, curvature_c, along_center);
        let sample_distance = abs(t) * extent;
        let sample_coords = clamp(
            p + vec2<i32>(round(along_path(direction, t * extent, curvature))),
            vec2(0),
            screen_size - 1,
        );

        let sample_data = textureLoad(prepared, sample_coords, 0);
        let v_s = sample_data.xy;
        let v_s_length = max(length(v_s), 0.5);
        let sample_color = textureLoad(screen_texture, sample_coords, 0).rgb;
        // How much the sample is in front of the center pixel, or behind it. These add up to one,
        // and are both one half at the same depth.
        let foreground = depth_in_front(center_depth, sample_data.z);
        let background = 1.0 - foreground;

        // How well the center pixel's motion aligns with the sampling direction.
        // A static pixel has no motion of its own to blur it with its neighbors.
        let w_a = abs(dot(w_c, direction)) * center_moving;
        // Whether the sample's blur actually passes over the center pixel. Guertin et al. use the
        // alignment of the sample's velocity with the sampling direction, but that leaks: a very
        // bright object moving mostly sideways, sampled from a static pixel above it, still gets a
        // small weight, and its brightness turns that into a visible smear perpendicular to its
        // motion. Instead, measure how far the center lies from the line the sample sweeps along.
        //
        // The samples follow one direction, and across something turning or tumbling the motion
        // differs from it, so the sample's own path can miss the pixel while that of a point next to
        // it on the same object passes over it. Move a sample that misses sideways by that much and
        // look again. Accepting near misses instead would spread the object past its edge, where
        // there is no such point: a fringe around the rim of a spinning disc.
        //
        // On something tumbling, the motion differs again at the point that it moved to, and one move
        // is not enough. What is dropped then leaves notches in the edge of the blur, so where that
        // edge fades out over a static background, move up to twice more. Nested, because a loop here
        // slows down every pixel, even those that never move a sample. Only with the velocity history:
        // the straight paths there are without it lead farther astray with every move.
        var passing = Passing(sample_coords, sample_data, arc_miss(sample_path(sample_data), vec2<f32>(p - sample_coords)));
        var front_color = sample_color;
        var front_distance = sample_distance;
        if still_misses(passing) && sample_distance <= v_s_length + 1.0 {
            passing = move_onto_path(passing, p, screen_size);
            @if(CURVED_MOTION) {
                if center_moving < 0.5 && still_misses(passing) {
                    passing = move_onto_path(passing, p, screen_size);
                    if still_misses(passing) {
                        passing = move_onto_path(passing, p, screen_size);
                    }
                }
            }
            front_color = textureLoad(screen_texture, passing.coords, 0).rgb;
            front_distance = length(vec2<f32>(p - passing.coords));
        }
        let front_depth = passing.data.z;
        let front_length = max(length(passing.data.xy), 0.5);
        let w_b = saturate(2.0 - abs(passing.miss));

        // A sample in front counts if its own blur reaches the center pixel. A sample behind counts
        // if the center pixel's blur reaches it, revealing the background behind the center.
        // A point spreads over its own blur, so it covers each pixel there for `1 / (2 |v_s|)` of
        // the exposure, while the samples are spread over `2 * extent`: weighting a sample by
        // `extent / |v_s|` makes the coverage that fraction. Without it, anything slower than the
        // fastest motion nearby covers too little, and the ends of its blur fade out early: the
        // tips of a spinning propeller, whose fastest point sets the whole neighborhood's speed.
        // Capped, so that a slow sample next to something fast can't add much noise. A static
        // sample isn't spread over a blur at all, so it keeps a weight of one: it only reaches the
        // center from right beside it, and is then the surface the center is on, half "in front"
        // at the same depth. Weighted up too, it would darken the blur of a bright object just
        // outside its silhouette, leaving a seam along the outline it has at the shutter's middle.
        let density = mix(1.0, min(extent / front_length, 4.0), saturate(front_length - 0.5));
        let front = depth_in_front(center_depth, front_depth) * reaches(front_distance, front_length) * w_b * density;
        // Behind, the sample shows through only where the center pixel's own path crosses it. On
        // something spinning, that path circles inside the object's outline, which never moves,
        // so what is behind it is never revealed: tested by direction and reach alone, the ground
        // behind a spinning wheel shows through it.
        let on_center_path = mix(1.0, saturate(2.0 - abs(arc_miss(vec3(center_direction, curvature_c), vec2<f32>(sample_coords - p)))
            / (1.0 + 0.1 * sample_distance)), center_moving);
        let behind = background * reaches(sample_distance, v_c_length) * w_a * on_center_path;
        foreground_sum += front_color * front;
        foreground_weight += front;
        foreground_coverage += select(vec2(front, 0.0), vec2(0.0, front), along_center);
        background_sum += sample_color * behind;
        background_weight += behind;
    }

    // Each direction estimates the coverage from its own half of the samples. An object only covers
    // the pixel along the line it moves on, so the other direction misses it: averaging over all the
    // samples would halve the coverage outside the silhouette of a blurred object, leaving a step
    // where its blur meets the inside of the object. Where both directions are the same and reach
    // about as far, they see the same objects, and averaging them halves the steps that the coverage
    // comes in. The larger of the two would only pick whichever is off upward. But if the center's
    // samples stop short, they miss what the others find farther out.
    let same_samples = smoothstep(0.95, 1.0, abs(dot(w_n, w_c)))
        * smoothstep(0.5, 1.0, center_extent / v_max_length);
    let coverage = min(mix(
        max(foreground_coverage.x, foreground_coverage.y),
        0.5 * (foreground_coverage.x + foreground_coverage.y),
        same_samples,
    ) / (0.5 * n), 1.0);
    let foreground_color = foreground_sum / max(foreground_weight, 1e-6);
    let background_color = background_sum / background_weight;
    return vec4(mix(background_color, foreground_color, coverage), gather_alpha(center_color.a, coverage));
}

// -------------------------------------------------------------------------------------------------
// Pass 4 (optional): Upsample. With `half_resolution`, the gather pass blurs one pixel of every 2x2
// block, and this pass fills in the full resolution image from those.
// -------------------------------------------------------------------------------------------------

/// How much a tap at `q` tells about the blur added over a static center: only taps that do not
/// move themselves. Taps on other surfaces count too: a blur passing over two static surfaces adds
/// the same to both, and leaving them out where the depth changes quickly along the blur (a wall
/// seen at a grazing angle) would smooth one end of a streak but not the other.
/// The blur that blurring added over a static neighbor (its blurred color `blurred` against its own
/// `sharp` color), carried over to a static center pixel of color `center`. Blur over a static
/// pixel replaces part of its color with the color of what passes over it. Light that this adds is
/// carried over as it is, but darkening is carried over as the fraction of the neighbor's own color
/// that was replaced: subtracting a bright neighbor's loss from a dim center pixel would push it
/// below black.
fn added_blur(blurred: vec3<f32>, sharp: vec3<f32>, center: vec3<f32>) -> vec3<f32> {
    let difference = blurred - sharp;
    let replaced = saturate(-difference / max(sharp, vec3(1e-4)));
    return select(difference, -replaced * center, difference < vec3(0.0));
}

fn added_tap_weight(q: vec2<i32>, sample_step: f32) -> f32 {
    let tap_motion = length(textureLoad(prepared, q, 0).xy);
    return saturate(1.0 - (tap_motion - 0.5) / sample_step);
}

/// How far the blur at a pixel can be smoothed along `direction`, in pixels, given how fast what is
/// blurred there moves along it: one stratum of the gather's samples over that motion's own blur,
/// whose noise is all there is to smooth. Farther than that would blur it a second time. And at
/// least the spacing of the blurred pixels, or their grid would show.
fn smoothing_reach(motion: vec2<f32>, direction: vec2<f32>, stratum: f32) -> f32 {
    return abs(dot(motion, direction)) * stratum + 2.0;
}

/// How much a smoothing tap `distance` pixels away counts, given the reach at the center (see
/// `smoothing_reach`) and at the tap. On the same surface, the blur is smoothed as far as the
/// faster of the two reaches. Across an edge, only as far as the surface in front does: its blur
/// spreads over what is behind it. The edge of something slow in front of a fast background stays
/// sharp, and smoothing along the background's motion there would smear the two into each other.
fn smoothing_weight(center_reach: f32, tap_reach: f32, center_depth: f32, tap_depth: f32, distance: f32) -> f32 {
    let tap_in_front = depth_in_front(center_depth, tap_depth);
    let front_reach = mix(center_reach, tap_reach, tap_in_front);
    let across_edge = abs(2.0 * tap_in_front - 1.0);
    return saturate(mix(max(center_reach, tap_reach), front_reach, across_edge) - distance);
}

/// One tap of the smoothing at half resolution: the blurred color, how the surface there moves, and
/// what is blurred over it if it is static: color, premultiplied by coverage in alpha.
struct SmoothHalfTap {
    blurred: vec3<f32>,
    motion: vec2<f32>,
    depth: f32,
    layer: vec4<f32>,
    static_weight: f32,
}

/// How much a static tap tells about what is blurred over a static center: nothing if it is in front
/// of it. What passes between the two is hidden behind the tap, which then has no blur over it, and
/// counting that would let the sharp background through as a dark line around the tap's surface.
fn not_in_front(center_depth: f32, tap_depth: f32) -> f32 {
    return saturate(2.0 - 2.0 * depth_in_front(center_depth, tap_depth));
}

/// With `whole_texel`, reads the nearest blurred pixel instead of interpolating. A static center
/// needs that to tell surfaces apart (see `not_in_front`): halfway between two, the blur is a mix of
/// both. Something moving is blurred anyway, and there interpolating leaves less noise.
fn smooth_half_tap(position: vec2<i32>, whole_texel: bool, half_size: vec2<i32>) -> SmoothHalfTap {
    let snapped = (position + RES_SCALE / 2) / RES_SCALE * RES_SCALE;
    let q = clamp(select(position, snapped, whole_texel), vec2(0), (half_size - 1) * RES_SCALE);
    let q_prepared = textureLoad(prepared, q, 0);
    let uv = (vec2<f32>(q) / f32(RES_SCALE) + 0.5) / vec2<f32>(half_size);
    let tap = textureSampleLevel(half_resolution_blur, linear_sampler, uv, 0.0);
    var result: SmoothHalfTap;
    result.blurred = tap.rgb;
    result.motion = q_prepared.xy;
    result.depth = q_prepared.z;
    let sharp = textureLoad(screen_texture, q, 0).rgb;
    result.layer = vec4(max(tap.rgb - (1.0 - tap.a) * sharp, vec3(0.0)), tap.a);
    result.static_weight = saturate(1.5 - length(q_prepared.xy));
    return result;
}

/// The path that the smoothing follows: its direction (xy), one stratum of the gather's samples
/// along it in pixels (z), and its curvature (w).
///
/// A pixel whose own blur is longer than a stratum along the dominant velocity is blurred along its
/// own path, so it is smoothed along that. The dominant velocity can belong to something else. Other
/// pixels mostly show the blur of something faster passing over them, which follows the dominant
/// velocity.
fn smoothing_path(
    center: vec4<f32>,
    v_max: vec2<f32>,
    v_max_length: f32,
    curvature: f32,
    n: f32,
) -> vec4<f32> {
    let tile_step = 4.0 * v_max_length / n;
    let own_length = length(center.xy);
    // Without velocity history, the curvature is zero.
    return select(
        vec4(v_max / max(v_max_length, 1e-6), tile_step, curvature),
        vec4(center.xy / max(own_length, 1e-6), 4.0 * own_length / n, center.w),
        own_length - 0.5 >= tile_step,
    );
}

/// The two points `distance` pixels ahead (xy) and behind (zw) along a `smoothing_path`, relative
/// to its pixel. A stratum is a small part of the blur, over which the arc is close to a parabola.
fn smoothing_offsets(path: vec4<f32>, distance: f32) -> vec4<f32> {
    let along = path.xy * distance;
    let bend = vec2(-path.y, path.x) * (0.5 * path.w * distance * distance);
    return vec4(bend + along, bend - along);
}

/// Smooths the full resolution blur.
@fragment
fn smooth_full(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(position.xy);
    let center_color = textureLoad(screen_texture, p, 0);
    let tile_count = vec2<i32>(textureDimensions(neighbor_max_velocity));
    if length(textureLoad(neighbor_max_velocity, min(p / TILE_SIZE, tile_count - 1), 0).xy) < 0.5 {
        // Nothing nearby moves: keep the full resolution pixel.
        return center_color;
    }

    let screen_size = vec2<i32>(textureDimensions(screen_texture));
    let center = textureLoad(prepared, p, 0);

    {
        // The gather pass jitters its samples by up to one step along the blur, which turns
        // banding into noise. Neighbors along the direction of motion sampled at other offsets, so
        // averaging them over one step integrates the blur between the samples instead.
        let tile = min(p / TILE_SIZE, tile_count - 1);
        let tile_motion = tile_motion_at(textureLoad(neighbor_max_velocity, tile, 0), tile, p);
        let v_max = tile_motion.xy;
        let v_max_length = length(v_max);
        let n = f32(gather_sample_count(v_max_length));
        let path = smoothing_path(center, v_max, v_max_length, tile_motion.z, n);
        // The width of one stratum of the gather's samples.
        let sample_step = path.z;
        if sample_step < 1.5 {
            return textureLoad(half_resolution_blur, p, 0);
        }
        var smooth_blurred = vec3(0.0);
        var smooth_weight = 0.0;
        // The blur added over static neighbors, from static neighbors only: subtracting the sharp
        // color of a moving neighbor (a bright projectile) would leave a dark gap around it.
        var smooth_added = vec3(0.0);
        var smooth_added_weight = 0.0;
        let radius = sample_step;
        let stratum = 4.0 / n;
        let center_reach = smoothing_reach(center.xy, path.xy, stratum);
        let taps = clamp(i32(radius / 3.0), 2, SMOOTH_TAPS);
        for (var i = 0; i <= taps; i++) {
            let t = f32(i) / f32(taps);
            let tent = 1.0 - t * 0.5;
            let offsets = vec4<i32>(round(smoothing_offsets(path, t * radius)));
            let q_plus = clamp(p + offsets.xy, vec2(0), screen_size - 1);
            let q_minus = clamp(p + offsets.zw, vec2(0), screen_size - 1);
            let blurred_plus = textureLoad(half_resolution_blur, q_plus, 0).rgb;
            let blurred_minus = textureLoad(half_resolution_blur, q_minus, 0).rgb;
            // Taps come in mirrored pairs (the center counts once).
            let pair = select(1.0, 0.5, i == 0);
            // The blurred image is smoothed across silhouettes too: the gather already blends the
            // two sides continuously, and smoothing each side on its own would pull them apart. How
            // far depends on what is in front: see `smoothing_weight`.
            let prepared_plus = textureLoad(prepared, q_plus, 0);
            let prepared_minus = textureLoad(prepared, q_minus, 0);
            let plus_weight = smoothing_weight(center_reach, smoothing_reach(prepared_plus.xy, path.xy, stratum),
                center.z, prepared_plus.z, t * radius);
            let minus_weight = smoothing_weight(center_reach, smoothing_reach(prepared_minus.xy, path.xy, stratum),
                center.z, prepared_minus.z, t * radius);
            smooth_blurred += (blurred_plus * plus_weight + blurred_minus * minus_weight) * (tent * pair);
            smooth_weight += (plus_weight + minus_weight) * (tent * pair);
            // The blur added over static pixels only comes from static pixels on the same surface.
            // A pair counts only as much as its weaker tap, so that the window stays centered at a
            // silhouette: averaging only the taps on the outer side, where the blur fades, would
            // make it fainter right next to the object.
            let added_plus = added_tap_weight(q_plus, sample_step);
            let added_minus = added_tap_weight(q_minus, sample_step);
            let added_weight = tent * pair * min(added_plus, added_minus);
            smooth_added += (added_blur(blurred_plus, textureLoad(screen_texture, q_plus, 0).rgb,
                center_color.rgb)
                + added_blur(blurred_minus, textureLoad(screen_texture, q_minus, 0).rgb,
                center_color.rgb)) * added_weight;
            smooth_added_weight += 2.0 * added_weight;
        }
        smooth_blurred /= smooth_weight;
        // A pixel that barely moves keeps its own detail, and only the blur added over it from
        // elsewhere is smoothed.
        let smooth_keep_detail = saturate(1.5 - length(center.xy));
        let smooth_color = mix(
            smooth_blurred,
            center_color.rgb + smooth_added / max(smooth_added_weight, 1e-6),
            smooth_keep_detail,
        );
        return vec4(max(smooth_color, vec3(0.0)), center_color.a);
    }
}

/// The finished blur at half resolution. A moving pixel shows `blurred`. A static one keeps its own
/// full resolution detail under `layer`, which is what is blurred over it, so upscaling it is only
/// blending that layer over the image.
struct SmoothedBlur {
    /// The blurred color, and in alpha how much `layer` is known: not inside something moving.
    @location(0) blurred: vec4<f32>,
    /// Color, premultiplied by coverage in alpha, and both by how much they are known.
    @location(1) layer: vec4<f32>,
}

/// Smooths the half resolution blur along the motion, at half resolution. The gather jitters its
/// samples by up to one stratum along the blur, so averaging neighbors over one stratum integrates
/// the blur between samples.
@fragment
fn smooth_half(@builtin(position) position: vec4<f32>) -> SmoothedBlur {
    let screen_size = vec2<i32>(textureDimensions(screen_texture));
    let half_size = vec2<i32>(textureDimensions(half_resolution_blur));
    // The full resolution pixel that the gather blurred.
    let p = min(vec2<i32>(position.xy) * RES_SCALE, screen_size - 1);
    let gathered = textureLoad(half_resolution_blur, vec2<i32>(position.xy), 0);
    let tile_count = vec2<i32>(textureDimensions(neighbor_max_velocity));
    let tile = min(p / TILE_SIZE, tile_count - 1);
    let tile_data = textureLoad(neighbor_max_velocity, tile, 0);
    if length(tile_data.xy) < 0.5 {
        return SmoothedBlur(vec4(gathered.rgb, 1.0), vec4(0.0));
    }

    let center = textureLoad(prepared, p, 0);
    let center_sharp = textureLoad(screen_texture, p, 0).rgb;
    let center_static = saturate(1.5 - length(center.xy));
    let tile_motion = tile_motion_at(tile_data, tile, p);
    let v_max_length = length(tile_motion.xy);
    let n = f32(gather_sample_count(v_max_length));
    let path = smoothing_path(center, tile_motion.xy, v_max_length, tile_motion.z, n);

    // The center tap. The others come in mirrored pairs.
    var blurred = gathered.rgb;
    var blurred_weight = 1.0;
    var layer = vec4(max(gathered.rgb - (1.0 - gathered.a) * center_sharp, vec3(0.0)), gathered.a) * center_static;
    var layer_weight = center_static;
    // Static taps whose pair is not: next to something moving, all there is.
    var lone_layer = vec4(0.0);
    var lone_weight = 0.0;
    if path.z >= 1.5 {
        // Blurred pixels are RES_SCALE apart, so taps closer than that read the same ones. Taps
        // farther apart skip some, and the noise of the ones they skip stays in the image as grain.
        let radius = max(0.5 * path.z, f32(RES_SCALE));
        let stratum = 4.0 / n;
        let center_reach = smoothing_reach(center.xy, path.xy, stratum);
        let taps = clamp(i32(ceil(radius / f32(RES_SCALE))), 1, HALF_SMOOTH_TAPS);
        for (var i = 1; i <= taps; i++) {
            let distance = f32(i) / f32(taps) * radius;
            // Trapezoid rule: the two ends are one stratum apart, so they share a weight.
            let tent = select(1.0, 0.5, i == taps);
            let offsets = vec4<i32>(round(smoothing_offsets(path, distance)));
            // The two taps of the pair, written out rather than in a loop over an array: an array
            // indexed in a loop can end up in slow per-thread memory, which slows this whole pass,
            // even for pixels that never come here.
            let plus = smooth_half_tap(p + offsets.xy, center_static >= 0.5, half_size);
            let minus = smooth_half_tap(p + offsets.zw, center_static >= 0.5, half_size);
            // The blurred image is smoothed across silhouettes too: the gather already blends the
            // two sides continuously, and smoothing each side on its own would pull them apart. How
            // far depends on what is in front: see `smoothing_weight`.
            let plus_weight = tent * smoothing_weight(center_reach, smoothing_reach(plus.motion, path.xy, stratum),
                center.z, plus.depth, distance);
            let minus_weight = tent * smoothing_weight(center_reach, smoothing_reach(minus.motion, path.xy, stratum),
                center.z, minus.depth, distance);
            blurred += plus.blurred * plus_weight + minus.blurred * minus_weight;
            blurred_weight += plus_weight + minus_weight;
            // A pair counts only as much as its weaker tap, so that the window stays centered at a
            // silhouette.
            let plus_static = plus.static_weight * not_in_front(center.z, plus.depth);
            let minus_static = minus.static_weight * not_in_front(center.z, minus.depth);
            let pair_weight = tent * min(plus_static, minus_static);
            layer += (plus.layer + minus.layer) * pair_weight;
            layer_weight += 2.0 * pair_weight;
            lone_layer += (plus.layer * plus_static + minus.layer * minus_static) * tent;
            lone_weight += (plus_static + minus_static) * tent;
        }
    }
    if layer_weight < 1e-3 {
        layer = lone_layer;
        layer_weight = lone_weight;
    }
    let known = saturate(layer_weight);
    return SmoothedBlur(
        vec4(blurred / blurred_weight, known),
        layer * (known / max(layer_weight, 1e-6)),
    );
}

/// What is blurred over a static pixel: the smoothed layer, interpolated like the bilinear filter
/// does, but without the blurred pixels on something in front (see `not_in_front`).
fn layer_over(p: vec2<i32>, depth: f32) -> vec4<f32> {
    let half_size = vec2<i32>(textureDimensions(smoothed_layer));
    let screen_size = vec2<i32>(textureDimensions(screen_texture));
    let base = p / RES_SCALE;
    let f = vec2<f32>(p - base * RES_SCALE) / f32(RES_SCALE);
    var sum = vec4(0.0);
    var known = 0.0;
    for (var i = 0; i < 4; i++) {
        let corner = vec2(i & 1, i >> 1u);
        let q = min(base + corner, half_size - 1);
        let share = mix(1.0 - f, f, vec2<f32>(corner));
        let q_depth = textureLoad(prepared, min(q * RES_SCALE, screen_size - 1), 0).z;
        // Never quite zero, for a pixel with something in front on all sides.
        let weight = share.x * share.y * (not_in_front(depth, q_depth) + 1e-3);
        sum += textureLoad(smoothed_layer, q, 0) * weight;
        known += textureLoad(half_resolution_blur, q, 0).a * weight;
    }
    return sum / max(known, 1e-6);
}

/// Fills in the full resolution image: the half resolution blur, upscaled by the bilinear filter.
@fragment
fn upscale(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(position.xy);
    let sharp = textureLoad(screen_texture, p, 0);
    let tile_count = vec2<i32>(textureDimensions(neighbor_max_velocity));
    if length(textureLoad(neighbor_max_velocity, min(p / TILE_SIZE, tile_count - 1), 0).xy) < 0.5 {
        // Nothing nearby moves: keep the full resolution pixel.
        return sharp;
    }
    // Blurred pixel `q` sits at full resolution pixel `q * RES_SCALE`, which puts this pixel at
    // `p / RES_SCALE` in blurred texels.
    let uv = (vec2<f32>(p) / f32(RES_SCALE) + 0.5) / vec2<f32>(textureDimensions(half_resolution_blur));
    let blurred = textureSampleLevel(half_resolution_blur, linear_sampler, uv, 0.0);
    let center = textureLoad(prepared, p, 0);
    let keep_detail = saturate(1.5 - length(center.xy));
    if keep_detail == 0.0 || blurred.a <= 1e-3 {
        return vec4(max(blurred.rgb, vec3(0.0)), sharp.a);
    }
    let layer = layer_over(p, center.z);
    let over = sharp.rgb * (1.0 - layer.a) + layer.rgb;
    return vec4(max(mix(blurred.rgb, over, keep_detail), vec3(0.0)), sharp.a);
}
