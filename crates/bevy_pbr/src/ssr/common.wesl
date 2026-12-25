//! Functions shared by the passes of screen space reflections.

import package::{
    render::{
        clustered_forward,
        pbr_lighting as lighting,
        pbr_lighting::{LAYER_BASE, LAYER_CLEARCOAT},
        mesh_view_bindings::{
            view,
            globals,
            depth_prepass_texture,
            deferred_prepass_texture,
            ssr_settings,
        },
        pbr_functions,
        pbr_types,
        utils,
        view_transformations::{
            frag_coord_to_uv,
            position_ndc_to_world,
            position_world_to_ndc,
            position_world_to_view,
        },
    },
    deferred::functions::pbr_input_from_deferred_gbuffer,
    ssr::raymarch::{
        depth_ray_march_from_cs,
        depth_ray_march_march,
        depth_ray_march_new_from_depth,
        depth_ray_march_to_ws_dir,
        depth_uv_to_ndc,
        ndc_to_depth_uv,
        DepthRayMarchResult,
    },
};
import bevy_render::maths::orthonormalize;
@if(MOTION_VECTOR_PREPASS) import package::prepass::utils::prepass_motion_vector;

@if(ENVIRONMENT_MAP) import package::light_probe::environment_map;
@if(SCREEN_SPACE_AMBIENT_OCCLUSION) import package::render::mesh_view_bindings::screen_space_ambient_occlusion_texture;
@if(SCREEN_SPACE_AMBIENT_OCCLUSION) import package::ssao::utils::ssao_specular_occlusion;

/// The texture representing the color framebuffer.
@group(2) @binding(0) var color_texture: texture_2d<f32>;

/// The sampler that lets us sample from the color framebuffer.
@group(2) @binding(1) var color_sampler: sampler;

// Group 2, bindings 2, 3 and 5 are in `raymarch.wesl`.

@group(2) @binding(4) var stbn_texture: texture_2d_array<f32>;

/// The reflections traced at reduced resolution; see `trace.wesl` for the layout.
@group(2) @binding(6) var trace_texture: texture_2d<u32>;

/// Returns which pixel of each block traces reflections this frame, relative to
/// the block's corner.
///
/// This cycles through every pixel of the block, so that temporal antialiasing
/// accumulates a full-resolution result. Approximate mode doesn't rely on that, so
/// it always traces the same pixel, or its reflections would flicker.
fn trace_offset() -> vec2<i32> {
    let scale = i32(ssr_settings.resolution_scale);
    @if(SSR_APPROXIMATE) { return vec2(scale / 2); }
    let index = i32(globals.frame_count % u32(scale * scale));
    // Step diagonally, so that consecutive frames trace far-apart pixels.
    let x = index % scale;
    return vec2(x, (index / scale + x) % scale);
}

/// Returns the pixel that traces the reflection for a texel of the trace texture.
fn trace_texel_to_pixel(texel: vec2<i32>) -> vec2<i32> {
    return texel * i32(ssr_settings.resolution_scale) + trace_offset();
}

/// The inverse of `trace_texel_to_pixel`, for any position on screen. Whole
/// numbers are at the pixels that were traced.
fn pixel_to_trace_coord(pixel: vec2<f32>) -> vec2<f32> {
    return (pixel - 0.5 - vec2<f32>(trace_offset())) / f32(ssr_settings.resolution_scale);
}

/// Whether the main pass left a surface's environment map specular light to SSR;
/// see `use_ssr` in `pbr_functions.wesl`.
fn ssr_applies(gbuffer: vec4<u32>, pbr_input: pbr_types::PbrInput) -> bool {
    // Nothing deferred was drawn here: this is the background, or a surface
    // drawn in the forward pass, which already has all of its light.
    if (all(gbuffer.rgb == vec3(0u))) {
        return false;
    }

    let perceptual_roughness = pbr_input.material.perceptual_roughness;
    // Unlit surfaces have no specular light.
    return (pbr_input.material.flags & pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT) == 0u
        && perceptual_roughness <= ssr_settings.max_perceptual_roughness
        && perceptual_roughness >= ssr_settings.min_perceptual_roughness;
}

