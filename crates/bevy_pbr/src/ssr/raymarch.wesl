//! This is a port of the original [`raymarch.hlsl`] to WGSL. It's deliberately
//! kept as close as possible so that patches to the original `raymarch.hlsl`
//! have the greatest chances of applying to this version. The Hi-Z traversal at
//! the end of this file, and support for orthographic views, are additions.
//!
//! [`raymarch.hlsl`]:
//! https://gist.github.com/h3r2tic/9c8356bdaefbe80b1a22ae0aaee192db

// Copyright (c) 2023 Tomasz Stachowiak
//
// This contribution is dual licensed under EITHER OF
//
//     Apache License, Version 2.0, (http://www.apache.org/licenses/LICENSE-2.0)
//     MIT license (http://opensource.org/licenses/MIT)
//
// at your option.

import package::render::mesh_view_bindings::{depth_prepass_texture, view};
import package::render::view_transformations::{
    direction_world_to_clip,
    ndc_to_uv,
    perspective_camera_near,
    position_world_to_ndc,
};

/// Whether the view's projection is orthographic rather than perspective.
fn is_orthographic() -> bool {
    return view.clip_from_view[3].w == 1.0;
}

/// Converts NDC depth to a depth that's linear in view space, for the ray
/// march.
///
/// In perspective views, this is the distance divided by the near plane's.
/// Orthographic depth is already linear, so this only reverses it. It starts at
/// 1, not 0, so that the march's relative bias also works at the near plane.
fn ndc_to_march_depth(ndc_depth: f32) -> f32 {
    if (is_orthographic()) {
        return 2.0 - ndc_depth;
    }
    // Keep the background's depth finite: Metal's fast math assumes that there
    // are no infinities.
    return 1.0 / max(ndc_depth, 1e-20);
}

/// How much `ndc_to_march_depth` grows per world unit away from the camera.
fn march_depth_per_unit() -> f32 {
    if (is_orthographic()) {
        return view.clip_from_view[2][2];
    }
    return 1.0 / perspective_camera_near();
}

/// The depth texture can be larger than the main pass viewport.
fn ndc_to_depth_uv(ndc: vec2<f32>) -> vec2<f32> {
    let pixel = ndc_to_uv(ndc) * view.main_pass_viewport.zw + view.main_pass_viewport.xy;
    return pixel / vec2<f32>(textureDimensions(depth_prepass_texture));
}

fn clamp_depth_uv(uv: vec2<f32>, tex_size: vec2<f32>) -> vec2<f32> {
    let min_pixel = view.main_pass_viewport.xy + vec2(0.5);
    let max_pixel = view.main_pass_viewport.xy + view.main_pass_viewport.zw - vec2(0.5);
    return clamp(uv, min_pixel / tex_size, max_pixel / tex_size);
}

/// Allows us to sample from the depth buffer with bilinear filtering.
@if(USE_DEPTH_SAMPLERS) {
@group(2) @binding(2) var depth_linear_sampler: sampler;

/// Allows us to sample from the depth buffer with nearest-neighbor filtering.
@group(2) @binding(3) var depth_nearest_sampler: sampler;
}

/// Manual depth fetch helpers used on WebGPU where depth + filtering sampler is invalid.
@if(!USE_DEPTH_SAMPLERS)
fn depth_texel_clamped(texel: vec2<i32>) -> f32 {
    // Only texels inside the main pass viewport hold this view's depth.
    let min_coord = vec2<i32>(view.main_pass_viewport.xy);
    let max_coord = min_coord + vec2<i32>(view.main_pass_viewport.zw) - vec2(1);
    let clamped = clamp(texel, min_coord, max_coord);
    return textureLoad(depth_prepass_texture, clamped, 0);
}

@if(!USE_DEPTH_SAMPLERS)
fn depth_sample_nearest_clamped(uv: vec2<f32>, tex_size: vec2<f32>) -> f32 {
    // Match nearest sampling by snapping to the closest texel center.
    let coord = uv * tex_size - vec2(0.5);
    return depth_texel_clamped(vec2<i32>(floor(coord + vec2(0.5))));
}

@if(!USE_DEPTH_SAMPLERS)
fn depth_sample_bilinear_clamped(uv: vec2<f32>, tex_size: vec2<f32>) -> f32 {
    let coord = uv * tex_size - vec2(0.5);
    let base = vec2<i32>(floor(coord));
    let frac = coord - floor(coord);

    let d00 = depth_texel_clamped(base);
    let d10 = depth_texel_clamped(base + vec2(1, 0));
    let d01 = depth_texel_clamped(base + vec2(0, 1));
    let d11 = depth_texel_clamped(base + vec2(1, 1));

    let d0 = mix(d00, d10, frac.x);
    let d1 = mix(d01, d11, frac.x);
    return mix(d0, d1, frac.y);
}

