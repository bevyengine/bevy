//! Estimates how the paths of points curve, from where they were in earlier frames.

import package::motion_blur::{
    bindings::{history, history_output, motion_vectors, previous_view, turns_output, view},
    common::{
        CurvedVelocity, F16_MAX, TILE_SIZE, complex_div, complex_mul, cross_2d, depth_encoding,
        encode_depth, half_exposure, in_viewport, perpendicular, same_surface_tolerance,
        screen_position, view_depth_encoding, view_position,
    },
    motion::{pixel_linear_depth, pixel_motion},
};

/// In pixels. Shorter motion has no reliable direction.
const MIN_MOTION: f32 = 0.5;
/// The speed on screen of a point turning steadily varies threefold around a circle seen at 70
/// degrees.
const MIN_SPEED_CHANGE: f32 = 0.3;
const MAX_SPEED_CHANGE: f32 = 3.3;
/// In pixels. Closer neighbors magnify the rounding of motion vectors, while farther ones are more
/// often off the surface.
const NEIGHBOR_DISTANCE: i32 = 8;
/// Change of depth per distance across the screen. A disc tilted by 70 degrees needs 2.7.
const MAX_TURNING_DEPTH_SLOPE: f32 = 4.0;

/// A point turning steadily moves on a circle, which the camera sees as an ellipse. Its offset from
/// the pixel, for `s` from -1 to 1 across the exposure and a turn of `theta` in half of that, is
/// `velocity sin(theta s) / theta + acceleration (1 - cos(theta s)) / theta^2`.
struct Path {
    velocity: vec2<f32>,
    acceleration: vec2<f32>,
}

/// Solves the formula of `Path` for its ends, `ahead` at `s = 1` and `behind` at `s = -1`.
fn path_through(pixel: vec2<f32>, ahead: vec2<f32>, behind: vec2<f32>, theta: f32) -> Path {
    let half = sinc(0.5 * theta);
    return Path(
        (ahead - behind) * (0.5 / sinc(theta)),
        (ahead + behind - 2.0 * pixel) / (half * half),
    );
}

/// Reducing the ellipse to a circular arc is only wrong toward the ends of a long blur, while the
/// whole ellipse would take another full resolution texture.
fn path_curvature(path: Path) -> f32 {
    let speed = length(path.velocity);
    if speed > 1e-3 {
        let curvature = cross_2d(path.velocity, path.acceleration) / (speed * speed * speed);
        // Circles of less than a pixel look the same, and could overflow an `f16`.
        return clamp(curvature, -1.0, 1.0);
    }
    return 0.0;
}

fn sinc(x: f32) -> f32 {
    return select(sin(x) / x, 1.0 - x * x / 6.0, abs(x) < 1e-3);
}

/// Fitting every pixel in `prepare` instead took 0.2 ms longer at 1440p on an Apple M5, without
/// looking any better. Always using `path_from_neighbors` doubled the error on a fast spinning
/// disc.
@compute @workgroup_size(TILE_SIZE, TILE_SIZE, 1)
fn history_fit(@builtin(global_invocation_id) global_id: vec3<u32>) {
    if any(2u * global_id.xy >= textureDimensions(motion_vectors)) {
        return;
    }
    let coords = vec2<i32>(2u * global_id.xy);
    let current = pixel_motion(coords);
    let motion = current.on_screen;
    let last = last_history(coords, motion, current.linear_depth);
    // The scale can differ from the last frame's, which could overflow an `f16`.
    let last_depth = clamp(encode_depth(last.depth), -F16_MAX, F16_MAX);
    let depths = vec2(encode_depth(current.linear_depth), last_depth);
    textureStore(history_output, global_id.xy, vec4(motion, depths));

    let path = turning_path(coords, motion, current.linear_depth, last);
    let straight = motion * half_exposure();
    var turn = vec3(1.0, 0.0, 0.0);
    if dot(straight, straight) > 1e-12 {
        turn = vec3(complex_div(path.velocity, straight), path_curvature(path));
    }
    textureStore(turns_output, global_id.xy, vec4(turn, 0.0));
}

/// Depths are linear, zero if unknown, and negative where something in front hid the point.
struct PointHistory {
    motion: vec2<f32>,
    depth: f32,
    depth_before: f32,
}

fn has_history(last: PointHistory) -> bool {
    return last.depth > 0.0;
}

fn load_history(texel: vec2<i32>, last_depth_scale: f32) -> PointHistory {
    let stored = textureLoad(history, texel, 0);
    return PointHistory(stored.xy, stored.z / last_depth_scale, stored.w / last_depth_scale);
}

