//! Traces screen space reflections at reduced resolution.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::{
    render::{
        mesh_view_bindings::{view, deferred_prepass_texture, depth_prepass_texture},
        view_transformations::position_ndc_to_world,
    },
    deferred::functions::pbr_input_from_deferred_gbuffer,
    prepass::utils as prepass_utils,
    ssr::{
        common::{march_ssr_ray, sample_ssr_ray, ssr_applies, ssr_fade, trace_texel_to_pixel},
        raymarch::depth_uv_to_ndc,
    },
};
import bevy_render::utils::octahedral_encode;

/// Traces reflections for one pixel of each block.
///
/// Each texel stores where the ray went rather than the reflected color, so that
/// every full-resolution pixel nearby can reweigh it by its own BRDF:
///
/// * X is the ray's direction, octahedral-encoded as two 16-bit unorms.
///
/// * Y is the world-space distance to the hit, or -1 for a miss.
///
/// * Z is the PDF of the ray's direction, or zero for a mirror reflection.
///
/// * W is the traced pixel's NDC depth, or zero if it wasn't traced.
///
/// Y, Z, and W are the bits of an `f32`.
@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<u32> {
    let pixel = vec2<f32>(trace_texel_to_pixel(vec2<i32>(in.position.xy))) + 0.5;
    if any(pixel < view.main_pass_viewport.xy) ||
        any(pixel >= view.main_pass_viewport.xy + view.main_pass_viewport.zw) {
        return vec4(0u);
    }

    var frag_coord = vec4(pixel, 0.0, 1.0);
    frag_coord.z = prepass_utils::prepass_depth(frag_coord, 0u);
    let gbuffer = textureLoad(deferred_prepass_texture, vec2<i32>(frag_coord.xy), 0);
    let pbr_input = pbr_input_from_deferred_gbuffer(frag_coord, gbuffer);
    if (!ssr_applies(gbuffer, pbr_input)
        || ssr_fade(pbr_input.material.perceptual_roughness, frag_coord) == 0.0) {
        return vec4(0u);
    }

    // Index the noise by texel rather than by pixel, so that the rays traced form
    // a blue noise pattern among themselves.
    let P = pbr_input.world_position.xyz;
    let ray = sample_ssr_ray(pbr_input, in.position.xy);
    let result = march_ssr_ray(ray.R, P, pbr_input.N, ray.jitter);
    var distance = -1.0;
    if (result.hit) {
        let depth_size = vec2<f32>(textureDimensions(depth_prepass_texture));
        let hit_depth = textureLoad(depth_prepass_texture, vec2<i32>(result.hit_uv * depth_size), 0);
        distance = length(position_ndc_to_world(vec3(depth_uv_to_ndc(result.hit_uv), hit_depth)) - P);
    }

    return vec4(
        pack2x16unorm(octahedral_encode(ray.R)),
        bitcast<u32>(distance),
        bitcast<u32>(ray.pdf),
        bitcast<u32>(max(frag_coord.z, 1e-7)),
    );
}
