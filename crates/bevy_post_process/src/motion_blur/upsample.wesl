//! Fills in the full resolution image from the smoothed half resolution blur (see `SmoothedBlur`).

import package::motion_blur::{
    bindings::{blur_texture, linear_sampler, neighbor_max_velocity, prepared, smoothed_layer},
    common::{
        MIN_BLUR_RADIUS, RES_SCALE, in_viewport, neighborhood_tile, not_in_front, scene_color,
        static_weight,
    },
};

/// What is blurred over a static pixel: the smoothed layer, interpolated like the bilinear filter
/// does, but without the blurred pixels on something in front (see `not_in_front`).
fn layer_over(p: vec2<i32>, depth: f32) -> vec4<f32> {
    let half_size = vec2<i32>(textureDimensions(smoothed_layer));
    let size = vec2<i32>(textureDimensions(prepared));
    let base = p / RES_SCALE;
    let f = vec2<f32>(p - base * RES_SCALE) / f32(RES_SCALE);
    var sum = vec4(0.0);
    var known = 0.0;
    for (var i = 0; i < 4; i++) {
        let corner = vec2(i & 1, i >> 1u);
        let q = min(base + corner, half_size - 1);
        let share = mix(1.0 - f, f, vec2<f32>(corner));
        let q_depth = textureLoad(prepared, min(q * RES_SCALE, size - 1), 0).z;
        // Never quite zero, for a pixel with something in front on all sides.
        let weight = share.x * share.y * (not_in_front(depth, q_depth) + 1e-3);
        sum += textureLoad(smoothed_layer, q, 0) * weight;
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
    // Blurred pixel `q` sits at full resolution pixel `q * RES_SCALE`.
    let uv = (vec2<f32>(p) / f32(RES_SCALE) + 0.5) / vec2<f32>(textureDimensions(blur_texture));
    let blurred = textureSampleLevel(blur_texture, linear_sampler, uv, 0.0);
    let center = textureLoad(prepared, p, 0);
    let keep_detail = static_weight(center.xy);
    if keep_detail == 0.0 || blurred.a <= 1e-3 {
        return vec4(max(blurred.rgb, vec3(0.0)), sharp.a);
    }
    let layer = layer_over(p, center.z);
    let over = sharp.rgb * (1.0 - layer.a) + layer.rgb;
    return vec4(max(mix(blurred.rgb, over, keep_detail), vec3(0.0)), sharp.a);
}
