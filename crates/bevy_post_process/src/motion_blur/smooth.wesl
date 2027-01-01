//! Averages the gather's noise along the blur. Motion blur runs after temporal anti-aliasing, so
//! nothing else would remove that noise.

import package::motion_blur::{
    bindings::{gathered_blur, linear_sampler, neighbor_max_velocity, prepared},
    common::{
        MIN_BLUR_RADIUS, RES_SCALE, SmoothingPath, block_near_viewport, block_pixel,
        clamp_to_viewport, depth_in_front, gather_sample_count, in_viewport, neighborhood_tile,
        not_in_front, perpendicular, sample_spacing, scene_color, smoothing_path, source_color,
        source_prepared, static_weight, tile_velocity_at,
    },
};

/// In sample spacings to each side of the pixel. The gather jitters its samples by up to one, so
/// 0.5 integrates the blur between them. At full resolution, that still leaves grain in the blur of
/// fine detail such as foliage.
const FULL_WINDOW: f32 = 1.0;
const LOW_WINDOW: f32 = 0.5;
/// To each side. Fewer leave noise from small bright objects that only some gather samples hit.
const MAX_FULL_TAPS: i32 = 8;
/// Enough to read every blurred pixel in the longest blur at 4K with the default settings.
const MAX_LOW_TAPS: i32 = 16;

/// In pixels. Samples closer together leave little noise to smooth.
const MIN_SMOOTHED_SPACING: f32 = 1.5;
/// In pixels. Below full resolution, the grid of the blurred pixels would show with less.
const MIN_REACH: f32 = f32(RES_SCALE);

/// Darkening carries over as a fraction, because subtracting a bright neighbor's loss from a dim
/// pixel would push it below black.
fn blur_from_neighbor(blurred: vec4<f32>, sharp: vec4<f32>, center: vec4<f32>) -> vec4<f32> {
    let difference = blurred - sharp;
    let replaced = saturate(-difference / max(sharp, vec4(1e-4)));
    return select(difference, -replaced * center, difference < vec4(0.0));
}

/// In pixels. Going farther than the surface's own blur would blur it a second time.
fn smoothing_reach(
    velocity: vec2<f32>,
    direction: vec2<f32>,
    sample_count: f32,
    window: f32,
) -> f32 {
    return window * sample_spacing(abs(dot(velocity, direction)), sample_count) + MIN_REACH;
}

/// Silhouettes are smoothed across too, because the gather already blends both sides, but only as
/// far as the reach of the surface in front, whose blur spreads over what is behind it.
fn smoothing_weight(
    center_reach: f32,
    tap_reach: f32,
    center_depth: f32,
    tap_depth: f32,
    distance: f32,
) -> f32 {
    let tap_in_front = depth_in_front(center_depth, tap_depth);
    let front_reach = mix(center_reach, tap_reach, tap_in_front);
    let across_edge = abs(2.0 * tap_in_front - 1.0);
    return saturate(mix(max(center_reach, tap_reach), front_reach, across_edge) - distance);
}

/// Ahead (xy) and behind (zw). A straight line would blur spinning things outward, and over one
/// sample spacing, a parabola is close enough to the arc.
fn smoothing_offsets(path: SmoothingPath, distance: f32) -> vec4<i32> {
    let along = path.direction * distance;
    let bend = perpendicular(path.direction) * (0.5 * path.curvature * distance * distance);
    return vec4<i32>(round(vec4(bend + along, bend - along)));
}

