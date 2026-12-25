//! Fits the path of each 2x2 block's corner pixel from the history of the point under it, and
//! stores the history for the next frame. A separate half resolution pass, because this is too
//! expensive to run in `prepare` for every pixel.
//!
//! All of this uses motion as it is on screen, whatever the settings for camera motion, because it
//! finds where points were in earlier frames. `prepare` scales the result.

import bevy_render::view::{frag_coord_to_uv, ndc_to_uv, uv_to_ndc};
import package::motion_blur::{
    bindings::{history, history_output, motion_vectors, previous_view, turns_output, view},
    common::{
        F16_MAX, complex_mul, cross_2d, depth_encoding, encode_depth, half_exposure, in_viewport,
        perpendicular, same_surface_tolerance, view_depth_encoding,
    },
    motion::{pixel_depth, pixel_motion},
};

/// Motion over a frame shorter than this, in pixels, has no reliable direction.
const MIN_MOTION: f32 = 0.5;
/// How much the speed on screen of a point turning steadily can change in a frame. It varies
/// threefold around a circle seen at 70 degrees.
const MIN_SPEED_CHANGE: f32 = 0.3;
const MAX_SPEED_CHANGE: f32 = 3.3;

/// The path that a pixel's point sweeps over the blur, `s` from -1 to 1 across the exposure:
/// `velocity sin(theta s) / theta + acceleration (1 - cos(theta s)) / theta^2`. A point turning
/// steadily about an axis moves on a circle, which the camera sees as an ellipse: this is that
/// ellipse's arc through the pixel, where the point turns by `theta` in half the exposure.
struct Path {
    /// The velocity at the pixel.
    velocity: vec2<f32>,
    /// How the velocity changes with `s`: zero on a straight line, and
    /// `perpendicular(velocity) * theta` on a circle on screen.
    acceleration: vec2<f32>,
}

/// The path that turns by `theta` to each side of `pixel`, and ends at `ahead` and `behind`.
fn path_through(pixel: vec2<f32>, ahead: vec2<f32>, behind: vec2<f32>, theta: f32) -> Path {
    let half = sinc(0.5 * theta);
    return Path(
        (ahead - behind) * (0.5 / sinc(theta)),
        (ahead + behind - 2.0 * pixel) / (half * half),
    );
}

/// How fast a path turns at the pixel, in radians per pixel along it, toward
/// `perpendicular(path.velocity)`. This is all that the later passes know of its shape: they follow
/// a circular arc, which differs from an ellipse only toward the ends of a long blur. More would
/// take another full resolution texture.
fn path_curvature(path: Path) -> f32 {
    let speed = length(path.velocity);
    if speed > 1e-3 {
        let curvature = cross_2d(path.velocity, path.acceleration) / (speed * speed * speed);
        // Circles of less than a pixel look the same, and could overflow an `f16`.
        return clamp(curvature, -1.0, 1.0);
    }
    return 0.0;
}

/// `sin(x) / x`, and 1 at zero.
fn sinc(x: f32) -> f32 {
    return select(sin(x) / x, 1.0 - x * x / 6.0, abs(x) < 1e-3);
}

@compute @workgroup_size(16, 16, 1)
fn history_fit(@builtin(global_invocation_id) global_id: vec3<u32>) {
    if any(2u * global_id.xy >= textureDimensions(motion_vectors)) {
        return;
    }
    let coords = vec2<i32>(2u * global_id.xy);
    let current = pixel_motion(coords);
    let motion = current.on_screen;
    let last = last_history(coords, motion, current.linear_depth);
    // The scale can differ from the last frame's, which could take the sky past the largest `f16`.
    let last_depth = min(encode_depth(last.depth), F16_MAX);
    let depths = vec2(encode_depth(current.linear_depth), last_depth);
    textureStore(history_output, global_id.xy, vec4(motion, depths));

    let path = turning_path(coords, motion, current.linear_depth, last);
    let straight = motion * half_exposure();
    let length_squared = dot(straight, straight);
    var turn = vec3(1.0, 0.0, 0.0);
    if length_squared > 1e-12 {
        // `path.velocity / straight`, as complex numbers.
        let ratio = vec2(dot(path.velocity, straight), cross_2d(straight, path.velocity));
        turn = vec3(ratio / length_squared, path_curvature(path));
    }
    textureStore(turns_output, global_id.xy, vec4(turn, 0.0));
}