/// Returns how strongly SSR applies to a surface of the given roughness, from 0
/// to 1.
fn ssr_fade(perceptual_roughness: f32, frag_coord: vec4<f32>) -> f32 {
    var min_fade: f32;
    if (ssr_settings.min_perceptual_roughness >= ssr_settings.min_perceptual_roughness_fully_active) {
        min_fade = step(ssr_settings.min_perceptual_roughness, perceptual_roughness);
    } else {
        min_fade = smoothstep(
            ssr_settings.min_perceptual_roughness,
            ssr_settings.min_perceptual_roughness_fully_active,
            perceptual_roughness
        );
    }

    var max_fade: f32;
    if (ssr_settings.max_perceptual_roughness_starts_to_fade >= ssr_settings.max_perceptual_roughness) {
        max_fade = step(perceptual_roughness, ssr_settings.max_perceptual_roughness);
    } else {
        max_fade = 1.0 - smoothstep(
            ssr_settings.max_perceptual_roughness_starts_to_fade,
            ssr_settings.max_perceptual_roughness,
            perceptual_roughness
        );
    }

    let fade = saturate(min_fade) * saturate(max_fade);

    // Fade out towards the edges of the screen.
    let uv = frag_coord_to_uv(frag_coord.xy);
    let dist = min(uv, vec2(1.0) - uv);
    var fade_xy: vec2<f32>;
    if (ssr_settings.edge_fadeout_no_longer_active >= ssr_settings.edge_fadeout_fully_active) {
        fade_xy = step(vec2(ssr_settings.edge_fadeout_no_longer_active), dist);
    } else {
        fade_xy = smoothstep(
            vec2(ssr_settings.edge_fadeout_no_longer_active),
            vec2(ssr_settings.edge_fadeout_fully_active),
            dist
        );
    }
    return fade * fade_xy.x * fade_xy.y;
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

    // Height-correlated Smith G2 / G1(V)
    let a2 = roughness * roughness;
    let lambdaV = NdotL * sqrt((NdotV - a2 * NdotV) * NdotV + a2);
    let lambdaL = NdotV * sqrt((NdotL - a2 * NdotL) * NdotL + a2);

    brdf_sample.wi = wi;
    brdf_sample.value_over_pdf = F * (NdotV * NdotL + lambdaV) / (lambdaV + lambdaL);

    return brdf_sample;
}

/// Surfaces smoother than this are traced as perfect mirrors, which are free of
/// noise. At that roughness, the difference is too small to see.
const MIRROR_ROUGHNESS: f32 = 0.1;

/// From `MIRROR_ROUGHNESS` to this roughness, the spread of the rays grows to
/// that of the surface's actual roughness, so that there's no visible boundary.
const MIRROR_ROUGHNESS_END: f32 = 0.2;

fn is_mirror(perceptual_roughness: f32) -> bool {
    return perceptual_roughness < MIRROR_ROUGHNESS;
}

/// Returns the roughness (not perceptual) that rays are sampled with.
fn ssr_ray_roughness(perceptual_roughness: f32) -> f32 {
    let ramped = saturate(perceptual_roughness) *
        smoothstep(MIRROR_ROUGHNESS, MIRROR_ROUGHNESS_END, perceptual_roughness);
    // Keep the GGX distribution finite.
    return max(ramped * ramped, 1e-3);
}

/// A ray sampled from the specular BRDF of a surface.
struct SsrRay {
    /// The direction, in world space.
    R: vec3<f32>,
    /// The BRDF over the PDF of the direction.
    value_over_pdf: vec3<f32>,
    /// The PDF of the direction, or zero for a mirror reflection.
    pdf: f32,
    /// Jitter to apply to the first step of the raymarch; 0..=1 range.
    jitter: f32,
}

