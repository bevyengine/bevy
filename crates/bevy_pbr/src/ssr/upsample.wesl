//! Reconstructs full-resolution reflections from those traced at reduced
//! resolution.

import package::{
    render::{
        pbr_lighting as lighting,
        pbr_types,
        mesh_view_bindings::{globals, depth_prepass_texture, ssr_settings},
        utils,
        view_transformations::{
            depth_ndc_to_view_z,
            frag_coord_to_ndc,
            position_ndc_to_world,
            position_world_to_ndc,
        },
    },
    ssr::{
        common::{
            hit_own_surface,
            is_mirror,
            pixel_to_trace_coord,
            reflected_color,
            ssr_ray_roughness,
            stbn_texture,
            trace_texel_to_pixel,
            trace_texture,
        },
        raymarch::{depth_uv_to_ndc, ndc_to_depth_uv},
    },
};
import bevy_render::utils::octahedral_decode;
@if(SSR_APPROXIMATE) import package::ssr::common::reflected_history;

/// Above this roughness, a pixel reuses all of the 4x4 nearest rays rather than
/// 4 of them, as they scatter too widely for 4 to average out.
const REUSE_ALL_ROUGHNESS: f32 = 0.35;

/// How much a ray traced from a pixel at `origin_depth` tells of one at
/// `view_z`, so that reflections don't bleed across edges.
fn depth_weight(origin_depth: f32, view_z: f32) -> f32 {
    let relative_difference = abs(depth_ndc_to_view_z(origin_depth) - view_z) / max(abs(view_z), 1e-4);
    return exp(-50.0 * relative_difference);
}

