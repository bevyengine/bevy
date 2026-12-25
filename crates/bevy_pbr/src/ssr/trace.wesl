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
    common::{color_texture, missing_specular, reflected_history},
    lobe::{
        flat_lobe,
        LEVEL_SIGMA,
        Lobe,
        LOBE_SCALE,
        lobe_long_axis,
        lobe_reach,
        lobe_sigma,
        pack_lobe,
        plane_depth,
    },
    raymarch::is_orthographic,
};
@if(SSR_APPROXIMATE) import package::{
    deferred::types::unpack_24bit_normal,
    render::{
        pbr_functions::calculate_view,
        pbr_types,
        view_transformations::frag_coord_to_ndc,
    },
};
@if(SSR_APPROXIMATE) import bevy_render::{maths::orthonormalize, utils::octahedral_decode};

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
///   approximate mode, it's the surface's roughness and lobe, from `pack_lobe`.
///
/// * W is the traced pixel's NDC depth, or zero if it wasn't traced.
///
/// Y and W are the bits of an `f32`, and so is the PDF.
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
    var pdf = 0.0;
    @if(SSR_APPROXIMATE) {
        R = reflect(-pbr_input.V, N);
        jitter = 1.0;
    }
    @if(!SSR_APPROXIMATE) {
        // Index the noise by texel rather than by pixel, so that the rays traced
        // form a blue noise pattern among themselves.
        let ray = sample_ssr_ray(pbr_input, in.position.xy);
        R = ray.R;
        jitter = ray.jitter;
        pdf = ray.pdf;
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
        bitcast<u32>(pdf),
        bitcast<u32>(max(frag_coord.z, 1e-7)),
    );

    @if(SSR_APPROXIMATE) {
        var lobe = flat_lobe(lobe_long_axis(N, pbr_input.V));
        if (result.hit) {
            lobe = curved_lobe(vec2<i32>(pixel), pbr_input, frag_coord.z, R, distance);
        }
        output.ray.z = pack_lobe(pbr_input.material.perceptual_roughness, lobe);

        output.distance = vec4(0.0, 1.0, 0.0, plane_depth(frag_coord.z));
        if (result.hit) {
            output.reflection = reflected_history(result.hit_uv);
            if (output.reflection.a == 0.0) {
                output.reflection = vec4(hit_color(hit_texel, R), 1.0);
            }
            // The foot of what was hit, where it stands on the surface, is about
            // halfway from the pixel to the hit.
            let ray_length = length(hit_pixel - pixel) / f32(ssr_settings.resolution_scale);
            output.distance.x = max(0.5 * ray_length, 1.0);
            // This leaves out how rough the surface is, because each pixel that
            // the reflection blurs into goes by its own roughness.
            let reach = lobe.narrow * lobe_reach(distance, depth_ndc_to_view_z(max(frag_coord.z, 1e-7)));
            output.distance.z = log2(max(LOBE_SCALE / LEVEL_SIGMA * reach, 1e-3));
        }
    }
    return output;
}

/// Returns the color of what a ray towards `R` hit, antialiased.
///
/// A surface that the camera sees edge on may face the reflecting one. A whole
/// patch of rays then reads the same few pixels, and a glint that comes and goes in
/// one of them would light up all of the patch. This averages the pixels around the
/// hit that show the same surface, each weighed down by how bright it is.
///
/// This doesn't filter across the edges of what was hit, because that would blend
/// in whatever lies just past them.
@if(SSR_APPROXIMATE)
fn hit_color(texel: vec2<i32>, R: vec3<f32>) -> vec3<f32> {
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
    return color / total_weight + missing_specular(texel, R);
}

