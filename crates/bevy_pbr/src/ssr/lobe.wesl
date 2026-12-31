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

/// In square texels of the level: 1/4 from the tent filters of the pyramid, which add up
/// to 3/16 / (1 - 1/4) over many levels, and 1/6 from bilinear filtering, on average.
const SSR_SAMPLE_VARIANCE: f32 = 0.42;

/// `sqrt(SSR_SAMPLE_VARIANCE + 1/4)`, in texels. The 1/4 is from the samples of the final
/// blur, which alternate half a texel to either side of the long axis.
const SSR_LEVEL_SIGMA: f32 = 0.82;

/// √2 α / 1.093 α; see `lobe_share` and `ssr_lobe_spread`.
const SSR_LOBE_SCALE_PER_SIGMA: f32 = 1.294;

const SSR_BLUR_PER_SIGMA: f32 = SSR_LOBE_SCALE_PER_SIGMA / SSR_LEVEL_SIGMA;

/// √2, the top of level 0's range in `lobe_share`.
const SSR_LEVEL_0_MAX_SCALE: f32 = 1.4142135;

/// How many mip levels to use beyond the log2 of the widest blur. The levels
/// after that would hold at most `1 - exp(-2^(1 - 2 * 3.75))`, 1.1%, of the lobe, but
/// take as many samples as any other.
const SSR_LEVEL_MARGIN: f32 = 3.75;

/// In perspective views, lobes don't get any wider on screen past this.
const SSR_FAR_DISTANCE: f32 = 1e7;

/// Avoids dividing by 0. A tenth of this looks the same.
const SSR_MIN_NDOTV: f32 = 0.05;

/// √2 - 1, or half a mip level.
const SSR_FOOTPRINT_TOLERANCE: f32 = 0.41421356;

/// Small enough that these only count if there's nothing better.
const SSR_OTHER_SURFACE_WEIGHT: f32 = 1e-4;
const SSR_OTHER_FOOTPRINT_WEIGHT: f32 = 1e-2;

struct SsrLobe {
    /// Relative to a flat surface with the same orientation and roughness.
    width_scale: f32,
    /// Width over length.
    aspect: f32,
    axis: vec2<f32>,
    is_flat: bool,
}

struct SsrFootprint {
    trace_uv: vec2<f32>,
    trace_size: vec2<f32>,
    along_axis: vec2<f32>,
    across_axis: vec2<f32>,
    aspect: f32,
    cos_axis_to_incidence: f32,
    /// Of the mirror ray, above the surface.
    elevation: f32,
    tan_elevation: f32,
    cos2_elevation: f32,
    /// The blur width of this pixel's own hits, relative to level 0's.
    own_width_scale: f32,
    own_hit_fraction: f32,
    own_distance: f32,
    spread_log2: f32,
    level_count: u32,
}

struct SsrBlurLevel {
    /// Premultiplied by the share of the lobe that hit, in alpha.
    hit: vec4<f32>,
    /// The log2 of the blur width, premultiplied by `hit.a`.
    blur: f32,
    miss: f32,
    /// The part of the level's share of the lobe that it can represent. The next finer level
    /// takes over the rest.
    support: f32,
}

fn ssr_flat_lobe(long_axis: vec2<f32>) -> SsrLobe {
    let stretch = length(long_axis);
    return SsrLobe(1.0, 1.0 / stretch, long_axis / stretch, true);
}

/// The length is relative to the narrow axis. On a flat surface, it's 1 / N·V: tilting the
/// half vector by δ turns the reflection by 2δ within the plane of incidence, but by
/// 2δ (N·V) across it.
fn ssr_long_axis(N: vec3<f32>, V: vec3<f32>) -> vec2<f32> {
    let view_normal = (view.view_from_world * vec4(N, 0.0)).xyz;
    let to_eye = (view.view_from_world * vec4(V, 0.0)).xyz;
    let normal_on_screen = view_normal.xy - to_eye.xy / max(to_eye.z, 1e-3) * view_normal.z;
    let axis = vec2(normal_on_screen.x, -normal_on_screen.y);
    return select(vec2(0.0, 1.0), normalize(axis), length(axis) > 1e-4) / clamp(dot(N, V), SSR_MIN_NDOTV, 1.0);
}

