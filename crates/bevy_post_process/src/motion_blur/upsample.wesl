//! Fills in the full resolution image from the smoothed lower resolution blur (see
//! `SmoothedBlur`).

import package::motion_blur::{
    bindings::{blur_texture, linear_sampler, neighbor_max_velocity, prepared, smoothed_layer},
    common::{
        MIN_BLUR_RADIUS, RES_SCALE, block_pixel, in_viewport, neighborhood_tile, not_in_front,
        scene_color, static_weight,
    },
};

/// How much a blurred pixel counts when interpolating. At quarter resolution, brighter ones count
/// less: otherwise everything beside something much brighter than white would be white too, and
/// show the grid of the blurred pixels.
fn brightness_weight(color: vec3<f32>) -> f32 {
    @if(QUARTER_RESOLUTION) {
        return 1.0 / (1.0 + max(color.r, max(color.g, color.b)));
    }
    return 1.0;
}

/// Where full resolution pixel `p` is in the blur's textures. Blurred pixel `q` sits at full
/// resolution pixel `q * RES_SCALE`.
fn blur_uv(p: vec2<i32>) -> vec2<f32> {
    return (vec2<f32>(p) / f32(RES_SCALE) + 0.5) / vec2<f32>(textureDimensions(blur_texture));
}

/// The blurred color, interpolated like the bilinear filter does, but with `brightness_weight`.
@if(QUARTER_RESOLUTION)
fn weighted_blur(p: vec2<i32>) -> vec3<f32> {
    let blur_size = vec2<i32>(textureDimensions(blur_texture));
    let base = p / RES_SCALE;
    let f = vec2<f32>(p - base * RES_SCALE) / f32(RES_SCALE);
    var sum = vec3(0.0);
    var sum_weight = 0.0;
    for (var i = 0; i < 4; i++) {
        let corner = vec2(i & 1, i >> 1u);
        let share = mix(1.0 - f, f, vec2<f32>(corner));
        let color = textureLoad(blur_texture, min(base + corner, blur_size - 1), 0).rgb;
        let weight = share.x * share.y * brightness_weight(color);
        sum += color * weight;
        sum_weight += weight;
    }
    return sum / sum_weight;
}

/// What is blurred over a static pixel: the smoothed layer, interpolated like the bilinear filter
/// does, but without the blurred pixels on something in front (see `not_in_front`).
fn layer_over(p: vec2<i32>, depth: f32) -> vec4<f32> {
    let blur_size = vec2<i32>(textureDimensions(smoothed_layer));
    let base = p / RES_SCALE;
    let f = vec2<f32>(p - base * RES_SCALE) / f32(RES_SCALE);
    var sum = vec4(0.0);
    var known = 0.0;
    for (var i = 0; i < 4; i++) {
        let corner = vec2(i & 1, i >> 1u);
        let q = min(base + corner, blur_size - 1);
        let share = mix(1.0 - f, f, vec2<f32>(corner));
        let q_depth = textureLoad(prepared, block_pixel(q), 0).z;
        let layer = textureLoad(smoothed_layer, q, 0);
        // Never quite zero, for a pixel with something in front on all sides.
        let weight = share.x * share.y * (not_in_front(depth, q_depth) + 1e-3)
            * brightness_weight(layer.rgb);
        sum += layer * weight;
        known += textureLoad(blur_texture, q, 0).a * weight;
    }
    return sum / max(known, 1e-6);
}

@fragment
fn upsample(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(position.xy);
    let sharp = scene_color(p);
    let tile_data = textureLoad(neighbor_max_velocity, neighborhood_tile(p), 0);
    if length(tile_data.xy) < MIN_BLUR_RADIUS || !in_viewport(p) {
        return sharp;
    }
    var blurred = textureSampleLevel(blur_texture, linear_sampler, blur_uv(p), 0.0);
    let center = textureLoad(prepared, p, 0);
    var keep_detail = static_weight(center.xy);
    if blurred.a <= 1e-3 {
        keep_detail = 0.0;
    }
    var over = sharp.rgb;
    if keep_detail > 0.0 {
        // Most static and slow pixels have nothing blurred over them. This one read finds that out.
        let nearby = textureSampleLevel(smoothed_layer, linear_sampler, blur_uv(p), 0.0);
        if any(nearby != vec4(0.0)) {
            let layer = layer_over(p, center.z);
            over = sharp.rgb * (1.0 - layer.a) + layer.rgb;
        } else if keep_detail == 1.0 {
            return sharp;
        }
    }
    @if(QUARTER_RESOLUTION) {
        blurred = vec4(weighted_blur(p), blurred.a);
    }
    return vec4(max(mix(blurred.rgb, over, keep_detail), vec3(0.0)), sharp.a);
}