/// Samples a reflection ray for a surface, using the noise at `pixel`.
fn sample_ssr_ray(pbr_input: pbr_types::PbrInput, pixel: vec2<f32>) -> SsrRay {
    let F0 = pbr_functions::calculate_F0(pbr_input.material.base_color.rgb, pbr_input.material.metallic, pbr_input.material.reflectance);

    if (is_mirror(pbr_input.material.perceptual_roughness)) {
        let NdotV = max(dot(pbr_input.N, pbr_input.V), 1e-4);
        return SsrRay(
            reflect(-pbr_input.V, pbr_input.N),
            lighting::F_Schlick_vec(F0, 1.0, NdotV),
            0.0,
            1.0,
        );
    }

    let roughness = ssr_ray_roughness(pbr_input.material.perceptual_roughness);

    // Get some random numbers. If the spatio-temporal blue noise (STBN) texture
    // is available (i.e. not the 1x1 placeholder), we use it. Otherwise, we
    // fall back to procedural noise.
    let stbn_dims = textureDimensions(stbn_texture);
    var urand: vec2<f32>;
    var raymarch_jitter: f32;
    if (all(stbn_dims > vec2(1u))) {
        let stbn_layers = textureNumLayers(stbn_texture);
        let stbn_noise = textureLoad(
            stbn_texture,
            vec2<u32>(pixel) % stbn_dims,
            i32(globals.frame_count % u32(stbn_layers)),
            0
        );
        urand = stbn_noise.xy;
        // Use the third channel for jitter to avoid correlation with BRDF sampling.
        raymarch_jitter = stbn_noise.z;
    } else {
        // Fallback to PCG-based procedural noise.
        // We use a XOR-sum of products with large primes to decorrelate the
        // seed from the screen-space coordinates and frame count, avoiding
        // visible "crawling" artifacts.
        var state = (u32(pixel.x) * 2131358057u) ^
                    (u32(pixel.y) * 3416869721u) ^
                    (globals.frame_count * 1199786941u);
        urand = utils::rand_vec2f(&state);
        raymarch_jitter = utils::rand_f(&state);
    }

    // Build a basis for sampling the BRDF.
    let tangent_to_world = orthonormalize(pbr_input.N);

    // Sample the BRDF.
    let N_tangent = vec3(0.0, 0.0, 1.0);
    let V_tangent = pbr_input.V * tangent_to_world;

    let brdf_sample = sample_specular_brdf(V_tangent, roughness, F0, urand, N_tangent);
    let H_tangent = normalize(V_tangent + brdf_sample.wi);
    let pdf = ggx_vndf_pdf(roughness, max(V_tangent.z, 1e-4), H_tangent);
    return SsrRay(tangent_to_world * brdf_sample.wi, brdf_sample.value_over_pdf, pdf, raymarch_jitter);
}

/// Returns the probability density of `sample_visible_ggx` sampling a direction,
/// per unit solid angle. The half vector is in tangent space.
fn ggx_vndf_pdf(roughness: f32, NdotV: f32, H_tangent: vec3<f32>) -> f32 {
    let a2 = roughness * roughness;
    // D * G1(V) / (4 NdotV), with G1(V) = 2 NdotV / (NdotV + sqrt(a2 + (1 - a2) NdotV²)).
    let D = lighting::D_GGX(roughness, H_tangent.z, vec3(H_tangent.xy, 0.0));
    return D / (2.0 * (NdotV + sqrt(a2 + (1.0 - a2) * NdotV * NdotV)));
}

