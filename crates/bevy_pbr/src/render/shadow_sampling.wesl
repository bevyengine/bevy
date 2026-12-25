import package::render::{
    mesh_view_bindings as view_bindings,
    utils::interleaved_gradient_noise,
    utils,
};
import bevy_render::maths::{orthonormalize, PI};

/// Do the lookup, using HW 2x2 PCF and comparison
fn sample_shadow_map_hardware(light_local: vec2<f32>, depth: f32, array_index: i32) -> f32 {
    @if(NO_ARRAY_TEXTURES_SUPPORT)
    return textureSampleCompare(
        view_bindings::directional_shadow_textures,
        view_bindings::shadow_textures_comparison_sampler,
        light_local,
        depth,
    );
    @else
    return textureSampleCompareLevel(
        view_bindings::directional_shadow_textures,
        view_bindings::shadow_textures_comparison_sampler,
        light_local,
        array_index,
        depth,
    );
}

@if(!WEBGL2 && PCSS_SAMPLERS_AVAILABLE)
fn load_shadow_map(light_local: vec2<f32>, array_index: i32) -> f32 {
    // Averaging depths across the edge of a blocker would invent blockers at depths where there is
    // no geometry, so load a single texel.
    let shadow_map_size = vec2<f32>(textureDimensions(view_bindings::directional_shadow_textures));
    let texel = vec2<i32>(clamp(light_local, vec2(0.0), vec2(0.99999)) * shadow_map_size);
    @if(NO_ARRAY_TEXTURES_SUPPORT)
    return textureLoad(view_bindings::directional_shadow_textures, texel, 0);
    @else   // NO_ARRAY_TEXTURES_SUPPORT
    return textureLoad(view_bindings::directional_shadow_textures, texel, array_index, 0);
}

// Numbers determined by trial and error that gave nice results.
const SPOT_SHADOW_TEXEL_SIZE: f32 = 0.0134277345;
const POINT_SHADOW_SCALE: f32 = 0.003;
const POINT_SHADOW_TEMPORAL_OFFSET_SCALE: f32 = 0.5;

/// These are the standard MSAA sample point positions from D3D. They were chosen
/// to get a reasonable distribution that's not too regular.
///
/// https://learn.microsoft.com/en-us/windows/win32/api/d3d11/ne-d3d11-d3d11_standard_multisample_quality_levels?redirectedfrom=MSDN
const D3D_SAMPLE_POINT_POSITIONS: array<vec2<f32>, 8> = array(
    vec2( 0.125, -0.375),
    vec2(-0.125,  0.375),
    vec2( 0.625,  0.125),
    vec2(-0.375, -0.625),
    vec2(-0.625,  0.625),
    vec2(-0.875, -0.125),
    vec2( 0.375,  0.875),
    vec2( 0.875, -0.875),
);

/// And these are the coefficients corresponding to the probability distribution
/// function of a 2D Gaussian lobe with zero mean and the identity covariance
/// matrix at those points.
const D3D_SAMPLE_POINT_COEFFS: array<f32, 8> = array(
    0.157112,
    0.157112,
    0.138651,
    0.130251,
    0.114946,
    0.114946,
    0.107982,
    0.079001,
);

