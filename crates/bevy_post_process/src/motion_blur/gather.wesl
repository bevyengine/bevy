//! The reconstruction filter. For each pixel, it samples along two directions: that of the dominant
//! velocity, which finds things that blur over the pixel, and the pixel's own, which finds what its
//! blur uncovers. Samples in front whose path passes over the pixel form a foreground layer. The
//! rest form a background layer, and the two are mixed by how much the foreground covers.
//!
//! Based on:
//! - Guertin, McGuire and Nowrouzezahrai, "A Fast and Stable Feature-Aware Motion Blur Filter" (HPG
//!   2014), and the filter it builds on:
//! - McGuire et al., "A Reconstruction Filter for Plausible Motion Blur" (I3D 2012).
//! - Jimenez, "Next Generation Post Processing in Call of Duty: Advanced Warfare" (SIGGRAPH 2014).

import package::motion_blur::{
    bindings::{cross_neighbor_max_velocity, neighbor_max_velocity, tile_max_velocity, view},
    common::{
        MIN_BLUR_RADIUS, SOURCE_SPACING, TILE_SIZE, block_near_viewport, block_pixel,
        depth_in_front, gather_sample_count, in_viewport, perpendicular, smoothing_path,
        source_color, source_pixel, source_prepared, static_weight, tile_velocity_at,
    },
};

/// How much faster than `MIN_BLUR_RADIUS`, in pixels, a pixel must be for its own velocity to fully
/// set its second sampling direction.
const CENTER_DIRECTION_THRESHOLD: f32 = 1.5;
/// A path that misses the pixel by up to this many pixels passes over it. When the pixels that it
/// can start from are farther apart than that, by up to half of their spacing, or edges would fray.
const HIT_MISS: f32 = max(1.0, 0.5 * f32(SOURCE_SPACING));
/// A path that misses the pixel by this many pixels does not pass over it at all.
const MAX_MISS: f32 = 2.0 * HIT_MISS;
/// The most that a sample counts for passing over the pixel faster than the samples are spread.
/// More would let a single sample stand out as noise.
const MAX_DENSITY: f32 = 4.0;
/// A tile moves uniformly when its slowest pixel moves at least this fraction of the dominant
/// speed, and its fastest pixel in nearly the same direction.
const UNIFORM_SPEED_RATIO: f32 = 0.9;
const UNIFORM_MIN_COS: f32 = 0.98;

/// Whether a blur of radius `radius` reaches distance `t`, with a one pixel transition so that
/// the edge of the blur is antialiased (Jimenez 2014).
fn reaches(t: f32, radius: f32) -> f32 {
    return clamp(radius - t + 1.0, 0.0, 1.0);
}

/// Picks the neighborhood tile for a pixel. Near a tile border, the tile across that border is
/// chosen with a probability that grows as the border gets closer. This trades the blocky
/// discontinuities between tiles for noise (Guertin et al. 2014, section 4.2).
fn jittered_tile(coords: vec2<i32>, noise: f32) -> vec2<i32> {
    let tile_count = vec2<i32>(textureDimensions(neighbor_max_velocity));
    let tile_position = (vec2<f32>(coords) + 0.5) / f32(TILE_SIZE);
    var tile = vec2<i32>(floor(tile_position));
    let in_tile = fract(tile_position);
    let border_distance = min(in_tile, 1.0 - in_tile);
    // Selected as floats: GLSL ES 3.0 (WebGL2) has no component-wise select of integer vectors.
    let toward_border = vec2<i32>(select(vec2(-1.0), vec2(1.0), in_tile > vec2(0.5)));

    let horizontal = border_distance.x < border_distance.y;
    let nearest_border = select(border_distance.y, border_distance.x, horizontal);
    let probability = 0.5 - nearest_border;
    if noise < probability {
        tile += select(vec2(0, toward_border.y), vec2(toward_border.x, 0), horizontal);
    }
    return clamp(tile, vec2(0), tile_count - 1);
}

