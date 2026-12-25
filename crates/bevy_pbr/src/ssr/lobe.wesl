//! The footprint of a surface's GGX lobe on screen, which approximate mode blurs
//! mirror reflections by.

import package::render::{
    mesh_view_bindings::view,
    pbr_types,
    view_transformations::{
        depth_ndc_to_view_z,
        frag_coord_to_ndc,
        position_ndc_to_world,
    },
};
import bevy_render::{
    maths::PI,
    utils::octahedral_decode,
};
import package::ssr::common::{
    ssr_pyramid_levels,
    ssr_texels_per_unit,
    ssr_trace_coord,
    ssr_trace_texture,
    ssr_traced_frag_coord,
    ssr_view_z,
};

/// The variance along the long axis that sampling a mip level already blurs by,
/// in its texels: 1/4 from the tent filters of the pyramid, whose own variance is
/// 3/16 and which add up to 3/16 / (1 - 1/4) over the levels, and 1/6 from
/// bilinear filtering, on average.
const SSR_SAMPLE_VARIANCE: f32 = 0.42;

/// The standard deviation, in texels, that a mip level stands for:
/// `sqrt(SSR_SAMPLE_VARIANCE + 1/4)`. The 1/4 is from samples that alternate half
/// a texel to either side of the long axis.
///
/// The wide blur samples in a straight line, without that 1/4, so across the lobe
/// it only blurs by 0.65 texels.
const SSR_LEVEL_SIGMA: f32 = 0.82;

/// The scale of the Student-t distribution in `lobe_share`, relative to
/// `ssr_lobe_sigma`: √2 α over 1.093 α.
const SSR_LOBE_SCALE_PER_SIGMA: f32 = 1.294;

/// Converts an `ssr_lobe_sigma` to the scale that `lobe_share` takes, in units of
/// level 0's own blur.
const SSR_BLUR_PER_SIGMA: f32 = SSR_LOBE_SCALE_PER_SIGMA / SSR_LEVEL_SIGMA;

/// The top of the range of blur widths that mip level 0 represents, √2, relative
/// to its own blur; see `lobe_share`.
const SSR_LEVEL_0_MAX_SCALE: f32 = 1.4142135;

/// How many mip levels to use beyond the log2 of the widest blur. The levels
/// after that would hold at most `1 - exp(-2^(1 - 2 * 3.75))`, 1.1%, of the lobe.
const SSR_LEVEL_MARGIN: f32 = 3.75;

/// A hit distance, in world units, at which a lobe is as wide on screen as it
/// gets.
const SSR_FAR_DISTANCE: f32 = 1e7;

/// The least N·V to stretch a lobe by, which is also its least aspect ratio.
const SSR_MIN_NDOTV: f32 = 0.05;

/// How much two footprints can differ and still match, relative to the smaller
/// one: √2 - 1, or half a mip level.
const SSR_FOOTPRINT_TOLERANCE: f32 = 0.41421356;

/// The weights of a neighboring texel on another surface, and of one with another
/// footprint. They're small enough that such texels only count if there are no
/// better ones, and other footprints are still preferred to other surfaces.
const SSR_OTHER_SURFACE_WEIGHT: f32 = 1e-4;
const SSR_OTHER_FOOTPRINT_WEIGHT: f32 = 1e-2;

/// The part of the lobe that mip level 0 has to make up for `ssr_sharpen` to be
/// worthwhile. It fades in up to twice this.
const SSR_SHARPEN_MIN_PART: f32 = 0.25;

/// The elliptical footprint of a GGX lobe on screen.
struct SsrLobe {
    /// The width and length, relative to those of a flat surface with the same
    /// orientation and roughness.
    width_scale: f32,
    length_scale: f32,
    /// The ratio of width to length.
    aspect: f32,
    /// The direction of the long axis.
    axis: vec2<f32>,
}

