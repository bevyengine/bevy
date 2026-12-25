//! How each pixel moves, from the prepasses.

import bevy_render::view::{frag_coord_to_uv, uv_to_ndc};
import package::motion_blur::{
    bindings::{depth, motion_vectors, previous_view, settings, view},
    common::{encode_depth, to_linear_depth},
};

/// Motion vectors are clamped to this many times the viewport's size. They are infinite where the
/// previous position projects through the camera plane.
const MAX_MOTION: f32 = 4.0;

struct ClosestSample {
    index: i32,
    ndc_depth: f32,
}

/// The sample of a pixel that is closest to the camera. Motion vectors are not resolved, and an
/// edge pixel's color is dominated by the object in front, so taking another sample would drag that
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

/// The normalized device coordinates of a pixel's center.
fn pixel_ndc(coords: vec2<i32>) -> vec2<f32> {
    return uv_to_ndc(frag_coord_to_uv(vec2<f32>(coords) + 0.5, view.viewport));
}

/// A pixel's linear depth.
fn pixel_depth(coords: vec2<i32>) -> f32 {
    return to_linear_depth(vec3(pixel_ndc(coords), closest_sample(coords).ndc_depth));
}

/// How a pixel moves over the frame, in pixels, and how far away it is.
struct PixelMotion {
    /// Its motion on screen.
    on_screen: vec2<f32>,
    /// The motion to blur by, in which the camera's part is scaled.
    blurred: vec2<f32>,
    linear_depth: f32,
}

fn pixel_motion(coords: vec2<i32>) -> PixelMotion {
    let closest = closest_sample(coords);
    let ndc = vec3(pixel_ndc(coords), closest.ndc_depth);
    let motion = motion_vector(coords, closest.index);
    var blurred = motion;
    @if(SCALE_CAMERA_MOTION) {
        blurred = scale_camera_motion(ndc, motion);
    }
    return PixelMotion(motion * view.viewport.zw, blurred * view.viewport.zw, to_linear_depth(ndc));
}

/// Scales the parts of a pixel's motion that the camera's rotation and translation cause.
@if(SCALE_CAMERA_MOTION)
fn scale_camera_motion(ndc: vec3<f32>, motion: vec2<f32>) -> vec2<f32> {
    // The camera's part is how far the point under this pixel would have moved if it were static.
    // Homogeneous, so that points at infinity (the sky) also reproject correctly.
    let world_position = view.world_from_clip * vec4(ndc, 1.0);
    let current = view.unjittered_clip_from_world * world_position;
    let previous = previous_view.unjittered_clip_from_world * world_position;
    var camera_motion =
        finite_motion((current.xy / current.w - previous.xy / previous.w) * vec2(0.5, -0.5));
    // For the part from rotation, move the point along with the camera's change of position.
    // `clip_from_view[3]` is the camera's own position in clip space.
    let previous_camera = (previous_view.world_from_clip * previous_view.clip_from_view[3]).xyz;
    let turned = previous_view.unjittered_clip_from_world * vec4(
        world_position.xyz + (previous_camera - view.world_position) * world_position.w,
        world_position.w,
    );
    var rotation_motion =
        finite_motion((current.xy / current.w - turned.xy / turned.w) * vec2(0.5, -0.5));
    if ndc.z <= 0.0 {
        // The background never moves on its own, and its motion vectors come from a separate pass
        // that does not exactly match the reprojection above.
        camera_motion = motion;
        rotation_motion = motion;
    }
    let translation_motion = camera_motion - rotation_motion;
    let kept = motion - camera_motion
        + rotation_motion * settings.camera_rotation_blur
        + translation_motion * settings.camera_translation_blur;
    // Only the length of that, and never more than the motion on screen: without the camera's part,
    // an object that the camera follows would get a large velocity opposite to the camera's.
    let pixels = view.viewport.zw;
    return motion * min(length(kept * pixels) / max(length(motion * pixels), 1e-12), 1.0);
}

/// Packs a pixel's blur velocity, linear depth, and the curvature of its path, for the `prepared`
/// texture. Limits the velocity to the longest blur allowed, which like a shorter exposure, keeps
/// the curvature.
fn pack_motion(velocity: vec2<f32>, linear_depth: f32, curvature: f32) -> vec4<f32> {
    let max_radius = settings.max_blur * view.viewport.z;
    let scale = min(max_radius / max(length(velocity), 1e-6), 1.0);
    return vec4(velocity * scale, encode_depth(linear_depth), curvature);
}