/// https://web.archive.org/web/20230210095515/http://the-witness.net/news/2013/09/shadow-mapping-summary-part-1
fn sample_shadow_map_castano_thirteen(light_local: vec2<f32>, depth: f32, array_index: i32) -> f32 {
    let shadow_map_size = vec2<f32>(textureDimensions(view_bindings::directional_shadow_textures));
    let inv_shadow_map_size = 1.0 / shadow_map_size;

    let uv = light_local * shadow_map_size;
    var base_uv = floor(uv + 0.5);
    let s = (uv.x + 0.5 - base_uv.x);
    let t = (uv.y + 0.5 - base_uv.y);
    base_uv -= 0.5;
    base_uv *= inv_shadow_map_size;

    let uw0 = (4.0 - 3.0 * s);
    let uw1 = 7.0;
    let uw2 = (1.0 + 3.0 * s);

    let u0 = (3.0 - 2.0 * s) / uw0 - 2.0;
    let u1 = (3.0 + s) / uw1;
    let u2 = s / uw2 + 2.0;

    let vw0 = (4.0 - 3.0 * t);
    let vw1 = 7.0;
    let vw2 = (1.0 + 3.0 * t);

    let v0 = (3.0 - 2.0 * t) / vw0 - 2.0;
    let v1 = (3.0 + t) / vw1;
    let v2 = t / vw2 + 2.0;

    var sum = 0.0;

    sum += uw0 * vw0 * sample_shadow_map_hardware(base_uv + (vec2(u0, v0) * inv_shadow_map_size), depth, array_index);
    sum += uw1 * vw0 * sample_shadow_map_hardware(base_uv + (vec2(u1, v0) * inv_shadow_map_size), depth, array_index);
    sum += uw2 * vw0 * sample_shadow_map_hardware(base_uv + (vec2(u2, v0) * inv_shadow_map_size), depth, array_index);

    sum += uw0 * vw1 * sample_shadow_map_hardware(base_uv + (vec2(u0, v1) * inv_shadow_map_size), depth, array_index);
    sum += uw1 * vw1 * sample_shadow_map_hardware(base_uv + (vec2(u1, v1) * inv_shadow_map_size), depth, array_index);
    sum += uw2 * vw1 * sample_shadow_map_hardware(base_uv + (vec2(u2, v1) * inv_shadow_map_size), depth, array_index);

    sum += uw0 * vw2 * sample_shadow_map_hardware(base_uv + (vec2(u0, v2) * inv_shadow_map_size), depth, array_index);
    sum += uw1 * vw2 * sample_shadow_map_hardware(base_uv + (vec2(u1, v2) * inv_shadow_map_size), depth, array_index);
    sum += uw2 * vw2 * sample_shadow_map_hardware(base_uv + (vec2(u2, v2) * inv_shadow_map_size), depth, array_index);

    return sum * (1.0 / 144.0);
}

fn map(min1: f32, max1: f32, min2: f32, max2: f32, value: f32) -> f32 {
    return min2 + (value - min1) * (max2 - min2) / (max1 - min1);
}

/// Creates a random rotation matrix using interleaved gradient noise.
///
/// See: https://www.iryoku.com/next-generation-post-processing-in-call-of-duty-advanced-warfare/
fn random_rotation_matrix(scale: vec2<f32>, temporal: bool) -> mat2x2<f32> {
    let random_angle = 2.0 * PI * interleaved_gradient_noise(
        scale, select(1u, view_bindings::globals.frame_count, temporal));
    let m = vec2(sin(random_angle), cos(random_angle));
    return mat2x2(
        m.y, -m.x,
        m.x, m.y
    );
}

/// Calculates the distance between spiral samples for the given texel size and
/// penumbra size. This is used for the Jimenez '14 (i.e. temporal) variant of
/// shadow sampling.
fn calculate_uv_offset_scale_jimenez_fourteen(texel_size: f32, blur_size: f32) -> vec2<f32> {
    let shadow_map_size = vec2<f32>(textureDimensions(view_bindings::directional_shadow_textures));

    // Empirically chosen fudge factor to make PCF look better across different CSM cascades
    let f = map(0.00390625, 0.022949219, 0.015, 0.035, texel_size);
    return f * blur_size / (texel_size * shadow_map_size);
}

fn sample_shadow_map_jimenez_fourteen(
    light_local: vec2<f32>,
    depth: f32,
    array_index: i32,
    frag_coord_xy: vec2<f32>,
    texel_size: f32,
    blur_size: f32,
    temporal: bool,
) -> f32 {
    let rotation_matrix = random_rotation_matrix(frag_coord_xy, temporal);
    let uv_offset_scale = calculate_uv_offset_scale_jimenez_fourteen(texel_size, blur_size);

    // https://www.iryoku.com/next-generation-post-processing-in-call-of-duty-advanced-warfare (slides 120-135)
    let sample_offset0 = (rotation_matrix * utils::SPIRAL_OFFSET_0_) * uv_offset_scale;
    let sample_offset1 = (rotation_matrix * utils::SPIRAL_OFFSET_1_) * uv_offset_scale;
    let sample_offset2 = (rotation_matrix * utils::SPIRAL_OFFSET_2_) * uv_offset_scale;
    let sample_offset3 = (rotation_matrix * utils::SPIRAL_OFFSET_3_) * uv_offset_scale;
    let sample_offset4 = (rotation_matrix * utils::SPIRAL_OFFSET_4_) * uv_offset_scale;
    let sample_offset5 = (rotation_matrix * utils::SPIRAL_OFFSET_5_) * uv_offset_scale;
    let sample_offset6 = (rotation_matrix * utils::SPIRAL_OFFSET_6_) * uv_offset_scale;
    let sample_offset7 = (rotation_matrix * utils::SPIRAL_OFFSET_7_) * uv_offset_scale;

    var sum = 0.0;
    sum += sample_shadow_map_hardware(light_local + sample_offset0, depth, array_index);
    sum += sample_shadow_map_hardware(light_local + sample_offset1, depth, array_index);
    sum += sample_shadow_map_hardware(light_local + sample_offset2, depth, array_index);
    sum += sample_shadow_map_hardware(light_local + sample_offset3, depth, array_index);
    sum += sample_shadow_map_hardware(light_local + sample_offset4, depth, array_index);
    sum += sample_shadow_map_hardware(light_local + sample_offset5, depth, array_index);
    sum += sample_shadow_map_hardware(light_local + sample_offset6, depth, array_index);
    sum += sample_shadow_map_hardware(light_local + sample_offset7, depth, array_index);
    return sum / 8.0;
}