/// The footprint of a pixel's GGX lobe in the reflection and distance pyramids.
struct SsrFootprint {
    /// The pixel's UV in the trace texture and the pyramids.
    trace_uv: vec2<f32>,
    trace_size: vec2<f32>,
    /// The directions of the lobe's long and narrow axes on screen.
    along_axis: vec2<f32>,
    across_axis: vec2<f32>,
    /// The ratio of the lobe's width to its length.
    aspect: f32,
    /// The cosine between the long axis and the plane of incidence, on screen.
    incidence: f32,
    /// The angle of the mirror ray above the surface, its tangent, and its
    /// squared cosine.
    elevation: f32,
    slope: f32,
    cos2: f32,
    /// The blur width of this pixel's own hits, relative to level 0's.
    own_scale: f32,
    /// The length of that blur, relative to a flat surface's at level 0. On
    /// flat surfaces, it equals `own_scale`.
    own_length: f32,
    /// The fraction of this pixel's own rays that hit, and their average
    /// distance.
    own_hit_fraction: f32,
    own_distance: f32,
    /// The log2 of the lobe's width at a distance of 1.
    spread_log2: f32,
    /// The number of mip levels that contribute.
    count: u32,
}

/// The contribution of one or more mip levels to a pixel's lobe.
struct SsrBlurLevel {
    /// The hit color, premultiplied by the share of the lobe that hit, with
    /// that share in alpha.
    hit: vec4<f32>,
    /// The log2 of the blur width, premultiplied by `hit.a`.
    blur: f32,
    /// The fraction of traced rays that missed.
    miss: f32,
}

/// The footprint of a flat surface's lobe, given its `ssr_long_axis`.
fn ssr_flat_lobe(long_axis: vec2<f32>) -> SsrLobe {
    let stretch = length(long_axis);
    return SsrLobe(1.0, 1.0, 1.0 / stretch, long_axis / stretch);
}

/// The long axis of a flat surface's lobe on screen. Its length is relative to
/// the narrow axis: 1 / N·V.
fn ssr_long_axis(N: vec3<f32>, V: vec3<f32>) -> vec2<f32> {
    // The direction that the surface point moves on screen when it moves along
    // N.
    let view_normal = (view.view_from_world * vec4(N, 0.0)).xyz;
    let to_eye = (view.view_from_world * vec4(V, 0.0)).xyz;
    let moved = view_normal.xy - to_eye.xy / max(to_eye.z, 1e-3) * view_normal.z;
    let axis = vec2(moved.x, -moved.y);
    return select(vec2(0.0, 1.0), normalize(axis), length(axis) > 1e-4) / clamp(dot(N, V), SSR_MIN_NDOTV, 1.0);
}

/// Packs the roughness and the lobe of a surface into the trace texture.
fn ssr_pack_surface(perceptual_roughness: f32, lobe: SsrLobe) -> u32 {
    // An angle of 1 marks a flat surface.
    var angle = 1.0;
    if (lobe.width_scale < 1.0 || lobe.length_scale < 1.0) {
        angle = fract(atan2(lobe.axis.y, lobe.axis.x) / PI + 1.0) * 254.0 / 255.0;
    }
    return pack4x8unorm(vec4(perceptual_roughness, sqrt(lobe.width_scale), lobe.aspect, angle));
}

/// Unpacks the lobe from `ssr_pack_surface`, given the `ssr_long_axis` of the
/// surface.
fn ssr_unpack_lobe(packed: u32, long_axis: vec2<f32>) -> SsrLobe {
    var lobe = ssr_flat_lobe(long_axis);
    let surface = unpack4x8unorm(packed);
    if (surface.w < 1.0) {
        let angle = surface.w * 255.0 / 254.0 * PI;
        let axis = vec2(cos(angle), sin(angle));
        lobe.width_scale = surface.y * surface.y;
        lobe.length_scale = min(lobe.width_scale * lobe.aspect / max(surface.z, SSR_MIN_NDOTV), 1.0);
        lobe.aspect = max(surface.z, SSR_MIN_NDOTV);
        // Point the axis toward the reflected object, like `long_axis`.
        lobe.axis = select(-axis, axis, dot(axis, long_axis) >= 0.0);
    }
    return lobe;
}