fn depth_sample_linear(uv: vec2<f32>, tex_size: vec2<f32>) -> f32 {
    @if(USE_DEPTH_SAMPLERS)
    return textureSampleLevel(depth_prepass_texture, depth_linear_sampler, clamp_depth_uv(uv, tex_size), 0u);
    @else
    return depth_sample_bilinear_clamped(uv, tex_size);
}

fn depth_sample_nearest(uv: vec2<f32>, tex_size: vec2<f32>) -> f32 {
    @if(USE_DEPTH_SAMPLERS)
    return textureSampleLevel(depth_prepass_texture, depth_nearest_sampler, clamp_depth_uv(uv, tex_size), 0u);
    @else
    return depth_sample_nearest_clamped(uv, tex_size);
}

// Main code

struct HybridRootFinder {
    linear_steps: u32,
    bisection_steps: u32,
    use_secant: bool,
    linear_march_exponent: f32,

    jitter: f32,
    min_t: f32,
    max_t: f32,
}

fn hybrid_root_finder_new_with_linear_steps(v: u32) -> HybridRootFinder {
    var res: HybridRootFinder;
    res.linear_steps = v;
    res.bisection_steps = 0u;
    res.use_secant = false;
    res.linear_march_exponent = 1.0;
    res.jitter = 1.0;
    res.min_t = 0.0;
    res.max_t = 1.0;
    return res;
}

fn hybrid_root_finder_find_root(
    root_finder: ptr<function, HybridRootFinder>,
    start: vec3<f32>,
    end: vec3<f32>,
    distance_fn: ptr<function, DepthRaymarchDistanceFn>,
    hit_t: ptr<function, f32>,
    miss_t: ptr<function, f32>,
    hit_d: ptr<function, DistanceWithPenetration>,
) -> bool {
    let dir = end - start;

    var min_t = (*root_finder).min_t;
    var max_t = (*root_finder).max_t;

    var min_d = DistanceWithPenetration(0.0, false, 0.0);
    var max_d = DistanceWithPenetration(0.0, false, 0.0);

    let step_size = (max_t - min_t) / f32((*root_finder).linear_steps);

    var intersected = false;

    //
    // Ray march using linear steps

    if ((*root_finder).linear_steps > 0u) {
        let candidate_t = mix(
            min_t,
            max_t,
            pow(
                (*root_finder).jitter / f32((*root_finder).linear_steps),
                (*root_finder).linear_march_exponent
            )
        );

        let candidate = start + dir * candidate_t;
        let candidate_d = depth_raymarch_distance_fn_evaluate(distance_fn, candidate);
        intersected = candidate_d.distance < 0.0 && candidate_d.valid;

        if (intersected) {
            max_t = candidate_t;
            max_d = candidate_d;
            // The `[min_t .. max_t]` interval contains an intersection. End the linear search.
        } else {
            // No intersection yet. Carry on.
            min_t = candidate_t;
            min_d = candidate_d;

            for (var step = 1u; step < (*root_finder).linear_steps; step += 1u) {
                let candidate_t = mix(
                    (*root_finder).min_t,
                    (*root_finder).max_t,
                    pow(
                        (f32(step) + (*root_finder).jitter) / f32((*root_finder).linear_steps),
                        (*root_finder).linear_march_exponent
                    )
                );

                let candidate = start + dir * candidate_t;
                let candidate_d = depth_raymarch_distance_fn_evaluate(distance_fn, candidate);
                intersected = candidate_d.distance < 0.0 && candidate_d.valid;

                if (intersected) {
                    max_t = candidate_t;
                    max_d = candidate_d;
                    // The `[min_t .. max_t]` interval contains an intersection.
                    // End the linear search.
                    break;
                } else {
                    // No intersection yet. Carry on.
                    min_t = candidate_t;
                    min_d = candidate_d;
                }
            }
        }
    }

    *miss_t = min_t;
    *hit_t = min_t;

    //
    // Refine the hit using bisection

    if (intersected) {
        for (var step = 0u; step < (*root_finder).bisection_steps; step += 1u) {
            let mid_t = (min_t + max_t) * 0.5;
            let candidate = start + dir * mid_t;
            let candidate_d = depth_raymarch_distance_fn_evaluate(distance_fn, candidate);

            if (candidate_d.distance < 0.0 && candidate_d.valid) {
                // Intersection at the mid point. Refine the first half.
                max_t = mid_t;
                max_d = candidate_d;
            } else {
                // No intersection yet at the mid point. Refine the second half.
                min_t = mid_t;
                min_d = candidate_d;
            }
        }

        if ((*root_finder).use_secant) {
            // Finish with one application of the secant method
            let total_d = min_d.distance + -max_d.distance;

            let mid_t = mix(min_t, max_t, min_d.distance / total_d);
            let candidate = start + dir * mid_t;
            let candidate_d = depth_raymarch_distance_fn_evaluate(distance_fn, candidate);

            // Only accept the result of the secant method if it improves upon
            // the previous result.
            //
            // Technically root_finder should be `abs(candidate_d.distance) <
            // min(min_d.distance, -max_d.distance) * frac`, but root_finder seems
            // sufficient.
            if (abs(candidate_d.distance) < min_d.distance * 0.9 && candidate_d.valid) {
                *hit_t = mid_t;
                *hit_d = candidate_d;
            } else {
                *hit_t = max_t;
                *hit_d = max_d;
            }

            return true;
        } else {
            *hit_t = max_t;
            *hit_d = max_d;
            return true;
        }
    } else {
        // Mark the conservative miss distance.
        *hit_t = min_t;
        return false;
    }
}

