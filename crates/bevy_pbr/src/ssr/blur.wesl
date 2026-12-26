//! The blur passes of screen space reflections, in approximate mode.
//!
//! Every ray is a mirror ray, and these blur what the rays hit by the lobe of the
//! surface that reflects it. The widest blurs run first, at a quarter of the trace
//! resolution, then narrower ones at half of it, and the narrowest at all of it.
//! Each pass interpolates the output of the one before it.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::{
    render::{
        mesh_view_bindings::{
            view,
            depth_prepass_texture,
            deferred_prepass_texture,
            ssr_settings,
        },
        pbr_types,
    },
    deferred::functions::pbr_input_from_deferred_gbuffer,
};
import package::ssr::common::{
    MAX_HALF_FLOAT,
    SSR_DEPTH_PRECISION,
    color_sampler,
    ssr_plane_depth,
    ssr_pyramid_levels,
    ssr_blur_reaches,
    ssr_trace_texture,
    ssr_traced_frag_coord,
    SSR_MAX_PYRAMID_LEVELS,
    SSR_MIRROR_END,
};
import package::ssr::lobe::{
    ssr_reflects_alike,
    lobe_share,
    ssr_footprint,
    ssr_footprints_match,
    ssr_long_axis,
    ssr_on_same_surface,
    ssr_unpack_lobe,
    SsrBlurLevel,
    SsrFootprint,
    SSR_LEVEL_SIGMA,
    SSR_OTHER_FOOTPRINT_WEIGHT,
    SSR_OTHER_SURFACE_WEIGHT,
    SSR_SAMPLE_VARIANCE,
};
@if(ENVIRONMENT_MAP) import package::ssr::common::ssr_environment_radiance;

/// The premultiplied hit color, with the hit fraction in alpha. Each mip level is
/// a blur of the previous one.
@group(2) @binding(7) var ssr_reflection_pyramid: texture_2d<f32>;

/// The distance pyramid; see `reflection_pyramid.wesl`.
@group(2) @binding(8) var ssr_distance_pyramid: texture_2d<f32>;

/// The output of the previous blur pass; see `SsrBlurWideOutput`.
@group(2) @binding(12) var ssr_blur_wide_hit: texture_2d<f32>;
@group(2) @binding(13) var ssr_blur_wide_width: texture_2d<f32>;

/// The part of a sample that has to be on an object in front of the surface to
/// reject it. Less than this is mostly rounding error in the depth.
const SSR_FILL_MIN_COVERED: f32 = 0.25;

/// The most space between samples along the long axis, in texels of the level.
@if(!SSR_BLUR_WIDE)
const SSR_SAMPLE_SPACING: f32 = 2.0;
@if(SSR_BLUR_WIDE)
const SSR_SAMPLE_SPACING: f32 = 1.0;

/// How far the samples reach to either side along the long axis, in standard
/// deviations. That's 98.8% of a Gaussian.
const SSR_BLUR_EXTENT: f32 = 2.5;

/// The furthest they reach, in texels of the level, which limits their number.
const SSR_MAX_BLUR_EXTENT: f32 = 32.0;

/// The output of the final blur pass.
struct SsrBlurOutput {
    @location(0) near: vec4<f32>,
    /// The sum of all levels, divided by the part of the lobe they cover.
    @location(1) all: vec4<f32>,
    /// `blur` and `miss` of `near`, its share of the misses, and the part of the
    /// lobe that all levels cover.
    @location(2) width: vec4<f32>,
    /// The environment map's light along the mirror direction. Alpha is the part of
    /// the lobe that `near` covers. It's negative if this texel can't be
    /// interpolated with the next ones; see `ssr_reflects_alike`.
    @location(3) environment: vec4<f32>,
}

/// The output of the blur passes before the final one.
struct SsrBlurWideOutput {
    @location(0) hit: vec4<f32>,
    /// `blur` and `miss`.
    @location(1) width: vec4<f32>,
}