fn ssr_pack_surface(perceptual_roughness: f32, lobe: SsrLobe) -> u32 {
    // An angle of 1 marks a flat surface.
    var angle = 1.0;
    if (!lobe.is_flat) {
        angle = fract(atan2(lobe.axis.y, lobe.axis.x) / PI + 1.0) * 254.0 / 255.0;
    }
    return pack4x8unorm(vec4(perceptual_roughness, sqrt(lobe.width_scale), lobe.aspect, angle));
}

fn ssr_unpack_lobe(packed: u32, long_axis: vec2<f32>) -> SsrLobe {
    var lobe = ssr_flat_lobe(long_axis);
    let surface = unpack4x8unorm(packed);
    if (surface.w < 1.0) {
        lobe.is_flat = false;
        let angle = surface.w * 255.0 / 254.0 * PI;
        let axis = vec2(cos(angle), sin(angle));
        lobe.width_scale = surface.y * surface.y;
        lobe.aspect = max(surface.z, SSR_MIN_NDOTV);
        // The packed angle has no sign.
        lobe.axis = select(-axis, axis, dot(axis, long_axis) >= 0.0);
    }
    return lobe;
}

fn ssr_on_same_surface(
    texel: vec2<i32>,
    ray: vec4<u32>,
    pbr_input: pbr_types::PbrInput,
) -> bool {
    if (ray.w == 0u) {
        return false;
    }
    let depth = bitcast<f32>(ray.w);
    let position = position_ndc_to_world(frag_coord_to_ndc(ssr_traced_frag_coord(texel, depth)));
    let texel_width = 1.0 / ssr_texels_per_unit(-depth_ndc_to_view_z(depth));
    return abs(dot(position - pbr_input.world_position.xyz, pbr_input.N)) <= texel_width;
}

/// About 18°.
const SSR_MIN_FACING_COSINE: f32 = 0.95;

fn ssr_faces_same_way(ray: vec4<u32>, pbr_input: pbr_types::PbrInput) -> bool {
    let normal = normalize(octahedral_decode(unpack2x16unorm(ray.x)) + pbr_input.V);
    return dot(normal, pbr_input.N) >= SSR_MIN_FACING_COSINE;
}

/// Doesn't compare mirror directions, because on rippled water they differ everywhere.
fn ssr_footprints_match(ray: vec4<u32>, pbr_input: pbr_types::PbrInput) -> bool {
    let normal = normalize(octahedral_decode(unpack2x16unorm(ray.x)) + pbr_input.V);
    let axis = ssr_long_axis(pbr_input.N, pbr_input.V);
    let other_axis = ssr_long_axis(normal, pbr_input.V);
    let spread = ssr_lobe_spread(pbr_input.material.perceptual_roughness);
    let other_spread = ssr_lobe_spread(unpack4x8unorm(ray.z).x);
    return distance(axis, other_axis) <= SSR_FOOTPRINT_TOLERANCE * min(length(axis), length(other_axis))
        && abs(spread - other_spread) <= SSR_FOOTPRINT_TOLERANCE * min(spread, other_spread) + 1e-3;
}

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

    let NdotV = clamp(dot(pbr_input.N, pbr_input.V), SSR_MIN_NDOTV, 1.0);
    footprint.along_axis = lobe.axis;
    footprint.aspect = lobe.aspect;
    footprint.cos_axis_to_incidence = dot(lobe.axis, normalize(ssr_long_axis(pbr_input.N, pbr_input.V)));
    footprint.across_axis = vec2(-footprint.along_axis.y, footprint.along_axis.x);

    let sine = min(NdotV, 0.9999);
    footprint.elevation = asin(sine);
    footprint.tan_elevation = tan(footprint.elevation);
    footprint.cos2_elevation = 1.0 - sine * sine;

    let view_z = ssr_view_z(frag_coord.z);
    let sigma = ssr_lobe_sigma(own_distance, view_z, pbr_input.material.perceptual_roughness);

    footprint.spread_log2 = log2(max(ssr_lobe_spread(pbr_input.material.perceptual_roughness) * NdotV, 1e-6));
    let widest_level = footprint.spread_log2 + log2(SSR_BLUR_PER_SIGMA * ssr_lobe_reach(SSR_FAR_DISTANCE, view_z));
    footprint.level_count = u32(clamp(ceil(widest_level + SSR_LEVEL_MARGIN), 2.0, f32(ssr_pyramid_levels())));

    footprint.own_hit_fraction = own_hit_fraction;
    footprint.own_distance = own_distance;
    let own_blur = SSR_BLUR_PER_SIGMA * sigma * NdotV;
    let widest_scale = min(exp2(widest_level), 1.0);
    footprint.own_width_scale = mix(
        widest_scale, clamp(lobe.width_scale * own_blur, 1e-3, SSR_LEVEL_0_MAX_SCALE), own_hit_fraction);
    return footprint;
}

