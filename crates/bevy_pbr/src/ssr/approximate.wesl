//! Reconstructs full-resolution reflections in approximate mode; see `lobe.wesl`.

import package::{
    render::pbr_types,
    ssr::{
        common::{color_sampler, pixel_to_trace_coord, trace_texture},
        lobe::{
            BlurLevel,
            blurs_alike,
            Cone,
            hits_reach_tile,
            flat_lobe,
            lobe_long_axis,
            lobe_share,
            make_cone,
            on_same_surface,
            pyramid_levels,
            unpack_lobe,
        },
        upsample::follow_mirror_ray,
    },
};

/// See `BlurOutput` in `blur.wesl`.
@group(2) @binding(9) var blur_near: texture_2d<f32>;
@group(2) @binding(10) var blur_far: texture_2d<f32>;
@group(2) @binding(11) var blur_width: texture_2d<f32>;

/// Approximates the reflection at a full-resolution pixel.
///
/// This interpolates between the pixels that `blur.wesl` blurred. A gaussian blur
/// of an edge, of standard deviation σ, curves by at most 0.242 / σ² of the edge's
/// height, so interpolating linearly between pixels a texel apart is off by at most
/// an eighth of that: about 2% for level 1 of the pyramids, whose σ is about 1.3
/// texels. Level 0 is further off, but only as much of it as is wider than a texel.
/// The rest is the pixel's own reflection, which `sharpen` finds.
///
/// Returns the color reflected, weighted by the fraction of the lobe that hit, in
/// RGB, and that fraction in alpha.
fn approximate_ssr(frag_coord: vec4<f32>, pbr_input: pbr_types::PbrInput) -> vec4<f32> {
    let trace_size = vec2<f32>(textureDimensions(trace_texture));
    let trace_coord = pixel_to_trace_coord(frag_coord.xy);
    if (!hits_reach_tile(trace_coord)) {
        return vec4(0.0);
    }
    let base = vec2<i32>(floor(trace_coord));
    let bilinear = fract(trace_coord);

    // How many of this pixel's own rays were traced and hit, how far, and their
    // lobe, from the four nearest.
    let long_axis = lobe_long_axis(pbr_input.N, pbr_input.V);
    var own_lobe = flat_lobe(long_axis);
    var own_narrow = 0.0;
    var own_long = 0.0;
    var texels: array<vec2<i32>, 4>;
    var weights: array<f32, 4>;
    var total_weight = 0.0;
    var own_rays = 0.0;
    var own_hit = 0.0;
    var own_distance = 0.0;
    for (var i = 0; i < 4; i += 1) {
        let offset = vec2(i & 1, i >> 1u);
        let texel = clamp(base + offset, vec2(0), vec2<i32>(trace_size) - 1);
        let ray = textureLoad(trace_texture, texel, 0);
        let per_axis = select(1.0 - bilinear, bilinear, offset == vec2(1));
        if (ray.w == 0u || per_axis.x * per_axis.y <= 1e-4) {
            continue;
        }
        // Rays of another surface count only where there are no others, and the
        // blurs of pixels that blur differently only where none are alike.
        let weight = per_axis.x * per_axis.y * select(1e-4, 1.0, on_same_surface(texel, ray, pbr_input));
        texels[i] = texel;
        weights[i] = weight * select(1e-2, 1.0, blurs_alike(ray, pbr_input));
        total_weight += weights[i];
        own_rays += weight;
        let distance = bitcast<f32>(ray.y);
        if (distance >= 0.0) {
            own_hit += weight;
            own_distance += weight * distance;
            let lobe = unpack_lobe(ray.z, long_axis);
            own_narrow += weight * lobe.narrow;
            own_long += weight * lobe.long;
        }
    }
    if (total_weight == 0.0) {
        return vec4(0.0);
    }

    var near_hit = vec4(0.0);
    var far_hit = vec4(0.0);
    var width = vec4(0.0);
    if (total_weight >= 0.999) {
        let uv = (trace_coord + 0.5) / trace_size;
        near_hit = textureSampleLevel(blur_near, color_sampler, uv, 0.0);
        far_hit = textureSampleLevel(blur_far, color_sampler, uv, 0.0);
        width = textureSampleLevel(blur_width, color_sampler, uv, 0.0);
    } else {
        for (var i = 0; i < 4; i += 1) {
            let weight = weights[i] / total_weight;
            if (weight > 0.0) {
                near_hit += weight * textureLoad(blur_near, texels[i], 0);
                far_hit += weight * textureLoad(blur_far, texels[i], 0);
                width += weight * textureLoad(blur_width, texels[i], 0);
            }
        }
    }
    var near = BlurLevel(near_hit, width.x, width.y);
    let far = BlurLevel(far_hit, width.z, width.w);

    // Below a quarter of the whole, level 0 is too little of it to sharpen.
    let parts = blur_parts(near, far);
    let near_part = parts.x / max(parts.x + parts.y, 1e-6);
    if (near_part > 0.25) {
        let hit_scale = 1.0 / max(own_hit, 1e-9);
        own_lobe.narrow = own_narrow * hit_scale;
        own_lobe.long = own_long * hit_scale;
        let cone = make_cone(
            frag_coord, pbr_input, own_distance * hit_scale, own_hit / own_rays, own_lobe);
        near = sharpen(pbr_input, cone, near, saturate(4.0 * near_part - 1.0));
    }
    let hit = near.hit + far.hit;
    if (hit.a <= 1e-6) {
        return vec4(0.0);
    }
    let sharpened_parts = blur_parts(near, far);
    return hit / (sharpened_parts.x + sharpened_parts.y);
}

/// How much of the lobe level 0 and the rest make up, hits and misses.
///
/// The misses count over the same lobe as what was hit, so the levels' shares of it
/// add up to 1.
fn blur_parts(near: BlurLevel, far: BlurLevel) -> vec2<f32> {
    let blur = (near.blur + far.blur) / max(near.hit.a + far.hit.a, 1e-6);
    let near_share = lobe_share(blur, 0u, pyramid_levels());
    return vec2(
        near.hit.a + near_share * near.miss,
        far.hit.a + (1.0 - near_share) * far.miss,
    );
}

/// Replaces as much of level 0 of a pixel's blur as is narrower than a texel of the
/// trace texture with the pixel's own reflection, scaled by `fade`.
fn sharpen(pbr_input: pbr_types::PbrInput, cone: Cone, level: BlurLevel, fade: f32) -> BlurLevel {
    let sharp = fade * exp(-1.5 * cone.own_length * cone.own_length);
    let has_hits = level.hit.a > 1e-5;
    var own = vec4(0.0);
    if (cone.own_part > 0.0) {
        own = follow_mirror_ray(pbr_input, pbr_input.N, cone.own_distance);
    }
    var color = level.hit.rgb / max(level.hit.a, 1e-5);
    if (own.a > 0.0) {
        color = mix(color, own.rgb, select(1.0, sharp, has_hits));
    }
    let own_blur = log2(max(cone.own_scale, 1e-3));
    let blur = select(own_blur, level.blur / max(level.hit.a, 1e-5), has_hits);
    var part = mix(level.hit.a, cone.own_part * lobe_share(own_blur, 0u, cone.count), sharp);
    if (own.a == 0.0 && !has_hits) {
        part = 0.0;
    }
    return BlurLevel(vec4(color * part, part), blur * part, mix(level.miss, 1.0 - cone.own_part, sharp));
}
