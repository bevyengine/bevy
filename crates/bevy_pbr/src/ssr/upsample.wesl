//! Reconstructs full-resolution reflections from rays traced at reduced
//! resolution.

import package::render::{
    mesh_view_bindings::{depth_prepass_texture, ssr_settings, view},
    pbr_lighting as lighting,
    pbr_types,
    utils,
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
    ssr_blue_noise,
    ssr_has_blue_noise,
    ssr_noise_seed,
    ssr_ray_roughness,
    ssr_trace_coord,
    ssr_trace_texture,
    ssr_traced_frag_coord,
    ssr_uv_to_depth_texel,
    ssr_view_z,
};
import package::ssr::ray::{
    ssr_history,
    ssr_hit_own_surface,
    ssr_raymarch_skip_self,
};
import package::ssr::raymarch::{is_orthographic, ndc_to_depth_uv};

/// Above this perceptual roughness, `ssr_upsample_stochastic` considers all of the
/// 4x4 nearest rays rather than 4 of them.
const SSR_REUSE_ALL_ROUGHNESS: f32 = 0.35;

/// How quickly rays from other depths lose their weight: by a factor of e for each
/// 2% of difference, relative to the distance, or to the height of an orthographic
/// view.
const SSR_DEPTH_REJECTION: f32 = 50.0;

/// Upsamples the reflection at a full-resolution pixel from nearby rays, for a
/// surface that's too rough to be a mirror.
///
/// This considers 4 of the 4x4 nearest rays, or all 16 on rough surfaces, and
/// rejects those from other depths. Each ray is weighted by this pixel's BRDF
/// over the ray's PDF [1], then one is picked in proportion to its weight.
/// Picking one instead of blending keeps the noise pixel-sized, which temporal
/// antialiasing removes best.
///
/// Returns the premultiplied reflected color, before the surface's specular
/// albedo, with the hit fraction in alpha.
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

    var rng = ssr_noise_seed(frag_coord.xy);

    // Where each candidate hit, with 1 for a hit or 0 for a miss in W.
    var hits: array<vec4<f32>, 16>;
    // The weight of each candidate by depth alone, then with the BRDF too.
    var weights: array<vec2<f32>, 16>;
    var total_weight = vec2(0.0);
    var count = 0;

    // Smooth surfaces take one random ray from each 2x2 quarter of the 4x4
    // nearest. Rough surfaces scatter rays too widely for 4 to be enough, so they
    // consider all 16.
    let candidates = select(4, 16, perceptual_roughness > SSR_REUSE_ALL_ROUGHNESS);
    for (var i = 0; i < candidates; i += 1) {
        var offset = vec2(i % 4 - 1, i / 4 - 1);
        if (candidates == 4) {
            let r = u32(utils::rand_f(&rng) * 4.0);
            offset = 2 * vec2(i & 1, i >> 1u) - 1 + vec2(i32(r & 1u), i32(r >> 1u));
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

        // Where the ray went.
        let R = octahedral_decode(unpack2x16unorm(traced.x));
        var hit_world = vec3(0.0);
        if (hit) {
            let origin = position_ndc_to_world(frag_coord_to_ndc(ssr_traced_frag_coord(texel, origin_depth)));
            hit_world = origin + R * hit_distance;
        }

        // Don't favor the nearest rays. Neighboring pixels would often pick the
        // same one, and temporal antialiasing would keep the resulting blotches
        // as detail. This doesn't blur the reflection, because each ray has its
        // own hit point.
        let depth_weight = ssr_depth_weight(origin_depth, view_z);

        // The direction from this pixel to where the ray went.
        let L = select(R, normalize(hit_world - P), hit);
        let NdotL = dot(N, L);
        var brdf_over_pdf = 0.0;
        if (NdotL > 0.0 && pdf > 0.0) {
            let H = normalize(L + V);
            brdf_over_pdf = lighting::D_GGX(roughness, saturate(dot(N, H)), cross(N, H))
                * lighting::V_SmithGGXCorrelated(roughness, NdotV, NdotL) * NdotL / pdf;
        }

        hits[count] = vec4(hit_world, select(0.0, 1.0, hit));
        weights[count] = depth_weight * vec2(1.0, brdf_over_pdf);
        total_weight += weights[count];
        count += 1;
    }

    // If this pixel's BRDF can't produce any of the rays, pick by depth alone.
    let use_brdf = total_weight.y > 0.0;
    // Blue noise spreads the picks evenly across pixels and frames.
    var random = utils::rand_f(&rng);
    if (ssr_has_blue_noise()) {
        random = ssr_blue_noise(frag_coord.xy).w;
    }
    random *= select(total_weight.x, total_weight.y, use_brdf);
    var pick = vec4(0.0);
    var sum = 0.0;
    for (var i = 0; i < count; i += 1) {
        pick = hits[i];
        sum += select(weights[i].x, weights[i].y, use_brdf);
        if (random < sum) {
            break;
        }
    }
    if (pick.w == 0.0) {
        return vec4(0.0);
    }
    return vec4(ssr_sample_color(ndc_to_depth_uv(position_world_to_ndc(pick.xyz).xy)), 1.0);
}

