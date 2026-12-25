//! A postprocessing pass that performs screen-space reflections.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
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
            ssr_settings
        },
        pbr_functions,
        pbr_types,
        utils,
        view_transformations::{
            depth_ndc_to_view_z,
            frag_coord_to_ndc,
            ndc_to_frag_coord,
            ndc_to_uv,
            position_ndc_to_world,
            position_view_to_ndc,
            position_world_to_ndc,
            position_world_to_view,
        },
    },
    deferred::{
        functions::pbr_input_from_deferred_gbuffer,
        types as pbr_deferred_types,
    },
    prepass::utils as prepass_utils,
    ssr::raymarch::{
        depth_ray_march_from_cs,
        depth_ray_march_march,
        depth_ray_march_new_from_depth,
        depth_ray_march_to_ws_dir,
        depth_uv_to_ndc,
    },
};
import bevy_render::{
    view::View,
    maths::orthonormalize,
};

@if(ENVIRONMENT_MAP) import package::light_probe::environment_map;
@if(SCREEN_SPACE_AMBIENT_OCCLUSION) import package::render::mesh_view_bindings::screen_space_ambient_occlusion_texture;
@if(SCREEN_SPACE_AMBIENT_OCCLUSION) import package::ssao::utils::ssao_specular_occlusion;

/// The texture representing the color framebuffer.
@group(2) @binding(0) var color_texture: texture_2d<f32>;

/// The sampler that lets us sample from the color framebuffer.
@group(2) @binding(1) var color_sampler: sampler;

// Group 1, bindings 2 and 3 are in `raymarch.wesl`.

@group(2) @binding(4) var stbn_texture: texture_2d_array<f32>;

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