/// The history of the point under a pixel. Depths are linear, zero if unknown, and negative if the
/// point was hidden or off screen.
struct PointHistory {
    /// Its motion over the last frame.
    motion: vec2<f32>,
    /// Its depth a frame ago.
    depth: f32,
    /// Its depth two frames ago.
    depth_before: f32,
}

/// Whether the point was visible a frame ago.
fn has_history(last: PointHistory) -> bool {
    return last.depth > 0.0;
}

fn load_history(texel: vec2<i32>) -> PointHistory {
    let stored = textureLoad(history, texel, 0);
    // With a tilted near plane, the scale changes as the camera moves.
    let scale = depth_encoding(previous_view.view_from_clip, previous_view.clip_from_view).scale;
    return PointHistory(stored.xy, stored.z / scale, stored.w / scale);
}

/// Whether a texel of the velocity history is on the surface at `linear_depth`, and moved far
/// enough to have a direction. `source` is the pixel that the point was at a frame ago, `reach` how
/// far its depth can have changed, and `speed` how far it moved.
fn same_surface(
    last: PointHistory,
    linear_depth: f32,
    source: vec2<i32>,
    reach: f32,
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
    // A larger change of depth takes a similar speed, which tells a point turning toward the camera
    // from other surfaces near it.
    if depth_change > tolerance + reach
        || last_speed <= MIN_SPEED_CHANGE * speed
        || last_speed >= MAX_SPEED_CHANGE * speed {
        return false;
    }
    // Nor can the texel be in front of what is rendered there now: then it belongs to something
    // that has moved on, while a wheel's points move but its surface stays put.
    return pixel_depth(source) - last.depth <= tolerance;
}

/// The history of the point under a pixel, from where it was a frame ago.
fn last_history(coords: vec2<i32>, motion: vec2<f32>, linear_depth: f32) -> PointHistory {
    let source = vec2<i32>(floor(vec2<f32>(coords) + 0.5 - motion));
    let speed = length(motion);
    let unknown = PointHistory(vec2(0.0), 0.0, 0.0);
    let out_of_sight = PointHistory(vec2(0.0), -linear_depth, 0.0);
    if speed < MIN_MOTION {
        return unknown;
    }
    if !in_viewport(source) {
        return out_of_sight;
    }
    // Things turning toward the camera change depth by more than a fixed tolerance allows, so allow
    // for four times as much motion in depth as across the screen. The size of a pixel at this
    // depth is `w` over the projection's vertical scale, across half the viewport's height.
    let z = -(linear_depth + view_depth_encoding().origin);
    let w = view.clip_from_view[2].w * z + view.clip_from_view[3].w;
    let reach = 4.0 * speed * 2.0 * w / (view.clip_from_view[1].y * view.viewport.w);
    let size = vec2<i32>(textureDimensions(history));
    let texel = min(source / 2, size - 1);
    let last = load_history(texel);
    if same_surface(last, linear_depth, source, reach, speed) {
        return last;
    }
    // At a silhouette, the point can land just outside its outline a frame ago. Use a neighbor on
    // the same surface: these are often the fastest pixels, whose direction spreads to every tile
    // that they reach.
    for (var i = 0; i < 8; i++) {
        let offsets = array<vec2<i32>, 8>(
            vec2(1, 0), vec2(-1, 0), vec2(0, 1), vec2(0, -1),
            vec2(1, 1), vec2(-1, 1), vec2(1, -1), vec2(-1, -1),
        );
        let neighbor = load_history(clamp(texel + offsets[i], vec2(0), size - 1));
        if same_surface(neighbor, linear_depth, source, reach, speed) {
            return neighbor;
        }
    }
    let hidden = has_history(last)
        && last.depth < linear_depth - same_surface_tolerance(linear_depth);
    if hidden {
        return out_of_sight;
    }
    return unknown;
}