fn is_same_moving_surface(
    last: PointHistory,
    linear_depth: f32,
    last_pixel: vec2<i32>,
    max_turning_depth_change: f32,
    speed: f32,
) -> bool {
    let depth_change = abs(last.depth - linear_depth);
    let last_speed = length(last.motion);
    let tolerance = same_surface_tolerance(linear_depth);
    if last_speed < MIN_MOTION {
        return false;
    }
    if depth_change <= tolerance {
        return true;
    }
    // Speed tells a point turning toward the camera from other surfaces near it.
    if depth_change > tolerance + max_turning_depth_change
        || last_speed <= MIN_SPEED_CHANGE * speed
        || last_speed >= MAX_SPEED_CHANGE * speed {
        return false;
    }
    // A texel in front of what is rendered there now belongs to something that has moved on.
    return pixel_linear_depth(last_pixel) - last.depth <= tolerance;
}

fn last_history(coords: vec2<i32>, motion: vec2<f32>, linear_depth: f32) -> PointHistory {
    let last_pixel = vec2<i32>(floor(vec2<f32>(coords) + 0.5 - motion));
    let speed = length(motion);
    let unknown = PointHistory(vec2(0.0), 0.0, 0.0);
    if speed < MIN_MOTION || !in_viewport(last_pixel) {
        return unknown;
    }
    let z = -(linear_depth + view_depth_encoding().origin);
    let w = view.clip_from_view[2].w * z + view.clip_from_view[3].w;
    let pixel_height = 2.0 * w / (view.clip_from_view[1].y * view.viewport.w);
    let max_turning_depth_change = MAX_TURNING_DEPTH_SLOPE * speed * pixel_height;
    let size = vec2<i32>(textureDimensions(history));
    let texel = min(last_pixel / 2, size - 1);
    let last_depth_scale =
        depth_encoding(previous_view.view_from_clip, previous_view.clip_from_view).scale;
    let last = load_history(texel, last_depth_scale);
    if is_same_moving_surface(last, linear_depth, last_pixel, max_turning_depth_change, speed) {
        return last;
    }
    // At a silhouette, the point can land just outside its last outline, which would leave a dotted
    // line across the blur of spinning blades.
    for (var i = 0; i < 8; i++) {
        let offsets = array<vec2<i32>, 8>(
            vec2(1, 0), vec2(-1, 0), vec2(0, 1), vec2(0, -1),
            vec2(1, 1), vec2(-1, 1), vec2(1, -1), vec2(-1, -1),
        );
        let neighbor =
            load_history(clamp(texel + offsets[i], vec2(0), size - 1), last_depth_scale);
        if is_same_moving_surface(
            neighbor,
            linear_depth,
            last_pixel,
            max_turning_depth_change,
            speed,
        ) {
            return neighbor;
        }
    }
    let hidden = has_history(last)
        && last.depth < linear_depth - same_surface_tolerance(linear_depth);
    if hidden {
        return PointHistory(vec2(0.0), -linear_depth, 0.0);
    }
    return unknown;
}

/// A motion vector is the chord of the last frame's path, so it lags by half a frame's turn and is
/// shorter than the arc.
fn motion_along_arc(motion: vec2<f32>, last: PointHistory) -> CurvedVelocity {
    if !has_history(last) {
        return CurvedVelocity(motion, 0.0);
    }
    let turn = atan2(cross_2d(last.motion, motion), dot(last.motion, motion));
    // Chords of very different lengths are from different surfaces. Without a limit on their turn,
    // the wheels of a passing car get a dark swirl.
    let ratio = length(last.motion) / length(motion);
    let plausible = smoothstep(0.55, 0.8, min(ratio, 1.0 / ratio));
    // 15 degrees, and a little over a right angle, which is no limit.
    let limit = mix(0.26, 1.58, plausible);
    let half_turn = clamp(0.5 * turn, -limit, limit);
    // A chord that subtends `turn` is `2 r sin(turn / 2)` long, and its arc `r turn`.
    let stretch = select(1.0, half_turn / sin(half_turn), abs(half_turn) > 1e-3);
    return CurvedVelocity(
        complex_mul(vec2(cos(half_turn), sin(half_turn)), motion) * stretch,
        2.0 * sin(half_turn) / length(motion),
    );
}