/// Returns the reflected color in the RGB channel and the specular occlusion in
/// the alpha channel.
///
/// The general approach here is similar to [1]. We first project the reflection
/// ray into screen space. Then we perform uniform steps along that screen-space
/// reflected ray, converting each step to view space.
///
/// The arguments are:
///
/// * `R_world`: The reflection vector in world space.
///
/// * `P_world`: The current position in world space.
///
/// * `N_world`: The normal of the surface there.
///
/// * `jitter`: Jitter to apply to the first step of the linear search; 0..=1
///   range.
///
/// [1]: https://lettier.github.io/3d-game-shaders-for-beginners/screen-space-reflection.html
fn evaluate_ssr(R_world: vec3<f32>, P_world: vec3<f32>, N_world: vec3<f32>, jitter: f32) -> vec4<f32> {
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

    var raymarch_result = depth_ray_march_march(&raymarch);
    // A ray that hits the surface it left carries on past it. The march compares
    // the ray with one depth per texel, so a ray that recedes from the camera can
    // fall behind the far side of the texel it starts in. The filtered depth
    // normally tells that apart, but not next to a silhouette, where it blends in
    // the nearer object.
    if (raymarch_result.hit && hit_own_surface(raymarch_result.hit_uv, R_world, P_world, N_world)) {
        // Try once more from a texel past the hit.
        let delta_cs = raymarch.ray_end_cs - raymarch.ray_start_cs;
        let delta_px = abs(delta_cs.xy) * 0.5 * view.main_pass_viewport.zw;
        let one_texel_t = 1.0 / max(max(delta_px.x, delta_px.y), 1.0);
        raymarch.ray_start_cs += delta_cs * min(raymarch_result.hit_t + one_texel_t, 1.0);
        raymarch_result = depth_ray_march_march(&raymarch);
        raymarch_result.hit = raymarch_result.hit && !hit_own_surface(raymarch_result.hit_uv, R_world, P_world, N_world);
    }
    if (raymarch_result.hit) {
        return vec4(reflected_color(raymarch_result.hit_uv, R_world), 0.0);
    }

    return vec4(0.0, 0.0, 0.0, 1.0);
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
///
/// That's the main pass's, plus the environment map's specular light that it
/// left to SSR. Without that, metals would show up black in reflections. That
/// light depends on the direction it's seen from, which is the ray's rather than
/// the camera's.
fn reflected_color(uv: vec2<f32>, R_world: vec3<f32>) -> vec3<f32> {
    var color = textureSampleLevel(color_texture, color_sampler, uv, 0.0).rgb;
    @if(ENVIRONMENT_MAP) {
        let size = vec2<f32>(textureDimensions(depth_prepass_texture));
        let texel = vec2<i32>(clamp(uv * size, vec2(0.0), size - 1.0));
        let depth = textureLoad(depth_prepass_texture, texel, 0);
        let frag_coord = vec4(vec2<f32>(texel) + 0.5, depth, 1.0);
        let gbuffer = textureLoad(deferred_prepass_texture, texel, 0);
        var pbr_input = pbr_input_from_deferred_gbuffer(frag_coord, gbuffer);
        if (ssr_applies(gbuffer, pbr_input)) {
            pbr_input.V = -R_world;
            color += environment_map_specular(frag_coord, pbr_input, vec2(1.0));
        }
    }
    return color;
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    // Copy pixels outside this viewport because the texture swap replaces the full target.
    let fragment = textureLoad(color_texture, vec2<i32>(in.position.xy), 0);
    if any(in.position.xy < view.main_pass_viewport.xy) ||
        any(in.position.xy >= view.main_pass_viewport.xy + view.main_pass_viewport.zw) {
        return fragment;
    }

    // Sample the depth.
    var frag_coord = in.position;
    frag_coord.z = prepass_utils::prepass_depth(in.position, 0u);

    // Load the G-buffer data.
    let gbuffer = textureLoad(deferred_prepass_texture, vec2<i32>(frag_coord.xy), 0);
    let pbr_input = pbr_input_from_deferred_gbuffer(frag_coord, gbuffer);

    let perceptual_roughness = pbr_input.material.perceptual_roughness;

    if (!ssr_applies(gbuffer, pbr_input)) {
        return fragment;
    }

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

    var fade = saturate(min_fade) * saturate(max_fade);

    // Edge fade-out depends only on the current pixel, so skip ray marching
    // when this pixel cannot contribute an SSR hit.
    let ndc_position = frag_coord_to_ndc(vec4(in.position.xy, frag_coord.z, 1.0));
    let uv = ndc_to_uv(ndc_position.xy);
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
    fade *= fade_xy.x * fade_xy.y;

    // Unpack the PBR input.
    let world_position = pbr_input.world_position.xyz;
    let N = pbr_input.N;
    let V = pbr_input.V;

    // Build a basis for sampling the BRDF.
    let tangent_to_world = orthonormalize(N);

    let roughness = lighting::perceptualRoughnessToRoughness(perceptual_roughness);

    let F0 = pbr_functions::calculate_F0(pbr_input.material.base_color.rgb, pbr_input.material.metallic, pbr_input.material.reflectance);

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
            vec2<u32>(in.position.xy) % stbn_dims,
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
        var state = (u32(in.position.x) * 2131358057u) ^
                    (u32(in.position.y) * 3416869721u) ^
                    (globals.frame_count * 1199786941u);
        urand = utils::rand_vec2f(&state);
        raymarch_jitter = utils::rand_f(&state);
    }

    // Sample the BRDF.
    let N_tangent = vec3(0.0, 0.0, 1.0);
    let V_tangent = V * tangent_to_world;

    let brdf_sample = sample_specular_brdf(V_tangent, roughness, F0, urand, N_tangent);
    let R_stochastic = tangent_to_world * brdf_sample.wi;
    let brdf_sample_value_over_pdf = brdf_sample.value_over_pdf;

    // Do the raymarching.
    // A miss has alpha 1.0, preserving the environment-map fallback below.
    var ssr_specular = vec4(0.0, 0.0, 0.0, 1.0);
    var clearcoat_ssr_specular = ssr_specular;
    let Fc = clearcoat_fresnel(pbr_input);
    if (fade != 0.0) {
        ssr_specular = evaluate_ssr(R_stochastic, world_position, N, raymarch_jitter);
        // Reflect in the clearcoat as in a mirror, ignoring its roughness.
        if (Fc > 0.0) {
            let clearcoat_N = pbr_input.clearcoat_N;
            clearcoat_ssr_specular = evaluate_ssr(reflect(-V, clearcoat_N), world_position, clearcoat_N, 1.0);
        }
    }

    // The clearcoat attenuates the base layer's light on the way in and out, as
    // in `environment_map_light_clearcoat`.
    let base_ssr = ssr_specular.rgb * brdf_sample_value_over_pdf * (1.0 - Fc) * (1.0 - Fc);
    var indirect_light = (base_ssr + clearcoat_ssr_specular.rgb * Fc) * fade;

    // Add the specular part of the environment map light, which the main pass
    // left to this one, where the rays didn't hit anything.
    @if(ENVIRONMENT_MAP) {
        let visibility = 1.0 - (1.0 - vec2(ssr_specular.a, clearcoat_ssr_specular.a)) * fade;
        indirect_light += environment_map_specular(frag_coord, pbr_input, visibility);
    }

    // Write the results.
    return vec4(fragment.rgb + indirect_light, fragment.a);
}