/// Turns a motion vector to point along the motion now (xy), with its curvature (z). A motion
/// vector is the chord of the last frame's path, so it lags by half a frame's turn, and is shorter
/// than the arc. The turn is known from the chord before it.
fn centered_motion(motion: vec2<f32>, last: PointHistory) -> vec3<f32> {
    if !has_history(last) {
        return vec3(motion, 0.0);
    }
    let turn = atan2(cross_2d(last.motion, motion), dot(last.motion, motion));
    // A point turning steadily moves about as far each frame. Chords of very different lengths are
    // a bad match, so trust only a small turn from them, at most 15 degrees.
    let ratio = length(last.motion) / length(motion);
    let plausible = smoothstep(0.55, 0.8, min(ratio, 1.0 / ratio));
    let limit = mix(0.26, 1.58, plausible);
    let half_turn = clamp(0.5 * turn, -limit, limit);
    // A chord that subtends `turn` is `2 r sin(turn / 2)` long, and its arc `r turn`.
    let stretch = select(1.0, half_turn / sin(half_turn), abs(half_turn) > 1e-3);
    return vec3(
        complex_mul(vec2(cos(half_turn), sin(half_turn)), motion) * stretch,
        2.0 * sin(half_turn) / length(motion),
    );
}

/// A point in view space, from its position in pixels and its linear depth.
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

/// Where a point in view space lands on screen in pixels (xy), and its clip space `w` (z).
fn screen_position(position: vec3<f32>) -> vec3<f32> {
    let clip = view.clip_from_view * vec4(position, 1.0);
    return vec3(ndc_to_uv(clip.xy / clip.w) * view.viewport.zw + view.viewport.xy, clip.w);
}

/// How much to trust the curve through a point's last positions. Something that bounced has the
/// same two motion vectors as something spinning fast, but on a spinning surface, motion also
/// varies from place to place, by as much as it changed over time. This compares the two, using
/// this frame's neighbors, because something else can be at the last position by now.
fn curve_weight(coords: vec2<i32>, motion: vec2<f32>, linear_depth: f32, last: vec2<f32>) -> f32 {
    let cos_turn = dot(last, motion) / max(length(last) * length(motion), 1e-6);
    // Things also curve gently without spinning, so only sharp turns need the surface to agree.
    // Gone by 60 degrees, since bounces turn motion by about 90. Blended, to avoid popping.
    let gentle = smoothstep(0.5, 0.98, cos_turn);
    if gentle >= 1.0 {
        return 1.0;
    }
    let step_x = surface_neighbor(coords, vec2(2, 0), linear_depth);
    let step_y = surface_neighbor(coords, vec2(0, 2), linear_depth);
    if all(step_x == vec2(0)) || all(step_y == vec2(0)) {
        // Too thin to tell: trust the curve, for the sake of spokes and blades.
        return 1.0;
    }
    let change = (pixel_motion(coords + step_x).on_screen - motion) * (motion.x / f32(step_x.x))
        + (pixel_motion(coords + step_y).on_screen - motion) * (motion.y / f32(step_y.y));
    let spinning = smoothstep(0.25, 0.75, length(change) / max(length(last - motion), 1e-6));
    return mix(gentle, 1.0, spinning);
}

/// The path of a pixel over the exposure, from the history of the point under it.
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
    // The motion vector is measured and the curve is a guess, so only leave it with good reason.
    let weight = curve_weight(coords, motion, linear_depth, last.motion);
    let velocity = mix(motion * half_exposure(), curved.velocity, weight);
    return Path(velocity, curved.acceleration * weight);
}