/// Reconstructs the reflection at a full-resolution pixel from the rays traced
/// around it.
///
/// This reuses 4 or all of the 4x4 nearest rays. Each is reweighed by how likely
/// this pixel's own BRDF was to send it, over how likely the pixel that traced it
/// was to [1], and then one is picked at random in proportion to its weight.
///
/// Picking one rather than blending keeps the noise pixel-sized, which temporal
/// antialiasing averages out. If they were blended, each ray's noise would cover
/// a block of pixels, which temporal antialiasing keeps as detail.
///
/// Returns the color reflected, weighted by the fraction of rays that hit, in
/// RGB, and that fraction in alpha.
///
/// [1]: https://www.ea.com/frostbite/news/stochastic-screen-space-reflections
fn upsample_ssr(frag_coord: vec4<f32>, pbr_input: pbr_types::PbrInput) -> vec4<f32> {
    let perceptual_roughness = pbr_input.material.perceptual_roughness;
    if (is_mirror(perceptual_roughness)) {
        return upsample_mirror_ssr(frag_coord, pbr_input, pbr_input.N);
    }

    let N = pbr_input.N;
    let V = pbr_input.V;
    let P = pbr_input.world_position.xyz;
    let roughness = ssr_ray_roughness(perceptual_roughness);
    let NdotV = max(dot(N, V), 1e-4);
    let view_z = depth_ndc_to_view_z(max(frag_coord.z, 1e-7));

    let last_texel = vec2<i32>(textureDimensions(trace_texture)) - 1;
    let base = vec2<i32>(floor(pixel_to_trace_coord(frag_coord.xy)));

    var rng = (u32(frag_coord.x) * 2131358057u) ^ (u32(frag_coord.y) * 3416869721u) ^
        (globals.frame_count * 1199786941u);

    // The candidates that this pixel's BRDF can send. `x` is 1 for a hit, and
    // `yz` the UV of the hit.
    var candidates: array<vec3<f32>, 16>;
    var weights: array<f32, 16>;
    var count = 0;
    var total_weight = 0.0;
    // If there are none, fall back to a pick by position alone. Each candidate
    // replaces the pick so far with probability equal to its share of the total.
    var fallback = vec3(0.0);
    var fallback_weight = 0.0;

    let use_all = perceptual_roughness > REUSE_ALL_ROUGHNESS;
    for (var i = 0; i < select(4, 16, use_all); i += 1) {
        var offset = vec2(i % 4, i / 4) - 1;
        if (!use_all) {
            // One at random from each 2x2 quarter.
            let r = u32(utils::rand_f(&rng) * 4.0);
            offset = 2 * vec2(i & 1, i >> 1u) - 1 + vec2(i32(r & 1u), i32(r >> 1u));
        }
        let texel = clamp(base + offset, vec2(0), last_texel);
        let traced = textureLoad(trace_texture, texel, 0);
        if (traced.w == 0u) {
            continue;
        }
        let distance = bitcast<f32>(traced.y);
        let pdf = bitcast<f32>(traced.z);
        let origin_depth = bitcast<f32>(traced.w);
        let hit = distance >= 0.0;

        // Where the ray went.
        let R = octahedral_decode(unpack2x16unorm(traced.x));
        var hit_world = vec3(0.0);
        var hit_uv = vec2(0.0);
        if (hit) {
            let origin_pixel = vec2<f32>(trace_texel_to_pixel(texel)) + 0.5;
            let origin = position_ndc_to_world(frag_coord_to_ndc(vec4(origin_pixel, origin_depth, 1.0)));
            hit_world = origin + R * distance;
            hit_uv = ndc_to_depth_uv(position_world_to_ndc(hit_world).xy);
        }

        // Borrow from all rays alike, rather than favoring the nearest, so that
        // neighboring pixels rarely pick the same ray. Temporal antialiasing
        // compares each pixel with its neighbors to reject stale history, and
        // neighbors that agree because they share a ray would make it keep
        // blotches of that ray's color. Each ray carries its own hit point, so
        // this doesn't blur the reflection.
        let weight = depth_weight(origin_depth, view_z);
        let candidate = vec3(select(0.0, 1.0, hit), hit_uv);
        fallback_weight += weight;
        if (utils::rand_f(&rng) * fallback_weight < weight) {
            fallback = candidate;
        }

        // The direction from this pixel to where the ray went.
        let L = select(R, normalize(hit_world - P), hit);
        let NdotL = dot(N, L);
        if (NdotL <= 0.0 || pdf <= 0.0) {
            continue;
        }
        let H = normalize(L + V);
        let NdotH = saturate(dot(N, H));
        let brdf = lighting::D_GGX(roughness, NdotH, cross(N, H)) *
            lighting::V_SmithGGXCorrelated(roughness, NdotV, NdotL) * NdotL;
        candidates[count] = candidate;
        weights[count] = weight * brdf / pdf;
        total_weight += weights[count];
        count += 1;
    }

    var pick = fallback;
    if (total_weight > 0.0) {
        // Prefer blue noise, so that the picks of neighboring pixels and frames
        // are evenly spread, which temporal antialiasing averages out faster.
        var u = utils::rand_f(&rng);
        let stbn_dims = textureDimensions(stbn_texture);
        if (all(stbn_dims > vec2(1u))) {
            u = textureLoad(
                stbn_texture,
                vec2<u32>(frag_coord.xy) % stbn_dims,
                i32(globals.frame_count % textureNumLayers(stbn_texture)),
                0
            ).w;
        }
        var running_total = 0.0;
        for (var i = 0; i < count; i += 1) {
            running_total += weights[i];
            pick = candidates[i];
            if (u * total_weight < running_total) {
                break;
            }
        }
    }
    if (pick.x == 0.0) {
        return vec4(0.0);
    }

    // The direction from this pixel to what the ray hit.
    let depth_size = vec2<f32>(textureDimensions(depth_prepass_texture));
    let hit_texel = vec2<i32>(clamp(pick.yz * depth_size, vec2(0.0), depth_size - 1.0));
    let hit_depth = max(textureLoad(depth_prepass_texture, hit_texel, 0), 1e-7);
    let hit_world = position_ndc_to_world(vec3(depth_uv_to_ndc(pick.yz), hit_depth));
    return vec4(reflected_color(pick.yz, normalize(hit_world - P)), 1.0);
}