/// Marches a reflection ray through the depth buffer, from a surface at
/// `P_world` with the normal `N_world` towards `R_world`.
///
/// A ray that hits the surface it left carries on past it. The march compares
/// the ray with one depth per texel, so a ray that recedes from the camera can
/// fall behind the far side of the texel it starts in. The filtered depth
/// normally tells that apart, but not next to a silhouette, where it blends in
/// the nearer object.
fn march_ssr_ray(R_world: vec3<f32>, P_world: vec3<f32>, N_world: vec3<f32>, jitter: f32) -> DepthRayMarchResult {
    let depth_size = vec2<f32>(textureDimensions(depth_prepass_texture));

    var raymarch = depth_ray_march_new_from_depth(depth_size);
    depth_ray_march_from_cs(&raymarch, position_world_to_ndc(P_world));
    depth_ray_march_to_ws_dir(&raymarch, normalize(R_world));
    raymarch.linear_steps = ssr_settings.linear_steps;
    raymarch.bisection_steps = ssr_settings.bisection_steps;
    raymarch.use_secant = ssr_settings.use_secant != 0u;
    raymarch.depth_thickness_linear_z = ssr_settings.thickness;
    raymarch.jitter = jitter;
    raymarch.march_behind_surfaces = false;
    raymarch.depth_pyramid_max_steps = ssr_settings.depth_pyramid_max_steps;

    var result = depth_ray_march_march(&raymarch);
    if (result.hit && hit_own_surface(result.hit_uv, R_world, P_world, N_world)) {
        // Try once more from a texel past the hit.
        let delta_cs = raymarch.ray_end_cs - raymarch.ray_start_cs;
        let delta_px = abs(delta_cs.xy) * 0.5 * view.main_pass_viewport.zw;
        let one_texel_t = 1.0 / max(max(delta_px.x, delta_px.y), 1.0);
        raymarch.ray_start_cs += delta_cs * min(result.hit_t + one_texel_t, 1.0);
        result = depth_ray_march_march(&raymarch);
        result.hit = result.hit && !hit_own_surface(result.hit_uv, R_world, P_world, N_world);
    }
    return result;
}

/// Whether what a ray from `P` towards `R` hit is the surface it left, whose
/// normal is `N`.
///
/// A real hit lies about as far off that surface as the ray had got by then.
/// This compares the depth at the center of the texel, which is where the depth
/// buffer sampled it.
fn hit_own_surface(hit_uv: vec2<f32>, R: vec3<f32>, P: vec3<f32>, N: vec3<f32>) -> bool {
    let depth_size = vec2<f32>(textureDimensions(depth_prepass_texture));
    let texel = clamp(floor(hit_uv * depth_size), vec2(0.0), depth_size - 1.0);
    let depth = textureLoad(depth_prepass_texture, vec2<i32>(texel), 0);
    let at_hit = position_ndc_to_world(vec3(depth_uv_to_ndc(hit_uv), depth)) - P;
    let at_center = position_ndc_to_world(vec3(depth_uv_to_ndc((texel + 0.5) / depth_size), depth)) - P;
    return dot(at_center, N) < 0.25 * length(at_hit) * dot(R, N);
}

/// Returns the specular occlusion that the deferred lighting pass applies to the
/// environment map.
fn specular_occlusion(frag_coord: vec4<f32>, pbr_input: pbr_types::PbrInput) -> f32 {
    @if(SCREEN_SPACE_AMBIENT_OCCLUSION) {
        let ssao_tex_pos = vec2<i32>(frag_coord.xy - view.main_pass_viewport.xy);
        let ssao = textureLoad(screen_space_ambient_occlusion_texture, ssao_tex_pos, 0i).r;
        let NdotV = clamp(dot(pbr_input.N, pbr_input.V), 0.0001, 1.0);
        let roughness = lighting::perceptualRoughnessToRoughness(pbr_input.material.perceptual_roughness);
        return ssao_specular_occlusion(ssao, NdotV, roughness);
    }
    @if(!SCREEN_SPACE_AMBIENT_OCCLUSION)
    return pbr_input.specular_occlusion;
}

/// The fraction of the light from around the mirror direction that the base layer
/// of a surface reflects.
fn specular_albedo(pbr_input: pbr_types::PbrInput) -> vec3<f32> {
    let F0 = pbr_functions::calculate_F0(pbr_input.material.base_color.rgb, pbr_input.material.metallic, pbr_input.material.reflectance);
    let NdotV = max(dot(pbr_input.N, pbr_input.V), 1e-4);
    let F_ab = lighting::F_AB(pbr_input.material.perceptual_roughness, NdotV);
    return F0 * F_ab.x + F_ab.y;
}