struct DistanceWithPenetration {
    /// Distance to the surface of which a root we're trying to find
    distance: f32,

    /// Whether to consider this sample valid for intersection.
    /// Mostly relevant for allowing the ray marcher to travel behind surfaces,
    /// as it will mark surfaces it travels under as invalid.
    valid: bool,

    /// Conservative estimate of depth to which the ray penetrates the marched surface.
    penetration: f32,
}

struct DepthRaymarchDistanceFn {
    depth_tex_size: vec2<f32>,

    march_behind_surfaces: bool,
    depth_thickness: f32,

    use_sloppy_march: bool,
}

fn depth_raymarch_distance_fn_evaluate(
    distance_fn: ptr<function, DepthRaymarchDistanceFn>,
    ray_point_cs: vec3<f32>,
) -> DistanceWithPenetration {
    let interp_uv = ndc_to_depth_uv(ray_point_cs.xy);

    let ray_depth = ndc_to_march_depth(ray_point_cs.z);

    // We're using both point-sampled and bilinear-filtered values from the depth buffer.
    //
    // That's really stupid but works like magic. For samples taken near the ray origin,
    // the discrete nature of the depth buffer becomes a problem. It's not a land of continuous surfaces,
    // but a bunch of stacked duplo bricks.
    //
    // Technically we should be taking discrete steps in distance_fn duplo land, but then we're at the mercy
    // of arbitrary quantization of our directions -- and sometimes we'll take a step which would
    // claim that the ray is occluded -- even though the underlying smooth surface wouldn't occlude it.
    //
    // If we instead take linear taps from the depth buffer, we reconstruct the linear surface.
    // That fixes acne, but introduces false shadowing near object boundaries, as we now pretend
    // that everything is shrink-wrapped by distance_fn continuous 2.5D surface, and our depth thickness
    // heuristic ends up falling apart.
    //
    // The fix is to consider both the smooth and the discrete surfaces, and only claim occlusion
    // when the ray descends below both.
    //
    // The two approaches end up fixing each other's artifacts:
    // * The false occlusions due to duplo land are rejected because the ray stays above the smooth surface.
    // * The shrink-wrap surface is no longer continuous, so it's possible for rays to miss it.

    let linear_depth = ndc_to_march_depth(depth_sample_linear(interp_uv, (*distance_fn).depth_tex_size));
    let unfiltered_depth = ndc_to_march_depth(depth_sample_nearest(interp_uv, (*distance_fn).depth_tex_size));

    var max_depth: f32;
    var min_depth: f32;

    if ((*distance_fn).use_sloppy_march) {
        max_depth = unfiltered_depth;
        min_depth = unfiltered_depth;
    } else {
        max_depth = max(linear_depth, unfiltered_depth);
        min_depth = min(linear_depth, unfiltered_depth);
    }

    let bias = 0.000002;

    var res: DistanceWithPenetration;
    res.distance = max_depth * (1.0 + bias) - ray_depth;

    // distance_fn will be used at the end of the ray march to potentially discard the hit.
    res.penetration = ray_depth - min_depth;

    if ((*distance_fn).march_behind_surfaces) {
        res.valid = res.penetration < (*distance_fn).depth_thickness;
    } else {
        res.valid = true;
    }

    return res;
}

