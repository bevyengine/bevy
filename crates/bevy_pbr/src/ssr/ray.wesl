//! Samples and marches reflection rays, for the trace and composite passes.

import package::{
    render::{
        pbr_functions,
        pbr_lighting as lighting,
        pbr_types,
        mesh_view_bindings::{
            view,
            depth_prepass_texture,
            ssr_settings,
        },
        view_transformations::position_world_to_ndc,
    },
    prepass::{bindings::PreviousViewUniforms, utils as prepass_utils},
};
import bevy_render::maths::orthonormalize;
import package::ssr::common::{
    color_sampler,
    ssr_brightness_weight,
    ssr_clamp_to_viewport,
    ssr_is_mirror,
    ssr_noise,
    ssr_ray_roughness,
    ssr_uv_to_depth_texel,
    ssr_view_z,
    ssr_world_position,
};
import package::ssr::raymarch::{
    depth_ray_march_from_cs,
    depth_ray_march_march,
    depth_ray_march_new_from_depth,
    depth_ray_march_to_ws_dir,
    DepthRayMarch,
    DepthRayMarchResult,
    ndc_to_depth_uv,
};

/// See `ViewColorHistory`. Alpha is 0 where there's no history.
@group(2) @binding(14) var ssr_history_texture: texture_2d<f32>;

@group(2) @binding(16) var ssr_previous_depth_texture: texture_depth_2d;
@group(2) @binding(17) var<uniform> ssr_previous_view: PreviousViewUniforms;

/// Half floats round tonemapped colors above 1 - 1/4096 up to 1, which represents infinity.
const SSR_MIN_INVERSE_BRIGHTNESS: f32 = 1.0 / 4096.0;

/// The history isn't jittered, so this removes the current frame's jitter.
fn ssr_history_position(hit_uv: vec2<f32>) -> vec2<f32> {
    let size = vec2<f32>(textureDimensions(depth_prepass_texture));
    let texel = ssr_uv_to_depth_texel(hit_uv);
    let clip = view.unjittered_clip_from_world * vec4(ssr_world_position(hit_uv), 1.0);
    var position = ndc_to_depth_uv(clip.xy / clip.w) * size;
    // Motion vectors are relative to the viewport, not the texture.
    @if(MOTION_VECTOR_PREPASS) {
        position -= prepass_utils::prepass_motion_vector(vec4(vec2<f32>(texel) + 0.5, 0.0, 1.0), 0u)
            * view.main_pass_viewport.zw;
    }
    return position;
}

fn ssr_previous_view_z(hit_uv: vec2<f32>) -> f32 {
    let clip = ssr_previous_view.clip_from_world * vec4(ssr_world_position(hit_uv), 1.0);
    return ssr_view_z(clip.z / clip.w);
}

fn ssr_is_hidden_in_history(position: vec2<f32>, view_z: f32) -> bool {
    let first = view.main_pass_viewport.xy;
    if (any(position < first) || any(position > first + view.main_pass_viewport.zw)) {
        return false;
    }
    // On a slope, any depth between those of the nearest 2x2 pixels is on the surface.
    var nearest = -1e30;
    var farthest = 1e30;
    for (var i = 0; i < 4; i += 1) {
        let pixel = ssr_clamp_to_viewport(vec2<i32>(floor(position - 0.5)) + vec2(i & 1, i >> 1u));
        let z = ssr_view_z(textureLoad(ssr_previous_depth_texture, pixel, 0));
        nearest = max(nearest, z);
        farthest = min(farthest, z);
    }
    return view_z < farthest - ssr_settings.thickness || view_z > nearest + ssr_settings.thickness;
}

fn ssr_sample_tonemapped_history(position: vec2<f32>) -> vec4<f32> {
    // The current frame has no reflections yet, so switching to it off screen would flicker.
    let first = view.main_pass_viewport.xy + 0.5;
    let last = view.main_pass_viewport.xy + view.main_pass_viewport.zw - 0.5;
    let uv = clamp(position, first, last) / vec2<f32>(textureDimensions(ssr_history_texture));
    let color = textureSampleLevel(ssr_history_texture, color_sampler, uv, 0.0);
    @if(!SSR_HISTORY_TONEMAPPED)
    { return vec4(color.rgb * ssr_brightness_weight(color.rgb), color.a); }
    return color;
}