/// Whether a ray started on the same surface as a nearby pixel.
fn ssr_on_same_surface(
    texel: vec2<i32>,
    ray: vec4<u32>,
    pbr_input: pbr_types::PbrInput,
) -> bool {
    if (ray.w == 0u) {
        return false;
    }
    // Its origin is within a trace texel's width of the pixel's plane.
    let depth = bitcast<f32>(ray.w);
    let position = position_ndc_to_world(frag_coord_to_ndc(ssr_traced_frag_coord(texel, depth)));
    let texel_width = 1.0 / ssr_texels_per_unit(-depth_ndc_to_view_z(depth));
    return abs(dot(position - pbr_input.world_position.xyz, pbr_input.N)) <= texel_width;
}

/// Whether a ray's surface has a footprint similar to a nearby pixel's, to
/// within a factor of √2, or half a mip level.
///
/// The mirror directions can differ, because the blur is centered on the pixel,
/// not on the hit.
fn ssr_footprints_match(ray: vec4<u32>, pbr_input: pbr_types::PbrInput) -> bool {
    let normal = normalize(octahedral_decode(unpack2x16unorm(ray.x)) + pbr_input.V);
    let axis = ssr_long_axis(pbr_input.N, pbr_input.V);
    let other_axis = ssr_long_axis(normal, pbr_input.V);
    // The trace pass packs the perceptual roughness into Z.
    let spread = ssr_lobe_spread(pbr_input.material.perceptual_roughness);
    let other_spread = ssr_lobe_spread(unpack4x8unorm(ray.z).x);
    return distance(axis, other_axis) <= SSR_FOOTPRINT_TOLERANCE * min(length(axis), length(other_axis))
        && abs(spread - other_spread) <= SSR_FOOTPRINT_TOLERANCE * min(spread, other_spread) + 1e-3;
}

/// Computes the footprint of a pixel's lobe. `own_hit_fraction` of the pixel's
/// own rays hit, at an average distance of `own_distance`.
fn ssr_footprint(
    frag_coord: vec4<f32>,
    pbr_input: pbr_types::PbrInput,
    own_distance: f32,
    own_hit_fraction: f32,
    lobe: SsrLobe,
) -> SsrFootprint {
    var footprint: SsrFootprint;
    let trace_coord = ssr_trace_coord(frag_coord.xy);
    footprint.trace_size = vec2<f32>(textureDimensions(ssr_trace_texture));
    footprint.trace_uv = (trace_coord + 0.5) / footprint.trace_size;

    // The lobe's footprint is an ellipse, 1 / N·V times longer than it is wide
    // on a flat surface: tilting the half vector by δ turns the reflection by
    // 2δ within the plane of incidence, but only by 2δ (N·V) across it. Each
    // mip level already blurs by the width, so only the length needs more blur,
    // a Gaussian along the long axis.
    let NdotV = clamp(dot(pbr_input.N, pbr_input.V), SSR_MIN_NDOTV, 1.0);
    footprint.along_axis = lobe.axis;
    footprint.aspect = lobe.aspect;
    footprint.incidence = dot(lobe.axis, normalize(ssr_long_axis(pbr_input.N, pbr_input.V)));
    footprint.across_axis = vec2(-footprint.along_axis.y, footprint.along_axis.x);

    let sine = min(NdotV, 0.9999);
    footprint.elevation = asin(sine);
    footprint.slope = tan(footprint.elevation);
    footprint.cos2 = 1.0 - sine * sine;

    // The blur width of this pixel's own hits. Misses use the widest possible
    // blur, up to level 0's.
    let view_z = ssr_view_z(frag_coord.z);
    let sigma = ssr_lobe_sigma(own_distance, view_z, pbr_input.material.perceptual_roughness);

    // The widest this lobe can blur, however far the hit.
    footprint.spread_log2 = log2(max(ssr_lobe_spread(pbr_input.material.perceptual_roughness) * NdotV, 1e-6));
    let widest_level = footprint.spread_log2 + log2(SSR_BLUR_PER_SIGMA * ssr_lobe_reach(SSR_FAR_DISTANCE, view_z));
    footprint.count = u32(clamp(ceil(widest_level + SSR_LEVEL_MARGIN), 2.0, f32(ssr_pyramid_levels())));

    footprint.own_hit_fraction = own_hit_fraction;
    footprint.own_distance = own_distance;
    let own_blur = SSR_BLUR_PER_SIGMA * sigma * NdotV;
    let widest_scale = min(exp2(widest_level), 1.0);
    footprint.own_scale = mix(
        widest_scale, clamp(lobe.width_scale * own_blur, 1e-3, SSR_LEVEL_0_MAX_SCALE), own_hit_fraction);
    footprint.own_length = mix(
        widest_scale, clamp(lobe.length_scale * own_blur, 1e-3, SSR_LEVEL_0_MAX_SCALE), own_hit_fraction);
    return footprint;
}

