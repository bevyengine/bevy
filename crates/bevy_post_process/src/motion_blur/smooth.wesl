//! Smooths the noise that the gather pass leaves. It jitters its samples by up to one stratum along
//! the blur, so averaging neighbors over a stratum integrates the blur between the samples.

import package::motion_blur::{
    bindings::{blur_texture, linear_sampler, neighbor_max_velocity, prepared},
    common::{
        MIN_BLUR_RADIUS, RES_SCALE, SmoothingPath, block_near_viewport, block_pixel,
        clamp_to_viewport, depth_in_front, gather_sample_count, in_viewport, neighborhood_tile,
        not_in_front, perpendicular, scene_color, smoothing_path, source_color, source_prepared,
        static_weight, tile_velocity_at,
    },
};

/// The most taps on each side of the center. It takes many to average out a small bright object
/// that only some of the gather's samples hit.
const FULL_TAPS: i32 = 8;
/// The same below full resolution, where the taps are a blurred pixel apart: enough for the longest
/// blurs.
const LOW_TAPS: i32 = 16;

/// Samples closer together than this, in pixels, leave no noise to smooth.
const MIN_STRATUM: f32 = 1.5;
/// The least that blur is smoothed, in pixels: below full resolution, the grid of the blurred
/// pixels would show otherwise.
const MIN_REACH: f32 = f32(RES_SCALE);

/// The blur added over a static neighbor (its color `blurred` against its own `sharp` color),
/// carried over to a static pixel of color `center`. Darkening is carried over as the fraction of
/// the neighbor's color that was replaced: subtracting a bright neighbor's loss from a dim pixel
/// would push it below black.
fn added_blur(blurred: vec4<f32>, sharp: vec4<f32>, center: vec4<f32>) -> vec4<f32> {
    let difference = blurred - sharp;
    let replaced = saturate(-difference / max(sharp, vec4(1e-4)));
    return select(difference, -replaced * center, difference < vec4(0.0));
}

/// How much a tap tells about the blur added over a static center: only taps that do not move
/// themselves. Taps on other surfaces count too: leaving them out on a wall seen at a grazing angle
/// would smooth one end of a streak but not the other.
fn added_tap_weight(tap_velocity: vec2<f32>, stratum: f32) -> f32 {
    return saturate(1.0 - (length(tap_velocity) - MIN_BLUR_RADIUS) / stratum);
}

/// How far the blur at a pixel can be smoothed to each side along `direction`, in pixels, given the
/// velocity there: as many strata of its own blur as the window spans of the path's, since farther
/// would blur it a second time.
fn smoothing_reach(velocity: vec2<f32>, direction: vec2<f32>, reach_per_radius: f32) -> f32 {
    return abs(dot(velocity, direction)) * reach_per_radius + MIN_REACH;
}

/// How much a tap `distance` pixels away counts, given the `smoothing_reach` at the center and at
/// the tap. Silhouettes are smoothed across too, because the gather already blends both sides. On
/// the same surface, the blur is smoothed as far as the larger reach. Across an edge, only as far
/// as the surface in front does: its blur spreads over what is behind it.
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

/// The two points `distance` pixels ahead (xy) and behind (zw) along a `smoothing_path`, relative
/// to its pixel. A stratum is a small part of the blur, over which the arc is close to a parabola.
fn smoothing_offsets(path: SmoothingPath, distance: f32) -> vec4<i32> {
    let along = path.direction * distance;
    let bend = perpendicular(path.direction) * (0.5 * path.curvature * distance * distance);
    return vec4<i32>(round(vec4(bend + along, bend - along)));
}