struct DepthRayMarchResult {
    /// True if the raymarch hit something.
    hit: bool,

    /// In case of a hit, the normalized distance to it.
    ///
    /// In case of a miss, the furthest the ray managed to travel, which could either be
    /// exceeding the max range, or getting behind a surface further than the depth thickness.
    ///
    /// Range: `0..=1` as a lerp factor over `ray_start_cs..=ray_end_cs`.
    hit_t: f32,

    /// UV corresponding to `hit_t`.
    hit_uv: vec2<f32>,

    /// The distance that the hit point penetrates into the hit surface.
    /// Will normally be non-zero due to limited precision of the ray march.
    ///
    /// In case of a miss: undefined.
    hit_penetration: f32,

    /// Ditto, within the range `0..DepthRayMarch::depth_thickness_linear_z`
    ///
    /// In case of a miss: undefined.
    hit_penetration_frac: f32,
}

struct DepthRayMarch {
    /// Number of steps to be taken at regular intervals to find an initial intersection.
    /// Must not be zero.
    linear_steps: u32,

    /// Exponent to be applied in the linear part of the march.
    ///
    /// A value of 1.0 will result in equidistant steps, and higher values will compress
    /// the earlier steps, and expand the later ones. This might be desirable in order
    /// to get more detail close to objects in SSR or SSGI.
    ///
    /// For optimal performance, this should be a small compile-time unsigned integer,
    /// such as 1 or 2.
    linear_march_exponent: f32,

    /// Number of steps in a bisection (binary search) to perform once the linear search
    /// has found an intersection. Helps narrow down the hit, increasing the chance of
    /// the secant method finding an accurate hit point.
    ///
    /// Useful when sampling color, e.g. SSR or SSGI, but pointless for contact shadows.
    bisection_steps: u32,

    /// Approximate the root position using the secant method -- by solving for line-line
    /// intersection between the ray approach rate and the surface gradient.
    ///
    /// Useful when sampling color, e.g. SSR or SSGI, but pointless for contact shadows.
    use_secant: bool,

    /// Jitter to apply to the first step of the linear search; 0..=1 range, mapping
    /// to the extent of a single linear step in the first phase of the search.
    /// Use 1.0 if you don't want jitter.
    jitter: f32,

    /// Clip space coordinates (w=1) of the ray.
    ray_start_cs: vec3<f32>,
    ray_end_cs: vec3<f32>,

    /// Should be used for contact shadows, but not for any color bounce, e.g. SSR.
    ///
    /// For SSR etc. this can easily create leaks, but with contact shadows it allows the rays
    /// to pass over invalid occlusions (due to thickness), and find potentially valid ones ahead.
    ///
    /// Note that this will cause the linear search to potentially miss surfaces,
    /// because when the ray overshoots and ends up penetrating a surface further than
    /// `depth_thickness_linear_z`, the ray marcher will just carry on.
    ///
    /// For this reason, this may require a lot of samples, or high depth thickness,
    /// so that `depth_thickness_linear_z >= world space ray length / linear_steps`.
    march_behind_surfaces: bool,

    /// If `true`, the ray marcher only performs nearest lookups of the depth buffer,
    /// resulting in aliasing and false occlusion when marching tiny detail.
    /// It should work fine for longer traces with fewer rays though.
    use_sloppy_march: bool,

    /// When marching the depth buffer, we only have 2.5D information, and don't know how
    /// thick surfaces are. We shall assume that the depth buffer fragments are little squares
    /// with a constant thickness defined by this parameter.
    depth_thickness_linear_z: f32,

    /// Size of the depth buffer we're marching in, in pixels.
    depth_tex_size: vec2<f32>,

    /// The maximum number of steps through the depth pyramid, after which the
    /// linear march covers the rest of the ray. Zero disables the pyramid.
    ///
    /// Requires the `DEPTH_PYRAMID_RAYMARCH` shader def; ignored otherwise.
    depth_pyramid_max_steps: u32,
}

fn depth_ray_march_new_from_depth(depth_tex_size: vec2<f32>) -> DepthRayMarch {
    var res: DepthRayMarch;
    res.jitter = 1.0;
    res.linear_steps = 4u;
    res.bisection_steps = 0u;
    res.linear_march_exponent = 1.0;
    res.depth_tex_size = depth_tex_size;
    res.depth_thickness_linear_z = 1.0;
    res.march_behind_surfaces = false;
    res.use_sloppy_march = false;
    res.depth_pyramid_max_steps = 0u;
    return res;
}