@fragment
fn smooth_full(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(position.xy);
    let center_color = scene_color(p);
    let tile = neighborhood_tile(p);
    let tile_data = textureLoad(neighbor_max_velocity, tile, 0);
    if length(tile_data.xy) < MIN_BLUR_RADIUS || !in_viewport(p) {
        return center_color;
    }

    let center = textureLoad(prepared, p, 0);
    let dominant = tile_velocity_at(tile_data, tile, p);
    let v_max = dominant.velocity;
    let v_max_length = length(v_max);
    let sample_count = f32(gather_sample_count(v_max_length));
    let path =
        smoothing_path(center, v_max, v_max_length, dominant.curvature, sample_count);
    if path.sample_spacing < MIN_SMOOTHED_SPACING {
        return textureLoad(gathered_blur, p, 0);
    }
    var blurred = vec4(0.0);
    var blurred_weight = 0.0;
    // From static neighbors only: subtracting the sharp color of a bright projectile would leave a
    // dark gap around it. Whatever their depth: leaving out those in front leaves gaps along the
    // edges of bright streaks.
    var added = vec4(0.0);
    var added_weight = 0.0;
    let center_reach = smoothing_reach(center.xy, path.direction, sample_count, FULL_WINDOW);
    let radius = FULL_WINDOW * path.sample_spacing;
    let taps = clamp(i32(radius / 3.0), 2, MAX_FULL_TAPS);
    for (var i = 0; i <= taps; i++) {
        let t = f32(i) / f32(taps);
        // So that the windows of neighboring samples add up evenly, which cancels the noise.
        let fade = 1.0 - 0.5 * t;
        let trapezoid_weight = select(1.0, 0.5, i == 0 || i == taps);
        let window = fade * trapezoid_weight;
        let distance = t * radius;
        let offsets = smoothing_offsets(path, distance);
        let plus = clamp_to_viewport(p + offsets.xy);
        let minus = clamp_to_viewport(p + offsets.zw);
        let blurred_plus = textureLoad(gathered_blur, plus, 0);
        let blurred_minus = textureLoad(gathered_blur, minus, 0);
        let prepared_plus = textureLoad(prepared, plus, 0);
        let prepared_minus = textureLoad(prepared, minus, 0);
        let plus_reach =
            smoothing_reach(prepared_plus.xy, path.direction, sample_count, FULL_WINDOW);
        let plus_weight =
            smoothing_weight(center_reach, plus_reach, center.z, prepared_plus.z, distance);
        let minus_reach =
            smoothing_reach(prepared_minus.xy, path.direction, sample_count, FULL_WINDOW);
        let minus_weight =
            smoothing_weight(center_reach, minus_reach, center.z, prepared_minus.z, distance);
        blurred += (blurred_plus * plus_weight + blurred_minus * minus_weight) * window;
        blurred_weight += (plus_weight + minus_weight) * window;
        // The weaker tap sets the weight of both: at a silhouette, averaging only the outer side,
        // where the blur fades, would make it fainter right next to the object.
        let pair_weight =
            window * min(static_weight(prepared_plus.xy), static_weight(prepared_minus.xy));
        added += (blur_from_neighbor(blurred_plus, scene_color(plus), center_color)
            + blur_from_neighbor(blurred_minus, scene_color(minus), center_color)) * pair_weight;
        added_weight += 2.0 * pair_weight;
    }
    let color = mix(
        blurred / blurred_weight,
        center_color + added / max(added_weight, 1e-6),
        static_weight(center.xy),
    );
    return vec4(max(color.rgb, vec3(0.0)), saturate(color.a));
}

struct SmoothedBlur {
    /// In alpha, how much `layer_over_static` is known.
    @location(0) blurred: vec4<f32>,
    /// Color premultiplied by coverage in alpha, and both by how much they are known.
    @location(1) layer_over_static: vec4<f32>,
}

struct Tap {
    blurred: vec3<f32>,
    foreground_reach: f32,
    velocity: vec2<f32>,
    depth: f32,
    layer_over_static: vec4<f32>,
    static_weight: f32,
}

fn layer_over_static(gathered: vec4<f32>, sharp: vec3<f32>) -> vec4<f32> {
    return vec4(max(gathered.rgb - (1.0 - gathered.a) * sharp, vec3(0.0)), gathered.a);
}

/// Interpolating the reach would let the light of something slow and bright spread, where only some
/// of the four blurred pixels have it in front. Leaving out static pixels, whose alpha is coverage,
/// made nothing better.
fn smallest_reach(q: vec2<i32>, blur_size: vec2<i32>) -> f32 {
    // Not `textureGather`, which WebGL2 does not have.
    let a = q / RES_SCALE;
    let b = min(a + 1, blur_size - 1);
    return min(
        min(textureLoad(gathered_blur, a, 0).a, textureLoad(gathered_blur, b, 0).a),
        min(
            textureLoad(gathered_blur, vec2(a.x, b.y), 0).a,
            textureLoad(gathered_blur, vec2(b.x, a.y), 0).a,
        ),
    );
}

/// Not for taps in front of the center, whose speed `smoothing_weight` already takes into account.
fn foreground_tap_weight(
    tap: Tap,
    center_depth: f32,
    sample_spacing: f32,
    distance: f32,
) -> f32 {
    let reach = tap.foreground_reach * LOW_WINDOW * sample_spacing + MIN_REACH;
    let moving_not_in_front = (1.0 - tap.static_weight) * not_in_front(center_depth, tap.depth);
    return mix(1.0, saturate(reach - distance), moving_not_in_front);
}