/// Smooths the full resolution blur.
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
    let v_max_length = length(dominant.xy);
    let sample_count = f32(gather_sample_count(v_max_length));
    let path = smoothing_path(center, dominant.xy, v_max_length, dominant.z, sample_count);
    if path.stratum < MIN_STRATUM {
        return textureLoad(blur_texture, p, 0);
    }
    var blurred = vec4(0.0);
    var blurred_weight = 0.0;
    // From static neighbors only: subtracting the sharp color of a moving neighbor (a bright
    // projectile) would leave a dark gap around it.
    var added = vec4(0.0);
    var added_weight = 0.0;
    // The window spans a stratum to each side, twice as far as in `smooth_low`. It fades to half,
    // so that windows a stratum apart still add up evenly, which is what cancels the noise.
    let reach_per_radius = 4.0 / sample_count;
    let center_reach = smoothing_reach(center.xy, path.direction, reach_per_radius);
    let taps = clamp(i32(path.stratum / 3.0), 2, FULL_TAPS);
    for (var i = 0; i <= taps; i++) {
        let t = f32(i) / f32(taps);
        // Taps come in mirrored pairs, but the center counts once. The ends count half, as in the
        // trapezoid rule.
        let window = (1.0 - t * 0.5) * select(1.0, 0.5, i == 0 || i == taps);
        let distance = t * path.stratum;
        let offsets = smoothing_offsets(path, distance);
        let plus = clamp_to_viewport(p + offsets.xy);
        let minus = clamp_to_viewport(p + offsets.zw);
        let blurred_plus = textureLoad(blur_texture, plus, 0);
        let blurred_minus = textureLoad(blur_texture, minus, 0);
        let prepared_plus = textureLoad(prepared, plus, 0);
        let prepared_minus = textureLoad(prepared, minus, 0);
        let plus_reach = smoothing_reach(prepared_plus.xy, path.direction, reach_per_radius);
        let plus_weight =
            smoothing_weight(center_reach, plus_reach, center.z, prepared_plus.z, distance);
        let minus_reach = smoothing_reach(prepared_minus.xy, path.direction, reach_per_radius);
        let minus_weight =
            smoothing_weight(center_reach, minus_reach, center.z, prepared_minus.z, distance);
        blurred += (blurred_plus * plus_weight + blurred_minus * minus_weight) * window;
        blurred_weight += (plus_weight + minus_weight) * window;
        // A pair counts only as much as its weaker tap, so that the window stays centered at a
        // silhouette: averaging only the taps on the outer side, where the blur fades, would make
        // it fainter right next to the object.
        let pair_weight = window * min(
            added_tap_weight(prepared_plus.xy, path.stratum),
            added_tap_weight(prepared_minus.xy, path.stratum),
        );
        added += (added_blur(blurred_plus, scene_color(plus), center_color)
            + added_blur(blurred_minus, scene_color(minus), center_color)) * pair_weight;
        added_weight += 2.0 * pair_weight;
    }
    let color = mix(
        blurred / blurred_weight,
        center_color + added / max(added_weight, 1e-6),
        static_weight(center.xy),
    );
    return vec4(max(color.rgb, vec3(0.0)), saturate(color.a));
}

/// The finished blur below full resolution. A moving pixel shows `blurred`. A static one keeps its
/// own full resolution detail under `layer`, which is what is blurred over it.
struct SmoothedBlur {
    /// The blurred color, and in alpha how much `layer` is known: not inside something moving.
    @location(0) blurred: vec4<f32>,
    /// Color, premultiplied by coverage in alpha, and both by how much they are known.
    @location(1) layer: vec4<f32>,
}

/// One tap of the smoothing below full resolution: the blurred color, the velocity and depth of the
/// surface there, and what is blurred over it if it is static, as color premultiplied by coverage
/// in alpha.
struct Tap {
    blurred: vec3<f32>,
    velocity: vec2<f32>,
    depth: f32,
    layer: vec4<f32>,
    static_weight: f32,
}

/// What is blurred over a static pixel, from the gather's output there.
fn layer_from_blur(gathered: vec4<f32>, sharp: vec3<f32>) -> vec4<f32> {
    return vec4(max(gathered.rgb - (1.0 - gathered.a) * sharp, vec3(0.0)), gathered.a);
}

/// With `whole_texel`, reads the nearest blurred pixel instead of interpolating. A static center
/// needs that to tell surfaces apart (see `not_in_front`): halfway between two, the blur is a mix
/// of both. Something moving is blurred anyway, and there interpolating leaves less noise.
fn read_tap(position: vec2<i32>, whole_texel: bool, blur_size: vec2<i32>) -> Tap {
    let snapped = (position + RES_SCALE / 2) / RES_SCALE * RES_SCALE;
    let nearest = clamp_to_viewport(select(position, snapped, whole_texel));
    let q = min(nearest, (blur_size - 1) * RES_SCALE);
    let surface = source_prepared(q);
    let uv = (vec2<f32>(q) / f32(RES_SCALE) + 0.5) / vec2<f32>(blur_size);
    let gathered = textureSampleLevel(blur_texture, linear_sampler, uv, 0.0);
    var tap: Tap;
    tap.blurred = gathered.rgb;
    tap.velocity = surface.xy;
    tap.depth = surface.z;
    tap.layer = layer_from_blur(gathered, source_color(q).rgb);
    tap.static_weight = static_weight(surface.xy);
    return tap;
}