fn depth_ray_march_to_cs_dir_impl(
    raymarch: ptr<function, DepthRayMarch>,
    dir_cs: vec4<f32>,
    infinite: bool,
) {
    var end_cs = vec4((*raymarch).ray_start_cs, 1.0) + dir_cs;

    // Perform perspective division, but avoid dividing by zero for rays
    // heading directly towards the eye.
    end_cs /= select(-1.0, 1.0, end_cs.w >= 0.0) * max(1e-10, abs(end_cs.w));

    // Clip ray start to the view frustum
    var delta_cs = end_cs.xyz - (*raymarch).ray_start_cs;
    let near_edge = select(vec3(-1.0, -1.0, 0.0), vec3(1.0, 1.0, 1.0), delta_cs < vec3(0.0));
    let dist_to_near_edge = (near_edge - (*raymarch).ray_start_cs) / delta_cs;
    let max_dist_to_near_edge = max(dist_to_near_edge.x, dist_to_near_edge.y);
    (*raymarch).ray_start_cs += delta_cs * max(0.0, max_dist_to_near_edge);

    // Clip ray end to the view frustum

    delta_cs = end_cs.xyz - (*raymarch).ray_start_cs;
    let far_edge = select(vec3(-1.0, -1.0, 0.0), vec3(1.0, 1.0, 1.0), delta_cs >= vec3(0.0));
    let dist_to_far_edge = (far_edge - (*raymarch).ray_start_cs) / delta_cs;
    let min_dist_to_far_edge = min(
        min(dist_to_far_edge.x, dist_to_far_edge.y),
        dist_to_far_edge.z
    );

    if (infinite) {
        delta_cs *= min_dist_to_far_edge;
    } else {
        // If unbounded, would make the ray reach the end of the frustum
        delta_cs *= min(1.0, min_dist_to_far_edge);
    }

    (*raymarch).ray_end_cs = (*raymarch).ray_start_cs + delta_cs;
}

/// March from a clip-space position (w = 1)
fn depth_ray_march_from_cs(raymarch: ptr<function, DepthRayMarch>, v: vec3<f32>) {
    (*raymarch).ray_start_cs = v;
}

/// March to a clip-space position (w = 1)
///
/// Must be called after `from_cs`, as it will clip the world-space ray to the view frustum.
fn depth_ray_march_to_cs(raymarch: ptr<function, DepthRayMarch>, end_cs: vec3<f32>) {
    let dir = vec4(end_cs - (*raymarch).ray_start_cs, 0.0) * sign(end_cs.z);
    depth_ray_march_to_cs_dir_impl(raymarch, dir, false);
}

/// March towards a clip-space direction. Infinite (ray is extended to cover the whole view frustum).
///
/// Must be called after `from_cs`, as it will clip the world-space ray to the view frustum.
fn depth_ray_march_to_cs_dir(raymarch: ptr<function, DepthRayMarch>, dir: vec4<f32>) {
    depth_ray_march_to_cs_dir_impl(raymarch, dir, true);
}

/// March to a world-space position.
///
/// Must be called after `from_cs`, as it will clip the world-space ray to the view frustum.
fn depth_ray_march_to_ws(raymarch: ptr<function, DepthRayMarch>, end: vec3<f32>) {
    depth_ray_march_to_cs(raymarch, position_world_to_ndc(end));
}

/// March towards a world-space direction. Infinite (ray is extended to cover the whole view frustum).
///
/// Must be called after `from_cs`, as it will clip the world-space ray to the view frustum.
fn depth_ray_march_to_ws_dir(raymarch: ptr<function, DepthRayMarch>, dir: vec3<f32>) {
    depth_ray_march_to_cs_dir_impl(raymarch, direction_world_to_clip(dir), true);
}

/// Perform the ray march.
fn depth_ray_march_march(raymarch: ptr<function, DepthRayMarch>) -> DepthRayMarchResult {
    @if(DEPTH_PYRAMID_RAYMARCH) {
        if ((*raymarch).depth_pyramid_max_steps > 0u) {
            return depth_ray_march_march_with_skip(raymarch);
        }
    }
    return depth_ray_march_march_linear(raymarch);
}