/// How much of the light a surface reflects is reflected by its clearcoat.
fn clearcoat_fresnel(pbr_input: pbr_types::PbrInput) -> f32 {
    let NdotV = clamp(dot(pbr_input.clearcoat_N, pbr_input.V), 0.0001, 1.0);
    // 0.04 is a hardcoded value for F0 from the Filament spec.
    return lighting::F_Schlick(0.04, 1.0, NdotV) * pbr_input.material.clearcoat;
}

/// Returns the environment map's specular light on a surface that the main pass
/// left to this one, scaled by `visibility.x` for the base layer and
/// `visibility.y` for the clearcoat.
///
/// TODO: Merge this with the duplicated code in `apply_pbr_lighting`.
@if(ENVIRONMENT_MAP)
fn environment_map_specular(
    frag_coord: vec4<f32>,
    pbr_input: pbr_types::PbrInput,
    visibility: vec2<f32>,
) -> vec3<f32> {
    let N = pbr_input.N;
    let V = pbr_input.V;
    let perceptual_roughness = pbr_input.material.perceptual_roughness;
    let NdotV = clamp(dot(N, V), 0.0001, 1.0);

    // The clearcoat can have its own roughness and its own normal.
    let clearcoat_N = pbr_input.clearcoat_N;
    let clearcoat_perceptual_roughness = pbr_input.material.clearcoat_perceptual_roughness;

    // Pack all the values into a structure.
    //
    // This uses the mirror direction, rather than a random one, because the
    // prefiltered environment map already accounts for roughness.
    var lighting_input: lighting::LightingInput;
    lighting_input.layers[LAYER_BASE].NdotV = NdotV;
    lighting_input.layers[LAYER_BASE].N = N;
    lighting_input.layers[LAYER_BASE].R = reflect(-V, N);
    lighting_input.layers[LAYER_BASE].perceptual_roughness = perceptual_roughness;
    lighting_input.layers[LAYER_BASE].roughness = lighting::perceptualRoughnessToRoughness(perceptual_roughness);
    lighting_input.layers[LAYER_CLEARCOAT].NdotV = clamp(dot(clearcoat_N, V), 0.0001, 1.0);
    lighting_input.layers[LAYER_CLEARCOAT].N = clearcoat_N;
    lighting_input.layers[LAYER_CLEARCOAT].R = reflect(-V, clearcoat_N);
    lighting_input.layers[LAYER_CLEARCOAT].perceptual_roughness = clearcoat_perceptual_roughness;
    lighting_input.layers[LAYER_CLEARCOAT].roughness =
        lighting::perceptualRoughnessToRoughness(clearcoat_perceptual_roughness);
    lighting_input.P = pbr_input.world_position.xyz;
    lighting_input.V = V;
    lighting_input.metallic = pbr_input.material.metallic;
    lighting_input.F0_dielectric = pbr_functions::calculate_F0_dielectric(pbr_input.material.reflectance);
    lighting_input.F0_metallic = pbr_input.material.base_color.rgb;
    lighting_input.F_ab = lighting::F_AB(perceptual_roughness, NdotV);
    lighting_input.clearcoat_strength = pbr_input.material.clearcoat;

    // Determine which cluster we're in. We'll need this to find the right
    // reflection probe.
    let cluster_index = clustered_forward::view_fragment_cluster_index(
        frag_coord.xy, position_world_to_view(lighting_input.P).z, pbr_input.is_orthographic);
    var clusterable_object_index_ranges =
        clustered_forward::unpack_clusterable_object_index_ranges(cluster_index);

    // We pass `true` for `found_diffuse_indirect` here because we only want
    // the specular part; the diffuse part was already accumulated in the
    // main PBR pass.
    let Fc = clearcoat_fresnel(pbr_input);
    var specular = vec3(0.0);
    if (visibility.x > 0.0) {
        specular += environment_map::environment_map_light_base(
            &lighting_input, &clusterable_object_index_ranges, true
        ).specular * (1.0 - Fc) * (1.0 - Fc) * visibility.x;
    }
    if (Fc > 0.0 && visibility.y > 0.0) {
        specular += environment_map::compute_radiances(
            lighting_input.layers[LAYER_CLEARCOAT],
            &clusterable_object_index_ranges,
            lighting_input.P,
            true,
        ).radiance * Fc * visibility.y;
    }
    return specular * specular_occlusion(frag_coord, pbr_input) * view.exposure;
}