const PCSS_MIN_FILTER_RADIUS_TEXELS: f32 = 1.5;
// These keep the samples dense enough to be useful.
const PCSS_MAX_SEARCH_RADIUS_UV: f32 = 0.1;
const PCSS_MAX_SEARCH_LIGHT_RADII: f32 = 4.0;

// The smaller angle when a full turn is split in two by the golden ratio, `(1 + sqrt(5)) / 2`. That is
// `2 * PI * (1 - 1 / golden_ratio)`, or about 137.5 degrees.
const GOLDEN_ANGLE: f32 = PI * (3.0 - sqrt(5.0));

// Returns sample `i` of `count` samples that are spread evenly over a disk with a radius of 1.
//
// The square root gives every sample the same area of the disk. Turning by the golden angle, which
// is an irrational part of a turn, keeps the samples from lining up. Unlike a table of positions,
// this works for any number of samples. With 8 samples, it was also closer to a path traced
// reference than the D3D sample positions and a Poisson disk. With 16 they were about the same.
//
// https://www.gamedev.net/tutorials/programming/graphics/contact-hardening-soft-shadows-made-fast-r4906/
fn vogel_disk(i: u32, count: u32) -> vec2<f32> {
    let theta = f32(i) * GOLDEN_ANGLE;
    return sqrt((f32(i) + 0.5) / f32(count)) * vec2(cos(theta), sin(theta));
}

// The smallest `dot(normal, direction_to_light)` that is used for the slope of the receiver plane,
// which is unbounded at grazing angles.
const RECEIVER_PLANE_MIN_N_DOT_L: f32 = 0.0001;

// Receiver plane depth bias, from Isidoro, "Shadow Mapping: GPU-based Tips and Techniques":
// https://web.archive.org/web/20120612131539/http://developer.amd.com/media/gpu_assets/Isidoro-ShadowMapping.pdf
// The slides find the plane with screen space derivatives. This uses the surface normal instead.
//
// Returns the change in depth along the receiver plane per unit of offset, relative to the depth at
// `position`: the depth at `position + offset` is `1 + dot(offset, gradient)` times as large.
// `position` is relative to the light.
fn receiver_plane_depth_gradient(position: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    let distance_to_plane = dot(normal, position);
    if (distance_to_plane >= 0.0) {
        return vec3(0.0);
    }
    return normal / min(distance_to_plane, -RECEIVER_PLANE_MIN_N_DOT_L * length(position));
}

// Spaced geometrically, because the radius within which a blocker matters is proportional to its
// distance from the receiver. `jitter` is from 0 to 1 and moves the samples along their radius.
fn pcss_search_offset(i: u32, count: u32, jitter: f32, min_radius: f32, max_radius: f32) -> vec2<f32> {
    let theta = f32(i) * GOLDEN_ANGLE;
    let t = (f32(i) + jitter) / f32(count);
    return min_radius * pow(max(max_radius / min_radius, 1.0), t) * vec2(cos(theta), sin(theta));
}

// The search radius and the penumbra radius follow Fernando, "Percentage-Closer Soft Shadows":
// https://developer.download.nvidia.com/shaderlibrary/docs/shadow_PCSS.pdf
//
// In world units at the receiver. No blocker is nearer to the light than the near plane.
fn pcss_perspective_search_radius(light_radius: f32, light_distance: f32, near_z: f32) -> f32 {
    return light_radius * clamp(light_distance / near_z - 1.0, 0.0, PCSS_MAX_SEARCH_LIGHT_RADII);
}

fn pcss_rotation(frag_coord_xy: vec2<f32>) -> mat2x2<f32> {
    @if(SHADOW_FILTER_METHOD_TEMPORAL)
    return random_rotation_matrix(frag_coord_xy, true);
    @else
    return random_rotation_matrix(frag_coord_xy, false);
}

