//! How each pixel moves, from the prepasses.

import bevy_render::view::{frag_coord_to_uv, uv_to_ndc};
import package::motion_blur::{
    bindings::{depth, motion_vectors, previous_view, settings, view},
    common::{cross_2d, encode_depth, to_linear_depth},
};

/// Motion vectors are clamped to this many times the viewport's size. They are infinite where the
/// previous position projects through the camera plane.
const MAX_MOTION: f32 = 4.0;

struct ClosestSample {
    index: i32,
    ndc_depth: f32,
}

/// The sample of a pixel that is closest to the camera. Motion vectors are not resolved, and an edge
/// pixel's color is dominated by the object in front, so taking another sample would drag that
/// object's edge along with the background.
fn closest_sample(coords: vec2<i32>) -> ClosestSample {
    @if(MULTISAMPLED) {
        var closest = ClosestSample(0, -1.0);
        for (var i = 0; i < i32(textureNumSamples(depth)); i++) {
            let ndc_depth = textureLoad(depth, coords, i).x;
            if ndc_depth > closest.ndc_depth {
                closest = ClosestSample(i, ndc_depth);
            }
        }
        return closest;
    }
    @if(!MULTISAMPLED) {
        return ClosestSample(0, textureLoad(depth, coords, 0).x);
    }
}

fn finite_motion(motion: vec2<f32>) -> vec2<f32> {
    return clamp(motion, vec2(-MAX_MOTION), vec2(MAX_MOTION));
}

/// The motion vector of a sample, in UV space.
fn motion_vector(coords: vec2<i32>, sample_index: i32) -> vec2<f32> {
    return finite_motion(textureLoad(motion_vectors, coords, sample_index).rg);
}

/// A pixel's linear depth.
fn pixel_depth(coords: vec2<i32>) -> f32 {
    return to_linear_depth(closest_sample(coords).ndc_depth);
}

/// A pixel's motion over the frame in pixels (xy), before any scaling of the camera's part, and its
/// linear depth (z).
fn unscaled_motion(coords: vec2<i32>) -> vec3<f32> {
    let closest = closest_sample(coords);
    let motion = motion_vector(coords, closest.index) * view.viewport.zw;
    return vec3(motion, to_linear_depth(closest.ndc_depth));
}

/// A pixel's motion over the frame in pixels (xy), with the camera's part scaled, and its linear
/// depth (z).
fn pixel_motion(coords: vec2<i32>) -> vec3<f32> {
    let closest = closest_sample(coords);
    var motion = motion_vector(coords, closest.index);
    @if(SCALE_CAMERA_MOTION) {
        motion = scale_camera_motion(coords, closest.ndc_depth, motion);
    }
    return vec3(motion * view.viewport.zw, to_linear_depth(closest.ndc_depth));
}

/// Scales the parts of a pixel's motion that the camera's rotation and translation cause.
@if(SCALE_CAMERA_MOTION)
fn scale_camera_motion(coords: vec2<i32>, ndc_depth: f32, motion: vec2<f32>) -> vec2<f32> {
    // The camera's part is how far the point under this pixel would have moved if it were static.
    // Homogeneous, so that points at infinity (the sky) also reproject correctly.
    let ndc = uv_to_ndc(frag_coord_to_uv(vec2<f32>(coords) + 0.5, view.viewport));
    let world_position = view.world_from_clip * vec4(ndc, ndc_depth, 1.0);
    let current = view.unjittered_clip_from_world * world_position;
    let previous = previous_view.unjittered_clip_from_world * world_position;
    var camera_motion =
        finite_motion((current.xy / current.w - previous.xy / previous.w) * vec2(0.5, -0.5));
    // For the part from rotation, move the point along with the camera's change of position.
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
        finite_motion((current.xy / current.w - turned.xy / turned.w) * vec2(0.5, -0.5));
    if ndc_depth <= 0.0 {
        // The background never moves on its own, and its motion vectors come from a separate pass
        // that does not exactly match the reprojection above.
        camera_motion = motion;
        rotation_motion = motion;
    }
    let translation_motion = camera_motion - rotation_motion;
    let kept = motion - camera_motion
        + rotation_motion * settings.camera_rotation_blur
        + translation_motion * settings.camera_translation_blur;
    // Take only the length of that, and never more than the motion on screen. An object that the
    // camera follows barely moves on screen and should stay sharp, but without the camera's part, it
    // would have a large velocity opposite to the camera's.
    return motion * min(length(kept) / max(length(motion), 1e-12), 1.0);
}

/// The path that a pixel's point sweeps over the blur, `s` from -1 to 1 across the exposure:
/// `a sin(theta s) / theta + b (1 - cos(theta s)) / theta^2`. A point turning steadily about an
/// axis moves on a circle, which the camera sees as an ellipse: this is that ellipse's arc through
/// the pixel, where the point turns by `theta` in half the exposure. On a circle on screen, `b` is
/// `perpendicular(a) * theta`, and on a straight line, it is zero.
struct Path {
    a: vec2<f32>,
    b: vec2<f32>,
}

/// How fast a path turns, in radians per pixel along it, toward `perpendicular(path.a)`.
fn path_curvature(path: Path) -> f32 {
    let speed = length(path.a);
    if speed > 1e-3 {
        return cross_2d(path.a, path.b) / (speed * speed * speed);
    }
    return 0.0;
}

/// Packs a pixel's path and linear depth for the `prepared` texture, with the path shortened to the
/// longest blur allowed.
///
/// The gather follows the path as a circular arc with its curvature at the rendered instant. That
/// differs from an ellipse only toward the ends of a long blur, and keeping the rest of its shape
/// would take another full resolution texture.
fn pack_path(path_in: Path, linear_depth: f32) -> vec4<f32> {
    var path = path_in;
    let max_radius = settings.max_blur * view.viewport.z;
    let radius = length(path.a);
    if radius > max_radius {
        // Like a shorter exposure, which keeps the curvature: `b` holds the square of the time.
        let scale = max_radius / radius;
        path.a *= scale;
        path.b *= scale * scale;
    }
    return vec4(path.a, encode_depth(linear_depth), path_curvature(path));
}
