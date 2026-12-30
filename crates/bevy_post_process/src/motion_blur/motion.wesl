import bevy_render::view::{frag_coord_to_uv, uv_to_ndc};
import package::motion_blur::{
    bindings::{depth, motion_vectors, previous_view, settings, view},
    common::{encode_depth, kept_camera_motion, shorten_motion, to_linear_depth},
};

/// In viewport sizes. Motion vectors are infinite where the previous position projects through the
/// camera plane.
const MAX_MOTION: f32 = 4.0;

struct ClosestSample {
    index: i32,
    ndc_depth: f32,
}

/// With the motion of another sample, the antialiased edge of the object in front could be dragged
/// along with the background.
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

fn uv_motion(coords: vec2<i32>, sample_index: i32) -> vec2<f32> {
    return finite_motion(textureLoad(motion_vectors, coords, sample_index).rg);
}

fn pixel_ndc(coords: vec2<i32>) -> vec2<f32> {
    return uv_to_ndc(frag_coord_to_uv(vec2<f32>(coords) + 0.5, view.viewport));
}

fn pixel_linear_depth(coords: vec2<i32>) -> f32 {
    return to_linear_depth(vec3(pixel_ndc(coords), closest_sample(coords).ndc_depth));
}

struct PixelMotion {
    on_screen: vec2<f32>,
    with_scaled_camera: vec2<f32>,
    linear_depth: f32,
}

fn pixel_motion(coords: vec2<i32>) -> PixelMotion {
    let closest = closest_sample(coords);
    let ndc = vec3(pixel_ndc(coords), closest.ndc_depth);
    let motion = uv_motion(coords, closest.index);
    var with_scaled_camera = motion;
    @if(SCALE_CAMERA_MOTION) {
        with_scaled_camera = scale_camera_motion(ndc, motion);
    }
    let pixels = view.viewport.zw;
    return PixelMotion(motion * pixels, with_scaled_camera * pixels, to_linear_depth(ndc));
}

@if(SCALE_CAMERA_MOTION)
fn scale_camera_motion(ndc: vec3<f32>, motion: vec2<f32>) -> vec2<f32> {
    // Homogeneous, so that points at infinity (the sky) also reproject correctly.
    let world_position = view.world_from_clip * vec4(ndc, 1.0);
    let current = view.unjittered_clip_from_world * world_position;
    let previous = previous_view.unjittered_clip_from_world * world_position;
    let camera_motion =
        finite_motion((current.xy / current.w - previous.xy / previous.w) * vec2(0.5, -0.5));
    let previous_camera_in_clip = previous_view.clip_from_view[3];
    let previous_camera = (previous_view.world_from_clip * previous_camera_in_clip).xyz;
    let previous_if_only_rotated = previous_view.unjittered_clip_from_world * vec4(
        world_position.xyz + (previous_camera - view.world_position) * world_position.w,
        world_position.w,
    );
    let rotation_motion =
        finite_motion((current.xy / current.w
            - previous_if_only_rotated.xy / previous_if_only_rotated.w) * vec2(0.5, -0.5));
    let translation_motion = camera_motion - rotation_motion;
    let kept = motion - camera_motion + kept_camera_motion(rotation_motion, translation_motion);
    let pixels = view.viewport.zw;
    return shorten_motion(motion * pixels, kept * pixels) / pixels;
}

fn pack_motion(velocity: vec2<f32>, linear_depth: f32, curvature: f32) -> vec4<f32> {
    let max_radius = settings.max_blur * view.viewport.z;
    let scale = min(max_radius / max(length(velocity), 1e-6), 1.0);
    return vec4(velocity * scale, encode_depth(linear_depth), curvature);
}