/// Smooths the blur below full resolution, at its own resolution.
@fragment
fn smooth_low(@builtin(position) position: vec4<f32>) -> SmoothedBlur {
    let blur_size = vec2<i32>(textureDimensions(blur_texture));
    let block = vec2<i32>(position.xy);
    let p = block_pixel(block);
    let gathered = textureLoad(blur_texture, block, 0);
    let tile = neighborhood_tile(p);
    let tile_data = textureLoad(neighbor_max_velocity, tile, 0);
    if length(tile_data.xy) < MIN_BLUR_RADIUS || !block_near_viewport(block) {
        return SmoothedBlur(vec4(gathered.rgb, 1.0), vec4(0.0));
    }

    let center = source_prepared(p);
    let center_static = static_weight(center.xy);
    let dominant = tile_velocity_at(tile_data, tile, p);
    let v_max_length = length(dominant.xy);
    let sample_count = f32(gather_sample_count(v_max_length));
    let path = smoothing_path(center, dominant.xy, v_max_length, dominant.z, sample_count);

    // The center tap. The others come in mirrored pairs.
    var blurred = gathered.rgb;
    var blurred_weight = 1.0;
    var layer = layer_from_blur(gathered, source_color(p).rgb) * center_static;
    var layer_weight = center_static;
    // The same without pairing the taps, for when no pair is static on both sides, as next to
    // something moving.
    var unpaired_layer = vec4(0.0);
    var unpaired_weight = 0.0;
    if path.stratum >= MIN_STRATUM {
        // Taps closer than the blurred pixels read the same ones, and taps farther apart skip some,
        // whose noise stays in the image as grain.
        let radius = max(0.5 * path.stratum, f32(RES_SCALE));
        // Half a stratum to each side, like `radius`.
        let reach_per_radius = 2.0 / sample_count;
        let center_reach = smoothing_reach(center.xy, path.direction, reach_per_radius);
        let taps = clamp(i32(ceil(radius / f32(RES_SCALE))), 1, LOW_TAPS);
        for (var i = 1; i <= taps; i++) {
            let distance = f32(i) / f32(taps) * radius;
            // Trapezoid rule: the two ends are one stratum apart, so they share a weight.
            let window = select(1.0, 0.5, i == taps);
            let offsets = smoothing_offsets(path, distance);
            // Not a loop over an array: dynamic indexing can move it to slow memory.
            let plus = read_tap(p + offsets.xy, center_static >= 0.5, blur_size);
            let minus = read_tap(p + offsets.zw, center_static >= 0.5, blur_size);
            let plus_reach = smoothing_reach(plus.velocity, path.direction, reach_per_radius);
            let plus_weight = window
                * smoothing_weight(center_reach, plus_reach, center.z, plus.depth, distance);
            let minus_reach = smoothing_reach(minus.velocity, path.direction, reach_per_radius);
            let minus_weight = window
                * smoothing_weight(center_reach, minus_reach, center.z, minus.depth, distance);
            blurred += plus.blurred * plus_weight + minus.blurred * minus_weight;
            blurred_weight += plus_weight + minus_weight;
            // A pair counts only as much as its weaker tap, so that the window stays centered at a
            // silhouette.
            let plus_static = plus.static_weight * not_in_front(center.z, plus.depth);
            let minus_static = minus.static_weight * not_in_front(center.z, minus.depth);
            let pair_weight = window * min(plus_static, minus_static);
            layer += (plus.layer + minus.layer) * pair_weight;
            layer_weight += 2.0 * pair_weight;
            unpaired_layer += (plus.layer * plus_static + minus.layer * minus_static) * window;
            unpaired_weight += (plus_static + minus_static) * window;
        }
    }
    if layer_weight < 1e-3 {
        layer = unpaired_layer;
        layer_weight = unpaired_weight;
    }
    let known = saturate(layer_weight);
    return SmoothedBlur(
        vec4(blurred / blurred_weight, known),
        layer * (known / max(layer_weight, 1e-6)),
    );
}