fn ssr_invert_tonemapping(color: vec3<f32>) -> vec3<f32> {
    let brightest = max(max(color.r, color.g), color.b);
    return color / max(1.0 - brightest, SSR_MIN_INVERSE_BRIGHTNESS);
}

fn ssr_history(hit_uv: vec2<f32>) -> vec4<f32> {
    let position = ssr_history_position(hit_uv);
    if (ssr_is_hidden_in_history(position, ssr_previous_view_z(hit_uv))) {
        return vec4(0.0);
    }
    let color = ssr_sample_tonemapped_history(position);
    return vec4(ssr_invert_tonemapping(color.rgb), select(0.0, 1.0, color.a > 0.0));
}

struct BrdfSample {
    wi: vec3<f32>,
    value_over_pdf: vec3<f32>,
}

fn sample_specular_brdf(wo: vec3<f32>, roughness: f32, F0: vec3<f32>, urand: vec2<f32>, N: vec3<f32>) -> BrdfSample {
    var brdf_sample: BrdfSample;

    // Use VNDF sampling for the half-vector.
    let wi = lighting::sample_visible_ggx(urand, roughness, N, wo);
    let H = normalize(wo + wi);
    let NdotL = clamp(dot(N, wi), 0.0001, 1.0);
    let NdotV = clamp(dot(N, wo), 0.0001, 1.0);
    let VdotH = clamp(dot(wo, H), 0.0001, 1.0);

    let F = lighting::F_Schlick_vec(F0, 1.0, VdotH);

    // Height-correlated Smith G2 / G1(V), except that the sampler leaves out
    // some directions below the surface, which scales N·V by `k` in the PDF; see
    // `ggx_vndf_pdf`.
    let a2 = roughness * roughness;
    let s = 1.0 + length(wo - N * dot(wo, N));
    let k = (1.0 - a2) * s * s / (s * s + a2 * NdotV * NdotV);
    let lambdaV = NdotL * sqrt((NdotV - a2 * NdotV) * NdotV + a2);
    let lambdaL = NdotV * sqrt((NdotL - a2 * NdotL) * NdotL + a2);

    brdf_sample.wi = wi;
    brdf_sample.value_over_pdf = F * (k * NdotV * NdotL + lambdaV) / (lambdaV + lambdaL);

    return brdf_sample;
}

struct SsrRay {
    R: vec3<f32>,
    value_over_pdf: vec3<f32>,
    /// Zero for a mirror reflection.
    pdf: f32,
    jitter: f32,
}

fn ssr_sample_ray(pbr_input: pbr_types::PbrInput, pixel: vec2<f32>) -> SsrRay {
    let N = pbr_input.N;
    let V = pbr_input.V;
    let F0 = pbr_functions::calculate_F0(pbr_input.material.base_color.rgb, pbr_input.material.metallic, pbr_input.material.reflectance);

    var is_mirror = ssr_is_mirror(pbr_input.material.perceptual_roughness);
    @if(SSR_APPROXIMATE) { is_mirror = true; }
    if (is_mirror) {
        let NdotV = max(dot(N, V), 1e-4);
        return SsrRay(reflect(-V, N), lighting::F_Schlick_vec(F0, 1.0, NdotV), 0.0, 1.0);
    }

    // Build a basis for sampling the BRDF.
    let tangent_to_world = orthonormalize(N);

    let roughness = ssr_ray_roughness(pbr_input.material.perceptual_roughness);

    let noise = ssr_noise(pixel);

    // Sample the BRDF.
    let N_tangent = vec3(0.0, 0.0, 1.0);
    let V_tangent = V * tangent_to_world;

    let brdf_sample = sample_specular_brdf(V_tangent, roughness, F0, noise.xy, N_tangent);
    let H_tangent = normalize(V_tangent + brdf_sample.wi);
    let pdf = lighting::ggx_vndf_pdf(V_tangent, H_tangent.z, cross(N_tangent, H_tangent), roughness);
    return SsrRay(tangent_to_world * brdf_sample.wi, brdf_sample.value_over_pdf, pdf, noise.z);
}