fn depth_ray_march_march_linear(raymarch: ptr<function, DepthRayMarch>) -> DepthRayMarchResult {
    var crossed = false;
    return depth_ray_march_march_linear_impl(raymarch, &crossed);
}

/// Like `depth_ray_march_march_linear`, but also reports whether the ray went
/// behind the depth buffer, even if the hit was then rejected as too deep.
fn depth_ray_march_march_linear_impl(
    raymarch: ptr<function, DepthRayMarch>,
    crossed: ptr<function, bool>,
) -> DepthRayMarchResult {
    var res = DepthRayMarchResult(false, 0.0, vec2(0.0), 0.0, 0.0);

    let ray_start_uv = ndc_to_depth_uv((*raymarch).ray_start_cs.xy);
    let ray_end_uv = ndc_to_depth_uv((*raymarch).ray_end_cs.xy);

    let ray_uv_delta = ray_end_uv - ray_start_uv;
    let ray_len_px = ray_uv_delta * (*raymarch).depth_tex_size;

    let min_px_per_step = 1u;
    let step_count = max(
        2,
        min(i32((*raymarch).linear_steps), i32(floor(length(ray_len_px) / f32(min_px_per_step))))
    );

    let linear_z_to_scaled_linear_z = march_depth_per_unit();
    let depth_thickness = (*raymarch).depth_thickness_linear_z * linear_z_to_scaled_linear_z;

    var distance_fn: DepthRaymarchDistanceFn;
    distance_fn.depth_tex_size = (*raymarch).depth_tex_size;
    distance_fn.march_behind_surfaces = (*raymarch).march_behind_surfaces;
    distance_fn.depth_thickness = depth_thickness;
    distance_fn.use_sloppy_march = (*raymarch).use_sloppy_march;

    var hit: DistanceWithPenetration;

    var hit_t = 0.0;
    var miss_t = 0.0;
    var root_finder = hybrid_root_finder_new_with_linear_steps(u32(step_count));
    root_finder.bisection_steps = (*raymarch).bisection_steps;
    root_finder.use_secant = (*raymarch).use_secant;
    root_finder.linear_march_exponent = (*raymarch).linear_march_exponent;
    root_finder.jitter = (*raymarch).jitter;
    let intersected = hybrid_root_finder_find_root(
        &root_finder,
        (*raymarch).ray_start_cs,
        (*raymarch).ray_end_cs,
        &distance_fn,
        &hit_t,
        &miss_t,
        &hit
    );

    res.hit_t = hit_t;
    *crossed = intersected;

    if (intersected && hit.penetration < depth_thickness && hit.distance < depth_thickness) {
        res.hit = true;
        res.hit_uv = mix(ray_start_uv, ray_end_uv, res.hit_t);
        res.hit_penetration = hit.penetration / linear_z_to_scaled_linear_z;
        res.hit_penetration_frac = hit.penetration / depth_thickness;
        return res;
    }

    res.hit_t = miss_t;
    res.hit_uv = mix(ray_start_uv, ray_end_uv, res.hit_t);

    return res;
}

// Hierarchical (Hi-Z) empty space skipping
//
// This walks the ray through a mip chain of nearest depths (see
// `depth_pyramid.wesl`). If the ray stays in front of a cell's nearest depth,
// it skips the cell and moves up a level; otherwise it moves down one. At the
// finest level, the linear march tests a short segment. If the ray doesn't go
// behind the depth buffer there, the traversal continues.
//
// Clip-space depth is affine in screen space along a ray, so the ray can be
// parameterized by the same `t` in pixels and in reversed-Z depth.

/// Nearest depth (largest reversed-Z value) of each block of pixels. Level 0 is
/// the depth buffer itself, so mip 0 is level 1.
@if(DEPTH_PYRAMID_RAYMARCH)
@group(2) @binding(5) var depth_pyramid: texture_2d<f32>;

/// Returns the size of a level of the pyramid.
@if(DEPTH_PYRAMID_RAYMARCH)
fn hiz_level_size(level: u32) -> vec2<i32> {
    if (level == 0u) {
        return vec2<i32>(textureDimensions(depth_prepass_texture));
    }
    return vec2<i32>(textureDimensions(depth_pyramid, level - 1u));
}

/// Returns the nearest depth in a cell.
@if(DEPTH_PYRAMID_RAYMARCH)
fn hiz_cell_depth(cell: vec2<i32>, level: u32) -> f32 {
    if (level == 0u) {
        return textureLoad(depth_prepass_texture, cell, 0);
    }
    return textureLoad(depth_pyramid, cell, i32(level) - 1).r;
}

