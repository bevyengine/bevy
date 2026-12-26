//! Builds the mip levels of the pyramids that approximate mode blurs reflections
//! with, one level per dispatch.
//!
//! The trace pass writes mip 0. Each further level is a blur of the previous one at
//! half the size, and the blur passes pick the levels that match the GGX lobe.
//!
//! The reflection pyramid stores the premultiplied hit color, with the hit fraction
//! in alpha. The distance pyramid stores:
//!
//! * x: the distance to where the hit object touches the surface, in texels of the
//!   trace texture, times the hit fraction.
//! * y: the fraction of the texel that was traced.
//! * z: the log2 of the blur width, before scaling by the surface's roughness, times
//!   the hit fraction.
//! * w: the surface's depth (see `ssr_plane_depth`), times y.
//!
//! Where a texel covers several surfaces, it leaves out those in front of the
//! furthest one. Blending them would give a depth that matches neither, and the blur
//! would reject the whole texel.

import package::ssr::common::SSR_DEPTH_PRECISION;

@group(0) @binding(0) var reflection_source: texture_2d<f32>;
@group(0) @binding(1) var reflection_destination: texture_storage_2d<rgba16float, write>;
@group(0) @binding(2) var distance_source: texture_2d<f32>;
@group(0) @binding(3) var distance_destination: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var linear_sampler: sampler;

/// The least coverage, relative to the most covered texel, at which a texel's depth
/// is used to tell surfaces apart. Below it, the depth is mostly rounding error.
const MIN_RELATIVE_COVERAGE: f32 = 0.02;

/// How far off a plane a texel can be and still be on it, relative to the change in
/// depth over one texel.
const PLANE_TOLERANCE: f32 = 0.25;

/// The 4x4 texels of the previous level that a texel is filtered from, by row.
struct SourceTexels {
    texels: array<vec2<i32>, 16>,
    /// The fraction of each texel that was traced.
    coverages: array<f32, 16>,
    /// The depth of each texel's surface.
    depths: array<f32, 16>,
    /// The coverage below which `depths` is unreliable.
    min_coverage: f32,
}

@compute
@workgroup_size(8, 8, 1)
fn downsample_reflection(@builtin(global_invocation_id) global_id: vec3<u32>) {
    let destination_size = textureDimensions(reflection_destination);
    if (any(global_id.xy >= destination_size)) {
        return;
    }
    let source_size = vec2<f32>(textureDimensions(reflection_source));

    // Use a 4x4 tent filter rather than a 2x2 box, whose blocks would show in blurry
    // levels. Its weights along each axis are 1/8, 3/8, 3/8 and 1/8.
    //
    // Mip sizes round down, so map the center through UV, as the blur passes do.
    let center = (vec2<f32>(global_id.xy) + 0.5) * source_size / vec2<f32>(destination_size);
    let first_texel = floor(center - 1.5);
    let last = vec2<i32>(source_size) - 1;

    var source: SourceTexels;
    var least_coverage = 1e9;
    var most_coverage = 0.0;
    // The least-squares fit of a plane to the depths.
    var mean_depth = 0.0;
    var gradient = vec2(0.0);
    // Each gather returns 2x2 texels.
    for (var quad = 0; quad < 4; quad += 1) {
        let corner = vec2(quad & 1, quad >> 1u);
        let uv = (first_texel + 1.0 + 2.0 * vec2<f32>(corner)) / source_size;
        let coverages = textureGather(1, distance_source, linear_sampler, uv);
        let depths = textureGather(3, distance_source, linear_sampler, uv) / max(coverages, vec4(1e-6));
        let first = 2 * corner.x + 8 * corner.y;
        for (var j = 0; j < 4; j += 1) {
            // Gathers go around the 2x2 texels from the bottom left.
            let i = first + array(4, 5, 1, 0)[j];
            source.coverages[i] = coverages[j];
            source.depths[i] = depths[j];
        }
    }
    for (var i = 0; i < 16; i += 1) {
        let depth = source.depths[i];
        source.texels[i] = clamp(vec2<i32>(first_texel) + vec2(i % 4, i / 4), vec2(0), last);
        least_coverage = min(least_coverage, source.coverages[i]);
        most_coverage = max(most_coverage, source.coverages[i]);
        mean_depth += depth / 16.0;
        // 20 is the sum of the squared offsets along an axis.
        gradient += offset_from_center(i) * depth / 20.0;
    }
    source.min_coverage = MIN_RELATIVE_COVERAGE * most_coverage;

    var nearest = -1e9;
    var furthest = 1e9;
    for (var i = 0; i < 16; i += 1) {
        let residual = source.depths[i] - mean_depth - dot(gradient, offset_from_center(i));
        nearest = max(nearest, residual);
        furthest = min(furthest, residual);
    }
    // Most texels cover a single surface.
    let single_surface = least_coverage > source.min_coverage
        && nearest - furthest <= max(PLANE_TOLERANCE * length(gradient), SSR_DEPTH_PRECISION * abs(mean_depth));

    var reflection = vec4(0.0);
    var distance_sum = vec4(0.0);
    if (single_surface) {
        // 4 bilinear samples add up to the same tent.
        for (var i = 0; i < 4; i += 1) {
            let uv = (first_texel + 1.25 + 1.5 * vec2<f32>(vec2(i & 1, i >> 1u))) / source_size;
            reflection += 0.25 * textureSampleLevel(reflection_source, linear_sampler, uv, 0.0);
            distance_sum += 0.25 * textureSampleLevel(distance_source, linear_sampler, uv, 0.0);
        }
    } else if (most_coverage > 0.0) {
        let weights = furthest_surface_weights(&source);
        for (var i = 0; i < 16; i += 1) {
            let weight = weights[i] * tent_weight(i);
            distance_sum += weight * textureLoad(distance_source, source.texels[i], 0);
            reflection += weight * textureLoad(reflection_source, source.texels[i], 0);
        }
    }
    textureStore(reflection_destination, global_id.xy, reflection);
    textureStore(distance_destination, global_id.xy, distance_sum);
}