/// A smooth GGX lobe at normal incidence is a 2D Student-t distribution with 2 degrees of
/// freedom. That's a mixture of Gaussians, of which a share `exp(-(s / σ)²)` is narrower
/// than `σ`, where `s = √2 α`.
fn lobe_share(log2_scale: f32, level: u32, count: u32) -> f32 {
    // The bottom of the level's range is half as wide, so the share below it is this one's
    // fourth power.
    let below = exp(-exp2(2.0 * (log2_scale - f32(level) - 0.5)));
    let below_squared = below * below;
    let top = select(1.0, below, level + 1u < count);
    let bottom = select(0.0, below_squared * below_squared, level > 0u);
    return top - bottom;
}

fn supported_lobe_share(log2_scale: f32, level: u32, count: u32, coarser_support: f32) -> f32 {
    return mix(lobe_share(log2_scale, level, level + 1u), lobe_share(log2_scale, level, count), coarser_support);
}

/// In trace texels.
fn ssr_lobe_sigma(hit_distance: f32, view_z: f32, perceptual_roughness: f32) -> f32 {
    return ssr_lobe_spread(perceptual_roughness) * ssr_lobe_reach(hit_distance, view_z);
}

/// The standard deviation of the Gaussian that is as wide at half maximum as the GGX lobe
/// reflected at normal incidence, on a plane 1 unit away. Fitted to within 0.2% for α in
/// (0, 1).
fn ssr_lobe_spread(perceptual_roughness: f32) -> f32 {
    let alpha = min(perceptual_roughness * perceptual_roughness, 0.99);
    let alpha2 = alpha * alpha;
    return 1.093 * alpha / (1.0 + 1.02 * alpha2 - 0.34 * alpha2 * alpha);
}

/// The reflection appears at the mirror image of the hit, so project it from there.
fn ssr_lobe_reach(hit_distance: f32, view_z: f32) -> f32 {
    return hit_distance * ssr_texels_per_unit(-view_z + hit_distance);
}

fn ssr_reflects_alike(texel: vec2<i32>, ray: vec4<u32>, pbr_input: pbr_types::PbrInput) -> bool {
    let roughness = pbr_input.material.perceptual_roughness;
    // Interpolation is accurate while the directions differ by much less than the
    // width of the lobe.
    let most_angle = 0.01 + 0.25 * roughness * roughness;
    return abs(unpack4x8unorm(ray.z).x - roughness) <= 0.01
        && ssr_on_same_surface(texel, ray, pbr_input)
        && distance(octahedral_decode(unpack2x16unorm(ray.x)), reflect(-pbr_input.V, pbr_input.N)) <= most_angle;
}
