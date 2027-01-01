//! The blur passes of screen space reflections, in approximate mode.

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
    deferred::{
        functions::pbr_input_from_deferred_gbuffer,
        types as pbr_deferred_types,
    },
};
import package::ssr::common::{
    MAX_HALF_FLOAT,
    SSR_DEPTH_PRECISION,
    color_sampler,
    ssr_plane_depth,
    ssr_pyramid_levels,
    ssr_blur_reaches,
    ssr_tile_reach,
    SSR_TILE_SIZE,
    ssr_trace_texture,
    ssr_traced_frag_coord,
    SSR_MAX_PYRAMID_LEVELS,
    SSR_MIRROR_END,
    SSR_OWN_RAY_FLAG,
};
import package::ssr::lobe::{
    ssr_reflects_alike,
    ssr_faces_same_way,
    supported_lobe_share,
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

/// See `reflection_pyramid.wesl` for the channels.
@group(2) @binding(7) var ssr_reflection_pyramid: texture_2d<f32>;

@group(2) @binding(8) var ssr_distance_pyramid: texture_2d<f32>;

/// See `SsrBlurWideOutput`.
@group(2) @binding(12) var ssr_blur_wide_hit: texture_2d<f32>;
@group(2) @binding(13) var ssr_blur_wide_width: texture_2d<f32>;

/// In texels of the level.
const SSR_SAMPLE_SPACING: f32 = 2.0;

/// How far the samples reach to either side along the long axis, in standard
/// deviations. That's 98.8% of a Gaussian in the wide blur, and 95.4% in the
/// final one, which takes the most time.
@if(SSR_BLUR_WIDE)
const SSR_BLUR_EXTENT: f32 = 2.5;
@if(!SSR_BLUR_WIDE)
const SSR_BLUR_EXTENT: f32 = 2.0;

/// The log2 of a blur width, relative to the level's. Above this, the level holds at most
/// `exp(-2^3)`, 0.03%, of the lobe; see `lobe_share`.
@if(!SSR_BLUR_FAR)
const SSR_LEVEL_MAX_BLUR: f32 = 2.0;

/// In texels of the level. Limits the number of samples at grazing angles.
const SSR_MAX_BLUR_EXTENT: f32 = 32.0;

struct SsrBlurOutput {
    @location(0) near: vec4<f32>,
    /// The sum of all levels, divided by the part of the lobe they cover.
    @location(1) all: vec4<f32>,
    /// `blur` and `miss` of `near`, its share of the misses, and the part of the
    /// lobe that all levels cover.
    @location(2) width: vec4<f32>,
    /// The environment map's light along the mirror direction. Alpha is the part of
    /// `all` that `near` covers. It's negative if this texel can't be
    /// interpolated with the next ones. `SSR_OWN_RAY_FLAG` is
    /// added to its magnitude if the pixels here should trace their own rays.
    @location(3) environment: vec4<f32>,
}

struct SsrBlurWideOutput {
    @location(0) hit: vec4<f32>,
    /// `blur`, `miss`, and `support`.
    @location(1) width: vec4<f32>,
}

struct SsrBlurPlane {
    plane_depth: f32,
    /// Per trace texel.
    gradient: vec2<f32>,
    gradient_length: f32,
    depth_precision: f32,
    is_flat: bool,
}

/// In trace texels. Must match the texture sizes in `prepare.rs`. Smaller ones look the
/// same, but take more samples.
@if(SSR_BLUR_FAR)
const SSR_BLUR_SCALE: i32 = 4;
@if(SSR_BLUR_WIDE && !SSR_BLUR_FAR)
const SSR_BLUR_SCALE: i32 = 2;
@if(!SSR_BLUR_WIDE)
const SSR_BLUR_SCALE: i32 = 1;

@if(SSR_BLUR_WIDE)
@fragment
fn fragment(in: FullscreenVertexOutput) -> SsrBlurWideOutput {
    let texel = SSR_BLUR_SCALE * vec2<i32>(in.position.xy);
    let ray = textureLoad(ssr_trace_texture, texel, 0);
    var output: SsrBlurWideOutput;
    output.width = vec4(0.0, 1.0, 1.0, 0.0);
    if (ray.w == 0u || !ssr_blur_reaches(texel)) {
        return output;
    }
    let frag_coord = ssr_traced_frag_coord(texel, bitcast<f32>(ray.w));
    let gbuffer = textureLoad(deferred_prepass_texture, vec2<i32>(frag_coord.xy), 0);
    let pbr_input = pbr_input_from_deferred_gbuffer(frag_coord, gbuffer);
    let lobe = ssr_unpack_lobe(ray.z, ssr_long_axis(pbr_input.N, pbr_input.V));
    let footprint = ssr_footprint(frag_coord, pbr_input, 0.0, 0.0, lobe);
    let wide = ssr_blur_wide(pbr_input, footprint, ssr_blur_plane(frag_coord, gbuffer));
    output.hit = wide.hit;
    output.width = vec4(wide.blur, wide.miss, wide.support, 0.0);
    return output;
}

@if(!SSR_BLUR_WIDE)
@fragment
fn fragment(in: FullscreenVertexOutput) -> SsrBlurOutput {
    let texel = vec2<i32>(in.position.xy);
    let ray = textureLoad(ssr_trace_texture, texel, 0);
    var output: SsrBlurOutput;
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
    let plane = ssr_blur_plane(frag_coord, gbuffer);

    let far = ssr_interpolate_wide(pbr_input, footprint);
    let near = ssr_blur_level(footprint, plane, 0u, far.support);
    output.near = near.hit;
    let blur = (near.blur + far.blur) / max(near.hit.a + far.hit.a, 1e-6);
    let near_share = supported_lobe_share(blur, 0u, footprint.level_count, far.support);
    let near_part = near.hit.a + near_share * near.miss;
    let total = near_part + far.hit.a + (1.0 - near_share) * far.miss;
    output.width = vec4(near.blur, near.miss, near_share, total);
    if (total <= 1e-6) {
        return output;
    }
    output.all = (near.hit + far.hit) / total;
    // Testing this once per trace texel saves the composite pass much more time than it
    // takes.
    let last = vec2<i32>(textureDimensions(ssr_trace_texture)) - 1;
    var is_smooth = true;
    for (var i = 1; i < 4 && is_smooth; i += 1) {
        let neighbor = min(texel + vec2(i & 1, i >> 1u), last);
        // Texels in tiles that no blur reaches have no environment light.
        is_smooth = ssr_blur_reaches(neighbor)
            && ssr_reflects_alike(neighbor, textureLoad(ssr_trace_texture, neighbor, 0), pbr_input);
    }
    // The composite pass interpolates this above `SSR_MIRROR_END`. The margin covers the
    // roughness difference that `ssr_reflects_alike` allows.
    @if(ENVIRONMENT_MAP) {
        if (pbr_input.material.perceptual_roughness >= SSR_MIRROR_END - 0.05) {
            output.environment = vec4(min(ssr_environment_radiance(frag_coord, pbr_input), vec3(MAX_HALF_FLOAT)), 0.0);
        }
    }
    // Keep it away from 0, so that it has a sign.
    let part = max(near_part / total, 1e-3);
    let packed_part = part + select(0.0, SSR_OWN_RAY_FLAG, ssr_needs_own_ray(texel, pbr_input));
    output.environment.a = select(-packed_part, packed_part, is_smooth);
    return output;
}

/// A single ray is too sharp for rougher surfaces, and draws lines along their edges.
@if(!SSR_BLUR_WIDE)
const SSR_EDGE_RAY_MAX_ROUGHNESS: f32 = 0.3;

/// Too few of the rays near edges and thin parts start on the same surface as the pixel, so
/// interpolating them flickers.
@if(!SSR_BLUR_WIDE)
fn ssr_needs_own_ray(texel: vec2<i32>, pbr_input: pbr_types::PbrInput) -> bool {
    let last = vec2<i32>(textureDimensions(ssr_trace_texture)) - 1;
    var is_other: vec4<bool>;
    for (var i = 0; i < 4; i += 1) {
        let corner = clamp(texel + 4 * vec2(i & 1, i >> 1u) - 2, vec2(0), last);
        let ray = textureLoad(ssr_trace_texture, corner, 0);
        is_other[i] = ray.w == 0u
            || !ssr_on_same_surface(corner, ray, pbr_input)
            || !ssr_footprints_match(ray, pbr_input)
            || !ssr_faces_same_way(ray, pbr_input);
    }
    if (pbr_input.material.perceptual_roughness <= SSR_EDGE_RAY_MAX_ROUGHNESS) {
        return any(is_other);
    }
    let is_thin = (is_other.x && is_other.w) || (is_other.y && is_other.z);
    return is_thin;
}

@if(SSR_BLUR_FAR)
fn ssr_blur_wide(pbr_input: pbr_types::PbrInput, footprint: SsrFootprint, plane: SsrBlurPlane) -> SsrBlurLevel {
    var wide: SsrBlurLevel;
    var missed: array<f32, SSR_MAX_PYRAMID_LEVELS>;
    var supports: array<f32, SSR_MAX_PYRAMID_LEVELS + 1>;
    var support = 1.0;
    supports[footprint.level_count] = 1.0;
    for (var k = footprint.level_count - 1u; k >= 2u; k -= 1u) {
        let level = ssr_blur_level(footprint, plane, k, support);
        support = level.support;
        wide.hit += support * level.hit;
        wide.blur += support * level.blur;
        missed[k] = level.miss;
        supports[k] = support;
    }
    wide.support = support;
    let blur = wide.blur / max(wide.hit.a, 1e-6);
    var share = 0.0;
    for (var k = 2u; k < footprint.level_count; k += 1u) {
        let level_share = max(supports[k] * supported_lobe_share(blur, k, footprint.level_count, supports[k + 1u]), 1e-6);
        share += level_share;
        wide.miss += level_share * missed[k];
    }
    wide.miss /= max(share, 1e-6);
    return wide;
}

@if(SSR_BLUR_WIDE && !SSR_BLUR_FAR)
fn ssr_blur_wide(pbr_input: pbr_types::PbrInput, footprint: SsrFootprint, plane: SsrBlurPlane) -> SsrBlurLevel {
    if (footprint.level_count <= 2u) {
        return ssr_blur_level(footprint, plane, 1u, 1.0);
    }
    let far = ssr_interpolate_wide(pbr_input, footprint);
    let near = ssr_blur_level(footprint, plane, 1u, far.support);
    let hit = near.support * near.hit + far.hit;
    let blur = near.support * near.blur + far.blur;
    let log2_scale = blur / max(hit.a, 1e-6);
    let near_share = max(near.support * supported_lobe_share(log2_scale, 1u, footprint.level_count, far.support), 1e-6);
    let far_share = max(1.0 - lobe_share(log2_scale, 0u, footprint.level_count) - near_share, 1e-6);
    return SsrBlurLevel(hit, blur, (near_share * near.miss + far_share * far.miss) / (near_share + far_share), near.support);
}

@if(!SSR_BLUR_FAR)
fn ssr_interpolate_wide(pbr_input: pbr_types::PbrInput, footprint: SsrFootprint) -> SsrBlurLevel {
    let own_texel = vec2<i32>(footprint.trace_uv * footprint.trace_size) / SSR_BLUR_SCALE;
    let between = own_texel & vec2(1);
    let last = vec2<i32>(textureDimensions(ssr_blur_wide_hit)) - 1;
    var hit = vec4(0.0);
    var width = vec3(0.0);
    var match_weight = 0.0;
    for (var y = 0; y <= between.y; y += 1) {
        for (var x = 0; x <= between.x; x += 1) {
            let texel = min(own_texel / 2 + vec2(x, y), last);
            let trace_texel = 2 * SSR_BLUR_SCALE * texel;
            let ray = textureLoad(ssr_trace_texture, trace_texel, 0);
            if (ray.w != 0u) {
                let w = select(SSR_OTHER_SURFACE_WEIGHT, 1.0, ssr_on_same_surface(trace_texel, ray, pbr_input))
                    * select(SSR_OTHER_FOOTPRINT_WEIGHT, 1.0, ssr_footprints_match(ray, pbr_input));
                match_weight += w;
                hit += w * textureLoad(ssr_blur_wide_hit, texel, 0);
                width += w * textureLoad(ssr_blur_wide_width, texel, 0).xyz;
            }
        }
    }
    if (match_weight == 0.0) {
        return SsrBlurLevel(vec4(0.0), 0.0, 1.0, 1.0);
    }
    width /= match_weight;
    return SsrBlurLevel(hit / match_weight, width.x, width.y, width.z);
}

/// Samples alternate sides, because a line of them flickers slightly more. In the wide blur,
/// that would leave ripples next to bright lights, so it does sample along a line. Where the
/// lobe is long, each of those samples reads two texels, which takes about 40% less time.
fn ssr_blur_level(footprint: SsrFootprint, plane: SsrBlurPlane, k: u32, coarser_support: f32) -> SsrBlurLevel {
    // `least_blur` only includes the adjacent tiles. The far blur's samples reach past those,
    // and the others' only do at grazing angles.
    @if(!SSR_BLUR_FAR) {
        let tile = vec2<i32>(footprint.trace_uv * footprint.trace_size) / SSR_TILE_SIZE;
        let least_blur = textureLoad(ssr_tile_reach, tile, 0).y + footprint.spread_log2;
        if (coarser_support == 1.0 && least_blur >= f32(k) + SSR_LEVEL_MAX_BLUR) {
            return SsrBlurLevel(vec4(0.0), 0.0, 1.0, 1.0);
        }
    }
    let texel_size = exp2(f32(k));
    let depth_change = ssr_depth_tolerance(plane, k);
    let next_level = min(k + 1u, ssr_pyramid_levels() - 1u);
    let own_width_scale = select(1.0, footprint.own_width_scale, k == 0u);
    let width = SSR_LEVEL_SIGMA * own_width_scale / footprint.aspect;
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
    var covered = 0.0;
    var tap_count = 2 * tap_pairs + 1;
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
            // Texels further apart than 1 along the axis blur more: each weight covers
            // `spacing / 2`, whose variance is spacing² / 48.
            along_sigma = sqrt(max(along_variance - (0.25 * spacing * spacing - 1.0) / 12.0, 0.25));
            let pairs = clamp(i32(ceil(SSR_BLUR_EXTENT * along_sigma / spacing)), 1, i32(SSR_MAX_BLUR_EXTENT / spacing));
            tap_count = 2 * pairs + 1;
            first_t = (round(position[major]) - position[major]) / step[major] - f32(pairs) * spacing;
        }
    }
    for (var i = 0; i < tap_count; i += 1) {
        let j = (i + 1) / 2;
        var t = f32(j) * tap_spacing * select(1.0, -1.0, (i & 1) == 1);
        var across = select(select(-0.5, 0.5, (j & 1) == 1), 0.0, j == 0) * sign(t) * footprint.across_axis;
        @if(SSR_BLUR_WIDE) { across = vec2(0.0); }
        if (between_texels) { t = first_t + f32(i) * spacing; }
        let span = gaussian_cdf((vec2(t) + vec2(-0.5, 0.5) * spacing) / along_sigma);
        let weight = span.y - span.x;
        let middle = t;
        // Halfway between two texels, both would count the same, and bright lights would show
        // a grid of steps that stays in place on screen.
        if (between_texels) {
            let first_part = gaussian_cdf(vec2(t / along_sigma)).x - span.x;
            t += spacing * (0.25 - 0.5 * first_part / max(weight, 1e-6));
        }
        // Sampling clamps to the edge texels, so compare the depth there.
        let trace_position = clamp(
            footprint.trace_uv * footprint.trace_size + (t * footprint.along_axis + across) * texel_size,
            vec2(0.5 * texel_size),
            footprint.trace_size - 0.5 * texel_size,
        );
        let offset = trace_position - footprint.trace_uv * footprint.trace_size;
        let uv = trace_position / footprint.trace_size;
        var distance_sample = textureSampleLevel(ssr_distance_pyramid, color_sampler, uv, f32(k));
        var reflection = textureSampleLevel(ssr_reflection_pyramid, color_sampler, uv, f32(k));
        covered += weight * distance_sample.y;
        let off_plane = ssr_depth_off_plane(plane, distance_sample, offset);
        if (off_plane > 0.0) {
            let on_surface = saturate(1.0 - off_plane / depth_change);
            let traced_fraction = distance_sample.y;
            reflection *= on_surface;
            distance_sample *= on_surface;
            // Dropping samples can lose a bright reflection, and leave a dark line that flickers in
            // motion. The next level's texels extend past the object.
            let fill = textureSampleLevel(ssr_distance_pyramid, color_sampler, uv, f32(next_level));
            let fill_off_plane = ssr_depth_off_plane(plane, fill, offset);
            let fill_part = (traced_fraction - distance_sample.y)
                * saturate(1.0 - fill_off_plane / ssr_depth_tolerance(plane, next_level));
            if (fill_part > 0.0) {
                reflection += fill_part * textureSampleLevel(ssr_reflection_pyramid, color_sampler, uv, f32(next_level));
                distance_sample += fill_part * fill;
            }
            // Without the environment map for the floor hidden behind an object, there's a
            // vertical edge above the object's sides. The finer levels are less accurate and
            // flicker more with it.
            @if(SSR_BLUR_FAR) {
                if (t * footprint.cos_axis_to_incidence < 0.0) {
                    distance_sample.y = max(distance_sample.y, traced_fraction);
                }
            }
        }
        traced += weight * distance_sample.y;
        miss += weight * max(distance_sample.y - reflection.a, 0.0);
        if (reflection.a > 1e-5) {
            let contact_distance = distance_sample.x / reflection.a / texel_size;
            let own_contact_distance = contact_distance + t * footprint.cos_axis_to_incidence;
            if (own_contact_distance <= 0.0) {
                continue;
            }
            let blur = distance_sample.z / reflection.a + footprint.spread_log2 + log2(own_contact_distance / contact_distance);
            // A ray that lands `d` before the contact point appears at an elevation of
            // atan(d tan(e) / own_contact_distance). Integrate between the sample's ends, because
            // its center alone loses light close to the contact point.
            //
            // The last term of `seen` is 0 on flat surfaces. On curved ones, the axis can point
            // away from the plane of incidence, and the elevation alone would underestimate the
            // distance `t`, which flickers in motion.
            let middle_distance = contact_distance + (t - middle) * footprint.cos_axis_to_incidence;
            let ends = max(vec2(middle_distance) + vec2(-0.5, 0.5) * spacing, vec2(0.0));
            let seen = own_contact_distance / (footprint.tan_elevation * footprint.cos2_elevation * along_sigma)
                * (atan(ends * footprint.tan_elevation / own_contact_distance) - footprint.elevation)
                - t * (1.0 - footprint.cos_axis_to_incidence) / along_sigma;
            let seen_part = gaussian_cdf(seen);
            let seen_weight = (seen_part.y - seen_part.x) * supported_lobe_share(blur, k, footprint.level_count, coarser_support);
            hit += seen_weight * reflection;
            hit_blur += seen_weight * reflection.a * blur;
        }
    }
    if (traced <= 1e-6) {
        return SsrBlurLevel(vec4(0.0), 0.0, 0.0, 0.0);
    }
    // On small parts, few texels of the coarse levels pass the depth test, and those flicker
    // in blocks. Reducing the support as soon as any fail made floors less accurate.
    let support = saturate(2.0 * traced / covered);
    return SsrBlurLevel(hit / traced, hit_blur / traced, miss / traced, support);
}