/// The offset of a texel from the center of the source.
fn offset_from_center(i: i32) -> vec2<f32> {
    return vec2<f32>(vec2(i % 4, i / 4)) - 1.5;
}

/// The weight of a texel in the 4x4 tent filter.
fn tent_weight(i: i32) -> f32 {
    let inner = abs(offset_from_center(i)) < vec2(1.0);
    let weight = select(vec2(0.125), vec2(0.375), inner);
    return weight.x * weight.y;
}

/// Weights each texel by whether it's on the furthest surface in the footprint, or
/// behind its plane, rather than on one in front.
fn furthest_surface_weights(source: ptr<function, SourceTexels>) -> array<f32, 16> {
    let min_coverage = (*source).min_coverage;
    var furthest = -1;
    for (var i = 0; i < 16; i += 1) {
        if ((*source).coverages[i] > min_coverage
            && (furthest < 0 || (*source).depths[i] < (*source).depths[furthest])) {
            furthest = i;
        }
    }
    let furthest_texel = (*source).texels[furthest];
    let furthest_depth = (*source).depths[furthest];
    var coverage = 0.0;
    for (var i = 0; i < 16; i += 1) {
        coverage += (*source).coverages[i];
    }

    // Find the plane of that surface. Two neighbors give its gradient along an axis,
    // unless one of them is on another surface. So try every pair in the furthest
    // texel's row and column, and keep the gradient that the most texels agree with.
    let row = furthest / 4 * 4;
    let column = furthest % 4;
    var gradient = vec2(0.0);
    var best_score = -1.0;
    var found_pair = false;
    for (var candidate = 0; candidate < 9; candidate += 1) {
        let a = vec2(row + candidate % 3, column + 4 * (candidate / 3));
        let b = a + vec2(1, 4);
        let is_reliable = min(
            vec2((*source).coverages[a.x], (*source).coverages[a.y]),
            vec2((*source).coverages[b.x], (*source).coverages[b.y]),
        ) > vec2(min_coverage);
        found_pair = found_pair || any(is_reliable);
        let candidate_gradient = select(
            vec2(0.0),
            vec2(
                (*source).depths[b.x] - (*source).depths[a.x],
                (*source).depths[b.y] - (*source).depths[a.y],
            ),
            is_reliable,
        );
        let tolerance = max(
            PLANE_TOLERANCE * length(candidate_gradient) + 0.5 * SSR_DEPTH_PRECISION * abs(furthest_depth),
            1e-10,
        );
        var score = 0.0;
        for (var i = 0; i < 16; i += 1) {
            let offset = vec2<f32>((*source).texels[i] - furthest_texel);
            let residual = (*source).depths[i] - furthest_depth - dot(candidate_gradient, offset);
            score += (*source).coverages[i] * saturate(2.0 - abs(residual) / tolerance);
        }
        // Between equal ones, prefer the flattest, which rejects the most.
        score -= 1e-3 * coverage * length(candidate_gradient) / max(abs(furthest_depth), 1e-6);
        if (score > best_score) {
            best_score = score;
            gradient = candidate_gradient;
        }
    }

    let tolerance = max(max(length(gradient), SSR_DEPTH_PRECISION * abs(furthest_depth)), 1e-10);
    var weights: array<f32, 16>;
    for (var i = 0; i < 16; i += 1) {
        let offset = vec2<f32>((*source).texels[i] - furthest_texel);
        let in_front = (*source).depths[i] - furthest_depth - dot(gradient, offset);
        // Without any pair of neighbors, the plane is unknown, so keep everything.
        weights[i] = select(1.0, saturate(2.0 - in_front / tolerance), found_pair);
    }
    return weights;
}