/// A `max_distance` of 0 is unlimited.
fn ssr_raymarch(
    R_world: vec3<f32>,
    P_world: vec3<f32>,
    N_world: vec3<f32>,
    jitter: f32,
    max_distance: f32,
) -> DepthRayMarchResult {
    var raymarch = ssr_raymarch_setup(R_world, P_world, jitter);
    if (max_distance > 0.0) {
        let end_cs = position_world_to_ndc(P_world + R_world * max_distance);
        // The depth is negative behind a perspective camera, and past an orthographic view's
        // far plane. The ray leaves the view before either.
        if (end_cs.z > 0.0) {
            let delta_cs = raymarch.ray_end_cs - raymarch.ray_start_cs;
            let end_t = dot(end_cs.xy - raymarch.ray_start_cs.xy, delta_cs.xy)
                / max(dot(delta_cs.xy, delta_cs.xy), 1e-12);
            raymarch.ray_end_cs = raymarch.ray_start_cs + delta_cs * saturate(end_t);
        }
    }
    var result = depth_ray_march_march(&raymarch);
    if (result.hit && ssr_is_self_intersection(result.hit_uv, R_world, P_world, N_world)) {
        let delta_cs = raymarch.ray_end_cs - raymarch.ray_start_cs;
        let delta_px = abs(delta_cs.xy) * 0.5 * view.main_pass_viewport.zw;
        let one_texel_t = 1.0 / max(max(delta_px.x, delta_px.y), 1.0);
        raymarch.ray_start_cs += delta_cs * min(result.hit_t + one_texel_t, 1.0);
        result = depth_ray_march_march(&raymarch);
        if (result.hit && ssr_is_self_intersection(result.hit_uv, R_world, P_world, N_world)) {
            result.hit = false;
        }
    }
    return result;
}

fn ssr_is_self_intersection(hit_uv: vec2<f32>, R: vec3<f32>, P: vec3<f32>, N: vec3<f32>) -> bool {
    let depth_size = vec2<f32>(textureDimensions(depth_prepass_texture));
    let center_uv = (vec2<f32>(ssr_uv_to_depth_texel(hit_uv)) + 0.5) / depth_size;
    let ray_height = distance(ssr_world_position(hit_uv), P) * dot(R, N);
    // The depth is only exact at the texel's center.
    let surface_height = dot(ssr_world_position(center_uv) - P, N);
    return surface_height < 0.25 * ray_height;
}

fn ssr_raymarch_setup(R_world: vec3<f32>, P_world: vec3<f32>, jitter: f32) -> DepthRayMarch {
    let depth_size = vec2<f32>(textureDimensions(depth_prepass_texture));

    var raymarch = depth_ray_march_new_from_depth(depth_size);
    depth_ray_march_from_cs(&raymarch, position_world_to_ndc(P_world));
    depth_ray_march_to_ws_dir(&raymarch, normalize(R_world));
    raymarch.linear_steps = ssr_settings.linear_steps;
    raymarch.linear_march_exponent = ssr_settings.linear_march_exponent;
    raymarch.bisection_steps = ssr_settings.bisection_steps;
    raymarch.use_secant = ssr_settings.use_secant != 0u;
    raymarch.depth_thickness_linear_z = ssr_settings.thickness;
    raymarch.jitter = jitter;
    raymarch.march_behind_surfaces = false;
    @if(DEPTH_PYRAMID_RAYMARCH)
    raymarch.depth_pyramid_max_steps = ssr_settings.depth_pyramid_max_steps;

    return raymarch;
}
