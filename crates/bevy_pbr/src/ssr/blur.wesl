//! Blurs the reflections of the pixels that were traced, in approximate mode; see
//! `lobe.wesl`.
//!
//! A lobe is as wide as the distance to what it hits, so each level of the
//! pyramids gives the part of the lobe that is about as wide as the level's own
//! blur. With `SSR_BLUR_WIDE`, this blurs levels 2 and up, for every other traced
//! pixel along each axis. Without, it blurs levels 0 and 1, and interpolates
//! between those.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::{
    render::{
        pbr_types,
        mesh_view_bindings::{
            deferred_prepass_texture,
            depth_prepass_texture,
            ssr_settings,
            view,
        },
    },
    deferred::functions::pbr_input_from_deferred_gbuffer,
    ssr::{
        common::{color_sampler, trace_texel_to_pixel, trace_texture},
        lobe::{
            BlurLevel,
            blurs_alike,
            Cone,
            hits_reach_tile,
            LEVEL_SIGMA,
            lobe_long_axis,
            lobe_share,
            make_cone,
            on_same_surface,
            plane_depth,
            unpack_lobe,
        },
    },
};

/// See `reflection_pyramid.wesl`.
@group(2) @binding(7) var reflection_pyramid: texture_2d<f32>;
@group(2) @binding(8) var distance_pyramid: texture_2d<f32>;

/// What the `SSR_BLUR_WIDE` pass found.
@if(!SSR_BLUR_WIDE)
@group(2) @binding(10) var blur_wide_hit: texture_2d<f32>;
@if(!SSR_BLUR_WIDE)
@group(2) @binding(11) var blur_wide_width: texture_2d<f32>;

/// The fields of `BlurLevel`, for level 0 and for the rest.
@if(!SSR_BLUR_WIDE)
struct BlurOutput {
    @location(0) near: vec4<f32>,
    @location(1) far: vec4<f32>,
    /// `blur` and `miss` of level 0, then of the rest.
    @location(2) width: vec4<f32>,
}

/// The fields of `BlurLevel`, for levels 2 and up.
@if(SSR_BLUR_WIDE)
struct BlurWideOutput {
    @location(0) hit: vec4<f32>,
    /// `blur` and `miss`.
    @location(1) width: vec4<f32>,
}

@if(SSR_BLUR_WIDE)
@fragment
fn fragment(in: FullscreenVertexOutput) -> BlurWideOutput {
    let texel = 2 * vec2<i32>(in.position.xy);
    let ray = textureLoad(trace_texture, texel, 0);
    // Nothing hit, all missed.
    var output: BlurWideOutput;
    output.width = vec4(0.0, 1.0, 0.0, 0.0);
    if (ray.w == 0u || !hits_reach_tile(vec2<f32>(texel))) {
        return output;
    }

    let frag_coord = traced_frag_coord(texel, ray);
    let gbuffer = textureLoad(deferred_prepass_texture, vec2<i32>(frag_coord.xy), 0);
    let pbr_input = pbr_input_from_deferred_gbuffer(frag_coord, gbuffer);
    let lobe = unpack_lobe(ray.z, lobe_long_axis(pbr_input.N, pbr_input.V));
    let cone = make_cone(frag_coord, pbr_input, 0.0, 0.0, lobe);
    let gradient = depth_gradient(vec2<i32>(frag_coord.xy), frag_coord.z);

    var wide: BlurLevel;
    var missed: array<f32, 8>;
    for (var k = 2u; k < cone.count; k += 1u) {
        let level = blur_level(frag_coord, cone, gradient, k);
        wide.hit += level.hit;
        wide.blur += level.blur;
        missed[k] = level.miss;
    }
    // The misses, by the levels' shares of the lobe that what was hit takes in.
    let blur = wide.blur / max(wide.hit.a, 1e-6);
    var total_share = 0.0;
    for (var k = 2u; k < cone.count; k += 1u) {
        let share = max(lobe_share(blur, k, cone.count), 1e-6);
        total_share += share;
        wide.miss += share * missed[k];
    }
    output.hit = wide.hit;
    output.width = vec4(wide.blur, wide.miss / max(total_share, 1e-6), 0.0, 0.0);
    return output;
}