/// Interpolating leaves less noise, but mixes the blurs of both surfaces at an edge, which a static
/// center has to tell apart.
fn read_tap(position: vec2<i32>, center_static: bool, blur_size: vec2<i32>) -> Tap {
    let snapped = (position + RES_SCALE / 2) / RES_SCALE * RES_SCALE;
    let nearest = clamp_to_viewport(select(position, snapped, center_static));
    let q = min(nearest, (blur_size - 1) * RES_SCALE);
    let surface = source_prepared(q);
    let uv = (vec2<f32>(q) / f32(RES_SCALE) + 0.5) / vec2<f32>(blur_size);
    let gathered = textureSampleLevel(gathered_blur, linear_sampler, uv, 0.0);
    var tap: Tap;
    tap.blurred = gathered.rgb;
    tap.foreground_reach = smallest_reach(q, blur_size);
    tap.velocity = surface.xy;
    tap.depth = surface.z;
    tap.layer_over_static = layer_over_static(gathered, source_color(q).rgb);
    tap.static_weight = static_weight(surface.xy);
    return tap;
}

@fragment
fn smooth_low(@builtin(position) position: vec4<f32>) -> SmoothedBlur {
    let blur_size = vec2<i32>(textureDimensions(gathered_blur));
    let block = vec2<i32>(position.xy);
    let p = block_pixel(block);
    let gathered = textureLoad(gathered_blur, block, 0);
    let tile = neighborhood_tile(p);
    let tile_data = textureLoad(neighbor_max_velocity, tile, 0);
    if length(tile_data.xy) < MIN_BLUR_RADIUS || !block_near_viewport(block) {
        return SmoothedBlur(vec4(gathered.rgb, 1.0), vec4(0.0));
    }

    let center = source_prepared(p);
    let center_static = static_weight(center.xy);
    let dominant = tile_velocity_at(tile_data, tile, p);
    let v_max = dominant.velocity;
    let v_max_length = length(v_max);
    let sample_count = f32(gather_sample_count(v_max_length));
    let path =
        smoothing_path(center, v_max, v_max_length, dominant.curvature, sample_count);

    var blurred = gathered.rgb;
    var blurred_weight = 1.0;
    var layer = layer_over_static(gathered, source_color(p).rgb) * center_static;
    var layer_weight = center_static;
    if path.sample_spacing >= MIN_SMOOTHED_SPACING {
        let radius = max(LOW_WINDOW * path.sample_spacing, f32(RES_SCALE));
        let center_reach = smoothing_reach(center.xy, path.direction, sample_count, LOW_WINDOW);
        let taps = clamp(i32(ceil(radius / f32(RES_SCALE))), 1, MAX_LOW_TAPS);
        for (var i = 1; i <= taps; i++) {
            let distance = f32(i) / f32(taps) * radius;
            let trapezoid_weight = select(1.0, 0.5, i == taps);
            let offsets = smoothing_offsets(path, distance);
            let plus = read_tap(p + offsets.xy, center_static >= 0.5, blur_size);
            let minus = read_tap(p + offsets.zw, center_static >= 0.5, blur_size);
            let plus_reach =
                smoothing_reach(plus.velocity, path.direction, sample_count, LOW_WINDOW);
            let plus_weight = trapezoid_weight
                * smoothing_weight(center_reach, plus_reach, center.z, plus.depth, distance)
                * foreground_tap_weight(plus, center.z, path.sample_spacing, distance);
            let minus_reach =
                smoothing_reach(minus.velocity, path.direction, sample_count, LOW_WINDOW);
            let minus_weight = trapezoid_weight
                * smoothing_weight(center_reach, minus_reach, center.z, minus.depth, distance)
                * foreground_tap_weight(minus, center.z, path.sample_spacing, distance);
            blurred += plus.blurred * plus_weight + minus.blurred * minus_weight;
            blurred_weight += plus_weight + minus_weight;
            let plus_static = plus.static_weight * not_in_front(center.z, plus.depth);
            let minus_static = minus.static_weight * not_in_front(center.z, minus.depth);
            let pair_weight = trapezoid_weight * min(plus_static, minus_static);
            layer += (plus.layer_over_static + minus.layer_over_static) * pair_weight;
            layer_weight += 2.0 * pair_weight;
        }
    }
    let known = saturate(layer_weight);
    return SmoothedBlur(
        vec4(blurred / blurred_weight, known),
        layer * (known / max(layer_weight, 1e-6)),
    );
}