/// The plane of the surface at a pixel, in the depth of the distance pyramid.
struct SsrBlurPlane {
    /// The depth at the pixel; see `ssr_plane_depth`.
    depth: f32,
    /// The change in depth per trace texel, and its length.
    gradient: vec2<f32>,
    gradient_length: f32,
    /// The least depth difference that half floats can resolve.
    tolerance: f32,
}

/// The size of a texel of this pass's output, in trace texels.
@if(SSR_BLUR_FAR)
const SSR_BLUR_SCALE: i32 = 4;
@if(SSR_BLUR_WIDE && !SSR_BLUR_FAR)
const SSR_BLUR_SCALE: i32 = 2;
@if(!SSR_BLUR_WIDE)
const SSR_BLUR_SCALE: i32 = 1;

/// Blurs mip levels 2 and up at a quarter of the trace resolution, and then level 1
/// at half of it. That's about the size of each level's texels.
@if(SSR_BLUR_WIDE)
@fragment
fn fragment(in: FullscreenVertexOutput) -> SsrBlurWideOutput {
    let texel = SSR_BLUR_SCALE * vec2<i32>(in.position.xy);
    let ray = textureLoad(ssr_trace_texture, texel, 0);
    var output: SsrBlurWideOutput;
    output.width = vec4(0.0, 1.0, 0.0, 0.0);
    if (ray.w == 0u || !ssr_blur_reaches(texel)) {
        return output;
    }
    let frag_coord = ssr_traced_frag_coord(texel, bitcast<f32>(ray.w));
    let gbuffer = textureLoad(deferred_prepass_texture, vec2<i32>(frag_coord.xy), 0);
    let pbr_input = pbr_input_from_deferred_gbuffer(frag_coord, gbuffer);
    let lobe = ssr_unpack_lobe(ray.z, ssr_long_axis(pbr_input.N, pbr_input.V));
    let footprint = ssr_footprint(frag_coord, pbr_input, 0.0, 0.0, lobe);
    let wide = ssr_blur_wide(pbr_input, footprint, ssr_blur_plane(frag_coord));
    output.hit = wide.hit;
    output.width = vec4(wide.blur, wide.miss, 0.0, 0.0);
    return output;
}

/// Blurs the reflections at the trace resolution.
@if(!SSR_BLUR_WIDE)
@fragment
fn fragment(in: FullscreenVertexOutput) -> SsrBlurOutput {
    let texel = vec2<i32>(in.position.xy);
    let ray = textureLoad(ssr_trace_texture, texel, 0);
    var output: SsrBlurOutput;
    // No hits, only misses.
    output.width = vec4(0.0, 1.0, 1.0, 1.0);
    if (ray.w == 0u || !ssr_blur_reaches(texel)) {
        return output;
    }
    let frag_coord = ssr_traced_frag_coord(texel, bitcast<f32>(ray.w));
    let gbuffer = textureLoad(deferred_prepass_texture, vec2<i32>(frag_coord.xy), 0);
    let pbr_input = pbr_input_from_deferred_gbuffer(frag_coord, gbuffer);
    let hit_distance = bitcast<f32>(ray.y);
    let lobe = ssr_unpack_lobe(ray.z, ssr_long_axis(pbr_input.N, pbr_input.V));
    let footprint = ssr_footprint(
        frag_coord, pbr_input, max(hit_distance, 0.0), select(0.0, 1.0, hit_distance >= 0.0), lobe);
    let plane = ssr_blur_plane(frag_coord);

    let near = ssr_blur_level(footprint, plane, 0u);
    let far = ssr_interpolate_wide(pbr_input, footprint);
    output.near = near.hit;
    let blur = (near.blur + far.blur) / max(near.hit.a + far.hit.a, 1e-6);
    let near_share = lobe_share(blur, 0u, footprint.count);
    let near_part = near.hit.a + near_share * near.miss;
    let total = near_part + far.hit.a + (1.0 - near_share) * far.miss;
    output.width = vec4(near.blur, near.miss, near_share, total);
    if (total <= 1e-6) {
        return output;
    }
    output.all = (near.hit + far.hit) / total;
    // The other 3 texels that a pixel between this one and the next interpolates.
    let last = vec2<i32>(textureDimensions(ssr_trace_texture)) - 1;
    var is_smooth = true;
    for (var i = 1; i < 4 && is_smooth; i += 1) {
        let neighbor = min(texel + vec2(i & 1, i >> 1u), last);
        // Texels in tiles that no blur reaches have no environment light.
        is_smooth = ssr_blur_reaches(neighbor)
            && ssr_reflects_alike(neighbor, textureLoad(ssr_trace_texture, neighbor, 0), pbr_input);
    }
    // The composite pass doesn't interpolate this for mirrors. It allows for a small
    // difference in roughness between texels, and so does the margin here.
    @if(ENVIRONMENT_MAP) {
        if (pbr_input.material.perceptual_roughness >= SSR_MIRROR_END - 0.05) {
            output.environment = vec4(min(ssr_environment_radiance(frag_coord, pbr_input), vec3(MAX_HALF_FLOAT)), 0.0);
        }
    }
    // Keep it away from 0, so that it has a sign.
    let part = max(near_part / total, 1e-3);
    output.environment.a = select(-part, part, is_smooth);
    return output;
}