fn pcss_search_jitter(frag_coord_xy: vec2<f32>) -> f32 {
    // Offset so that the jitter is not equal to the noise value of the rotation.
    let position = frag_coord_xy + vec2(71.0, 37.0);
    @if(SHADOW_FILTER_METHOD_TEMPORAL)
    return interleaved_gradient_noise(position, view_bindings::globals.frame_count);
    @else
    return interleaved_gradient_noise(position, 1u);
}

/// Does a single sample of the blocker search, a part of the PCSS algorithm.
/// This is the variant used for directional and spot lights.
///
/// Returns the radius of the penumbra and 1, or zeros if there is no blocker.
@if(!WEBGL2 && PCSS_SAMPLERS_AVAILABLE)
fn pcss_search_sample(
    light_local: vec2<f32>,
    offset: vec2<f32>,
    depth: f32,
    array_index: i32,
    min_radius: f32,
    penumbra_scale: f32,
    depth_gradient: vec2<f32>,
) -> vec2<f32> {
    let depth_difference = load_shadow_map(light_local + offset, array_index)
        - (depth + dot(offset, depth_gradient));
    let penumbra_radius = depth_difference * penumbra_scale;
    // Ignore blockers that are not between the receiver and any part of the light.
    let is_blocker = depth_difference > 0.0 && length(offset) <= penumbra_radius + min_radius;
    return select(vec2(0.0), vec2(penumbra_radius, 1.0), is_blocker);
}

/// Searches for the blockers around a point in the shadow map of a directional or
/// spot light.
///
/// Returns the average radius of the penumbras that the blockers cast at the
/// point, or a negative value if there are no blockers. All radii are in UV units.
@if(!WEBGL2 && PCSS_SAMPLERS_AVAILABLE)
fn search_for_blockers_in_shadow_map(
    light_local: vec2<f32>,
    depth: f32,
    array_index: i32,
    rotation: mat2x2<f32>,
    jitter: f32,
    min_radius: f32,
    search_radius: f32,
    penumbra_scale: f32,
    depth_gradient: vec2<f32>,
) -> f32 {
    let sample_count = view_bindings::lights.soft_shadow_samples;
    var sum = vec2(0.0);
    // Unrolled by 4, because that was measured to be faster than one sample per iteration.
    // The sample counts of `SoftShadowQuality` are all multiples of 4.
    for (var i = 0u; i < sample_count; i += 4u) {
        let offset0 = rotation
            * pcss_search_offset(i, sample_count, jitter, 0.5 * min_radius, search_radius);
        let offset1 = rotation
            * pcss_search_offset(i + 1u, sample_count, jitter, 0.5 * min_radius, search_radius);
        let offset2 = rotation
            * pcss_search_offset(i + 2u, sample_count, jitter, 0.5 * min_radius, search_radius);
        let offset3 = rotation
            * pcss_search_offset(i + 3u, sample_count, jitter, 0.5 * min_radius, search_radius);
        sum += pcss_search_sample(
            light_local, offset0, depth, array_index, min_radius, penumbra_scale, depth_gradient);
        sum += pcss_search_sample(
            light_local, offset1, depth, array_index, min_radius, penumbra_scale, depth_gradient);
        sum += pcss_search_sample(
            light_local, offset2, depth, array_index, min_radius, penumbra_scale, depth_gradient);
        sum += pcss_search_sample(
            light_local, offset3, depth, array_index, min_radius, penumbra_scale, depth_gradient);
    }

    if (sum.y == 0.0) {
        return -1.0;
    }
    return sum.x / sum.y;
}

fn sample_shadow_map(
    light_local: vec2<f32>,
    depth: f32,
    array_index: i32,
    frag_coord_xy: vec2<f32>,
    texel_size: f32,
) -> f32 {
    @if(SHADOW_FILTER_METHOD_GAUSSIAN)
    return sample_shadow_map_castano_thirteen(light_local, depth, array_index);
    @elif(SHADOW_FILTER_METHOD_TEMPORAL)
    return sample_shadow_map_jimenez_fourteen(
        light_local, depth, array_index, frag_coord_xy, texel_size, 1.0, true);
    @elif(SHADOW_FILTER_METHOD_HARDWARE_2X2)
    return sample_shadow_map_hardware(light_local, depth, array_index);
    @else
    // This needs a default return value to avoid shader compilation errors if it's compiled with no SHADOW_FILTER_METHOD_* defined.
    // (eg. if the normal prepass is enabled it ends up compiling this due to the normal prepass depending on pbr_functions, which depends on shadows)
    // This should never actually get used, as anyone using bevy's lighting/shadows should always have a SHADOW_FILTER_METHOD defined.
    // Set to 0 to make it obvious that something is wrong.
    return 0.0;
}

