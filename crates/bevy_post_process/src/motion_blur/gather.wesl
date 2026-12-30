//! The reconstruction filter that blurs the image, based on:
//! - Guertin et al. 2014, "A Fast and Stable Feature-Aware Motion Blur Filter"
//!   https://casual-effects.com/research/Guertin2014MotionBlur/index.html
//! - McGuire et al. 2012, "A Reconstruction Filter for Plausible Motion Blur"
//!   https://casual-effects.com/research/McGuire2012Blur/index.html
//! - Jimenez 2014, "Next Generation Post Processing in Call of Duty: Advanced Warfare"
//!   https://www.iryoku.com/next-generation-post-processing-in-call-of-duty-advanced-warfare/

import package::motion_blur::{
    bindings::{
        cross_neighbor_max_velocity, neighbor_max_velocity, previous_view, settings,
        tile_max_velocity, view,
    },
    common::{
        CurvedVelocity, MIN_BLUR_RADIUS, SOFT_DEPTH_EXTENT, SOURCE_SPACING, TILE_SIZE,
        block_near_viewport, block_pixel, cross_2d, depth_in_front, encode_depth,
        gather_sample_count, half_exposure, in_viewport, kept_camera_motion, orthographic_height,
        perpendicular, screen_position, shorten_motion, smoothing_path, source_color, source_pixel,
        source_prepared, static_weight, tile_velocity_at, view_depth_encoding, view_position,
        viewport_bounds,
    },
};

/// In pixels. The value that Guertin et al. 2014 use.
const CENTER_DIRECTION_THRESHOLD: f32 = 1.5;
/// In pixels. At least half of the spacing between the pixels that a path can start from, or edges
/// would fray.
const FULL_HIT_DISTANCE: f32 = max(1.0, 0.5 * f32(SOURCE_SPACING));
const MAX_HIT_DISTANCE: f32 = 2.0 * FULL_HIT_DISTANCE;
/// Without a limit, the few samples that hit something slow next to something fast make its edges
/// look like a comb.
const MAX_DENSITY: f32 = 4.0;
/// Without a minimum, a fast background that turns a little counts as crossing itself.
const MIN_CROSSING_SIN: f32 = 0.1;
const UNIFORM_MIN_SPEED_RATIO: f32 = 0.9;
const UNIFORM_MIN_COS: f32 = 0.98;

/// In the units of `height_above`. With perspective, neighboring `f16` depths are up to 0.001 of
/// the depth apart. Much larger heights leave a bright line where something touches the ground.
const MAX_LYING_HEIGHT: f32 = 0.0025;
const MIN_STANDING_HEIGHT: f32 = 0.01;
const MAX_GROUND_BEND: f32 = 0.003;
/// A fraction of the velocity. More than zero, because the velocity is along a curved path, while
/// the camera's motion is the straight line across the last frame.
const MAX_STATIC_ERROR: f32 = 0.15;

fn blur_reaches(distance: f32, radius: f32) -> f32 {
    // From Jimenez 2014.
    return clamp(radius - distance + 1.0, 0.0, 1.0);
}

/// Hides the edges of tiles (Guertin et al. 2014, section 4.2).
/// The padding in `scatter_vertex` must cover how far this can go: one tile.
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

fn uniform_motion_along(p: vec2<i32>, v_max: vec2<f32>, v_max_length: f32) -> bool {
    let tile_count = vec2<i32>(textureDimensions(tile_max_velocity));
    let steps = i32(ceil(v_max_length / f32(TILE_SIZE)));
    for (var i = -steps; i <= steps; i++) {
        let position = vec2<f32>(p) + v_max * (f32(i) / f32(steps));
        let tile = clamp(vec2<i32>(floor(position / f32(TILE_SIZE))), vec2(0), tile_count - 1);
        let tile_data = textureLoad(tile_max_velocity, tile, 0);
        if tile_data.z < UNIFORM_MIN_SPEED_RATIO * v_max_length
            || dot(tile_data.xy, v_max) < UNIFORM_MIN_COS * length(tile_data.xy) * v_max_length {
            return false;
        }
    }
    return true;
}