fn ssr_blur_plane(frag_coord: vec4<f32>, gbuffer: vec4<u32>) -> SsrBlurPlane {
    let depth = ssr_plane_depth(frag_coord.z);
    let gradient = ssr_depth_gradient(vec2<i32>(frag_coord.xy), frag_coord.z);
    return SsrBlurPlane(depth, gradient, length(gradient), SSR_DEPTH_PRECISION * abs(depth), ssr_is_flat(vec2<i32>(frag_coord.xy), gbuffer));
}

/// In pixels. Rejecting samples behind small, curved parts makes their reflections flicker.
const SSR_FLAT_RADIUS: i32 = 4;

/// Only one side has to match, because the other can be across an edge.
fn ssr_is_flat(pixel: vec2<i32>, gbuffer: vec4<u32>) -> bool {
    let normal = pbr_deferred_types::unpack_24bit_normal(gbuffer.a);
    let first = vec2<i32>(view.main_pass_viewport.xy);
    let last = first + vec2<i32>(view.main_pass_viewport.zw) - 1;
    var is_flat = true;
    for (var axis = 0; axis < 2; axis += 1) {
        let offset = SSR_FLAT_RADIUS * select(vec2(0, 1), vec2(1, 0), axis == 0);
        let before = textureLoad(deferred_prepass_texture, clamp(pixel - offset, first, last), 0);
        let after = textureLoad(deferred_prepass_texture, clamp(pixel + offset, first, last), 0);
        is_flat = is_flat
            && (all(pbr_deferred_types::unpack_24bit_normal(before.a) == normal)
                || all(pbr_deferred_types::unpack_24bit_normal(after.a) == normal));
    }
    return is_flat;
}