/// Does a single sample of the filter, a part of the PCSS algorithm.
/// This is the variant used for directional and spot lights.
fn pcss_filter_sample(
    light_local: vec2<f32>,
    offset: vec2<f32>,
    depth: f32,
    array_index: i32,
    depth_gradient: vec2<f32>,
) -> f32 {
    return sample_shadow_map_hardware(
        light_local + offset, depth + dot(offset, depth_gradient), array_index);
}

/// Samples the shadow map for a directional or spot light when percentage-closer
/// soft shadows are being used.
///
/// We first search for *blockers*, which are the parts of the shadow map around
/// the sample we're considering that are closer to the light. They determine the
/// penumbra size; a larger gap between the blockers and the depth of this sample
/// results in a wider penumbra. Finally, we sample the shadow map the same way we
/// do in PCF, using that penumbra width.
///
/// - `search_radius` is the radius of the blocker search in UV units.
/// - `penumbra_scale` is the radius of the penumbra in UV units per unit of depth
///   between the blocker and the receiver.
/// - `depth_gradient` is the change in depth along the plane of the receiver per
///   unit of UV.
///
/// A good overview of the technique:
/// <https://medium.com/@varunm100/soft-shadows-for-mobile-ar-9e8da2e6f4ba>
fn sample_shadow_map_pcss(
    light_local: vec2<f32>,
    depth: f32,
    array_index: i32,
    frag_coord_xy: vec2<f32>,
    texel_size: f32,
    search_radius: f32,
    penumbra_scale: f32,
    depth_gradient: vec2<f32>,
) -> f32 {
    @if(WEBGL2 || !PCSS_SAMPLERS_AVAILABLE) {
    return sample_shadow_map(light_local, depth, array_index, frag_coord_xy, texel_size);
    } @else {
    let shadow_map_size = f32(textureDimensions(view_bindings::directional_shadow_textures).x);
    let min_radius = PCSS_MIN_FILTER_RADIUS_TEXELS / shadow_map_size;
    let rotation = pcss_rotation(frag_coord_xy);

    let penumbra_radius = search_for_blockers_in_shadow_map(
        light_local,
        depth,
        array_index,
        rotation,
        pcss_search_jitter(frag_coord_xy),
        min_radius,
        search_radius,
        penumbra_scale,
        depth_gradient,
    );
    if (penumbra_radius < 0.0) {
        return 1.0;
    }
    let filter_radius = max(penumbra_radius, min_radius);

    // FIXME: We can't use Castano '13 here because that has a hard-wired fixed
    // size. In the non-temporal variant this is unfortunately rather noisy.
    // This may be improvable in the future by generating a mip chain of the
    // shadow map and using that to provide better blurs.
    let sample_count = view_bindings::lights.soft_shadow_samples;
    var sum = 0.0;
    // Unrolled by 4, because that was measured to be faster than one sample per iteration.
    for (var i = 0u; i < sample_count; i += 4u) {
        let offset0 = rotation * vogel_disk(i, sample_count) * filter_radius;
        let offset1 = rotation * vogel_disk(i + 1u, sample_count) * filter_radius;
        let offset2 = rotation * vogel_disk(i + 2u, sample_count) * filter_radius;
        let offset3 = rotation * vogel_disk(i + 3u, sample_count) * filter_radius;
        sum += pcss_filter_sample(light_local, offset0, depth, array_index, depth_gradient);
        sum += pcss_filter_sample(light_local, offset1, depth, array_index, depth_gradient);
        sum += pcss_filter_sample(light_local, offset2, depth, array_index, depth_gradient);
        sum += pcss_filter_sample(light_local, offset3, depth, array_index, depth_gradient);
    }
    return sum / f32(sample_count);
    }
}