/// Blurs mip levels 2 and up around a pixel by its lobe.
@if(SSR_BLUR_FAR)
fn ssr_blur_wide(pbr_input: pbr_types::PbrInput, footprint: SsrFootprint, plane: SsrBlurPlane) -> SsrBlurLevel {
    var wide: SsrBlurLevel;
    var missed: array<f32, SSR_MAX_PYRAMID_LEVELS>;
    for (var k = 2u; k < footprint.count; k += 1u) {
        let level = ssr_blur_level(footprint, plane, k);
        wide.hit += level.hit;
        wide.blur += level.blur;
        missed[k] = level.miss;
    }
    // Weight the misses by each level's share of the lobe.
    let blur = wide.blur / max(wide.hit.a, 1e-6);
    var share = 0.0;
    for (var k = 2u; k < footprint.count; k += 1u) {
        let level_share = max(lobe_share(blur, k, footprint.count), 1e-6);
        share += level_share;
        wide.miss += level_share * missed[k];
    }
    wide.miss /= max(share, 1e-6);
    return wide;
}

/// Blurs mip level 1 around a pixel by its lobe, and adds the levels above it.
@if(SSR_BLUR_WIDE && !SSR_BLUR_FAR)
fn ssr_blur_wide(pbr_input: pbr_types::PbrInput, footprint: SsrFootprint, plane: SsrBlurPlane) -> SsrBlurLevel {
    let near = ssr_blur_level(footprint, plane, 1u);
    if (footprint.count <= 2u) {
        return near;
    }
    let far = ssr_interpolate_wide(pbr_input, footprint);
    let hit = near.hit + far.hit;
    let blur = near.blur + far.blur;
    // Weight the misses by each part's share of the lobe.
    let log2_scale = blur / max(hit.a, 1e-6);
    let near_share = max(lobe_share(log2_scale, 1u, footprint.count), 1e-6);
    let far_share = max(1.0 - lobe_share(log2_scale, 0u, footprint.count) - near_share, 1e-6);
    return SsrBlurLevel(hit, blur, (near_share * near.miss + far_share * far.miss) / (near_share + far_share));
}