@if(!SSR_BLUR_WIDE)
@fragment
fn fragment(in: FullscreenVertexOutput) -> BlurOutput {
    let texel = vec2<i32>(in.position.xy);
    let ray = textureLoad(trace_texture, texel, 0);
    // Nothing hit, all missed.
    var output: BlurOutput;
    output.width = vec4(0.0, 1.0, 0.0, 1.0);
    if (ray.w == 0u || !hits_reach_tile(vec2<f32>(texel))) {
        return output;
    }

    let frag_coord = traced_frag_coord(texel, ray);
    let gbuffer = textureLoad(deferred_prepass_texture, vec2<i32>(frag_coord.xy), 0);
    let pbr_input = pbr_input_from_deferred_gbuffer(frag_coord, gbuffer);
    let distance = bitcast<f32>(ray.y);
    let lobe = unpack_lobe(ray.z, lobe_long_axis(pbr_input.N, pbr_input.V));
    let cone = make_cone(
        frag_coord, pbr_input, max(distance, 0.0), select(0.0, 1.0, distance >= 0.0), lobe);
    let gradient = depth_gradient(vec2<i32>(frag_coord.xy), frag_coord.z);

    let near = blur_level(frag_coord, cone, gradient, 0u);
    var far = blur_level(frag_coord, cone, gradient, 1u);
    if (cone.count > 2u) {
        let wide = interpolate_wide(texel, pbr_input);
        far.hit += wide.hit;
        far.blur += wide.blur;
        // The misses, by the levels' shares of the lobe that what was hit takes
        // in; of level 1 where it takes in none.
        let blur = (near.blur + far.blur) / max(near.hit.a + far.hit.a, 1e-6);
        let far_share = 1.0 - lobe_share(blur, 0u, cone.count);
        if (far_share > 1e-4) {
            far.miss = mix(wide.miss, far.miss, saturate(lobe_share(blur, 1u, cone.count) / far_share));
        }
    }
    output.near = near.hit;
    output.far = far.hit;
    output.width = vec4(near.blur, near.miss, far.blur, far.miss);
    return output;
}

/// The position of the pixel that traced a ray.
fn traced_frag_coord(texel: vec2<i32>, ray: vec4<u32>) -> vec4<f32> {
    return vec4(vec2<f32>(trace_texel_to_pixel(texel)) + 0.5, bitcast<f32>(ray.w), 1.0);
}

/// Interpolates between the pixels that the `SSR_BLUR_WIDE` pass blurred.
@if(!SSR_BLUR_WIDE)
fn interpolate_wide(trace_texel: vec2<i32>, pbr_input: pbr_types::PbrInput) -> BlurLevel {
    let between = trace_texel & vec2(1);
    let last = (vec2<i32>(textureDimensions(trace_texture)) - 1) / 2;
    var hit = vec4(0.0);
    var width = vec2(0.0);
    var total_weight = 0.0;
    for (var y = 0; y <= between.y; y += 1) {
        for (var x = 0; x <= between.x; x += 1) {
            let texel = min(trace_texel / 2 + vec2(x, y), last);
            let ray = textureLoad(trace_texture, 2 * texel, 0);
            if (ray.w != 0u) {
                // As in `approximate_ssr`.
                let weight = select(1e-4, 1.0, on_same_surface(2 * texel, ray, pbr_input))
                    * select(1e-2, 1.0, blurs_alike(ray, pbr_input));
                hit += weight * textureLoad(blur_wide_hit, texel, 0);
                width += weight * textureLoad(blur_wide_width, texel, 0).xy;
                total_weight += weight;
            }
        }
    }
    if (total_weight == 0.0) {
        return BlurLevel(vec4(0.0), 0.0, 1.0);
    }
    return BlurLevel(hit / total_weight, width.x / total_weight, width.y / total_weight);
}

/// How much the depth of the surface at a pixel changes per texel of the trace
/// texture, along each axis: to the side where it changes the least, as the other
/// may be past the surface's edge.
fn depth_gradient(pixel: vec2<i32>, depth: f32) -> vec2<f32> {
    let first = vec2<i32>(view.main_pass_viewport.xy);
    let last = first + vec2<i32>(view.main_pass_viewport.zw) - 1;
    var gradient: vec2<f32>;
    for (var axis = 0; axis < 2; axis += 1) {
        let step = select(vec2(0, 1), vec2(1, 0), axis == 0);
        // Out of the viewport, there's nothing to compare with.
        var before = 1e9;
        var after = 1e9;
        if (all(pixel - step >= first)) {
            before = depth - textureLoad(depth_prepass_texture, pixel - step, 0);
        }
        if (all(pixel + step <= last)) {
            after = textureLoad(depth_prepass_texture, pixel + step, 0) - depth;
        }
        let least = select(after, before, abs(before) < abs(after));
        gradient[axis] = select(least, 0.0, least == 1e9) * f32(ssr_settings.resolution_scale);
    }
    return gradient;
}