// NOTE: Due to the non-uniform control flow in `shadows::fetch_point_shadow`,
// we must use the Level variant of textureSampleCompare to avoid undefined
// behavior due to some of the fragments in a quad (2x2 fragments) being
// processed not being sampled, and this messing with mip-mapping functionality.
// The shadow maps have no mipmaps so Level just samples from LOD 0.
fn sample_shadow_cubemap_hardware(light_local: vec3<f32>, depth: f32, light_id: u32) -> f32 {
    @if(NO_CUBE_ARRAY_TEXTURES_SUPPORT)
    return textureSampleCompare(
        view_bindings::point_shadow_textures,
        view_bindings::shadow_textures_comparison_sampler,
        light_local,
        depth
    );
    @else
    return textureSampleCompareLevel(
        view_bindings::point_shadow_textures,
        view_bindings::shadow_textures_comparison_sampler,
        light_local,
        i32(light_id),
        depth
    );
}

fn sample_shadow_cubemap_at_offset(
    position: vec2<f32>,
    coeff: f32,
    x_basis: vec3<f32>,
    y_basis: vec3<f32>,
    light_local: vec3<f32>,
    depth: f32,
    light_id: u32,
) -> f32 {
    return sample_shadow_cubemap_hardware(
        light_local + position.x * x_basis + position.y * y_basis,
        depth,
        light_id
    ) * coeff;
}

/// This more or less does what Castano13 does, but in 3D space. Castano13 is
/// essentially an optimized 2D Gaussian filter that takes advantage of the
/// bilinear filtering hardware to reduce the number of samples needed. This
/// trick doesn't apply to cubemaps, so we manually apply a Gaussian filter over
/// the standard 8xMSAA pattern instead.
fn sample_shadow_cubemap_gaussian(
    light_local: vec3<f32>,
    depth: f32,
    scale: f32,
    distance_to_light: f32,
    light_id: u32,
) -> f32 {
    // Create an orthonormal basis so we can apply a 2D sampling pattern to a
    // cubemap.
    let basis = orthonormalize(normalize(light_local)) * scale * distance_to_light;

    var sum: f32 = 0.0;
    sum += sample_shadow_cubemap_at_offset(
        D3D_SAMPLE_POINT_POSITIONS[0], D3D_SAMPLE_POINT_COEFFS[0],
        basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        D3D_SAMPLE_POINT_POSITIONS[1], D3D_SAMPLE_POINT_COEFFS[1],
        basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        D3D_SAMPLE_POINT_POSITIONS[2], D3D_SAMPLE_POINT_COEFFS[2],
        basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        D3D_SAMPLE_POINT_POSITIONS[3], D3D_SAMPLE_POINT_COEFFS[3],
        basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        D3D_SAMPLE_POINT_POSITIONS[4], D3D_SAMPLE_POINT_COEFFS[4],
        basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        D3D_SAMPLE_POINT_POSITIONS[5], D3D_SAMPLE_POINT_COEFFS[5],
        basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        D3D_SAMPLE_POINT_POSITIONS[6], D3D_SAMPLE_POINT_COEFFS[6],
        basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        D3D_SAMPLE_POINT_POSITIONS[7], D3D_SAMPLE_POINT_COEFFS[7],
        basis[0], basis[1], light_local, depth, light_id);
    return sum;
}

/// This is a port of the Jimenez14 filter above to the 3D space. It jitters the
/// points in the spiral pattern after first creating a 2D orthonormal basis
/// along the principal light direction.
fn sample_shadow_cubemap_jittered(
    light_local: vec3<f32>,
    depth: f32,
    frag_coord_xy: vec2<f32>,
    scale: f32,
    distance_to_light: f32,
    light_id: u32,
    temporal: bool,
) -> f32 {
    let rotation_matrix = random_rotation_matrix(frag_coord_xy, temporal);

    let sample_offset0 = rotation_matrix * utils::SPIRAL_OFFSET_0_ *
        POINT_SHADOW_TEMPORAL_OFFSET_SCALE;
    let sample_offset1 = rotation_matrix * utils::SPIRAL_OFFSET_1_ *
        POINT_SHADOW_TEMPORAL_OFFSET_SCALE;
    let sample_offset2 = rotation_matrix * utils::SPIRAL_OFFSET_2_ *
        POINT_SHADOW_TEMPORAL_OFFSET_SCALE;
    let sample_offset3 = rotation_matrix * utils::SPIRAL_OFFSET_3_ *
        POINT_SHADOW_TEMPORAL_OFFSET_SCALE;
    let sample_offset4 = rotation_matrix * utils::SPIRAL_OFFSET_4_ *
        POINT_SHADOW_TEMPORAL_OFFSET_SCALE;
    let sample_offset5 = rotation_matrix * utils::SPIRAL_OFFSET_5_ *
        POINT_SHADOW_TEMPORAL_OFFSET_SCALE;
    let sample_offset6 = rotation_matrix * utils::SPIRAL_OFFSET_6_ *
        POINT_SHADOW_TEMPORAL_OFFSET_SCALE;
    let sample_offset7 = rotation_matrix * utils::SPIRAL_OFFSET_7_ *
        POINT_SHADOW_TEMPORAL_OFFSET_SCALE;

    // Create an orthonormal basis so we can apply a 2D sampling pattern to a
    // cubemap.
    let basis = orthonormalize(normalize(light_local)) * scale * distance_to_light;

    var sum: f32 = 0.0;
    sum += sample_shadow_cubemap_at_offset(
        sample_offset0, 0.125, basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        sample_offset1, 0.125, basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        sample_offset2, 0.125, basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        sample_offset3, 0.125, basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        sample_offset4, 0.125, basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        sample_offset5, 0.125, basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        sample_offset6, 0.125, basis[0], basis[1], light_local, depth, light_id);
    sum += sample_shadow_cubemap_at_offset(
        sample_offset7, 0.125, basis[0], basis[1], light_local, depth, light_id);
    return sum;
}