/// Interpolates the output of the previous blur pass, whose texels are twice as
/// large as this one's.
@if(!SSR_BLUR_FAR)
fn ssr_interpolate_wide(pbr_input: pbr_types::PbrInput, footprint: SsrFootprint) -> SsrBlurLevel {
    let own_texel = vec2<i32>(footprint.trace_uv * footprint.trace_size) / SSR_BLUR_SCALE;
    let between = own_texel & vec2(1);
    let last = vec2<i32>(textureDimensions(ssr_blur_wide_hit)) - 1;
    var hit = vec4(0.0);
    var width = vec2(0.0);
    var match_weight = 0.0;
    for (var y = 0; y <= between.y; y += 1) {
        for (var x = 0; x <= between.x; x += 1) {
            let texel = min(own_texel / 2 + vec2(x, y), last);
            let trace_texel = 2 * SSR_BLUR_SCALE * texel;
            let ray = textureLoad(ssr_trace_texture, trace_texel, 0);
            if (ray.w != 0u) {
                // As in `approximate_ssr`, prefer texels on the same surface
                // with a similar footprint.
                let w = select(SSR_OTHER_SURFACE_WEIGHT, 1.0, ssr_on_same_surface(trace_texel, ray, pbr_input))
                    * select(SSR_OTHER_FOOTPRINT_WEIGHT, 1.0, ssr_footprints_match(ray, pbr_input));
                match_weight += w;
                hit += w * textureLoad(ssr_blur_wide_hit, texel, 0);
                width += w * textureLoad(ssr_blur_wide_width, texel, 0).xy;
            }
        }
    }
    if (match_weight == 0.0) {
        return SsrBlurLevel(vec4(0.0), 0.0, 1.0);
    }
    return SsrBlurLevel(hit / match_weight, width.x / match_weight, width.y / match_weight);
}