/// Blurs one level of the pyramids around a pixel by its lobe.
///
/// Each level blurs over an ellipse whose narrow axis is its own blur. Along the
/// long axis, this adds a gaussian to make up the difference, sampled with
/// bilinear taps two texels apart: the level's content is already blurred by about
/// a texel, so taps that far apart ripple by about 1%. The taps lie half a texel to
/// either side of the axis in turn, which smooths the creases a level shows along
/// its texel edges. The wide levels, whose ripples would show, take taps in line,
/// one texel apart.
fn blur_level(
    frag_coord: vec4<f32>,
    cone: Cone,
    depth_gradient: vec2<f32>,
    k: u32,
) -> BlurLevel {
    let texel_uv = exp2(f32(k)) / cone.trace_size;
    let own_depth = plane_depth(frag_coord.z);
    // No less than the pyramid's half floats can tell apart.
    let depth_change = max(exp2(f32(k)) * length(depth_gradient), 2e-3 * abs(own_depth));

    // Level 0 is narrowed to this pixel's own blur. The taps' own blur makes up
    // 0.42 of the variance along the axis.
    let width = LEVEL_SIGMA * select(1.0, cone.own_scale, k == 0u) / cone.aspect;
    let along_sigma = sqrt(max(width * width - 0.42, 1e-6));
    var spacing = 2.0;
    @if(SSR_BLUR_WIDE) { spacing = 1.0; }
    let tap_spacing = clamp(2.0 * along_sigma, 1e-3, spacing);
    let tap_pairs = clamp(i32(round(2.5 / spacing * along_sigma)), 1, i32(32.0 / spacing));

    var hit = vec4(0.0);
    var hit_blur = 0.0;
    var miss = 0.0;
    var traced = 0.0;
    for (var j = 0; j <= tap_pairs; j += 1) {
        let t = f32(j) * tap_spacing;
        var across = select(select(-0.5, 0.5, (j & 1) == 1), 0.0, j == 0) * cone.across_axis;
        @if(SSR_BLUR_WIDE) { across = vec2(0.0); }
        let span = gaussian_cdf((vec2(t) + vec2(-0.5, 0.5) * tap_spacing) / along_sigma);
        let weight = span.y - span.x;
        for (var side = select(-1.0, 1.0, j == 0); side <= 1.0; side += 2.0) {
            let uv = cone.uv + side * (t * cone.along_axis + across) * texel_uv;
            var reflection = textureSampleLevel(reflection_pyramid, color_sampler, uv, f32(k));
            var distance = textureSampleLevel(distance_pyramid, color_sampler, uv, f32(k));

            // Rays that left an object standing on this surface, past its foot,
            // say nothing of this one's lobe. The object is in front of the plane
            // of this surface, whose depth changes evenly across the screen, by
            // more than that changes over a texel of the level. A rounded surface
            // falls behind its plane instead.
            let depth = distance.w / max(distance.y, 1e-6);
            let offset = (uv - cone.uv) * cone.trace_size;
            let in_front = depth - own_depth - dot(depth_gradient, offset);
            let on_surface = saturate(1.0 - in_front / depth_change);
            reflection *= on_surface;
            distance *= on_surface;

            traced += weight * distance.y;
            miss += weight * max(distance.y - reflection.a, 0.0);
            if (reflection.a <= 1e-5) {
                continue;
            }
            // What the rays there hit stands over its foot, `foot` from there and
            // `near` from here. From behind the foot, none of it is in front of
            // the lobe.
            let foot = distance.x / reflection.a / exp2(f32(k));
            let near = foot + side * t * cone.incidence;
            if (near <= 0.0) {
                continue;
            }
            // The lobe is this pixel's, so it's as wide there as this surface is
            // rough, and as that is far from here.
            let blur = distance.z / reflection.a + cone.spread_log2 + log2(near / foot);
            // Rays landing `d` before the foot meet it at a height of d tan e,
            // which from here is at an elevation of atan(d tan e / near), not
            // their own e. Their share of the lobe is what lies between the
            // elevations of the two ends of the stretch the tap covers.
            let ends = max(vec2(foot) + vec2(-0.5, 0.5) * tap_spacing, vec2(0.0));
            let seen = near / (cone.slope * cone.cos2 * along_sigma)
                * (atan2(ends * cone.slope, vec2(near)) - cone.elevation)
                - side * t * (1.0 - cone.incidence) / along_sigma;
            let covered = gaussian_cdf(seen);
            let seen_weight = (covered.y - covered.x) * lobe_share(blur, k, cone.count);
            hit += seen_weight * reflection;
            hit_blur += seen_weight * reflection.a * blur;
        }
    }
    if (traced <= 1e-6) {
        return BlurLevel(vec4(0.0), 0.0, 0.0);
    }
    return BlurLevel(hit / traced, hit_blur / traced, miss / traced);
}

/// The fraction of a gaussian of unit standard deviation below `x`, to within 5e-4
/// (Abramowitz and Stegun, 7.1.27).
fn gaussian_cdf(x: vec2<f32>) -> vec2<f32> {
    let z = min(abs(x) * 0.70710678, vec2(6.0));
    let p = 1.0 + z * (0.278393 + z * (0.230389 + z * (0.000972 + z * 0.078108)));
    let tail = 0.5 / (p * p * p * p);
    return select(tail, 1.0 - tail, x >= vec2(0.0));
}