/// Returns the cell of the given level that contains `p_px`, a position in
/// full-resolution pixels.
///
/// The position is nudged in the direction of travel, so that a ray sitting
/// exactly on a cell boundary is considered to be in the cell it's heading
/// into.
@if(DEPTH_PYRAMID_RAYMARCH)
fn hiz_cell(p_px: vec2<f32>, dir_sign: vec2<f32>, cell_size: f32, level_dims: vec2<i32>) -> vec2<i32> {
    let cell = vec2<i32>(floor((p_px + dir_sign * 0.01) / cell_size));
    return clamp(cell, vec2(0), level_dims - 1);
}

/// Returns the `t` at which the ray leaves the given cell.
@if(DEPTH_PYRAMID_RAYMARCH)
fn hiz_cell_exit_t(
    start_px: vec2<f32>,
    delta_px: vec2<f32>,
    cell: vec2<i32>,
    cell_size: f32,
    level_dims: vec2<i32>,
    screen_px: vec2<f32>,
) -> f32 {
    let low = vec2<f32>(cell) * cell_size;
    // The last cell in each row and column extends to the edge of the screen,
    // matching how the pyramid is built for non-power-of-two sizes.
    let high = select(vec2<f32>(cell + 1) * cell_size, screen_px, cell >= level_dims - 1);
    let boundary = select(low, high, delta_px > vec2(0.0));

    var exit_t = 3.4e38;
    if (delta_px.x != 0.0) {
        exit_t = min(exit_t, (boundary.x - start_px.x) / delta_px.x);
    }
    if (delta_px.y != 0.0) {
        exit_t = min(exit_t, (boundary.y - start_px.y) / delta_px.y);
    }
    return exit_t;
}

/// The finest pyramid level the traversal descends to. Stopping above full
/// resolution keeps rays that graze a surface from crawling along it one pixel
/// at a time; the linear march resolves hits within the cell instead.
const HIZ_MIN_LEVEL: u32 = 2u;

/// Returns the finest level the traversal descends to, `traveled_px` pixels
/// along the ray.
///
/// Cells near the start contain the surface the ray leaves, so they could never
/// be skipped. Limiting cells to half the distance traveled avoids that.
@if(DEPTH_PYRAMID_RAYMARCH)
fn hiz_finest_level(traveled_px: f32) -> u32 {
    return min(HIZ_MIN_LEVEL, u32(max(floor(log2(max(traveled_px, 1.0))) - 1.0, 0.0)));
}

/// Walks the depth pyramid from `t` to the first cell of the finest level where
/// the ray may pass behind the depth buffer.
///
/// Returns true and writes that position to `t` if one is found. Otherwise,
/// returns false and leaves `t` at the furthest point reached. Decrements
/// `steps_left` once per step.
@if(DEPTH_PYRAMID_RAYMARCH)
fn hiz_trace(
    start_px: vec2<f32>,
    delta_px: vec2<f32>,
    start_z: f32,
    delta_z: f32,
    t: ptr<function, f32>,
    steps_left: ptr<function, u32>,
) -> bool {
    let screen_px = vec2<f32>(hiz_level_size(0u));
    let max_level = textureNumLevels(depth_pyramid);
    let dir_sign = sign(delta_px);
    // Enough `t` to move a hundredth of a pixel, so that the ray always makes
    // progress, even with rounding error at cell boundaries.
    let min_step_t = 0.01 / max(abs(delta_px.x), abs(delta_px.y));
    let ray_len_px = length(delta_px);

    var level = min(hiz_finest_level(ray_len_px * *t), max_level);
    while (*steps_left > 0u && *t < 1.0) {
        *steps_left -= 1u;

        let p_px = start_px + delta_px * *t;
        let enter_z = start_z + delta_z * *t;

        let cell_size = f32(1u << level);
        let level_dims = hiz_level_size(level);
        let cell = hiz_cell(p_px, dir_sign, cell_size, level_dims);
        let cell_depth = hiz_cell_depth(cell, level);

        let exit_t = clamp(
            hiz_cell_exit_t(start_px, delta_px, cell, cell_size, level_dims, screen_px),
            *t,
            1.0,
        );
        let exit_z = start_z + delta_z * exit_t;

        if (min(enter_z, exit_z) >= cell_depth) {
            // The ray stays in front of everything in this cell. Skip it, and
            // take bigger steps from now on.
            *t = exit_t + min_step_t;
            level = min(level + 1u, max_level);
            continue;
        }

        // The ray may pass behind something in this cell. It can't before it
        // reaches the cell's nearest depth, so advance to that point.
        if (enter_z >= cell_depth) {
            *t = mix(*t, exit_t, (enter_z - cell_depth) / (enter_z - exit_z));
        }

        if (level <= hiz_finest_level(ray_len_px * *t)) {
            return true;
        }
        level -= 1u;
    }

    *t = min(*t, 1.0);
    return false;
}

