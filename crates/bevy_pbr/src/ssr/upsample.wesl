//! Reconstructs full-resolution reflections from rays traced at reduced
//! resolution.

import package::render::{
    mesh_view_bindings::{depth_prepass_texture, ssr_settings, view},
    pbr_lighting as lighting,
    pbr_types,
    view_transformations::{
        depth_ndc_to_view_z,
        frag_coord_to_ndc,
        position_ndc_to_world,
        position_world_to_ndc,
    },
};
import bevy_render::utils::octahedral_decode;
import package::ssr::common::{
    ssr_sample_color,
    ssr_noise,
    ssr_ray_roughness,
    ssr_trace_coord,
    ssr_trace_texture,
    ssr_traced_frag_coord,
    ssr_uv_to_depth_texel,
    ssr_view_z,
};
import package::ssr::ray::{
    ssr_history,
    ssr_is_self_intersection,
    ssr_raymarch,
};
import package::ssr::raymarch::{is_orthographic, ndc_to_depth_uv};

/// Above this, 4 rays leave blotches, but always considering all 16 costs too much.
const SSR_REUSE_ALL_ROUGHNESS: f32 = 0.35;

/// A weight of 1/e for each 2% of difference, relative to the distance, or to the height of
/// an orthographic view.
const SSR_DEPTH_REJECTION: f32 = 50.0;

/// Based on [1], but picks a single ray. Blending several would turn the noise into blotches,
/// which temporal antialiasing keeps.
///
/// [1]: https://www.ea.com/frostbite/news/stochastic-screen-space-reflections
fn ssr_upsample_stochastic(frag_coord: vec4<f32>, pbr_input: pbr_types::PbrInput) -> vec4<f32> {
    let trace_size = vec2<i32>(textureDimensions(ssr_trace_texture));
    let base = vec2<i32>(floor(ssr_trace_coord(frag_coord.xy)));
    let view_z = ssr_view_z(frag_coord.z);

    let N = pbr_input.N;
    let V = pbr_input.V;
    let P = pbr_input.world_position.xyz;
    let perceptual_roughness = pbr_input.material.perceptual_roughness;
    let roughness = ssr_ray_roughness(perceptual_roughness);
    let NdotV = max(dot(N, V), 1e-4);

    let noise = ssr_noise(frag_coord.xy);

    var hits: array<vec3<f32>, 16>;
    var weights: array<f32, 16>;
    var total_weight = 0.0;
    var hit_count = 0;

    let one_ray_per_quadrant = perceptual_roughness <= SSR_REUSE_ALL_ROUGHNESS;
    let candidates = select(16, 4, one_ray_per_quadrant);
    for (var i = 0; i < candidates; i += 1) {
        var offset = vec2(i % 4 - 1, i / 4 - 1);
        if (one_ray_per_quadrant) {
            offset = 2 * vec2(i & 1, i >> 1u) - 1 + vec2<i32>(round(noise.xy));
        }
        let texel = clamp(base + offset, vec2(0), trace_size - 1);
        let traced = textureLoad(ssr_trace_texture, texel, 0);
        if (traced.w == 0u) {
            continue;
        }
        let hit_distance = bitcast<f32>(traced.y);
        let pdf = bitcast<f32>(traced.z);
        let origin_depth = bitcast<f32>(traced.w);
        let hit = hit_distance >= 0.0;

        let R = octahedral_decode(unpack2x16unorm(traced.x));
        var hit_world = vec3(0.0);
        if (hit) {
            let origin = position_ndc_to_world(frag_coord_to_ndc(ssr_traced_frag_coord(texel, origin_depth)));
            hit_world = origin + R * hit_distance;
        }

        let L = select(R, normalize(hit_world - P), hit);
        let NdotL = dot(N, L);
        var brdf_over_pdf = 0.0;
        if (NdotL > 0.0 && pdf > 0.0) {
            let H = normalize(L + V);
            brdf_over_pdf = lighting::D_GGX(roughness, saturate(dot(N, H)), cross(N, H))
                * lighting::V_SmithGGXCorrelated(roughness, NdotV, NdotL) * NdotL / pdf;
        }

        // Weighting by distance on screen too would make neighboring pixels often pick the
        // same ray, which temporal antialiasing keeps as blotches.
        let weight = ssr_depth_weight(origin_depth, view_z) * brdf_over_pdf;
        total_weight += weight;
        if (hit) {
            hits[hit_count] = hit_world;
            weights[hit_count] = weight;
            hit_count += 1;
        }
    }

    if (total_weight <= 0.0) {
        return vec4(0.0);
    }
    // Misses come last. Mixing them with the hits would turn the blue noise into white noise,
    // which flickers more after temporal antialiasing.
    let random = noise.z * total_weight;
    var sum = 0.0;
    for (var i = 0; i < hit_count; i += 1) {
        sum += weights[i];
        if (random <= sum) {
            return vec4(ssr_sample_color(ndc_to_depth_uv(position_world_to_ndc(hits[i]).xy)), 1.0);
        }
    }
    return vec4(0.0);
}