/// A central difference would cross depth edges.
fn ssr_depth_gradient(pixel: vec2<i32>, depth: f32) -> vec2<f32> {
    let first = vec2<i32>(view.main_pass_viewport.xy);
    let last = first + vec2<i32>(view.main_pass_viewport.zw) - 1;
    var gradient: vec2<f32>;
    for (var axis = 0; axis < 2; axis += 1) {
        let offset = select(vec2(0, 1), vec2(1, 0), axis == 0);
        var before = 1e9;
        var after = 1e9;
        if (all(pixel - offset >= first)) {
            before = depth - textureLoad(depth_prepass_texture, pixel - offset, 0);
        }
        if (all(pixel + offset <= last)) {
            after = textureLoad(depth_prepass_texture, pixel + offset, 0) - depth;
        }
        let least = select(after, before, abs(before) < abs(after));
        gradient[axis] = select(least, 0.0, least == 1e9) * f32(ssr_settings.trace_block_size);
    }
    return gradient;
}

fn ssr_depth_off_plane(plane: SsrBlurPlane, distance_sample: vec4<f32>, offset: vec2<f32>) -> f32 {
    let in_front = distance_sample.w / max(distance_sample.y, 1e-6) - plane.plane_depth - dot(plane.gradient, offset);
    // Convex surfaces curve away behind the plane. On flat ones, a lower factor lets light
    // leak around sharp edges, and a higher one makes reflections on floors less accurate.
    return select(in_front, max(in_front, -2.0 * in_front), plane.is_flat);
}

fn ssr_depth_tolerance(plane: SsrBlurPlane, k: u32) -> f32 {
    return max(exp2(f32(k)) * plane.gradient_length, plane.depth_precision);
}

/// Abramowitz and Stegun, 7.1.27.
fn gaussian_cdf(x: vec2<f32>) -> vec2<f32> {
    let z = min(abs(x) * 0.70710678, vec2(6.0));
    let p = 1.0 + z * (0.278393 + z * (0.230389 + z * (0.000972 + z * 0.078108)));
    let tail = 0.5 / (p * p * p * p);
    return select(tail, 1.0 - tail, x >= vec2(0.0));
}