/// Like `upsample_ssr`, for a surface that reflects like a mirror with the normal
/// `N`.
///
/// A mirror reflects in one exact direction, and the distance its ray travels
/// changes smoothly from pixel to pixel across a surface, so this interpolates
/// the distance of the 2x2 nearest rays. Blending the colors they found instead
/// would blend slightly offset copies of the reflection.
fn upsample_mirror_ssr(
    frag_coord: vec4<f32>,
    pbr_input: pbr_types::PbrInput,
    N: vec3<f32>,
) -> vec4<f32> {
    let last_texel = vec2<i32>(textureDimensions(trace_texture)) - 1;
    let trace_coord = pixel_to_trace_coord(frag_coord.xy);
    let base = vec2<i32>(floor(trace_coord));
    let bilinear = fract(trace_coord);
    let view_z = depth_ndc_to_view_z(max(frag_coord.z, 1e-7));

    var distance_sum = 0.0;
    var hit_weight = 0.0;
    var total_weight = 0.0;
    for (var i = 0; i < 4; i += 1) {
        let offset = vec2(i & 1, i >> 1u);
        let traced = textureLoad(trace_texture, clamp(base + offset, vec2(0), last_texel), 0);
        if (traced.w == 0u) {
            continue;
        }
        let per_axis = select(1.0 - bilinear, bilinear, offset == vec2(1));
        let weight = (per_axis.x * per_axis.y + 1e-4) * depth_weight(bitcast<f32>(traced.w), view_z);
        let distance = bitcast<f32>(traced.y);
        if (distance >= 0.0) {
            distance_sum += weight * distance;
            hit_weight += weight;
        }
        total_weight += weight;
    }
    if (hit_weight <= 1e-6) {
        return vec4(0.0);
    }
    // Where only some of the rays nearby hit, the environment map fills in the
    // rest.
    return follow_mirror_ray(pbr_input, N, distance_sum / hit_weight) * (hit_weight / total_weight);
}

/// Returns the color of what a mirror of normal `N` reflects from `distance`
/// away, with 1 in alpha, or 0 if nothing is there.
fn follow_mirror_ray(pbr_input: pbr_types::PbrInput, N: vec3<f32>, distance: f32) -> vec4<f32> {
    let P = pbr_input.world_position.xyz;
    let R = reflect(-pbr_input.V, N);
    let hit_ndc = position_world_to_ndc(P + R * distance);
    let hit_uv = ndc_to_depth_uv(hit_ndc.xy);

    // The rays nearby were traced from a coarser grid, so next to the edge of what
    // they hit, this pixel's own ray may pass it by. Check the depth buffer where
    // it would land, so that reflections have edges at full resolution.
    let depth_size = vec2<f32>(textureDimensions(depth_prepass_texture));
    let scene_depth = textureLoad(
        depth_prepass_texture,
        clamp(vec2<i32>(hit_uv * depth_size), vec2(0), vec2<i32>(depth_size) - 1),
        0,
    );
    let scene_view_z = depth_ndc_to_view_z(max(scene_depth, 1e-7));
    let hit_view_z = depth_ndc_to_view_z(max(hit_ndc.z, 1e-7));
    if (any(abs(hit_ndc.xy) > vec2(1.0))
        || abs(scene_view_z - hit_view_z) > ssr_settings.thickness
        // Next to the foot of an object, the rays nearby may have gone less far
        // than this one would.
        || hit_own_surface(hit_uv, R, P, N)) {
        return vec4(0.0);
    }
    @if(SSR_APPROXIMATE) {
        let history = reflected_history(hit_uv);
        if (history.a > 0.0) {
            return history;
        }
    }
    return vec4(reflected_color(hit_uv, R), 1.0);
}