fn sample_shadow_cubemap(
    light_local: vec3<f32>,
    distance_to_light: f32,
    depth: f32,
    light_id: u32,
    frag_coord_xy: vec2<f32>,
) -> f32 {
    @if(SHADOW_FILTER_METHOD_GAUSSIAN)
    return sample_shadow_cubemap_gaussian(
        light_local, depth, POINT_SHADOW_SCALE, distance_to_light, light_id);
    @elif(SHADOW_FILTER_METHOD_TEMPORAL)
    return sample_shadow_cubemap_jittered(
        light_local, depth, frag_coord_xy, POINT_SHADOW_SCALE, distance_to_light, light_id, true);
    @elif(SHADOW_FILTER_METHOD_HARDWARE_2X2)
    return sample_shadow_cubemap_hardware(light_local, depth, light_id);
    @else
    // This needs a default return value to avoid shader compilation errors if it's compiled with no SHADOW_FILTER_METHOD_* defined.
    // (eg. if the normal prepass is enabled it ends up compiling this due to the normal prepass depending on pbr_functions, which depends on shadows)
    // This should never actually get used, as anyone using bevy's lighting/shadows should always have a SHADOW_FILTER_METHOD defined.
    // Set to 0 to make it obvious that something is wrong.
    return 0.0;
}

fn max_component(v: vec3<f32>) -> f32 {
    return max(v.x, max(v.y, v.z));
}

@if(!WEBGL2 && PCSS_SAMPLERS_AVAILABLE)
fn sample_shadow_cubemap_depth(light_local: vec3<f32>, light_id: u32) -> f32 {
    @if(NO_CUBE_ARRAY_TEXTURES_SUPPORT)
    return textureSampleLevel(
        view_bindings::point_shadow_textures, view_bindings::linear_sampler, light_local, 0u);
    @else
    return textureSampleLevel(
        view_bindings::point_shadow_textures, view_bindings::linear_sampler, light_local, i32(light_id), 0u);
}

/// Does a single sample of the blocker search, a part of the PCSS algorithm.
/// This is the variant used for point lights.
///
/// Returns the radius of the penumbra and 1, or zeros if there is no blocker.
@if(!WEBGL2 && PCSS_SAMPLERS_AVAILABLE)
fn pcss_cubemap_search_sample(
    light_local: vec3<f32>,
    offset: vec3<f32>,
    near_z: f32,
    light_id: u32,
    light_radius: f32,
    min_radius: f32,
    depth_gradient: vec3<f32>,
) -> vec2<f32> {
    let direction = light_local + offset;
    let sampled_depth = sample_shadow_cubemap_depth(direction, light_id);
    let ray_depth = near_z / max_component(abs(direction));
    let receiver_depth = ray_depth * max(1.0 + dot(offset, depth_gradient), 0.0);
    let penumbra_radius = (sampled_depth / ray_depth - 1.0) * light_radius;
    // Ignore blockers that are not between the receiver and any part of the light.
    let is_blocker =
        sampled_depth > receiver_depth && length(offset) <= penumbra_radius + min_radius;
    return select(vec2(0.0), vec2(penumbra_radius, 1.0), is_blocker);
}

