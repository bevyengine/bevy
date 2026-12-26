//! Samples and marches reflection rays, and finds where they hit in the previous
//! frame.
//!
//! This is apart from `trace.wesl` because the composite pass uses it too, and
//! can't import a file with another entry point.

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
        utils,
        view_transformations::position_world_to_ndc,
    },
    prepass::utils as prepass_utils,
};
import bevy_render::maths::orthonormalize;
import package::ssr::common::{
    color_sampler,
    ssr_blue_noise,
    ssr_brightness_weight,
    ssr_has_blue_noise,
    ssr_is_mirror,
    ssr_noise_seed,
    ssr_ray_roughness,
    ssr_uv_to_depth_texel,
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

/// The previous frame after temporal antialiasing; see `ViewColorHistory`. Alpha
/// is 0 if there is no history.
@group(2) @binding(14) var ssr_history_texture: texture_2d<f32>;

/// The least part of the brightest color that inverting the tonemapping divides by.
/// Half floats can round bright colors up to 1, which stands for infinity.
const SSR_MIN_INVERSE_BRIGHTNESS: f32 = 1.0 / 4096.0;

/// Where the surface visible at `hit_uv` was in the previous frame, in pixels.
///
/// The history isn't jittered, so this removes the current frame's jitter before
/// applying the motion vector.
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

/// Samples the previous frame at a position in pixels, tonemapped as in
/// `ViewColorHistory::tonemapped`. Alpha is 0 if there is no history.
///
/// Averaging tonemapped colors weights them by inverse brightness, so that a single
/// bright pixel doesn't outshine the rest.
fn ssr_sample_tonemapped_history(position: vec2<f32>) -> vec4<f32> {
    // Stay half a pixel inside the viewport, so that bilinear filtering doesn't
    // blend in another view.
    //
    // Where the history is off screen, this uses its edge instead of the current
    // frame. That has no reflections yet, so it's darker, and switching between the
    // two would flicker.
    let first = view.main_pass_viewport.xy + 0.5;
    let last = view.main_pass_viewport.xy + view.main_pass_viewport.zw - 0.5;
    let uv = clamp(position, first, last) / vec2<f32>(textureDimensions(ssr_history_texture));
    let color = textureSampleLevel(ssr_history_texture, color_sampler, uv, 0.0);
    @if(!SSR_HISTORY_TONEMAPPED)
    { return vec4(color.rgb * ssr_brightness_weight(color.rgb), color.a); }
    return color;
}

/// The inverse of the tonemapping in `ssr_sample_tonemapped_history`.
fn ssr_invert_tonemapping(color: vec3<f32>) -> vec3<f32> {
    let brightest = max(max(color.r, color.g), color.b);
    return color / max(1.0 - brightest, SSR_MIN_INVERSE_BRIGHTNESS);
}

/// Samples the previous frame at the surface visible at `hit_uv` in this one.
/// Alpha is 1, or 0 if there is no history.
fn ssr_history(hit_uv: vec2<f32>) -> vec4<f32> {
    let color = ssr_sample_tonemapped_history(ssr_history_position(hit_uv));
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
    // directions below the surface, which scales N·V by `k` in the PDF; see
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

/// A reflection ray sampled from a surface's BRDF.
struct SsrRay {
    /// The direction, in world space.
    R: vec3<f32>,
    /// The BRDF over the PDF of the direction.
    value_over_pdf: vec3<f32>,
    /// The PDF of the direction, or zero for a mirror reflection.
    pdf: f32,
    /// Jitter for the first step of the raymarch.
    jitter: f32,
}

/// Samples a reflection ray from the BRDF of the given surface.
fn ssr_sample_ray(pbr_input: pbr_types::PbrInput, pixel: vec2<f32>) -> SsrRay {
    let N = pbr_input.N;
    let V = pbr_input.V;
    let F0 = pbr_functions::calculate_F0(pbr_input.material.base_color.rgb, pbr_input.material.metallic, pbr_input.material.reflectance);

    var is_mirror = ssr_is_mirror(pbr_input.material.perceptual_roughness);
    // Approximate mode blurs mirror reflections afterwards; see `blur.wesl`.
    @if(SSR_APPROXIMATE) { is_mirror = true; }
    if (is_mirror) {
        let NdotV = max(dot(N, V), 1e-4);
        return SsrRay(reflect(-V, N), lighting::F_Schlick_vec(F0, 1.0, NdotV), 0.0, 1.0);
    }

    // Build a basis for sampling the BRDF.
    let tangent_to_world = orthonormalize(N);

    let roughness = ssr_ray_roughness(pbr_input.material.perceptual_roughness);

    // Get some random numbers. If the spatio-temporal blue noise (STBN) texture
    // is available (i.e. not the 1x1 placeholder), we use it. Otherwise, we
    // fall back to procedural noise.
    var urand: vec2<f32>;
    var raymarch_jitter: f32;
    if (ssr_has_blue_noise()) {
        let stbn_noise = ssr_blue_noise(pixel);
        urand = stbn_noise.xy;
        // Use the third channel for jitter to avoid correlation with BRDF sampling.
        raymarch_jitter = stbn_noise.z;
    } else {
        var state = ssr_noise_seed(pixel);
        urand = utils::rand_vec2f(&state);
        raymarch_jitter = utils::rand_f(&state);
    }

    // Sample the BRDF.
    let N_tangent = vec3(0.0, 0.0, 1.0);
    let V_tangent = V * tangent_to_world;

    let brdf_sample = sample_specular_brdf(V_tangent, roughness, F0, urand, N_tangent);
    let H_tangent = normalize(V_tangent + brdf_sample.wi);
    let pdf = lighting::ggx_vndf_pdf(V_tangent, H_tangent.z, cross(N_tangent, H_tangent), roughness);
    return SsrRay(tangent_to_world * brdf_sample.wi, brdf_sample.value_over_pdf, pdf, raymarch_jitter);
}

/// Marches a reflection ray through the depth buffer.
fn ssr_raymarch(R_world: vec3<f32>, P_world: vec3<f32>, jitter: f32) -> DepthRayMarchResult {
    var raymarch = ssr_raymarch_setup(R_world, P_world, jitter);
    return depth_ray_march_march(&raymarch);
}

/// Like [`ssr_raymarch`], but ignores hits on the surface the ray started from,
/// whose normal is `N_world`.
///
/// Depth is constant within a texel, so a ray moving away from the camera can
/// fall behind its own starting texel. Bilinear depth normally prevents this,
/// but not next to a silhouette, where it blends in the nearer object.
fn ssr_raymarch_skip_self(
    R_world: vec3<f32>,
    P_world: vec3<f32>,
    N_world: vec3<f32>,
    jitter: f32,
) -> DepthRayMarchResult {
    var raymarch = ssr_raymarch_setup(R_world, P_world, jitter);
    var result = depth_ray_march_march(&raymarch);
    if (result.hit && ssr_hit_own_surface(result.hit_uv, R_world, P_world, N_world)) {
        let delta_cs = raymarch.ray_end_cs - raymarch.ray_start_cs;
        let delta_px = abs(delta_cs.xy) * 0.5 * view.main_pass_viewport.zw;
        let one_texel_t = 1.0 / max(max(delta_px.x, delta_px.y), 1.0);
        raymarch.ray_start_cs += delta_cs * min(result.hit_t + one_texel_t, 1.0);
        result = depth_ray_march_march(&raymarch);
        if (result.hit && ssr_hit_own_surface(result.hit_uv, R_world, P_world, N_world)) {
            result.hit = false;
        }
    }
    return result;
}

/// Whether a ray hit the surface it started from.
///
/// The height of a real hit above the surface's plane is close to the ray's own
/// height there; for a self-intersection it's near 0. The height is measured at
/// the texel's center, where its depth was rasterized.
fn ssr_hit_own_surface(hit_uv: vec2<f32>, R: vec3<f32>, P: vec3<f32>, N: vec3<f32>) -> bool {
    let depth_size = vec2<f32>(textureDimensions(depth_prepass_texture));
    let center_uv = (vec2<f32>(ssr_uv_to_depth_texel(hit_uv)) + 0.5) / depth_size;
    let at_hit = ssr_world_position(hit_uv) - P;
    let at_center = ssr_world_position(center_uv) - P;
    return dot(at_center, N) < 0.25 * length(at_hit) * dot(R, N);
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