/// Returns the light that a ray towards `R_world` finds at `uv` of the depth
/// buffer.
fn reflected_color(uv: vec2<f32>, R_world: vec3<f32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(depth_prepass_texture));
    let texel = vec2<i32>(clamp(uv * size, vec2(0.0), size - 1.0));
    return textureSampleLevel(color_texture, color_sampler, uv, 0.0).rgb + missing_specular(texel, R_world);
}

/// Returns the environment map's specular light that the surface at a texel of the
/// depth buffer sends back along a ray towards `R_world`, if the main pass left it
/// to SSR.
///
/// The color that reflections read lacks it, and without it, metals would show up
/// black in them. It depends on the direction it's seen from, which is the ray's
/// rather than the camera's.
fn missing_specular(texel: vec2<i32>, R_world: vec3<f32>) -> vec3<f32> {
    @if(ENVIRONMENT_MAP) {
        let depth = textureLoad(depth_prepass_texture, texel, 0);
        let frag_coord = vec4(vec2<f32>(texel) + 0.5, depth, 1.0);
        let gbuffer = textureLoad(deferred_prepass_texture, texel, 0);
        var pbr_input = pbr_input_from_deferred_gbuffer(frag_coord, gbuffer);
        if (ssr_applies(gbuffer, pbr_input)) {
            pbr_input.V = -R_world;
            return environment_map_specular(frag_coord, pbr_input, vec2(1.0));
        }
    }
    return vec3(0.0);
}

/// The last frame, antialiased. In alpha, it's 0 where there wasn't one.
@if(SSR_APPROXIMATE)
@group(2) @binding(13) var history_texture: texture_2d<f32>;

/// Like `reflected_color`, but from the last frame if there was one, with 1 in
/// alpha, or else 0.
///
/// The last frame is antialiased, and has reflections and transparent objects of
/// its own.
@if(SSR_APPROXIMATE)
fn reflected_history(uv: vec2<f32>) -> vec4<f32> {
    // The history isn't jittered, so take out this frame's jitter.
    let size = vec2<f32>(textureDimensions(depth_prepass_texture));
    let texel = clamp(floor(uv * size), vec2(0.0), size - 1.0);
    let depth = max(textureLoad(depth_prepass_texture, vec2<i32>(texel), 0), 1e-7);
    let world_position = position_ndc_to_world(vec3(depth_uv_to_ndc(uv), depth));
    let clip = view.unjittered_clip_from_world * vec4(world_position, 1.0);
    var history_uv = ndc_to_depth_uv(clip.xy / clip.w);
    @if(MOTION_VECTOR_PREPASS) {
        history_uv -= prepass_motion_vector(vec4(texel + 0.5, 0.0, 1.0), 0u);
    }
    // Read what just came into view from the nearest edge. This frame has no
    // reflections of its own yet, so it's darker, and switching between the two
    // would flicker along the edges of the screen.
    let edge = 0.5 / vec2<f32>(textureDimensions(history_texture));
    let history = textureSampleLevel(
        history_texture, color_sampler, clamp(history_uv, edge, 1.0 - edge), 0.0);
    if (history.a <= 0.0) {
        return vec4(0.0);
    }
    var color = history.rgb;
    @if(SSR_HISTORY_TONEMAPPED) {
        // The inverse of TAA's tonemapping. Half floats can round bright colors up
        // to 1, which stands for infinity.
        color /= max(1.0 - max(max(color.r, color.g), color.b), 1.0 / 4096.0);
    }
    return vec4(color, 1.0);
}