/// Interpolating the rays' colors instead of their hit distances would blur the reflection.
fn ssr_upsample_mirror(frag_coord: vec4<f32>, pbr_input: pbr_types::PbrInput) -> vec4<f32> {
    let trace_size = vec2<i32>(textureDimensions(ssr_trace_texture));
    let trace_coord = ssr_trace_coord(frag_coord.xy);
    let base = vec2<i32>(floor(trace_coord));
    let bilinear = fract(trace_coord);
    let view_z = ssr_view_z(frag_coord.z);

    var hit_distance_sum = 0.0;
    var hit_weight = 0.0;
    var total_weight = 0.0;
    for (var i = 0; i < 4; i += 1) {
        let offset = vec2(i & 1, i >> 1u);
        let texel = clamp(base + offset, vec2(0), trace_size - 1);
        let traced = textureLoad(ssr_trace_texture, texel, 0);
        if (traced.w == 0u) {
            continue;
        }
        let blend = mix(1.0 - bilinear, bilinear, vec2<f32>(offset));
        let weight = blend.x * blend.y * ssr_depth_weight(bitcast<f32>(traced.w), view_z);
        let hit_distance = bitcast<f32>(traced.y);
        if (hit_distance >= 0.0) {
            hit_distance_sum += weight * hit_distance;
            hit_weight += weight;
        }
        total_weight += weight;
    }

    if (hit_weight <= 1e-6) {
        return vec4(0.0);
    }
    @if(SSR_APPROXIMATE) {
        return ssr_resolve_mirror(pbr_input, hit_distance_sum / hit_weight, hit_weight / total_weight);
    }
    let radiance = ssr_sample_mirror(pbr_input, hit_distance_sum / hit_weight);
    if (radiance.a == 0.0) {
        return vec4(0.0);
    }
    return radiance * (hit_weight / total_weight);
}

fn ssr_depth_weight(origin_depth: f32, view_z: f32) -> f32 {
    var scale = max(abs(view_z), 1e-4);
    if (is_orthographic()) {
        scale = 2.0 / view.clip_from_view[1][1];
    }
    return exp(-SSR_DEPTH_REJECTION * abs(depth_ndc_to_view_z(origin_depth) - view_z) / scale);
}

/// Relative to the hits nearby. Rays that miss would otherwise cross the whole view.
const SSR_EDGE_RAY_LENGTH: f32 = 1.5;

/// The G-buffer has no clearcoat normal, so a clearcoat has the base layer's. This saves
/// tracing its ray again.
@if(SSR_APPROXIMATE) var<private> ssr_last_normal: vec3<f32>;
@if(SSR_APPROXIMATE) var<private> ssr_last_reflection: vec4<f32>;

/// At the edge of a reflected object, the nearest rays disagree, and interpolating them
/// would show their grid as stair steps.
@if(SSR_APPROXIMATE)
fn ssr_resolve_mirror(pbr_input: pbr_types::PbrInput, hit_distance: f32, hit_fraction: f32) -> vec4<f32> {
    if (hit_fraction >= 0.999) {
        return ssr_sample_mirror(pbr_input, hit_distance);
    }
    return ssr_trace_mirror(pbr_input, SSR_EDGE_RAY_LENGTH * hit_distance);
}

@if(SSR_APPROXIMATE)
fn ssr_trace_mirror(pbr_input: pbr_types::PbrInput, max_distance: f32) -> vec4<f32> {
    if (any(ssr_last_normal != pbr_input.N)) {
        ssr_last_normal = pbr_input.N;
        ssr_last_reflection = vec4(0.0);
        let result = ssr_raymarch(
            reflect(-pbr_input.V, pbr_input.N),
            pbr_input.world_position.xyz,
            pbr_input.N,
            1.0,
            max_distance,
        );
        if (result.hit) {
            ssr_last_reflection = ssr_hit_radiance(result.hit_uv);
        }
    }
    return ssr_last_reflection;
}

fn ssr_sample_mirror(pbr_input: pbr_types::PbrInput, hit_distance: f32) -> vec4<f32> {
    let N = pbr_input.N;
    let V = pbr_input.V;
    let P = pbr_input.world_position.xyz;
    let hit_ndc = position_world_to_ndc(P + reflect(-V, N) * hit_distance);
    let hit_uv = ndc_to_depth_uv(hit_ndc.xy);
    let scene_depth = textureLoad(depth_prepass_texture, ssr_uv_to_depth_texel(hit_uv), 0);
    let scene_view_z = ssr_view_z(scene_depth);
    let hit_view_z = ssr_view_z(hit_ndc.z);
    if (hit_ndc.z <= 0.0 || any(abs(hit_ndc.xy) > vec2(1.0)) ||
        abs(scene_view_z - hit_view_z) > ssr_settings.thickness) {
        return vec4(0.0);
    }
    // The interpolated distance can fall short near the base of a rounded object.
    if (ssr_is_self_intersection(hit_uv, reflect(-V, N), P, N)) {
        return vec4(0.0);
    }
    return ssr_hit_radiance(hit_uv);
}

fn ssr_hit_radiance(hit_uv: vec2<f32>) -> vec4<f32> {
    @if(SSR_HISTORY) {
        let last = ssr_history(hit_uv);
        if (last.a > 0.0) { return vec4(last.rgb, 1.0); }
    }
    return vec4(ssr_sample_color(hit_uv), 1.0);
}