/// Blurs one mip level around a pixel by its lobe.
///
/// The lobe's width depends on the hit distance, so each mip level contributes
/// the part of the lobe that matches its own blur.
///
/// Samples are up to `SSR_SAMPLE_SPACING` texels apart along the long axis, which
/// bilinear filtering covers to within about 1%, and alternate sides to hide texel
/// edges. The wide blur's ripples would be visible, so it uses a straight line of
/// samples instead: a texel apart where the lobe is short, and halfway between two
/// texels where it's long.
fn ssr_blur_level(footprint: SsrFootprint, plane: SsrBlurPlane, k: u32) -> SsrBlurLevel {
    // The size of this level's texels, in trace texels.
    let texel_size = exp2(f32(k));
    let depth_change = ssr_depth_tolerance(plane, k);
    let next_level = min(k + 1u, ssr_pyramid_levels() - 1u);
    let own_scale = select(1.0, footprint.own_scale, k == 0u);
    let width = SSR_LEVEL_SIGMA * own_scale / footprint.aspect;
    let along_variance = max(width * width - SSR_SAMPLE_VARIANCE, 1e-6);
    var along_sigma = sqrt(along_variance);
    let tap_spacing = clamp(2.0 * along_sigma, 1e-3, SSR_SAMPLE_SPACING);
    let tap_pairs = clamp(
        i32(round(SSR_BLUR_EXTENT / SSR_SAMPLE_SPACING * along_sigma)),
        1,
        i32(SSR_MAX_BLUR_EXTENT / SSR_SAMPLE_SPACING),
    );
    var hit = vec4(0.0);
    var hit_blur = 0.0;
    var miss = 0.0;
    var traced = 0.0;
    var tap_count = 2 * tap_pairs + 1;
    // Long blurs sample halfway between two texels along the major axis, so that
    // each sample averages both, and samples 2 texels apart leave no gaps.
    var between_texels = false;
    var first_t = 0.0;
    var spacing = tap_spacing;
    @if(SSR_BLUR_WIDE) {
        if (along_sigma > 1.0) {
            between_texels = true;
            let level_size = vec2<f32>(textureDimensions(ssr_reflection_pyramid, k));
            let step = footprint.along_axis * texel_size / footprint.trace_size * level_size;
            let position = footprint.trace_uv * level_size;
            let major = select(1u, 0u, abs(step.x) > abs(step.y));
            spacing = 2.0 / abs(step[major]);
            // Samples further apart than a texel blur more: each weight covers
            // `spacing` texels, whose variance is spacing² / 12.
            along_sigma = sqrt(max(along_variance - (spacing * spacing - 1.0) / 12.0, 0.25));
            let pairs = clamp(i32(ceil(SSR_BLUR_EXTENT * along_sigma / spacing)), 1, i32(SSR_MAX_BLUR_EXTENT / spacing));
            tap_count = 2 * pairs + 1;
            first_t = (round(position[major]) - position[major]) / step[major] - f32(pairs) * spacing;
        }
    }
    for (var i = 0; i < tap_count; i += 1) {
        let j = (i + 1) / 2;
        var t = f32(j) * tap_spacing * select(1.0, -1.0, (i & 1) == 1);
        var across = select(select(-0.5, 0.5, (j & 1) == 1), 0.0, j == 0) * sign(t) * footprint.across_axis;
        // Alternating sides would skip every other texel on each side, which
        // ripples along slanted axes.
        @if(SSR_BLUR_WIDE) { across = vec2(0.0); }
        if (between_texels) { t = first_t + f32(i) * spacing; }
        let span = gaussian_cdf((vec2(t) + vec2(-0.5, 0.5) * spacing) / along_sigma);
        let weight = span.y - span.x;
        // In trace texels.
        let offset = (t * footprint.along_axis + across) * texel_size;
        let uv = footprint.trace_uv + offset / footprint.trace_size;
        var distance_sample = textureSampleLevel(ssr_distance_pyramid, color_sampler, uv, f32(k));
        // Without hits, the distance is 0, and so is the reflection.
        var reflection = vec4(0.0);
        if (distance_sample.x > 0.0) {
            reflection = textureSampleLevel(ssr_reflection_pyramid, color_sampler, uv, f32(k));
        }
        // Reject samples from objects in front of this surface. Across a
        // plane, depth is linear in screen space, so anything nearer than
        // the extrapolated depth by more than one texel's change is another
        // object. Convex surfaces fall behind the plane, so they pass.
        let in_front = ssr_depth_in_front(plane, distance_sample, offset);
        if (in_front > SSR_FILL_MIN_COVERED * depth_change) {
            let on_surface = saturate(
                (1.0 - in_front / depth_change) / (1.0 - SSR_FILL_MIN_COVERED));
            let traced_fraction = distance_sample.y;
            reflection *= on_surface;
            distance_sample *= on_surface;
            // The surface continues behind the object, and dropping its
            // samples would skew the lobe. Fill them in from the next level,
            // whose texels extend past the object.
            let fill = textureSampleLevel(ssr_distance_pyramid, color_sampler, uv, f32(next_level));
            let fill_in_front = ssr_depth_in_front(plane, fill, offset);
            let fill_part = (traced_fraction - distance_sample.y)
                * saturate(1.0 - fill_in_front / ssr_depth_tolerance(plane, next_level));
            if (fill_part > 0.0) {
                reflection += fill_part * textureSampleLevel(ssr_reflection_pyramid, color_sampler, uv, f32(next_level));
                distance_sample += fill_part * fill;
            }
        }
        traced += weight * distance_sample.y;
        miss += weight * max(distance_sample.y - reflection.a, 0.0);
        if (reflection.a > 1e-5) {
            // The distances to where the hit object touches the surface,
            // from the sample and from this pixel. Pixels behind that point
            // can't see its reflection.
            let contact_distance = distance_sample.x / reflection.a / texel_size;
            let own_contact_distance = contact_distance + t * footprint.incidence;
            if (own_contact_distance <= 0.0) {
                continue;
            }
            // Scale the blur by this pixel's roughness and by its distance.
            let blur = distance_sample.z / reflection.a + footprint.spread_log2 + log2(own_contact_distance / contact_distance);
            // Rays landing `d` before the contact point hit the object at a
            // height of d tan(e). From this pixel, that height is at an
            // elevation of atan(d tan(e) / own_contact_distance) instead of
            // e. The weight is the part of the lobe between the elevations
            // of the sample's two ends.
            let ends = max(vec2(contact_distance) + vec2(-0.5, 0.5) * spacing, vec2(0.0));
            let seen = own_contact_distance / (footprint.slope * footprint.cos2 * along_sigma)
                * (atan(ends * footprint.slope / own_contact_distance) - footprint.elevation)
                - t * (1.0 - footprint.incidence) / along_sigma;
            let covered = gaussian_cdf(seen);
            let seen_weight = (covered.y - covered.x) * lobe_share(blur, k, footprint.count);
            hit += seen_weight * reflection;
            hit_blur += seen_weight * reflection.a * blur;
        }
    }
    if (traced <= 1e-6) {
        return SsrBlurLevel(vec4(0.0), 0.0, 0.0);
    }
    return SsrBlurLevel(hit / traced, hit_blur / traced, miss / traced);
}

