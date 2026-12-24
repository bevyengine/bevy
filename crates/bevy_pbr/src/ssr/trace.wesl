//! Traces screen space reflections, at reduced resolution or in approximate mode.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::{
    render::{
        mesh_view_bindings::{view, deferred_prepass_texture, depth_prepass_texture, ssr_settings},
        view_transformations::{depth_ndc_to_view_z, position_ndc_to_world},
    },
    deferred::functions::pbr_input_from_deferred_gbuffer,
    prepass::utils as prepass_utils,
    ssr::{
        common::{march_ssr_ray, ssr_applies, ssr_fade, trace_texel_to_pixel},
        raymarch::depth_uv_to_ndc,
    },
};
import bevy_render::utils::octahedral_encode;

@if(!SSR_APPROXIMATE) import package::ssr::common::sample_ssr_ray;
@if(SSR_APPROXIMATE) import package::ssr::{
    common::{color_texture, missing_specular},
    lobe::{LEVEL_SIGMA, LOBE_SCALE, lobe_reach, plane_depth},
};

struct TraceOutput {
    @location(0) ray: vec4<u32>,
    /// Level 0 of the reflection and distance pyramids; see
    /// `reflection_pyramid.wesl`.
    @if(SSR_APPROXIMATE)
    @location(1) reflection: vec4<f32>,
    @if(SSR_APPROXIMATE)
    @location(2) distance: vec4<f32>,
}

/// Traces reflections for one pixel of each block.
///
/// Each texel stores where the ray went rather than the reflected color, so that
/// every full-resolution pixel nearby can reweigh it by its own BRDF:
///
/// * X is the ray's direction, octahedral-encoded as two 16-bit unorms.
///
/// * Y is the world-space distance to the hit, or -1 for a miss.
///
/// * Z is the PDF of the ray's direction, or zero for a mirror reflection. In
///   approximate mode, it's the perceptual roughness of the surface.
///
/// * W is the traced pixel's NDC depth, or zero if it wasn't traced.
///
/// Y, Z, and W are the bits of an `f32`.
@fragment
fn fragment(in: FullscreenVertexOutput) -> TraceOutput {
    var output: TraceOutput;
    let pixel = vec2<f32>(trace_texel_to_pixel(vec2<i32>(in.position.xy))) + 0.5;
    if any(pixel < view.main_pass_viewport.xy) ||
        any(pixel >= view.main_pass_viewport.xy + view.main_pass_viewport.zw) {
        return output;
    }

    var frag_coord = vec4(pixel, 0.0, 1.0);
    frag_coord.z = prepass_utils::prepass_depth(frag_coord, 0u);
    let gbuffer = textureLoad(deferred_prepass_texture, vec2<i32>(frag_coord.xy), 0);
    let pbr_input = pbr_input_from_deferred_gbuffer(frag_coord, gbuffer);
    if (!ssr_applies(gbuffer, pbr_input)
        || ssr_fade(pbr_input.material.perceptual_roughness, frag_coord) == 0.0) {
        return output;
    }

    let P = pbr_input.world_position.xyz;
    let N = pbr_input.N;
    var R: vec3<f32>;
    var jitter: f32;
    var z: f32;
    @if(SSR_APPROXIMATE) {
        R = reflect(-pbr_input.V, N);
        jitter = 1.0;
        z = pbr_input.material.perceptual_roughness;
    }
    @if(!SSR_APPROXIMATE) {
        // Index the noise by texel rather than by pixel, so that the rays traced
        // form a blue noise pattern among themselves.
        let ray = sample_ssr_ray(pbr_input, in.position.xy);
        R = ray.R;
        jitter = ray.jitter;
        z = ray.pdf;
    }

    let result = march_ssr_ray(R, P, N, jitter);
    let depth_size = vec2<f32>(textureDimensions(depth_prepass_texture));
    let hit_pixel = result.hit_uv * depth_size;
    let hit_texel = clamp(vec2<i32>(hit_pixel), vec2(0), vec2<i32>(depth_size) - 1);
    var distance = -1.0;
    if (result.hit) {
        let hit_depth = textureLoad(depth_prepass_texture, hit_texel, 0);
        distance = length(position_ndc_to_world(vec3(depth_uv_to_ndc(result.hit_uv), hit_depth)) - P);
    }
    output.ray = vec4(
        pack2x16unorm(octahedral_encode(R)),
        bitcast<u32>(distance),
        bitcast<u32>(z),
        bitcast<u32>(max(frag_coord.z, 1e-7)),
    );

    @if(SSR_APPROXIMATE) {
        output.distance = vec4(0.0, 1.0, 0.0, plane_depth(frag_coord.z));
        if (result.hit) {
            output.reflection = vec4(hit_color(hit_texel), 1.0);
            // The foot of what was hit, where it stands on the surface, is about
            // halfway from the pixel to the hit.
            let ray_length = length(hit_pixel - pixel) / f32(ssr_settings.resolution_scale);
            output.distance.x = max(0.5 * ray_length, 1.0);
            // This leaves out how rough the surface is, because each pixel that
            // the reflection blurs into goes by its own roughness.
            let reach = lobe_reach(distance, depth_ndc_to_view_z(max(frag_coord.z, 1e-7)));
            output.distance.z = log2(max(LOBE_SCALE / LEVEL_SIGMA * reach, 1e-3));
        }
    }
    return output;
}

/// Returns the color of what a ray hit, antialiased.
///
/// A surface that the camera sees edge on may face the reflecting one. A whole
/// patch of rays then reads the same few pixels, and a glint that comes and goes in
/// one of them would light up all of the patch. This averages the pixels around the
/// hit that show the same surface, each weighed down by how bright it is.
///
/// This doesn't filter across the edges of what was hit, because that would blend
/// in whatever lies just past them.
@if(SSR_APPROXIMATE)
fn hit_color(texel: vec2<i32>) -> vec3<f32> {
    let last = vec2<i32>(textureDimensions(depth_prepass_texture)) - 1;
    let hit_z = depth_ndc_to_view_z(max(textureLoad(depth_prepass_texture, texel, 0), 1e-7));
    var color = vec3(0.0);
    var total_weight = 0.0;
    for (var i = 0; i < 9; i += 1) {
        let neighbor = clamp(texel + vec2(i % 3, i / 3) - 1, vec2(0), last);
        let z = depth_ndc_to_view_z(max(textureLoad(depth_prepass_texture, neighbor, 0), 1e-7));
        if (abs(z - hit_z) > ssr_settings.thickness) {
            continue;
        }
        let neighbor_color = textureLoad(color_texture, neighbor, 0).rgb;
        let weight = 1.0 / (1.0 + max(max(neighbor_color.r, neighbor_color.g), neighbor_color.b));
        color += weight * neighbor_color;
        total_weight += weight;
    }
    return color / total_weight + missing_specular(texel);
}