/// Something that bounced has the same two motion vectors as something spinning fast, but on a
/// spinning surface, motion also varies from place to place, as much as it changed over time.
/// Compared in this frame, because something else can be at the last position by now.
fn curve_confidence(
    coords: vec2<i32>,
    motion: vec2<f32>,
    linear_depth: f32,
    last_motion: vec2<f32>,
) -> f32 {
    let cos_turn = dot(last_motion, motion)
        / max(length(last_motion) * length(motion), 1e-6);
    // Things also curve gently without spinning, so only sharp turns need the surface to agree.
    // Gone by 60 degrees, since many bounces turn motion by about 90.
    let gentle = smoothstep(0.5, 0.98, cos_turn);
    if gentle >= 1.0 {
        return 1.0;
    }
    let step_x = step_on_surface(coords, vec2(NEIGHBOR_DISTANCE, 0), linear_depth);
    let step_y = step_on_surface(coords, vec2(0, NEIGHBOR_DISTANCE), linear_depth);
    if all(step_x == vec2(0)) || all(step_y == vec2(0)) {
        return gentle;
    }
    let change = (pixel_motion(coords + step_x).on_screen - motion) * (motion.x / f32(step_x.x))
        + (pixel_motion(coords + step_y).on_screen - motion) * (motion.y / f32(step_y.y));
    let spinning = smoothstep(0.25, 0.75, length(change) / max(length(last_motion - motion), 1e-6));
    return mix(gentle, 1.0, spinning);
}

fn turning_path(
    coords: vec2<i32>,
    motion: vec2<f32>,
    linear_depth: f32,
    last: PointHistory,
) -> Path {
    let curved = curved_path(coords, motion, linear_depth, last);
    if !has_history(last) {
        return curved;
    }
    let confidence = curve_confidence(coords, motion, linear_depth, last.motion);
    let velocity = mix(motion * half_exposure(), curved.velocity, confidence);
    return Path(velocity, curved.acceleration * confidence);
}

fn curved_path(
    coords: vec2<i32>,
    motion: vec2<f32>,
    linear_depth: f32,
    last: PointHistory,
) -> Path {
    let along_arc = motion_along_arc(motion, last);
    let velocity = along_arc.velocity * half_exposure();
    let theta = along_arc.curvature * length(velocity);
    let screen_circle = Path(velocity, perpendicular(velocity) * theta);
    // Below about a degree to each side, an ellipse hardly differs from this circle.
    if has_history(last) && last.depth_before > 0.0 && abs(theta) > 0.02 {
        let pixel = vec2<f32>(coords) + 0.5;
        let p0 = view_position(pixel, linear_depth);
        let p1 = view_position(pixel - motion, last.depth);
        let p2 = view_position(pixel - motion - last.motion, last.depth_before);
        return circle_in_view_space(pixel, motion, p0, p1, p2, screen_circle);
    }
    // Not where the history is missing for other reasons: a wheel spinning too fast for its motion
    // vectors to follow would get a wrong turn from them.
    let uncovered = last.depth < 0.0 || (has_history(last) && last.depth_before < 0.0);
    if uncovered {
        return path_from_neighbors(coords, motion, linear_depth, screen_circle);
    }
    return screen_circle;
}

/// Without this, a spinning wheel smears past its rim just after something passes in front of it.
/// Assumes that the surface turns steadily, within its own plane.
fn path_from_neighbors(
    coords: vec2<i32>,
    motion: vec2<f32>,
    linear_depth: f32,
    fallback: Path,
) -> Path {
    let step_x = step_on_surface(coords, vec2(NEIGHBOR_DISTANCE, 0), linear_depth);
    let step_y = step_on_surface(coords, vec2(0, NEIGHBOR_DISTANCE), linear_depth);
    if all(step_x == vec2(0)) || all(step_y == vec2(0)) {
        return fallback;
    }
    let pixel = vec2<f32>(coords) + 0.5;
    let pixel_x = pixel + vec2<f32>(step_x);
    let pixel_y = pixel + vec2<f32>(step_y);
    let p0 = view_position(pixel, linear_depth);
    let edge_x = view_position(pixel_x, pixel_linear_depth(coords + step_x)) - p0;
    let edge_y = view_position(pixel_y, pixel_linear_depth(coords + step_y)) - p0;
    let normal = normalize(cross(edge_x, edge_y));
    let p1 = intersect_pixel_ray_with_plane(pixel - motion, p0, normal);
    let motion_x = pixel_motion(coords + step_x).on_screen;
    let motion_y = pixel_motion(coords + step_y).on_screen;
    let last_edge_x = intersect_pixel_ray_with_plane(pixel_x - motion_x, p0, normal) - p1;
    let last_edge_y = intersect_pixel_ray_with_plane(pixel_y - motion_y, p0, normal) - p1;
    let turn_x = angle_around(normal, last_edge_x, edge_x);
    let turn_y = angle_around(normal, last_edge_y, edge_y);
    let stretch_x = length(last_edge_x) / length(edge_x);
    let stretch_y = length(last_edge_y) / length(edge_y);
    let mismatch = max(abs(turn_x - turn_y), max(abs(stretch_x - 1.0), abs(stretch_y - 1.0)));
    // An `f16` rounds by up to 1 / 2048 of its value, which looks like a turn for very fast motion.
    let rounding = 2.0 * length(motion) / (2048.0 * f32(NEIGHBOR_DISTANCE));
    let weight = 1.0 - smoothstep(0.05, 0.1, max(mismatch, rounding));
    // Negated so that NaN, from a plane as far away as the sky, falls back.
    if !(weight > 0.0) {
        return fallback;
    }
    let turn = 0.5 * (turn_x + turn_y);
    let chord = p0 - p1;
    let last_chord = chord * cos(turn) - cross(normal, chord) * sin(turn);
    let path = circle_in_view_space(pixel, motion, p0, p1, p1 - last_chord, fallback);
    return Path(
        mix(fallback.velocity, path.velocity, weight),
        mix(fallback.acceleration, path.acceleration, weight),
    );
}

