//! A postprocessing pass that performs screen-space reflections.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::{
    render::mesh_view_bindings::{view, deferred_prepass_texture},
    deferred::functions::pbr_input_from_deferred_gbuffer,
    prepass::utils as prepass_utils,
    ssr::common::{clearcoat_fresnel, color_texture, ssr_applies, ssr_fade},
};

@if(ENVIRONMENT_MAP) import package::ssr::common::environment_map_specular;
@if(SSR_SEPARATE_TRACE) import package::ssr::common::specular_albedo;
@if(SSR_SEPARATE_TRACE) import package::ssr::upsample::upsample_mirror_ssr;
@if(SSR_SEPARATE_TRACE && SSR_APPROXIMATE) import package::ssr::approximate::approximate_ssr;
@if(SSR_SEPARATE_TRACE && !SSR_APPROXIMATE) import package::ssr::upsample::upsample_ssr;
@if(!SSR_SEPARATE_TRACE) import package::ssr::common::{march_ssr_ray, reflected_color, sample_ssr_ray};

/// Returns the reflected color in the RGB channel, and 1 for a hit or 0 for a
/// miss in the alpha channel.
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
@if(!SSR_SEPARATE_TRACE)
fn evaluate_ssr(R_world: vec3<f32>, P_world: vec3<f32>, N_world: vec3<f32>, jitter: f32) -> vec4<f32> {
    let raymarch_result = march_ssr_ray(R_world, P_world, N_world, jitter);
    if (raymarch_result.hit) {
        return vec4(reflected_color(raymarch_result.hit_uv, R_world), 1.0);
    }

    return vec4(0.0);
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

    if (!ssr_applies(gbuffer, pbr_input)) {
        return fragment;
    }

    // Edge fade-out depends only on the current pixel, so skip ray marching
    // when this pixel cannot contribute an SSR hit.
    let fade = ssr_fade(pbr_input.material.perceptual_roughness, frag_coord);

    // The light that the rays of each layer found, and the fraction of them that
    // hit something.
    var base_ssr = vec4(0.0);
    var clearcoat_ssr = vec4(0.0);
    let Fc = clearcoat_fresnel(pbr_input);
    if (fade != 0.0) {
        @if(SSR_SEPARATE_TRACE) {
            @if(SSR_APPROXIMATE) { base_ssr = approximate_ssr(frag_coord, pbr_input); }
            @if(!SSR_APPROXIMATE) { base_ssr = upsample_ssr(frag_coord, pbr_input); }
            base_ssr = vec4(base_ssr.rgb * specular_albedo(pbr_input), base_ssr.a);
            // Most clearcoats have the base layer's normal, so this follows the
            // same rays.
            if (Fc > 0.0) {
                clearcoat_ssr = upsample_mirror_ssr(frag_coord, pbr_input, pbr_input.clearcoat_N);
            }
        }
        @if(!SSR_SEPARATE_TRACE) {
            let world_position = pbr_input.world_position.xyz;
            let ray = sample_ssr_ray(pbr_input, in.position.xy);
            base_ssr = evaluate_ssr(ray.R, world_position, pbr_input.N, ray.jitter);
            base_ssr = vec4(base_ssr.rgb * ray.value_over_pdf, base_ssr.a);
            // Reflect in the clearcoat as in a mirror, ignoring its roughness.
            if (Fc > 0.0) {
                let clearcoat_N = pbr_input.clearcoat_N;
                let clearcoat_R = reflect(-pbr_input.V, clearcoat_N);
                clearcoat_ssr = evaluate_ssr(clearcoat_R, world_position, clearcoat_N, 1.0);
            }
        }
    }

    // The clearcoat attenuates the base layer's light on the way in and out, as
    // in `environment_map_light_clearcoat`.
    var indirect_light =
        (base_ssr.rgb * (1.0 - Fc) * (1.0 - Fc) + clearcoat_ssr.rgb * Fc) * fade;

    // Add the specular part of the environment map light, which the main pass
    // left to this one, where the rays didn't hit anything.
    @if(ENVIRONMENT_MAP) {
        let visibility = 1.0 - vec2(base_ssr.a, clearcoat_ssr.a) * fade;
        indirect_light += environment_map_specular(frag_coord, pbr_input, visibility);
    }

    // Write the results.
    return vec4(fragment.rgb + indirect_light, fragment.a);
}