/// The path if the point follows a curve through its last positions.
fn curved_path(
    coords: vec2<i32>,
    motion: vec2<f32>,
    linear_depth: f32,
    last: PointHistory,
) -> Path {
    // A circle on screen, from the turn between the last two motion vectors.
    let centered = centered_motion(motion, last);
    let a = centered.xy * half_exposure();
    let theta = centered.z * length(a);
    let screen_circle = Path(a, perpendicular(a) * theta);
    // Most moving pixels turn by about a degree or less to each side, where an ellipse hardly
    // differs from this circle.
    if has_history(last) && last.depth_before > 0.0 && abs(theta) > 0.02 {
        return circle_path(vec2<f32>(coords) + 0.5, motion, linear_depth, last, screen_circle);
    }
    // Not where the history is missing for other reasons: a wheel spinning too fast for its motion
    // vectors to follow loses it every frame, and its turn from them would be wrong.
    let uncovered = last.depth < 0.0 || (has_history(last) && last.depth_before < 0.0);
    if uncovered {
        return uncovered_path(coords, motion, linear_depth, screen_circle);
    }
    return screen_circle;
}

/// The angle from `before` to `after`, counterclockwise around `axis`.
fn angle_around(axis: vec3<f32>, before: vec3<f32>, after: vec3<f32>) -> f32 {
    return atan2(dot(cross(before, after), axis), dot(before, after));
}