/// The plane of the surface at a pixel.
fn ssr_blur_plane(frag_coord: vec4<f32>) -> SsrBlurPlane {
    let depth = ssr_plane_depth(frag_coord.z);
    let gradient = ssr_depth_gradient(vec2<i32>(frag_coord.xy), frag_coord.z);
    return SsrBlurPlane(depth, gradient, length(gradient), SSR_DEPTH_PRECISION * abs(depth));
}

/// The change in a surface's depth per trace texel, along each axis. This uses
/// the neighbor with the closest depth, to avoid crossing an edge.
fn ssr_depth_gradient(pixel: vec2<i32>, depth: f32) -> vec2<f32> {
    let first = vec2<i32>(view.main_pass_viewport.xy);
    let last = first + vec2<i32>(view.main_pass_viewport.zw) - 1;
    var gradient: vec2<f32>;
    for (var axis = 0; axis < 2; axis += 1) {
        let offset = select(vec2(0, 1), vec2(1, 0), axis == 0);
        // Ignore neighbors outside the viewport.
        var before = 1e9;
        var after = 1e9;
        if (all(pixel - offset >= first)) {
            before = depth - textureLoad(depth_prepass_texture, pixel - offset, 0);
        }
        if (all(pixel + offset <= last)) {
            after = textureLoad(depth_prepass_texture, pixel + offset, 0) - depth;
        }
        let least = select(after, before, abs(before) < abs(after));
        gradient[axis] = select(least, 0.0, least == 1e9) * f32(ssr_settings.resolution_scale);
    }
    return gradient;
}

/// How far a sample of the distance pyramid is in front of a plane, `offset` trace
/// texels from the plane's pixel.
fn ssr_depth_in_front(plane: SsrBlurPlane, distance_sample: vec4<f32>, offset: vec2<f32>) -> f32 {
    return distance_sample.w / max(distance_sample.y, 1e-6) - plane.depth - dot(plane.gradient, offset);
}

/// How far a sample of mip level `k` can be in front of a plane and still be on
/// it: the change in depth over one texel of the level, but at least the precision
/// of half floats.
fn ssr_depth_tolerance(plane: SsrBlurPlane, k: u32) -> f32 {
    return max(exp2(f32(k)) * plane.gradient_length, plane.tolerance);
}

/// The fraction of a gaussian of unit standard deviation below `x`, to within
/// 5e-4 (Abramowitz and Stegun, 7.1.27).
fn gaussian_cdf(x: vec2<f32>) -> vec2<f32> {
    let z = min(abs(x) * 0.70710678, vec2(6.0));
    let p = 1.0 + z * (0.278393 + z * (0.230389 + z * (0.000972 + z * 0.078108)));
    let tail = 0.5 / (p * p * p * p);
    return select(tail, 1.0 - tail, x >= vec2(0.0));
}