/// The share of a lobe that mip level `k` represents. The lobe's scale is
/// `2^log2_scale` times level 0's own blur, which has a standard deviation of
/// `SSR_LEVEL_SIGMA` texels.
///
/// The rays reflected by a GGX surface follow a 2D Student-t distribution with
/// 2 degrees of freedom and a scale `s`. That's a mixture of Gaussians, of
/// which a share `exp(-(s / σ)²)` has a standard deviation below `σ`. Level `k`
/// represents those from `2^(k - 1/2)` to `2^(k + 1/2)`, in the same unit. The
/// first level also represents all narrower ones, and the last all wider ones.
fn lobe_share(log2_scale: f32, k: u32, count: u32) -> f32 {
    // The share below the top of the level's range. The bottom of the range is
    // half as wide, which makes the exponent 4 times larger, so the share below
    // it is this one's fourth power.
    let below = exp(-exp2(2.0 * (log2_scale - f32(k) - 0.5)));
    let below_squared = below * below;
    let top = select(1.0, below, k + 1u < count);
    let bottom = select(0.0, below_squared * below_squared, k > 0u);
    return top - bottom;
}

/// The standard deviation, in trace texels, of the Gaussian with the same width
/// at half maximum as the GGX lobe of a hit at a given distance from a surface
/// at `view_z`.
///
/// At normal incidence, the density of the rays that cross a plane at a
/// distance of 1 falls to half at a radius of 1.1774 times this σ. It's given
/// by the GGX normal distribution, the doubled angle of the reflection, and the
/// cos³ of the projection onto the plane. That has no closed form, so
/// `ssr_lobe_spread` is a rational fit, within 0.2% for α in (0, 1). For smooth
/// surfaces it tends to 1.093 α.
fn ssr_lobe_sigma(hit_distance: f32, view_z: f32, perceptual_roughness: f32) -> f32 {
    return ssr_lobe_spread(perceptual_roughness) * ssr_lobe_reach(hit_distance, view_z);
}

/// The `ssr_lobe_sigma` of a hit at a distance of 1, in world units.
fn ssr_lobe_spread(perceptual_roughness: f32) -> f32 {
    let alpha = min(perceptual_roughness * perceptual_roughness, 0.99);
    let alpha2 = alpha * alpha;
    return 1.093 * alpha / (1.0 + 1.02 * alpha2 - 0.34 * alpha2 * alpha);
}

/// The `ssr_lobe_sigma` of a lobe with a spread of 1. The reflection appears
/// behind the surface, at the mirror image of the hit, so it's projected from
/// there.
fn ssr_lobe_reach(hit_distance: f32, view_z: f32) -> f32 {
    return hit_distance * ssr_texels_per_unit(-view_z + hit_distance);
}

/// Whether the reflection at a nearby ray's pixel can be interpolated to this
/// one: whether they're on the same plane, with the same roughness, and reflect
/// in nearly the same direction.
fn ssr_reflects_alike(texel: vec2<i32>, ray: vec4<u32>, pbr_input: pbr_types::PbrInput) -> bool {
    let roughness = pbr_input.material.perceptual_roughness;
    // Interpolation is accurate while the directions differ by much less than the
    // width of the lobe.
    let most_angle = 0.01 + 0.25 * roughness * roughness;
    return ssr_on_same_surface(texel, ray, pbr_input)
        && abs(unpack4x8unorm(ray.z).x - roughness) <= 0.01
        && distance(octahedral_decode(unpack2x16unorm(ray.x)), reflect(-pbr_input.V, pbr_input.N)) <= most_angle;
}