/// Does a single sample of the filter, a part of the PCSS algorithm.
/// This is the variant used for point lights.
fn pcss_cubemap_filter_sample(
    light_local: vec3<f32>,
    offset: vec3<f32>,
    near_z: f32,
    light_id: u32,
    depth_gradient: vec3<f32>,
) -> f32 {
    let direction = light_local + offset;
    let ray_depth = near_z / max_component(abs(direction));
    let receiver_depth = ray_depth * max(1.0 + dot(offset, depth_gradient), 0.0);
    return sample_shadow_cubemap_hardware(direction, receiver_depth, light_id);
}

/// Samples the shadow map for a point light when percentage-closer soft shadows
/// are being used.
///
/// This is the same method as `sample_shadow_map_pcss`, but the samples are spread
/// over a disk in world space that faces the light.
///
/// - `light_local` is the vector from the light to the receiver, in the left-handed
///   space of the cubemap.
/// - `normal` is the normal of the receiver, in the same space.
/// - `near_z` is the near plane of the shadow map.
/// - `light_radius` is the radius of the light in world units.
fn sample_shadow_cubemap_pcss(
    light_local: vec3<f32>,
    normal: vec3<f32>,
    distance_to_light: f32,
    depth: f32,
    near_z: f32,
    light_id: u32,
    light_radius: f32,
    frag_coord_xy: vec2<f32>,
) -> f32 {
    @if(WEBGL2 || !PCSS_SAMPLERS_AVAILABLE) {
    return sample_shadow_cubemap(light_local, distance_to_light, depth, light_id, frag_coord_xy);
    } @else {
    let rotation = pcss_rotation(frag_coord_xy);
    let jitter = pcss_search_jitter(frag_coord_xy);
    let light_distance = length(light_local);
    let basis = orthonormalize(light_local / light_distance);
    let tangents = mat2x3(basis[0], basis[1]) * rotation;

    let shadow_map_size = f32(textureDimensions(view_bindings::point_shadow_textures).x);
    let min_radius = PCSS_MIN_FILTER_RADIUS_TEXELS * 2.0 * light_distance / shadow_map_size;
    let search_radius = pcss_perspective_search_radius(light_radius, light_distance, near_z);

    let depth_gradient = receiver_plane_depth_gradient(light_local, normal);

    let sample_count = view_bindings::lights.soft_shadow_samples;
    var blockers = vec2(0.0);
    // Unrolled by 4, because that was measured to be faster than one sample per iteration.
    for (var i = 0u; i < sample_count; i += 4u) {
        let offset0 = tangents
            * pcss_search_offset(i, sample_count, jitter, 0.5 * min_radius, search_radius);
        let offset1 = tangents
            * pcss_search_offset(i + 1u, sample_count, jitter, 0.5 * min_radius, search_radius);
        let offset2 = tangents
            * pcss_search_offset(i + 2u, sample_count, jitter, 0.5 * min_radius, search_radius);
        let offset3 = tangents
            * pcss_search_offset(i + 3u, sample_count, jitter, 0.5 * min_radius, search_radius);
        blockers += pcss_cubemap_search_sample(
            light_local, offset0, near_z, light_id, light_radius, min_radius, depth_gradient);
        blockers += pcss_cubemap_search_sample(
            light_local, offset1, near_z, light_id, light_radius, min_radius, depth_gradient);
        blockers += pcss_cubemap_search_sample(
            light_local, offset2, near_z, light_id, light_radius, min_radius, depth_gradient);
        blockers += pcss_cubemap_search_sample(
            light_local, offset3, near_z, light_id, light_radius, min_radius, depth_gradient);
    }
    if (blockers.y == 0.0) {
        return 1.0;
    }

    let filter_radius = max(blockers.x / blockers.y, min_radius);
    var sum = 0.0;
    // Unrolled by 4, because that was measured to be faster than one sample per iteration.
    for (var i = 0u; i < sample_count; i += 4u) {
        let offset0 = tangents * vogel_disk(i, sample_count) * filter_radius;
        let offset1 = tangents * vogel_disk(i + 1u, sample_count) * filter_radius;
        let offset2 = tangents * vogel_disk(i + 2u, sample_count) * filter_radius;
        let offset3 = tangents * vogel_disk(i + 3u, sample_count) * filter_radius;
        sum += pcss_cubemap_filter_sample(light_local, offset0, near_z, light_id, depth_gradient);
        sum += pcss_cubemap_filter_sample(light_local, offset1, near_z, light_id, depth_gradient);
        sum += pcss_cubemap_filter_sample(light_local, offset2, near_z, light_id, depth_gradient);
        sum += pcss_cubemap_filter_sample(light_local, offset3, near_z, light_id, depth_gradient);
    }
    return sum / f32(sample_count);
    }
}