/// Whether the tiles along the segment `p ± v_max` move uniformly with `v_max`.
fn uniform_motion_along(p: vec2<i32>, v_max: vec2<f32>, v_max_length: f32) -> bool {
    let tile_count = vec2<i32>(textureDimensions(tile_max_velocity));
    // Steps of at most one tile, which can only miss a tile that the segment cuts a corner of.
    let steps = i32(ceil(v_max_length / f32(TILE_SIZE)));
    for (var i = -steps; i <= steps; i++) {
        let position = vec2<f32>(p) + v_max * (f32(i) / f32(steps));
        let tile = clamp(vec2<i32>(floor(position / f32(TILE_SIZE))), vec2(0), tile_count - 1);
        let tile_data = textureLoad(tile_max_velocity, tile, 0);
        if tile_data.z < UNIFORM_SPEED_RATIO * v_max_length
            || dot(tile_data.xy, v_max) < UNIFORM_MIN_COS * length(tile_data.xy) * v_max_length {
            return false;
        }
    }
    return true;
}

/// The blur where everything that the samples can reach moves alike: neither depth nor velocity
/// changes the result there, so it is a plain average.
fn uniform_blur(
    p: vec2<i32>,
    center_color: vec4<f32>,
    neighborhood: vec3<f32>,
    sample_count: u32,
    noise: f32,
) -> vec4<f32> {
    let radius = length(neighborhood.xy);
    let direction = neighborhood.xy / radius;
    var sum = center_color;
    for (var i = 0u; i < sample_count; i++) {
        let t = mix(-1.0, 1.0, (f32(i) + noise) / f32(sample_count));
        let offset = along_path(direction, t * radius, neighborhood.z);
        sum += source_color(source_pixel(p + vec2<i32>(round(offset))));
    }
    return sum / (f32(sample_count) + 1.0);
}

