import package::render::{
    mesh_view_types::ContactShadowsSettings,
    utils::interleaved_gradient_noise,
};
import package::ssr::raymarch::{
    FAR_PLANE_DEPTH,
    SELF_SHADOWING_BIAS,
    contact_shadow_from_penetration,
    further_and_nearer_depth,
    ray_length_before_near_plane,
};
import bevy_render::view::View;

@group(0) @binding(0) var<uniform> view: View;

@group(0) @binding(1) var full_depth_texture: texture_depth_2d;
@group(0) @binding(2) var depth_output: texture_storage_2d<r32float, write>;

struct ContactShadowsLight {
    clip: vec4<f32>,
}

@group(0) @binding(3) var depth_texture: texture_2d<f32>;
@group(0) @binding(4) var shadow_mask: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(5) var<uniform> settings: ContactShadowsSettings;
@group(0) @binding(6) var<uniform> light: ContactShadowsLight;

@group(0) @binding(7) var unblurred_mask: texture_2d<f32>;
@group(0) @binding(8) var linear_sampler: sampler;

const WORKGROUP_SIZE: u32 = constants::CONTACT_SHADOWS_WORKGROUP_SIZE;
const SCALE: f32 = f32(constants::CONTACT_SHADOWS_MASK_SCALE);

fn viewport_bounds() -> vec4<f32> {
    let viewport = view.main_pass_viewport;
    return vec4(floor(viewport.xy / SCALE), ceil((viewport.xy + viewport.zw) / SCALE));
}

fn top_left_full_pixel(pixel: vec2<f32>) -> vec2<f32> {
    return max(pixel * SCALE, view.main_pass_viewport.xy);
}

@compute @workgroup_size(WORKGROUP_SIZE, WORKGROUP_SIZE)
fn downsample_depth(@builtin(global_invocation_id) id: vec3<u32>) {
    let bounds = viewport_bounds();
    let pixel = bounds.xy + vec2<f32>(id.xy);
    if any(pixel >= bounds.zw) {
        return;
    }
    let depth = textureLoad(full_depth_texture, vec2<i32>(top_left_full_pixel(pixel)), 0);
    textureStore(depth_output, vec2<i32>(pixel), vec4(depth));
}

fn load_further_and_nearer_depth(position: vec2<f32>, bounds: vec4<f32>) -> vec2<f32> {
    if any(position < bounds.xy) || any(position >= bounds.zw) {
        return vec2(0.0);
    }
    let corner = floor(position - 0.5);
    let weight = position - 0.5 - corner;
    let low = vec2<i32>(max(corner, bounds.xy));
    let high = vec2<i32>(min(corner + 1.0, bounds.zw - 1.0));
    let depths = vec4(
        textureLoad(depth_texture, low, 0).r,
        textureLoad(depth_texture, vec2(high.x, low.y), 0).r,
        textureLoad(depth_texture, vec2(low.x, high.y), 0).r,
        textureLoad(depth_texture, high, 0).r
    );
    let rows = mix(depths.xz, depths.yw, weight.x);
    let interpolated = mix(rows.x, rows.y, weight.y);
    let nearest_rows = select(depths.xz, depths.yw, weight.x >= 0.5);
    let nearest = select(nearest_rows.x, nearest_rows.y, weight.y >= 0.5);
    return further_and_nearer_depth(nearest, interpolated);
}

@compute @workgroup_size(WORKGROUP_SIZE, WORKGROUP_SIZE)
fn march_rays(@builtin(global_invocation_id) id: vec3<u32>) {
    let viewport = view.main_pass_viewport;
    let bounds = viewport_bounds();
    let pixel = bounds.xy + vec2<f32>(id.xy);
    if any(pixel >= bounds.zw) {
        return;
    }
    let depth = textureLoad(depth_texture, vec2<i32>(pixel), 0).r;
    if depth <= FAR_PLANE_DEPTH {
        textureStore(shadow_mask, vec2<i32>(pixel), vec4(1.0));
        return;
    }

    let uv = (top_left_full_pixel(pixel) + 0.5 - viewport.xy) / viewport.zw;
    let ndc = vec4(uv * vec2(2.0, -2.0) + vec2(-1.0, 1.0), depth, 1.0);
    let w = 1.0 / dot(vec4(
        view.world_from_clip[0].w,
        view.world_from_clip[1].w,
        view.world_from_clip[2].w,
        view.world_from_clip[3].w
    ), ndc);
    let world_length = ray_length_before_near_plane(settings.length, depth, w, light.clip);
    let end = ndc * w + light.clip * world_length;
    var ndc_ray = end.xyz / end.w - ndc.xyz;
    let ratios_to_edges = abs(ndc_ray.xy) / (1.0 - ndc.xy * sign(ndc_ray.xy));
    ndc_ray /= max(1.0, max(ratios_to_edges.x, ratios_to_edges.y));
    let ray = ndc_ray.xy * vec2(0.5, -0.5) * viewport.zw / SCALE;
    let ray_length = length(ray);

    let inverse_depth_thickness = settings.thickness / view.clip_from_view[3].z;
    let steps = max(2, min(i32(settings.linear_steps), i32(ray_length)));
    let noise = interleaved_gradient_noise(pixel, 0u);
    var shadow = 1.0;
    for (var step = 0; step < steps; step += 1) {
        let t = max((f32(step) + noise) / f32(steps), 1.0 / max(ray_length, 1.0));
        let depths = load_further_and_nearer_depth(pixel + 0.5 + ray * t, bounds);
        let ray_depth = depth + ndc_ray.z * t;
        if ray_depth * (1.0 + SELF_SHADOWING_BIAS) < depths.x && ray_depth > FAR_PLANE_DEPTH {
            let penetration = (1.0 / ray_depth - 1.0 / depths.y) / inverse_depth_thickness;
            if penetration < 1.0 {
                shadow = contact_shadow_from_penetration(penetration);
                break;
            }
        }
    }
    textureStore(shadow_mask, vec2<i32>(pixel), vec4(shadow));
}

@compute @workgroup_size(WORKGROUP_SIZE, WORKGROUP_SIZE)
fn blur_mask(@builtin(global_invocation_id) id: vec3<u32>) {
    let bounds = viewport_bounds();
    let pixel = bounds.xy + vec2<f32>(id.xy);
    if any(pixel >= bounds.zw) {
        return;
    }
    let mask_size = vec2<f32>(textureDimensions(unblurred_mask));
    var offsets = array(-1.2, 0.0, 1.2);
    var weights = array(5.0 / 16.0, 6.0 / 16.0, 5.0 / 16.0);
    var shadow = 0.0;
    for (var y = 0; y < 3; y += 1) {
        for (var x = 0; x < 3; x += 1) {
            let position = pixel + 0.5 + vec2(offsets[x], offsets[y]);
            let uv = clamp(position, bounds.xy + 0.5, bounds.zw - 0.5) / mask_size;
            shadow += weights[x] * weights[y]
                * textureSampleLevel(unblurred_mask, linear_sampler, uv, 0.0).r;
        }
    }
    textureStore(shadow_mask, vec2<i32>(pixel), vec4(shadow));
}