fn intersect_pixel_ray_with_plane(
    pixel: vec2<f32>,
    plane_origin: vec3<f32>,
    normal: vec3<f32>,
) -> vec3<f32> {
    let start = view_position(pixel, 1.0);
    let along = view_position(pixel, 2.0) - start;
    return start + along * (dot(normal, plane_origin - start) / dot(normal, along));
}

fn angle_around(axis: vec3<f32>, before: vec3<f32>, after: vec3<f32>) -> f32 {
    return atan2(dot(cross(before, after), axis), dot(before, after));
}

/// Following a circle on screen instead smears wheels and discs seen at an angle past their rims.
fn circle_in_view_space(
    pixel: vec2<f32>,
    motion: vec2<f32>,
    position: vec3<f32>,
    last_position: vec3<f32>,
    position_before_last: vec3<f32>,
    fallback: Path,
) -> Path {
    // In units of one side of the triangle: `to_center` involves its fifth power, which would
    // overflow for something as far away as the sky.
    let unit = max(length(position_before_last - position), 1e-30);
    let e1 = (last_position - position) / unit;
    let e2 = (position_before_last - position) / unit;
    let normal = cross(e1, e2);
    let normal_squared = dot(normal, normal);
    if normal_squared <= 1e-6 * dot(e1, e1) * dot(e2, e2) {
        return fallback;
    }
    let to_center = cross(dot(e1, e1) * e2 - dot(e2, e2) * e1, normal) / (2.0 * normal_squared);
    let center = position + to_center * unit;
    let r1 = e1 - to_center;
    let r2 = e2 - to_center;
    let turned = cross(r1, -to_center);
    let axis = turned / max(length(turned), 1e-30);
    let turn = angle_around(axis, r1, -to_center);
    let ratio = angle_around(axis, r2, r1) / max(turn, 1e-6);
    let theta = turn * half_exposure();
    // With limits of 0.67 and 1.5, circles through the depth of something that passed in front
    // still smeared a wheel past its rim. Negated so that NaN also falls back.
    if !(ratio > 0.8 && ratio < 1.25 && theta > 1e-3) {
        return fallback;
    }
    let r0 = position - center;
    let side = cross(axis, r0);
    let ahead = screen_position(center + r0 * cos(theta) + side * sin(theta));
    let behind = screen_position(center + r0 * cos(theta) - side * sin(theta));
    if ahead.clip_w <= 0.0 || behind.clip_w <= 0.0 {
        return fallback;
    }
    let path = path_through(pixel, ahead.pixel, behind.pixel, theta);
    // Depths from the wrong surface can put the circle anywhere, so its path has to resemble the
    // motion vector. On a tilted circle, a steady turn can head away from the last chord: without
    // that exception, a disc tilted by 60 degrees smears past its rim from 106 degrees a frame.
    // With 0.02 instead of 0.05, discs break near 175.
    let steady = abs(ratio - 1.0) < 0.05;
    if similar_speed(path.velocity, motion) && (steady || dot(path.velocity, motion) > 0.0) {
        return path;
    }
    return fallback;
}

fn similar_speed(velocity: vec2<f32>, motion: vec2<f32>) -> bool {
    let expected = length(motion) * half_exposure();
    let speed = length(velocity);
    return speed > MIN_SPEED_CHANGE * expected && speed < MAX_SPEED_CHANGE * expected;
}

fn step_on_surface(coords: vec2<i32>, step: vec2<i32>, linear_depth: f32) -> vec2<i32> {
    let tolerance = same_surface_tolerance(linear_depth);
    for (var side = 1; side >= -1; side -= 2) {
        let neighbor = coords + step * side;
        if in_viewport(neighbor) && abs(pixel_linear_depth(neighbor) - linear_depth) <= tolerance {
            return step * side;
        }
    }
    return vec2(0);
}