/// Upsamples the mirror reflection at a full-resolution pixel from nearby rays,
/// whatever its roughness.
///
/// Mirror reflections aren't noisy, so this interpolates the hit distances of the
/// 2x2 nearest rays, rejecting those from other depths.
///
/// Returns the premultiplied reflected color, before the surface's specular
/// albedo, with the hit fraction in alpha.
fn ssr_upsample_mirror(frag_coord: vec4<f32>, pbr_input: pbr_types::PbrInput) -> vec4<f32> {
    let trace_size = vec2<i32>(textureDimensions(ssr_trace_texture));
    let trace_coord = ssr_trace_coord(frag_coord.xy);
    let base = vec2<i32>(floor(trace_coord));
    let bilinear = fract(trace_coord);
    let view_z = ssr_view_z(frag_coord.z);

    // The weighted sum of hit distances, and the total weight of hits and of all
    // rays.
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
        let weight = (blend.x * blend.y + 1e-4) * ssr_depth_weight(bitcast<f32>(traced.w), view_z);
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
    // The environment map fills in for the rays that missed.
    return radiance * (hit_weight / total_weight);
}

/// The weight of a ray by how close the depth that it started from is to this
/// pixel's.
fn ssr_depth_weight(origin_depth: f32, view_z: f32) -> f32 {
    var scale = max(abs(view_z), 1e-4);
    // The size of an orthographic view doesn't depend on the distance.
    if (is_orthographic()) {
        scale = 2.0 / view.clip_from_view[1][1];
    }
    return exp(-SSR_DEPTH_REJECTION * abs(depth_ndc_to_view_z(origin_depth) - view_z) / scale);
}

/// Finds the mirror reflection of a pixel, given the average hit distance of the
/// nearest rays and the fraction of them that hit. Alpha is 1 for a hit and 0 for
/// a miss.
///
/// At the edge of a reflected object, the nearest rays disagree, and
/// interpolating them would show their grid as stair steps. Trace this pixel's
/// own ray there instead.
@if(SSR_APPROXIMATE)
fn ssr_resolve_mirror(pbr_input: pbr_types::PbrInput, hit_distance: f32, hit_fraction: f32) -> vec4<f32> {
    if (hit_fraction >= 0.999) {
        return ssr_sample_mirror(pbr_input, hit_distance);
    }
    let result = ssr_raymarch_skip_self(
        reflect(-pbr_input.V, pbr_input.N), pbr_input.world_position.xyz, pbr_input.N, 1.0);
    if (!result.hit) {
        return vec4(0.0);
    }
    return ssr_hit_radiance(result.hit_uv);
}

/// Samples the mirror reflection of a pixel at a given hit distance. Alpha is 1
/// for a hit and 0 for a miss.
fn ssr_sample_mirror(pbr_input: pbr_types::PbrInput, hit_distance: f32) -> vec4<f32> {
    let N = pbr_input.N;
    let V = pbr_input.V;
    let P = pbr_input.world_position.xyz;
    // The hit distance varies smoothly across a surface, so interpolate it and
    // reproject. Blending the colors of nearby rays would blur the reflection.
    let hit_ndc = position_world_to_ndc(P + reflect(-V, N) * hit_distance);
    let hit_uv = ndc_to_depth_uv(hit_ndc.xy);
    // Near the edge of a reflected object, this pixel's ray may miss what nearby
    // rays hit. Test against the full-resolution depth to keep the edge sharp.
    let scene_depth = textureLoad(depth_prepass_texture, ssr_uv_to_depth_texel(hit_uv), 0);
    let scene_view_z = ssr_view_z(scene_depth);
    let hit_view_z = ssr_view_z(hit_ndc.z);
    // Behind the camera, the hit's depth is negative.
    if (hit_ndc.z <= 0.0 || any(abs(hit_ndc.xy) > vec2(1.0)) ||
        abs(scene_view_z - hit_view_z) > ssr_settings.thickness) {
        return vec4(0.0);
    }
    // Near the base of a rounded object, the interpolated distance can be too
    // short and land on the reflecting surface itself.
    if (ssr_hit_own_surface(hit_uv, reflect(-V, N), P, N)) {
        return vec4(0.0);
    }
    return ssr_hit_radiance(hit_uv);
}

/// The light from where a ray hit, with 1 in alpha.
fn ssr_hit_radiance(hit_uv: vec2<f32>) -> vec4<f32> {
    @if(SSR_HISTORY) {
        let last = ssr_history(hit_uv);
        if (last.a > 0.0) { return vec4(last.rgb, 1.0); }
    }
    return vec4(ssr_sample_color(hit_uv), 1.0);
}
