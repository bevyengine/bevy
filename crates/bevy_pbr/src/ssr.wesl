//! A postprocessing pass that performs screen-space reflections.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::{
    render::mesh_view_bindings::{view, deferred_prepass_texture},
    deferred::functions::pbr_input_from_deferred_gbuffer,
    prepass::utils as prepass_utils,
    ssr::common::{
        clearcoat_fresnel,
        color_texture,
        march_ssr_ray,
        reflected_color,
        sample_ssr_ray,
        ssr_applies,
        ssr_fade,
    },
};

@if(ENVIRONMENT_MAP) import package::ssr::common::environment_map_specular;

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
    let raymarch_result = march_ssr_ray(R_world, P_world, N_world, jitter);
    if (raymarch_result.hit) {
        return vec4(reflected_color(raymarch_result.hit_uv), 0.0);
    }

    return vec4(0.0, 0.0, 0.0, 1.0);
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

    let world_position = pbr_input.world_position.xyz;
    let ray = sample_ssr_ray(pbr_input, in.position.xy);

    // Do the raymarching.
    // A miss has alpha 1.0, preserving the environment-map fallback below.
    var ssr_specular = vec4(0.0, 0.0, 0.0, 1.0);
    var clearcoat_ssr_specular = ssr_specular;
    let Fc = clearcoat_fresnel(pbr_input);
    if (fade != 0.0) {
        ssr_specular = evaluate_ssr(ray.R, world_position, pbr_input.N, ray.jitter);
        // Reflect in the clearcoat as in a mirror, ignoring its roughness.
        if (Fc > 0.0) {
            let clearcoat_N = pbr_input.clearcoat_N;
            let clearcoat_R = reflect(-pbr_input.V, clearcoat_N);
            clearcoat_ssr_specular = evaluate_ssr(clearcoat_R, world_position, clearcoat_N, 1.0);
        }
    }

    // The clearcoat attenuates the base layer's light on the way in and out, as
    // in `environment_map_light_clearcoat`.
    let base_ssr = ssr_specular.rgb * ray.value_over_pdf * (1.0 - Fc) * (1.0 - Fc);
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