/// The path on the circle through a point's last three positions in view space, which is an ellipse
/// on screen, or `fallback` where those do not fit a circle.
fn circle_path(
    pixel: vec2<f32>,
    motion: vec2<f32>,
    linear_depth: f32,
    last: PointHistory,
    fallback: Path,
) -> Path {
    let p0 = view_position(pixel, linear_depth);
    let p1 = view_position(pixel - motion, last.depth);
    let p2 = view_position(pixel - motion - last.motion, last.depth_before);
    // In units of one side of the triangle. The center depends on its fifth power, which for
    // something as far away as the sky would overflow.
    let unit = max(length(p2 - p0), 1e-30);
    let e1 = (p1 - p0) / unit;
    let e2 = (p2 - p0) / unit;
    let normal = cross(e1, e2);
    let normal_squared = dot(normal, normal);
    if normal_squared <= 1e-6 * dot(e1, e1) * dot(e2, e2) {
        return fallback;
    }
    let to_center = cross(dot(e1, e1) * e2 - dot(e2, e2) * e1, normal) / (2.0 * normal_squared);
    let center = p0 + to_center * unit;
    let r1 = e1 - to_center;
    let r2 = e2 - to_center;
    let turned = cross(r1, -to_center);
    let axis = turned / max(length(turned), 1e-30);
    let turn = angle_around(axis, r1, -to_center);
    let ratio = angle_around(axis, r2, r1) / max(turn, 1e-6);
    let theta = turn * half_exposure();
    if !(ratio > 0.8 && ratio < 1.25 && theta > 1e-3) {
        return fallback;
    }
    let r0 = p0 - center;
    let side = cross(axis, r0);
    let ahead = screen_position(center + r0 * cos(theta) + side * sin(theta));
    let behind = screen_position(center + r0 * cos(theta) - side * sin(theta));
    if ahead.z <= 0.0 || behind.z <= 0.0 {
        return fallback;
    }
    // Exact at the two ends of the blur and at the pixel.
    let path = path_through(pixel, ahead.xy, behind.xy, theta);
    // Depths from the wrong surface can put the circle anywhere, so it takes a speed close to the
    // motion vector's. It should also head the same way, unless the turn is steady: on a circle
    // seen at an angle, a point can head away from the last frame's chord.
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

/// A neighbor of `coords` on the same surface, `step` pixels to one side or else the other: its
/// offset in pixels, or zero if neither is.
fn surface_neighbor(coords: vec2<i32>, step: vec2<i32>, linear_depth: f32) -> vec2<i32> {
    let tolerance = same_surface_tolerance(linear_depth);
    for (var side = 1; side >= -1; side -= 2) {
        let neighbor = coords + step * side;
        if in_viewport(neighbor) && abs(pixel_depth(neighbor) - linear_depth) <= tolerance {
            return step * side;
        }
    }
    return vec2(0);
}

/// Where the ray through `pixel` meets the plane through `origin`, in view space.
fn on_plane(pixel: vec2<f32>, origin: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    let near = view_position(pixel, 1.0);
    let along = view_position(pixel, 2.0) - near;
    return near + along * (dot(normal, origin - near) / dot(normal, along));
}

/// The path of a point that something in front has just uncovered, or that just came on screen, and
/// with it the point's last positions: from how the surface around it turns in this frame, or
/// `fallback` where it doesn't turn within its own plane, like a wheel. The plane comes from
/// neighboring depths, and the turn from the neighbors' motion vectors.
fn uncovered_path(coords: vec2<i32>, motion: vec2<f32>, linear_depth: f32, fallback: Path) -> Path {
    let step_x = surface_neighbor(coords, vec2(2, 0), linear_depth);
    let step_y = surface_neighbor(coords, vec2(0, 2), linear_depth);
    if all(step_x == vec2(0)) || all(step_y == vec2(0)) {
        return fallback;
    }
    let coords_x = coords + step_x;
    let coords_y = coords + step_y;
    let pixel = vec2<f32>(coords) + 0.5;
    let pixel_x = vec2<f32>(coords_x) + 0.5;
    let pixel_y = vec2<f32>(coords_y) + 0.5;
    let now = view_position(pixel, linear_depth);
    let now_x = view_position(pixel_x, pixel_depth(coords_x));
    let now_y = view_position(pixel_y, pixel_depth(coords_y));
    let normal = normalize(cross(now_x - now, now_y - now));
    let before = on_plane(pixel - motion, now, normal);
    let before_x = on_plane(pixel_x - pixel_motion(coords_x).on_screen, now, normal);
    let before_y = on_plane(pixel_y - pixel_motion(coords_y).on_screen, now, normal);
    // A surface turning in its plane turns the lines to both neighbors by as much, and keeps their
    // lengths.
    let edge_x = now_x - now;
    let edge_y = now_y - now;
    let edge_before_x = before_x - before;
    let edge_before_y = before_y - before;
    let turn_x = angle_around(normal, edge_before_x, edge_x);
    let turn_y = angle_around(normal, edge_before_y, edge_y);
    let stretch_x = length(edge_before_x) / length(edge_x);
    let stretch_y = length(edge_before_y) / length(edge_y);
    let turn = 0.5 * (turn_x + turn_y);
    // Trusted in full while the two agree to within the noise of half float motion vectors.
    let mismatch = max(abs(turn_x - turn_y), max(abs(stretch_x - 1.0), abs(stretch_y - 1.0)));
    let weight = 1.0 - smoothstep(0.05, 0.1, mismatch);
    if weight <= 0.0 {
        return fallback;
    }
    // In the plane, as complex numbers about the turn's center: the point moved by `d = (1 - e^(-i
    // turn)) r` over the frame, and is `(e^(i phi) - 1) r` from where it is now after a further
    // turn by `phi`. So it is `d sin(phi / 2) / sin(turn / 2) e^(i (phi + turn) / 2)` away, which
    // needs no center, and is `d phi / turn` for a small turn: the straight motion.
    let u = normalize(edge_x);
    let v = cross(normal, u);
    let d = vec2(dot(now - before, u), dot(now - before, v));
    var ends: array<vec2<f32>, 2>;
    for (var i = 0; i < 2; i++) {
        let time = select(-1.0, 1.0, i == 0) * half_exposure();
        let phi = time * turn;
        let spin = 0.5 * (phi + turn);
        let scale = time * sinc(0.5 * phi) / sinc(0.5 * turn);
        let offset = complex_mul(vec2(cos(spin), sin(spin)), d) * scale;
        let end = screen_position(now + u * offset.x + v * offset.y);
        if end.z <= 0.0 {
            return fallback;
        }
        ends[i] = end.xy;
    }
    let path = path_through(pixel, ends[0], ends[1], turn * half_exposure());
    if !similar_speed(path.velocity, motion) || dot(path.velocity, motion) <= 0.0 {
        return fallback;
    }
    return Path(
        mix(fallback.velocity, path.velocity, weight),
        mix(fallback.acceleration, path.acceleration, weight),
    );
}