/// Faster, and enough where everything moves alike (Jimenez 2014).
fn uniform_blur(
    p: vec2<i32>,
    center_color: vec4<f32>,
    neighborhood: CurvedVelocity,
    sample_count: u32,
    noise: f32,
) -> vec4<f32> {
    let radius = length(neighborhood.velocity);
    let direction = neighborhood.velocity / radius;
    var sum = center_color;
    for (var i = 0u; i < sample_count; i++) {
        let t = mix(-1.0, 1.0, (f32(i) + noise) / f32(sample_count));
        let offset = arc_offset(direction, t * radius, neighborhood.curvature);
        sum += source_color(source_pixel(p + vec2<i32>(round(offset))));
    }
    return sum / (f32(sample_count) + 1.0);
}

/// From Jimenez 2014.
fn interleaved_gradient_noise(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

/// `fract(frame_count * multiplier / 2^32)`, but exact for any frame count.
fn additive_recurrence(multiplier: u32) -> f32 {
    return f32((view.frame_count * multiplier) >> 8u) * (1.0 / 16777216.0);
}

fn tile_noise(p: vec2<f32>) -> f32 {
    // 2^32 times the fraction of the square root of 2.
    return fract(interleaved_gradient_noise(p) + additive_recurrence(1779033704u));
}

const TAN_22_5_DEGREES: f32 = 0.414;

/// No single pattern is even along every line that the smoothing averages. With interleaved
/// gradient noise or blue noise, streaks remain in the blur of spinning things.
fn sample_noise(p: vec2<f32>, direction: vec2<f32>) -> f32 {
    let d = abs(direction);
    let slope = min(d.x, d.y) / max(max(d.x, d.y), 1e-6);
    let side = select(-1.0, 1.0, direction.x * direction.y > 0.0);
    // Steps by the golden ratio (0.618) from pixel to pixel along the rows or columns, or along the
    // diagonal (0.5 + 0.118). The steps of 0.5 across those avoid stripes.
    let straight = select(vec2(0.5, 0.618034), vec2(0.618034, 0.5), d.x > d.y);
    let diagonal = vec2(0.5, 0.118034 * side);
    let step = select(diagonal, straight, slope < TAN_22_5_DEGREES);
    // 2^32 / golden ratio.
    return fract(dot(p, step) + additive_recurrence(2654435769u));
}

fn arc_offset(direction: vec2<f32>, distance: f32, curvature: f32) -> vec2<f32> {
    let angle = curvature * distance;
    if abs(angle) < 1e-3 {
        let bend = 0.5 * curvature * distance * distance;
        return direction * distance + perpendicular(direction) * bend;
    }
    return (direction * sin(angle) + perpendicular(direction) * (1.0 - cos(angle))) / curvature;
}

struct Arc {
    direction: vec2<f32>,
    curvature: f32,
}

fn arc_from_prepared(data: vec4<f32>) -> Arc {
    var curvature = 0.0;
    @if(VELOCITY_HISTORY) {
        curvature = data.w;
    }
    return Arc(data.xy / max(length(data.xy), 1e-6), curvature);
}

/// Negative on the side of `perpendicular(direction)`. The arc is on a circle of radius `r = 1 /
/// curvature` around `c = r * perpendicular(direction)`, so this is `|q - c| - r`, written as
/// `(|q|^2 - 2 dot(q, c)) / (|q - c| + r)` and scaled by the curvature, to also hold for a straight
/// line.
fn signed_arc_distance(arc: Arc, q: vec2<f32>) -> f32 {
    let side = perpendicular(arc.direction);
    let curvature = arc.curvature;
    return (curvature * dot(q, q) - 2.0 * dot(q, side)) / (length(curvature * q - side) + 1.0);
}

struct Passing {
    coords: vec2<i32>,
    data: vec4<f32>,
    signed_miss: f32,
}

fn move_sideways_by_miss(from_point: Passing, p: vec2<i32>) -> Passing {
    let direction = arc_from_prepared(from_point.data).direction;
    let sideways = vec2<i32>(round(perpendicular(direction) * from_point.signed_miss));
    var to: Passing;
    to.coords = source_pixel(from_point.coords - sideways);
    to.data = source_prepared(to.coords);
    to.signed_miss = signed_arc_distance(arc_from_prepared(to.data), vec2<f32>(p - to.coords));
    return to;
}

fn moves_but_misses(point: Passing) -> bool {
    return abs(point.signed_miss) > FULL_HIT_DISTANCE && length(point.data.xy) >= MIN_BLUR_RADIUS;
}

/// Weighting by how well a sample's velocity aligns with the sampling direction, like Guertin et
/// al. 2014, smears bright objects sideways.
///
/// On something turning, a point beside a sample can pass through the pixel when the sample misses.
/// Accepting near misses instead puts a fringe several pixels wide around the rims of wheels.
fn find_passing(
    sample_coords: vec2<i32>,
    sample_data: vec4<f32>,
    can_reach: bool,
    p: vec2<i32>,
    center_static: bool,
) -> Passing {
    let signed_miss =
        signed_arc_distance(arc_from_prepared(sample_data), vec2<f32>(p - sample_coords));
    var passing = Passing(sample_coords, sample_data, signed_miss);
    if moves_but_misses(passing) && can_reach {
        passing = move_sideways_by_miss(passing, p);
        // With fewer moves, tumbling things leave notches in the edge of their blur over a static
        // background. Nested, because a loop here slows down every pixel. Without curves, more
        // moves only lead farther astray.
        @if(VELOCITY_HISTORY) {
            if center_static && moves_but_misses(passing) {
                passing = move_sideways_by_miss(passing, p);
                if moves_but_misses(passing) {
                    passing = move_sideways_by_miss(passing, p);
                }
            }
        }
    }
    return passing;
}

/// A static plane, such as a road. Just below a car, it is nearer to the camera than the car is, so
/// by depth alone, it would blur over the car's lower edge.
struct Ground {
    planar_depth_at_center: f32,
    planar_depth_gradient: vec2<f32>,
    center_is_ground: f32,
    center_slides_over_ground: f32,
}

fn inverse_orthographic_height() -> f32 {
    let height = encode_depth(orthographic_height());
    return select(0.0, 1.0 / height, height > 0.0);
}

/// Changes linearly across the screen on a plane.
fn planar_depth(depth: f32, inverse_height: f32) -> f32 {
    return select(1.0 / max(depth, 1e-12), depth * inverse_height, inverse_height > 0.0);
}

/// A fraction of the depth of the ground, or of `orthographic_height`.
fn height_above(ground: Ground, offset: vec2<f32>, depth: f32, inverse_height: f32) -> f32 {
    let ground_planar_depth =
        ground.planar_depth_at_center + dot(offset, ground.planar_depth_gradient);
    // With perspective, `ground_planar_depth` is negative past the horizon, where everything is in
    // front of the ground.
    return select(
        1.0 - depth * ground_planar_depth,
        ground_planar_depth - depth * inverse_height,
        inverse_height > 0.0,
    );
}

fn stands_on_ground(height: f32) -> f32 {
    return saturate((height - MAX_LYING_HEIGHT) / (MIN_STANDING_HEIGHT - MAX_LYING_HEIGHT));
}

/// Zero from the height where `depth_in_front` counts something as fully in front.
fn is_ground(height: f32) -> f32 {
    return saturate(2.0 - abs(height) / (0.25 * SOFT_DEPTH_EXTENT));
}

/// Without this, things would show through the flat side of something that swings or slides past
/// them.
fn is_static_in_world(pixel: vec2<f32>, data: vec4<f32>) -> f32 {
    let position = view_position(pixel, data.z / view_depth_encoding().scale);
    let last_from_world = previous_view.view_from_world;
    let in_world = vec4((view.world_from_view * vec4(position, 0.0)).xyz, 0.0);
    let camera_translation = (last_from_world * vec4(view.world_position, 1.0)).xyz;
    // With this frame's projection, so that jitter cancels out.
    let last_if_only_rotated = (last_from_world * in_world).xyz;
    let last = screen_position(last_if_only_rotated + camera_translation);
    let motion = pixel - last.pixel;
    let rotation = pixel - screen_position(last_if_only_rotated).pixel;
    let kept = kept_camera_motion(rotation, motion - rotation);
    let velocity = shorten_motion(motion, kept) * half_exposure();
    let max_radius = settings.max_blur * view.viewport.z;
    let limited = velocity * min(max_radius / max(length(velocity), 1e-6), 1.0);
    let error = length(data.xy - limited) / max(length(data.xy), MIN_BLUR_RADIUS);
    return saturate(2.0 - error / MAX_STATIC_ERROR);
}

fn ground_toward(
    p: vec2<i32>,
    center: vec4<f32>,
    direction: vec2<f32>,
    extent: f32,
    inverse_height: f32,
) -> Ground {
    // Kept in the viewport, because the ground under something close to the camera is often near
    // the bottom of the screen.
    let bounds = vec4<f32>(viewport_bounds());
    let position = vec2<f32>(p);
    let room = select(bounds.zw - 1.0 - position, position - bounds.xy, direction < vec2(0.0))
        / max(abs(direction), vec2(1e-6));
    let farthest = min(max(1.5 * extent, 6.0 * f32(SOURCE_SPACING)), min(room.x, room.y));

    let none = Ground(0.0, vec2(0.0), 0.0, 0.0);
    var ground = none;
    let near = source_pixel(p + vec2<i32>(round(0.5 * farthest * direction)));
    let near_data = source_prepared(near);
    if length(near_data.xy) < MIN_BLUR_RADIUS {
        return none;
    }
    let middle = source_pixel(p + vec2<i32>(round(0.75 * farthest * direction)));
    let far = source_pixel(p + vec2<i32>(round(farthest * direction)));
    let middle_data = source_prepared(middle);
    let far_data = source_prepared(far);
    let near_distance = dot(vec2<f32>(near - p), direction);
    let middle_distance = dot(vec2<f32>(middle - p), direction);
    let far_distance = dot(vec2<f32>(far - p), direction);
    if far_distance - near_distance < 2.0
        || min(length(middle_data.xy), length(far_data.xy)) < MIN_BLUR_RADIUS {
        return none;
    }
    let near_depth = planar_depth(near_data.z, inverse_height);
    let far_depth = planar_depth(far_data.z, inverse_height);
    let slope = (far_depth - near_depth) / (far_distance - near_distance);
    ground.planar_depth_gradient = slope * direction;
    ground.planar_depth_at_center = near_depth - slope * near_distance;

    let bend = height_above(ground, middle_distance * direction, middle_data.z, inverse_height);
    let flatness = saturate(2.0 - abs(bend) / MAX_GROUND_BEND);
    let center_height = height_above(ground, vec2(0.0), center.z, inverse_height);
    ground.center_is_ground = flatness * is_ground(center_height);
    if flatness * max(ground.center_is_ground, stands_on_ground(center_height)) <= 0.0 {
        return none;
    }

    let ground_static = min(
        is_static_in_world(vec2<f32>(near) + 0.5, near_data),
        is_static_in_world(vec2<f32>(far) + 0.5, far_data),
    );
    ground.center_is_ground *= ground_static;
    let relative = near_data.xy - center.xy;
    let slides = saturate(dot(relative, relative) / dot(near_data.xy, near_data.xy));
    ground.center_slides_over_ground =
        flatness * ground_static * slides * stands_on_ground(center_height);
    return ground;
}

fn find_ground(
    p: vec2<i32>,
    center: vec4<f32>,
    direction: vec2<f32>,
    extent: f32,
    inverse_height: f32,
) -> Ground {
    let ahead = ground_toward(p, center, direction, extent, inverse_height);
    let ahead_weight = max(ahead.center_is_ground, ahead.center_slides_over_ground);
    if ahead_weight >= 1.0 {
        return ahead;
    }
    let behind = ground_toward(p, center, -direction, extent, inverse_height);
    if ahead_weight >= max(behind.center_is_ground, behind.center_slides_over_ground) {
        return ahead;
    }
    return behind;
}

/// A fraction of the smoothing window. Something slow in front of a fast background would grow if
/// its blur was smoothed as far as the background's. By its share of the light and not of the area,
/// because even a trace of something bright can outshine everything else.
fn foreground_reach(
    relative_speed: f32,
    coverage: f32,
    foreground_color: vec3<f32>,
    color: vec3<f32>,
) -> f32 {
    let luma = vec3(0.2126, 0.7152, 0.0722);
    let light = saturate(coverage * dot(foreground_color, luma) / max(dot(color, luma), 1e-6));
    return mix(1.0, saturate(relative_speed), light);
}

/// Below full resolution, alpha is the coverage of what is blurred over a static pixel, and
/// `foreground_reach` on a moving one.
fn gathered(color: vec4<f32>, smoothing_data: f32) -> vec4<f32> {
    @if(HALF_RESOLUTION || QUARTER_RESOLUTION) {
        return vec4(color.rgb, smoothing_data);
    }
    return color;
}

struct Sampling {
    direction: vec2<f32>,
    extent: f32,
    curvature: f32,
}

/// The second sampling direction of Guertin et al. 2014, section 4.1, with `across` in place of the
/// perpendicular that they guess for static pixels.
fn center_sampling(
    center: vec4<f32>,
    center_moving: f32,
    neighborhood: CurvedVelocity,
    across: CurvedVelocity,
) -> Sampling {
    let v_max_length = length(neighborhood.velocity);
    let center_length = max(length(center.xy), MIN_BLUR_RADIUS);

    var nearby = neighborhood;
    if length(across.velocity) >= MIN_BLUR_RADIUS {
        nearby = across;
    }
    let nearby_length = length(nearby.velocity);
    var direction = nearby.velocity / nearby_length;
    var curvature = nearby.curvature;
    // Mixing opposite directions would cancel out.
    if dot(direction, center.xy) < 0.0 {
        direction = -direction;
        curvature = -curvature;
    }
    @if(VELOCITY_HISTORY) {
        curvature = select(curvature, center.w, center_moving > 0.5);
    }

    var sampling: Sampling;
    sampling.direction = normalize(mix(direction, center.xy / center_length, center_moving));
    sampling.curvature = curvature;
    // Spread over a much faster neighbor's blur, few samples would land within the center's reach.
    sampling.extent = mix(nearby_length, min(center_length, v_max_length), center_moving);
    return sampling;
}

fn crosses(v_max: vec2<f32>, across: vec2<f32>) -> bool {
    let area = cross_2d(v_max, across);
    return area * area
        > MIN_CROSSING_SIN * MIN_CROSSING_SIN * dot(v_max, v_max) * dot(across, across);
}

fn same_sampling(dominant: Sampling, own: Sampling) -> f32 {
    return smoothstep(0.95, 1.0, abs(dot(dominant.direction, own.direction)))
        * smoothstep(0.5, 1.0, own.extent / dominant.extent);
}

/// Where a fast background shows, sampling along its velocity twice would cut off the blur of
/// slower things that move another way at their silhouettes. Replaces the dominant velocity and not
/// the pixel's own, whose curvature is more exact than that of a tile.
fn replace_dominant_with_across(
    dominant: Sampling,
    own: Sampling,
    across: CurvedVelocity,
    center_moving: f32,
    dither: f32,
) -> bool {
    let across_length = length(across.velocity);
    if across_length < MIN_BLUR_RADIUS {
        return false;
    }
    let crossing_sin = abs(cross_2d(own.direction, across.velocity)) / across_length;
    let crossing = smoothstep(MIN_CROSSING_SIN, 3.0 * MIN_CROSSING_SIN, crossing_sin);
    return dither < same_sampling(dominant, own) * center_moving * crossing;
}

/// At quarter resolution, the upsampling shows slow pixels in full detail, and would add their own
/// blur to that as if something else passed over them.
fn without_slow_blur(blur: vec4<f32>, center_color: vec4<f32>, velocity: vec2<f32>) -> vec4<f32> {
    @if(QUARTER_RESOLUTION) {
        return mix(blur, center_color, static_weight(velocity));
    }
    return blur;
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

    // Not `p`, which skips texels, so the noise would be spread less evenly.
    let tile_jitter = tile_noise(floor(position.xy));
    let tile = jittered_tile(p, tile_jitter);
    let neighborhood = tile_velocity_at(textureLoad(neighbor_max_velocity, tile, 0), tile, p);
    let v_max = neighborhood.velocity;
    let v_max_length = length(v_max);
    if v_max_length < MIN_BLUR_RADIUS {
        return gathered(center_color, 0.0);
    }

    var sample_count = gather_sample_count(v_max_length);
    let center = source_prepared(p);
    let smoothing =
        smoothing_path(center, v_max, v_max_length, neighborhood.curvature, f32(sample_count));
    let noise = sample_noise(floor(position.xy), smoothing.direction);

    let across_tile = textureLoad(cross_neighbor_max_velocity, tile, 0);
    if !crosses(v_max, across_tile.xy) && uniform_motion_along(p, v_max, v_max_length) {
        @if(QUARTER_RESOLUTION) {
            let v_max_static = static_weight(v_max);
            if v_max_static == 1.0 {
                return gathered(center_color, 0.0);
            }
            let blur = uniform_blur(p, center_color, neighborhood, sample_count, noise);
            return gathered(without_slow_blur(blur, center_color, v_max), 1.0 - v_max_static);
        }
        return gathered(uniform_blur(p, center_color, neighborhood, sample_count, noise), 1.0);
    }

    let center_length = max(length(center.xy), MIN_BLUR_RADIUS);
    let center_moving = saturate((center_length - MIN_BLUR_RADIUS) / CENTER_DIRECTION_THRESHOLD);
    let across = tile_velocity_at(across_tile, tile, p);
    let own = center_sampling(center, center_moving, neighborhood, across);
    var dominant = Sampling(v_max / v_max_length, v_max_length, neighborhood.curvature);
    if replace_dominant_with_across(dominant, own, across, center_moving, tile_jitter) {
        let across_length = length(across.velocity);
        dominant = Sampling(across.velocity / across_length, across_length, across.curvature);
    }

    let center_static = center_moving < 0.5;
    // Noise shows most where blur fades out over a static background. Not in `gather_sample_count`,
    // because that also sets how far the smoothing reaches.
    if center_static {
        sample_count *= 2u;
    }
    let samples_per_direction = 0.5 * f32(sample_count);
    // Half the spacing apart, so that where both directions are the same, their samples are evenly
    // spaced. In pairs like this, x is for the dominant direction, and y for the center's.
    let offsets = vec2(noise, fract(noise + 0.5));

    let center_arc = arc_from_prepared(center);

    var ground_sampling = dominant;
    if !center_static {
        ground_sampling = own;
    }
    let inverse_height = inverse_orthographic_height();
    let ground = find_ground(
        p,
        center,
        ground_sampling.direction,
        ground_sampling.extent,
        inverse_height,
    );
    // The gradient of the ground across `ground_sampling.direction` is unknown.
    let ground_known = smoothstep(vec2(0.95), vec2(1.0), abs(vec2(
        dot(ground_sampling.direction, dominant.direction),
        dot(ground_sampling.direction, own.direction),
    )));
    let center_is_ground = ground_known * ground.center_is_ground * center_moving;
    let center_slides_over_ground = ground_known * ground.center_slides_over_ground;
    let near_ground = any(max(center_is_ground, center_slides_over_ground) > vec2(0.0));

    // The background is normalized separately, because normalizing both together makes silhouettes
    // jump.
    var foreground_sum = vec4(0.0);
    var foreground_weight = 0.0;
    var foreground_smoothing_speed = 0.0;
    var foreground_coverage = vec2(0.0);
    // Only fills in when no sample reaches the pixel. As a full sample, it would make a moving
    // object stronger inside its silhouette than outside.
    var background_sum = center_color * 1e-3;
    var background_weight = 1e-3;
    // Weighted by the inverse square of the distance, the samples beyond an edge at distance `d`
    // add up to `1 / d`, which interpolates linearly between the edges on both sides. With a plain
    // average (Jimenez 2014), the silhouette stands out.
    var hidden_sum = vec4(0.0);
    var hidden_nearness = 0.0;
    var hidden_weight = 0.0;

    for (var i = 0u; i < sample_count; i++) {
        let along_center = (i & 1u) == 1u;
        let jittered_index = f32(i / 2u) + select(offsets.x, offsets.y, along_center);
        let t = mix(-1.0, 1.0, jittered_index / samples_per_direction);
        let direction = select(dominant.direction, own.direction, along_center);
        let extent = select(dominant.extent, own.extent, along_center);
        let curvature = select(dominant.curvature, own.curvature, along_center);
        let sample_distance = abs(t) * extent;
        let offset = arc_offset(direction, t * extent, curvature);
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
        // spread over `2 extent`, so weight by their ratio. Not for static samples, which are the
        // surface beside the pixel.
        let passing_moving = saturate(passing_length - MIN_BLUR_RADIUS);
        let density = mix(1.0, min(extent / passing_length, MAX_DENSITY), passing_moving);
        let hits = saturate((MAX_HIT_DISTANCE - abs(passing.signed_miss)) / FULL_HIT_DISTANCE);
        let passes = blur_reaches(passing_distance, passing_length) * hits * density;
        // At the same depth, a sample is half in front. That is the center's own surface, so
        // counting it as coverage would dilute what is really in front.
        let in_front = depth_in_front(center.z, passing.data.z);
        let half_in_front = min(in_front, 1.0 - in_front);
        var front = (in_front - half_in_front) * passes;
        let beside = half_in_front * passes * center_moving;

        // Something spinning does not uncover what is behind it, so a sample only shows through
        // where the center's own path crosses it. The slack is for a dominant velocity a few
        // degrees off that path.
        let is_behind = 1.0 - depth_in_front(center.z, sample_data.z);
        let center_miss = abs(signed_arc_distance(center_arc, vec2<f32>(sample_coords - p)));
        let uncovers = saturate(2.0 - center_miss / (1.0 + 0.1 * sample_distance));
        var shows_behind =
            is_behind * blur_reaches(sample_distance, center_length) * center_moving * uncovers;
        // Squared, because the sides of something that spins also move a little relative to each
        // other.
        let relative = sample_data.xy - center.xy;
        let uncovered = saturate(dot(relative, relative) / (center_length * center_length));
        if near_ground {
            let passing_offset = vec2<f32>(passing.coords - p);
            let passing_height =
                height_above(ground, passing_offset, passing.data.z, inverse_height);
            let is_ground_under_center = is_ground(passing_height)
                * select(center_slides_over_ground.x, center_slides_over_ground.y, along_center);
            front *= 1.0 - is_ground_under_center;
            let sample_offset = vec2<f32>(sample_coords - p);
            let sample_height = height_above(ground, sample_offset, sample_data.z, inverse_height);
            let stands_on_center = select(center_is_ground.x, center_is_ground.y, along_center)
                * stands_on_ground(sample_height)
                * uncovered;
            shows_behind *= 1.0 - stands_on_center;
        }
        // Zero at the same depth, because the center's own surface is not hidden behind it.
        let well_behind = saturate(2.0 - 1.0 / max(is_behind, 0.5));
        let hidden = shows_behind * well_behind * uncovered;
        let half_spacing = extent / samples_per_direction;
        let nearest = max(sample_distance, max(half_spacing, 1.0));
        let nearness = hidden / (nearest * nearest);

        foreground_sum += passing_color * front;
        foreground_weight += front;
        foreground_smoothing_speed += front * abs(dot(passing.data.xy, smoothing.direction));
        foreground_coverage += select(vec2(front, 0.0), vec2(0.0, front), along_center);
        hidden_sum += sample_color * nearness;
        hidden_nearness += nearness;
        hidden_weight += hidden;
        background_sum += sample_color * (shows_behind - hidden) + passing_color * beside;
        background_weight += shows_behind - hidden + beside;
    }
    background_sum += hidden_sum * (hidden_weight / max(hidden_nearness, 1e-12));
    background_weight += hidden_weight;

    // Something is only found along the direction that it moves in, so averaging would halve its
    // coverage outside silhouettes. Where both directions sample alike, averaging only lowers the
    // noise.
    let same_samples = same_sampling(dominant, own);
    let coverage = min(mix(
        max(foreground_coverage.x, foreground_coverage.y),
        0.5 * (foreground_coverage.x + foreground_coverage.y),
        same_samples,
    ) / samples_per_direction, 1.0);
    let foreground_color = foreground_sum / max(foreground_weight, 1e-6);
    let background_color =
        without_slow_blur(background_sum / background_weight, center_color, center.xy);
    let color = mix(background_color, foreground_color, coverage);
    @if(HALF_RESOLUTION || QUARTER_RESOLUTION) {
        let relative_speed =
            foreground_smoothing_speed / max(foreground_weight, 1e-6) / smoothing.blur_radius;
        let reach = foreground_reach(relative_speed, coverage, foreground_color.rgb, color.rgb);
        return gathered(color, mix(reach, coverage, static_weight(center.xy)));
    }
    return color;
}