/// The maximum number of candidate cells checked with the linear march, after
/// which the linear march covers the rest of the ray.
const HIZ_MAX_CANDIDATES: u32 = 4u;

/// Traces the ray through the depth pyramid, and checks each cell where it may
/// pass behind the depth buffer with the linear march.
///
/// The linear march does all hit testing and refinement, just as without the
/// pyramid; the pyramid only decides which parts of the ray it covers. If the
/// traversal runs out of steps or candidates, the linear march covers the rest
/// of the ray, so no hits are lost.
@if(DEPTH_PYRAMID_RAYMARCH)
fn depth_ray_march_march_with_skip(raymarch: ptr<function, DepthRayMarch>) -> DepthRayMarchResult {
    let ray_start_cs = (*raymarch).ray_start_cs;
    let ray_end_cs = (*raymarch).ray_end_cs;
    let ray_start_uv = ndc_to_depth_uv(ray_start_cs.xy);
    let ray_end_uv = ndc_to_depth_uv(ray_end_cs.xy);

    let screen_px = (*raymarch).depth_tex_size;
    let start_px = ray_start_uv * screen_px;
    let delta_px = (ray_end_uv - ray_start_uv) * screen_px;
    let one_texel_t = 1.0 / max(max(abs(delta_px.x), abs(delta_px.y)), 1.0);

    // Start past the pixel the ray begins in, so that it doesn't stop on the
    // surface it's reflecting off.
    let level_0_dims = hiz_level_size(0u);
    let dir_sign = sign(delta_px);
    let start_cell = hiz_cell(start_px, dir_sign, 1.0, level_0_dims);
    var t = hiz_cell_exit_t(start_px, delta_px, start_cell, 1.0, level_0_dims, screen_px);
    var steps_left = (*raymarch).depth_pyramid_max_steps;
    let delta_z = ray_end_cs.z - ray_start_cs.z;

    for (var candidate = 0u; candidate <= HIZ_MAX_CANDIDATES; candidate += 1u) {
        let found = hiz_trace(start_px, delta_px, ray_start_cs.z, delta_z, &t, &steps_left);
        if (!found && t >= 1.0) {
            // The rest of the ray stays in front of the depth buffer.
            return DepthRayMarchResult(false, 1.0, ray_end_uv, 0.0, 0.0);
        }

        // Test two cells of the finest level, starting a texel early because the
        // linear march samples filtered depth.
        let segment_start_t = clamp(t - one_texel_t, 0.0, 1.0);
        // Out of steps or candidates: march the rest of the ray.
        var segment_end_t = 1.0;
        if (found && candidate < HIZ_MAX_CANDIDATES) {
            let level = hiz_finest_level(length(delta_px) * t);
            segment_end_t = min(t + f32(2u << level) * one_texel_t, 1.0);
        }

        var segment = *raymarch;
        segment.ray_start_cs = mix(ray_start_cs, ray_end_cs, segment_start_t);
        segment.ray_end_cs = mix(ray_start_cs, ray_end_cs, segment_end_t);
        if (segment_end_t < 1.0) {
            // This segment is at most 9 texels long, so march it in only 2 steps.
            segment.linear_steps = 2u;
            // 2 bisection steps leave about a texel, where the secant method is
            // accurate.
            if (segment.use_secant) {
                segment.bisection_steps = min(segment.bisection_steps, 2u);
            }
            segment.jitter = 1.0;
        }
        var crossed = false;
        var res = depth_ray_march_march_linear_impl(&segment, &crossed);
        res.hit_t = mix(segment_start_t, segment_end_t, res.hit_t);
        // Without `march_behind_surfaces`, the linear march ends the ray where
        // it first goes behind the depth buffer, hit or not. Do the same.
        let stopped = crossed && !(*raymarch).march_behind_surfaces;
        if (res.hit || stopped || segment_end_t >= 1.0) {
            return res;
        }

        t = segment_end_t;
    }

    return DepthRayMarchResult(false, 1.0, ray_end_uv, 0.0, 0.0);
}