/// How a curved surface blurs what it reflects, `distance` away.
///
/// A curved mirror shrinks what it reflects: from one pixel to the next, the
/// point its ray lands on moves further than from a flat one, so the lobe,
/// which is as wide there either way, covers fewer pixels. A pipe does so only
/// around it, not along it. So this takes the ellipse that a flat surface blurs
/// over on screen to where the rays land, and back through this surface.
@if(SSR_APPROXIMATE)
fn curved_lobe(
    pixel: vec2<i32>,
    pbr_input: pbr_types::PbrInput,
    depth: f32,
    R: vec3<f32>,
    distance: f32,
) -> Lobe {
    let first = vec2<i32>(view.main_pass_viewport.xy);
    let last = first + vec2<i32>(view.main_pass_viewport.zw) - 1;
    let landing = orthonormalize(R);
    // How far the landing point moves, on this surface and on a flat one.
    var curved: mat2x2<f32>;
    var plane: mat2x2<f32>;
    for (var axis = 0; axis < 2; axis += 1) {
        // To the side where the depth changes the least, as the other may be
        // past the surface's edge.
        let step = select(vec2(0, 1), vec2(1, 0), axis == 0) * i32(ssr_settings.resolution_scale);
        let before = clamp(pixel - step, first, last);
        let after = clamp(pixel + step, first, last);
        let depth_before = textureLoad(depth_prepass_texture, before, 0);
        let depth_after = textureLoad(depth_prepass_texture, after, 0);
        let use_before = all(after == pixel) ||
            (any(before != pixel) && abs(depth_before - depth) < abs(depth_after - depth));
        let neighbor = select(after, before, use_before);
        let neighbor_depth = select(depth_after, depth_before, use_before);
        let P = position_ndc_to_world(frag_coord_to_ndc(vec4(vec2<f32>(neighbor) + 0.5, neighbor_depth, 1.0)));
        let gbuffer = textureLoad(deferred_prepass_texture, neighbor, 0);
        let N = octahedral_decode(unpack_24bit_normal(gbuffer.a));
        let V = calculate_view(vec4(P, 1.0), is_orthographic());
        let moved = P - pbr_input.world_position.xyz;
        let side = select(1.0, -1.0, use_before);
        curved[axis] = side * ((moved + distance * (reflect(-V, N) - R)) * landing).xy;
        plane[axis] = side * ((moved + distance * (reflect(-V, pbr_input.N) - R)) * landing).xy;
    }
    let long_axis = lobe_long_axis(pbr_input.N, pbr_input.V);
    var lobe = flat_lobe(long_axis);
    let area = determinant(curved);
    // All the rays land on one point.
    if (abs(area) <= 1e-6 * abs(determinant(plane))) {
        return lobe;
    }
    let to_screen = mat2x2(curved[1].y, -curved[0].y, -curved[1].x, curved[0].x) * plane;
    let along = to_screen * lobe.axis / area;
    let across = to_screen * vec2(-lobe.axis.y, lobe.axis.x) * lobe.aspect / area;
    // The axes of the ellipse that these two span.
    let xx = along.x * along.x + across.x * across.x;
    let yy = along.y * along.y + across.y * across.y;
    let xy = along.x * along.y + across.x * across.y;
    let middle = 0.5 * (xx + yy);
    let apart = length(vec2(0.5 * (xx - yy), xy));
    // One that focuses instead blurs like a flat one, at most.
    let longest = sqrt(middle + apart);
    // Rays this far apart can't tell a blur narrower than level 0's from it:
    // where the reflection shrinks to less, each would show as a dot.
    let flat_width = LOBE_SCALE / LEVEL_SIGMA * lobe.aspect
        * lobe_sigma(distance, depth_ndc_to_view_z(max(depth, 1e-7)), pbr_input.material.perceptual_roughness);
    let least = min(lobe.aspect / max(flat_width, 1.0), longest);
    let narrow = clamp(abs(along.x * across.y - along.y * across.x) / longest, least, max(lobe.aspect, least));
    // Nor longer than 4 times its width, unless a flat one's is: each sample
    // along it costs as much, and the further ones are of rays that say less
    // of this surface.
    let long = max(min(min(longest, 1.0), narrow / min(lobe.aspect, 0.25)), narrow);
    if (abs(long - 1.0) < 0.02 && abs(narrow - lobe.aspect) < 0.02 * lobe.aspect) {
        return lobe;
    }
    let angle = 0.5 * atan2(2.0 * xy, xx - yy);
    return Lobe(min(narrow / lobe.aspect, 1.0), long, min(narrow / long, 1.0), vec2(cos(angle), sin(angle)));
}