/// Interleaved gradient noise (Jimenez 2014): a cheap per-pixel value in [0, 1) whose 3x3
/// neighborhoods are well distributed.
fn interleaved_gradient_noise(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

/// The fraction of `multiplier * frame / 2^32`: an additive recurrence, which cycles through well
/// spread values over time. In wrapping integers, so that it stays exact for any frame count.
fn frame_offset(multiplier: u32) -> f32 {
    return f32((view.frame_count * multiplier) >> 8u) * (1.0 / 16777216.0);
}

/// Noise in [0, 1) that picks a tile (see `jittered_tile`).
fn tile_noise(p: vec2<f32>) -> f32 {
    // 2^32 times the fraction of the square root of 2.
    return fract(interleaved_gradient_noise(p) + frame_offset(1779033704u));
}

/// Noise in [0, 1) that jitters the samples along the blur.
///
/// The smoothing averages a line of pixels along `direction`, and no single pattern is evenly
/// spread along every line, so one of three is picked by direction. They also vary across the blur,
/// to avoid stripes.
fn sample_noise(p: vec2<f32>, direction: vec2<f32>) -> f32 {
    let d = abs(direction);
    let slope = min(d.x, d.y) / max(max(d.x, d.y), 1e-6);
    let side = select(-1.0, 1.0, direction.x * direction.y > 0.0);
    // By the golden ratio (0.618) from pixel to pixel along the rows or columns, and likewise along
    // the diagonal (0.5 + 0.118).
    let straight = select(vec2(0.5, 0.618034), vec2(0.618034, 0.5), d.x > d.y);
    let diagonal = vec2(0.5, 0.118034 * side);
    // Halfway between those, neither is even. This was found by a search for the most even pattern.
    let between = vec2(0.22, 0.22 * side);
    // Split at 11.25 and 33.75 degrees.
    let step = select(select(diagonal, between, slope < 0.668), straight, slope < 0.199);
    // 2^32 / golden ratio.
    return fract(dot(p, step) + frame_offset(2654435769u));
}

/// The point `distance` pixels (signed) along an arc that starts out along `direction` and turns by
/// `curvature` radians per pixel.
fn along_path(direction: vec2<f32>, distance: f32, curvature: f32) -> vec2<f32> {
    let angle = curvature * distance;
    if abs(angle) < 1e-3 {
        // The parabola that the arc tends to, without dividing by the curvature.
        let bend = 0.5 * curvature * distance * distance;
        return direction * distance + perpendicular(direction) * bend;
    }
    return (direction * sin(angle) + perpendicular(direction) * (1.0 - cos(angle))) / curvature;
}

/// The direction (xy) and curvature (z) of the path of a pixel of `prepared`.
fn sample_path(data: vec4<f32>) -> vec3<f32> {
    var curvature = 0.0;
    @if(VELOCITY_HISTORY) {
        curvature = data.w;
    }
    return vec3(data.xy / max(length(data.xy), 1e-6), curvature);
}

/// How far `q` is, in pixels, from the path through the origin that starts out along `path.xy` and
/// turns by `path.z` radians per pixel, negative on the side of `perpendicular(path.xy)`. That path
/// is a circle of radius `r = 1 / curvature` around `c = r * perpendicular(direction)`, so this is
/// `|q - c| - r` (negated where the curvature is negative), written as `(|q|^2 - 2 dot(q, c)) / (|q
/// - c| + r)` and scaled by the curvature, which holds down to a straight line.
fn arc_miss(path: vec3<f32>, q: vec2<f32>) -> f32 {
    let side = perpendicular(path.xy);
    return (path.z * dot(q, q) - 2.0 * dot(q, side)) / (length(path.z * q - side) + 1.0);
}

/// Something that may be blurred over a pixel: where it is, its `prepared` data, and how far its
/// path misses the pixel (see `arc_miss`).
struct Passing {
    coords: vec2<i32>,
    data: vec4<f32>,
    miss: f32,
}

/// Moves sideways from a point whose path misses pixel `p`, by as much as it misses, to a point
/// whose path should pass over it.
fn move_onto_path(from_point: Passing, p: vec2<i32>) -> Passing {
    let direction = sample_path(from_point.data).xy;
    let sideways = vec2<i32>(round(perpendicular(direction) * from_point.miss));
    var to: Passing;
    to.coords = source_pixel(from_point.coords - sideways);
    to.data = source_prepared(to.coords);
    // Something static there is not what moves over the pixel. Right beside the pixel it would
    // count as the surface the pixel is on, and leave a seam around the object's outline.
    let moving = length(to.data.xy) >= MIN_BLUR_RADIUS;
    to.miss = select(MAX_MISS, arc_miss(sample_path(to.data), vec2<f32>(p - to.coords)), moving);
    return to;
}

/// Whether moving again could help: the path still misses, and there is a path to follow.
fn still_misses(point: Passing) -> bool {
    return abs(point.miss) > HIT_MISS && length(point.data.xy) >= MIN_BLUR_RADIUS;
}

/// The point at or near a sample whose blur may pass over pixel `p`.
///
/// Weighting by how well the sample's velocity aligns with the sampling direction (Guertin et al.
/// 2014) smears bright objects sideways, so this measures how far the sample's path misses the
/// pixel. Motion varies across something turning, so a sample that misses is moved sideways to a
/// point that might not. Accepting near misses instead would put a fringe around the object.
fn find_passing(
    sample_coords: vec2<i32>,
    sample_data: vec4<f32>,
    can_reach: bool,
    p: vec2<i32>,
    center_static: bool,
) -> Passing {
    let miss = arc_miss(sample_path(sample_data), vec2<f32>(p - sample_coords));
    var passing = Passing(sample_coords, sample_data, miss);
    if still_misses(passing) && can_reach {
        passing = move_onto_path(passing, p);
        // Tumbling things need more moves, to not leave notches in the edge of the blur where it
        // fades out over a static background. Nested, because a loop here slows down every pixel.
        // Without curves, more moves only lead farther astray.
        @if(VELOCITY_HISTORY) {
            if center_static && still_misses(passing) {
                passing = move_onto_path(passing, p);
                if still_misses(passing) {
                    passing = move_onto_path(passing, p);
                }
            }
        }
    }
    return passing;
}

/// The integral of `1 / max(|x|, width)^2` from 0 to `x`.
fn nearness_integral(x: f32, width: f32) -> f32 {
    let d = abs(x);
    return sign(x) * select(2.0 / width - 1.0 / max(d, width), d / (width * width), d < width);
}

/// How near to the pixel something at `distance` is, as the inverse square of the distance,
/// averaged over its motion by `radius` to both sides. Without that, something static would count
/// for more than what passes right over the pixel. A sample stands for everything within `width` of
/// it.
fn mean_nearness(distance: f32, radius: f32, width: f32) -> f32 {
    let ahead = nearness_integral(distance + radius, width);
    let behind = nearness_integral(distance - radius, width);
    return (ahead - behind) / (2.0 * radius);
}

/// The output of the pass. Below full resolution, alpha carries how much of the pixel is covered by
/// something in front blurred over it, from which the smoothing separates that from a static
/// pixel's own color. That leaves no room for the color's own alpha, so cameras with a
/// transparent clear color use full resolution.
fn gathered(color: vec4<f32>, coverage: f32) -> vec4<f32> {
    @if(HALF_RESOLUTION || QUARTER_RESOLUTION) {
        return vec4(color.rgb, coverage);
    }
    return color;
}

/// A second direction to sample along, and how far.
struct CenterSampling {
    direction: vec2<f32>,
    extent: f32,
    curvature: f32,
}

/// The second sampling direction (Guertin et al. 2014, section 4.1): the pixel's own velocity, or
/// for a nearly static pixel, the largest one nearby that crosses the dominant velocity.
fn center_sampling(
    center: vec4<f32>,
    center_moving: f32,
    neighborhood: vec3<f32>,
    across: vec3<f32>,
) -> CenterSampling {
    let v_max_length = length(neighborhood.xy);
    let across_length = length(across.xy);
    let has_across = across_length >= MIN_BLUR_RADIUS;
    let center_length = max(length(center.xy), MIN_BLUR_RADIUS);

    // For a static pixel.
    let nearby = select(neighborhood, across, has_across);
    let nearby_length = select(v_max_length, across_length, has_across);
    var direction = nearby.xy / nearby_length;
    var curvature = nearby.z;
    // Point it the way the center moves, so that mixing the two does not cancel out.
    if dot(direction, center.xy) < 0.0 {
        direction = -direction;
        curvature = -curvature;
    }
    @if(VELOCITY_HISTORY) {
        curvature = select(curvature, center.w, center_moving > 0.5);
    }

    var sampling: CenterSampling;
    sampling.direction = normalize(mix(direction, center.xy / center_length, center_moving));
    sampling.curvature = curvature;
    // A moving pixel's samples cover its own blur: spread over a much faster neighbor's, few would
    // land within its reach.
    sampling.extent = mix(nearby_length, min(center_length, v_max_length), center_moving);
    return sampling;
}

@fragment
fn gather(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    var p = vec2<i32>(position.xy);
    var outside = !in_viewport(p);
    @if(HALF_RESOLUTION || QUARTER_RESOLUTION) {
        outside = !block_near_viewport(p);
        p = block_pixel(p);
    }
    let center_color = source_color(p);
    if outside {
        return gathered(center_color, 0.0);
    }

    // Below full resolution, index the noise by the blurred pixel: skipping texels would lose how
    // evenly it is spread.
    let tile = jittered_tile(p, tile_noise(floor(position.xy)));
    let neighborhood = tile_velocity_at(textureLoad(neighbor_max_velocity, tile, 0), tile, p);
    let v_max = neighborhood.xy;
    let v_max_length = length(v_max);
    if v_max_length < MIN_BLUR_RADIUS {
        return gathered(center_color, 0.0);
    }

    var sample_count = gather_sample_count(v_max_length);
    let center = source_prepared(p);
    let smoothing = smoothing_path(center, v_max, v_max_length, neighborhood.z, f32(sample_count));
    let noise = sample_noise(floor(position.xy), smoothing.direction);

    if uniform_motion_along(p, v_max, v_max_length) {
        @if(QUARTER_RESOLUTION) {
            // See `background_color` below. A slow camera moves the whole screen like this.
            let detail = static_weight(v_max);
            if detail == 1.0 {
                return gathered(center_color, 0.0);
            }
            let blur = uniform_blur(p, center_color, neighborhood, sample_count, noise);
            return gathered(mix(blur, center_color, detail), 1.0 - detail);
        }
        return gathered(uniform_blur(p, center_color, neighborhood, sample_count, noise), 1.0);
    }

    let center_length = max(length(center.xy), MIN_BLUR_RADIUS);
    let center_moving = saturate((center_length - MIN_BLUR_RADIUS) / CENTER_DIRECTION_THRESHOLD);
    let center_static = center_moving < 0.5;
    // Noise shows most where blur fades out over a static background, so take twice the samples
    // there. The smoothing still spans the intervals of the usual count.
    if center_static {
        sample_count *= 2u;
    }
    // Each direction's samples are stratified: one at a random offset in each of `strata` equal
    // intervals. That treats both sides of the pixel alike, so the blur fades evenly across a
    // silhouette. The two directions are half an interval apart, so where they are the same,
    // together they are evenly spaced samples of twice as many intervals.
    let strata = 0.5 * f32(sample_count);
    let offsets = vec2(noise, fract(noise + 0.5));

    let dominant_direction = v_max / v_max_length;
    let across = tile_velocity_at(textureLoad(cross_neighbor_max_velocity, tile, 0), tile, p);
    let own = center_sampling(center, center_moving, neighborhood, across);
    let center_path = sample_path(center);

    // The foreground layer is the samples in front whose blur passes over the pixel, and covers it
    // by the fraction that do (Jimenez 2014). The rest is the background layer, normalized
    // separately: normalizing both together makes silhouettes jump.
    var foreground_sum = vec4(0.0);
    var foreground_weight = 0.0;
    // Along the dominant direction (x) and the center's (y).
    var foreground_coverage = vec2(0.0);
    // The center only fills in when no sample reaches the pixel. As a full sample, it would make a
    // moving object stronger inside its silhouette than outside.
    var background_sum = center_color * 1e-3;
    var background_weight = 1e-3;
    // What is hidden behind the center is filled in from beside it. Weighted by the inverse square
    // of the distance, the samples beyond an edge at distance `d` add up to `1 / d`, which
    // interpolates linearly between the edges on both sides. This only sets its color, not how much
    // shows through.
    var hidden_sum = vec4(0.0);
    var hidden_nearness = 0.0;
    var hidden_weight = 0.0;

    for (var i = 0u; i < sample_count; i++) {
        // Alternate between the dominant direction and the center's.
        let along_center = (i & 1u) == 1u;
        let t = mix(-1.0, 1.0, (f32(i / 2u) + select(offsets.x, offsets.y, along_center)) / strata);
        let direction = select(dominant_direction, own.direction, along_center);
        let extent = select(v_max_length, own.extent, along_center);
        let curvature = select(neighborhood.z, own.curvature, along_center);
        let sample_distance = abs(t) * extent;
        let offset = along_path(direction, t * extent, curvature);
        let sample_coords = source_pixel(p + vec2<i32>(round(offset)));
        let sample_data = source_prepared(sample_coords);
        let sample_length = max(length(sample_data.xy), MIN_BLUR_RADIUS);
        let sample_color = source_color(sample_coords);

        let can_reach = sample_distance <= sample_length + 1.0;
        let passing = find_passing(sample_coords, sample_data, can_reach, p, center_static);
        var passing_color = sample_color;
        var passing_distance = sample_distance;
        if any(passing.coords != sample_coords) {
            passing_color = source_color(passing.coords);
            passing_distance = length(vec2<f32>(p - passing.coords));
        }
        let passing_length = max(length(passing.data.xy), MIN_BLUR_RADIUS);

        // A point covers each pixel for `1 / (2 passing_length)` of the exposure, while samples are
        // spread over `2 extent`, so weight by their ratio. Static samples keep
        // a weight of one: they are the surface beside the pixel.
        let passing_moving = saturate(passing_length - MIN_BLUR_RADIUS);
        let density = mix(1.0, min(extent / passing_length, MAX_DENSITY), passing_moving);
        let hits = saturate((MAX_MISS - abs(passing.miss)) / HIT_MISS);
        let passes = reaches(passing_distance, passing_length) * hits * density;
        // At the same depth, a sample is half in front and half behind. That is the center's own
        // surface, so its half in front belongs to the background layer. As coverage, it would
        // dilute what is really in front.
        let in_front = depth_in_front(center.z, passing.data.z);
        let half_in_front = min(in_front, 1.0 - in_front);
        let front = (in_front - half_in_front) * passes;
        let beside = half_in_front * passes * center_moving;

        // A sample behind shows through only where the center's own path crosses it: something
        // spinning does not uncover what is behind it.
        let is_behind = 1.0 - depth_in_front(center.z, sample_data.z);
        let center_miss = abs(arc_miss(center_path, vec2<f32>(sample_coords - p)));
        let uncovers = saturate(2.0 - center_miss / (1.0 + 0.1 * sample_distance));
        let on_center_path = mix(1.0, uncovers, center_moving);
        let alignment = abs(dot(own.direction, direction)) * center_moving;
        let shows_behind =
            is_behind * reaches(sample_distance, center_length) * alignment * on_center_path;
        // Samples at the same depth hide nothing. And the center only uncovers what it moves
        // relative to. Squared, because the sides of something that spins also move a little
        // relative to each other.
        let relative = sample_data.xy - center.xy;
        let uncovered = saturate(dot(relative, relative) / (center_length * center_length));
        let hidden = shows_behind * saturate(2.0 - 1.0 / max(is_behind, 0.5)) * uncovered;
        let spacing = max(extent / strata, 1.0);
        let nearness = hidden * mean_nearness(sample_distance, sample_length, spacing);

        foreground_sum += passing_color * front;
        foreground_weight += front;
        foreground_coverage += select(vec2(front, 0.0), vec2(0.0, front), along_center);
        hidden_sum += sample_color * nearness;
        hidden_nearness += nearness;
        hidden_weight += hidden;
        background_sum += sample_color * (shows_behind - hidden) + passing_color * beside;
        background_weight += shows_behind - hidden + beside;
    }
    background_sum += hidden_sum * (hidden_weight / max(hidden_nearness, 1e-12));
    background_weight += hidden_weight;

    // Something is only found along the direction that it moves in, so take the larger coverage:
    // averaging would halve it outside silhouettes. Where both directions sample alike, average
    // them instead, for less noise.
    let same_samples = smoothstep(0.95, 1.0, abs(dot(dominant_direction, own.direction)))
        * smoothstep(0.5, 1.0, own.extent / v_max_length);
    let coverage = min(mix(
        max(foreground_coverage.x, foreground_coverage.y),
        0.5 * (foreground_coverage.x + foreground_coverage.y),
        same_samples,
    ) / strata, 1.0);
    let foreground_color = foreground_sum / max(foreground_weight, 1e-6);
    var background_color = background_sum / background_weight;
    @if(QUARTER_RESOLUTION) {
        // The upsampling shows slow pixels in full detail. Leaving their own blur in here would add
        // it to that, as if it was something else passing over them.
        background_color = mix(background_color, center_color, static_weight(center.xy));
    }
    let color = mix(background_color, foreground_color, coverage);
    return gathered(color, coverage);
}
