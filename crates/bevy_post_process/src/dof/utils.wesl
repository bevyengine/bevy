//! What the passes of depth of field share.
//!
//! The small image, which is what gets blurred, has a half or a quarter of the view's width and
//! height.
//!
//! A blur radius is in pixels of the small image, and signed: negative nearer than the focus,
//! positive beyond it. Pixels are relative to the camera's viewport.

import bevy_render::maths::PI;

/// See `DepthOfFieldUniform` in Rust.
struct DepthOfField {
    depth_from_view: vec4<f32>,
    viewport: vec4<u32>,
    focal_distance: f32,
    blur_scale: f32,
    max_depth: f32,
    max_radius: f32,
    samples: u32,
    blades: u32,
    roundness: f32,
    rotation: f32,
    aperture_apothem: f32,
    aperture_reach: f32,
    reset: u32,
    scale: u32,
}

/// Pixels of the small image along each side of a tile.
const TILE_SIZE: i32 = i32(constants::TILE_SIZE);
/// Points at multiples of this angle are spread evenly around a spiral.
const GOLDEN_ANGLE: f32 = 2.39996323;
/// Just under the largest number that fits in the images, which are half floats.
const MAX_COLOR: f32 = 65000.0;
/// The sky's depth is 0, which would be at an infinite distance.
const MIN_DEPTH: f32 = 1e-9;
/// Two pixels of the full size image, in pixels of the shrunk one. The layers start at this blur radius,
/// and have all of a pixel at twice as much. What is less blurred is blurred at full size instead, in
/// `composite`.
fn layers_start(settings: DepthOfField) -> f32 {
    return 2.0 / f32(settings.scale);
}

/// The gather's noise is smoothed from the first of these blur radii, and fully at the second.
const SMOOTHED_RADII: vec2<f32> = vec2(1.0, 4.0);

/// The pixel of the full size image, and of its depth, at a pixel of the viewport.
fn full_size_pixel(settings: DepthOfField, pixel: vec2<i32>) -> vec2<i32> {
    let viewport = vec4<i32>(settings.viewport);
    return viewport.xy + clamp(pixel, vec2(0), viewport.zw - 1);
}

/// The blur radius of something at this depth.
fn blur_radius(settings: DepthOfField, depth: f32) -> f32 {
    let d = max(depth, MIN_DEPTH);
    let m = settings.depth_from_view;
    let z = min((m.y - d * m.w) / (m.x - d * m.z), settings.max_depth);
    // Let h be the sensor height, N the f-stops, s the focal distance, d the depth, δ = d - s, and V
    // the height of the view at the focal plane. The diameter of the circle of confusion, as a
    // fraction of the view's height, is from Wikipedia [1]:
    //
    //     coc = f² |δ| / (h N d (s - f)),  where f = h / (2 tan(fov / 2))
    //
    // V = 2 s tan(fov / 2) = s h / f, so f = s h / V and s - f = s (V - h) / V. Substituting:
    //
    //     coc = h / (N V (V - h)) · |δ| · s / d
    //
    // The first factor, in pixels, is `blur_scale`.
    //
    // An orthographic camera is the limit of a perspective camera whose FOV goes to zero while it
    // pulls back (s → ∞), with V and the focal plane fixed in the world. δ is then unchanged,
    // d = s + δ, and s / d → 1, so the orthographic formula drops that factor. With the same
    // `blur_scale`, switching between projections doesn't change the blur.
    //
    // [1]: https://en.wikipedia.org/wiki/Circle_of_confusion#Determining_a_circle_of_confusion_diameter_from_the_object_field
    var radius = settings.blur_scale * (z - settings.focal_distance);
    if m.w != 1.0 {
        radius *= settings.focal_distance / z;
    }
    return clamp(radius, -settings.max_radius, settings.max_radius);
}

/// Without this, one infinite pixel would become a disc of them. Most GPUs turn NaN into 0 here too.
fn finite(color: vec3<f32>) -> vec3<f32> {
    return clamp(color, vec3(0.0), vec3(MAX_COLOR));
}

fn luminance(color: vec3<f32>) -> f32 {
    return dot(color, vec3(0.2126, 0.7152, 0.0722));
}

/// How much of something with this blur radius `composite` takes from the background layer.
fn in_background(settings: DepthOfField, radius: f32) -> f32 {
    let start = layers_start(settings);
    return smoothstep(start, 2.0 * start, radius);
}

/// How much of something with this blur radius is in the foreground layer.
fn in_foreground(settings: DepthOfField, radius: f32) -> f32 {
    let start = layers_start(settings);
    return smoothstep(start, 2.0 * start, -radius);
}

/// Whether something with this blur radius is seen in the foreground layer alone, and what the
/// full size image has there is hidden.
fn is_foreground_only(settings: DepthOfField, radius: f32) -> f32 {
    return in_foreground(settings, radius + layers_start(settings));
}

/// How much of a pixel at this distance from its center a disc covers.
fn disc_coverage(radius: f32, distance: f32) -> f32 {
    return saturate(radius - distance + 0.5);
}

/// The distance from the aperture's center to its edge, in a direction, for an aperture with the
/// area of a circle of radius 1.
fn aperture_edge(settings: DepthOfField, angle: f32) -> f32 {
    if settings.blades < 3u {
        return 1.0;
    }
    let half_side = PI / f32(settings.blades);
    let turn = angle - settings.rotation;
    let from_middle = turn - 2.0 * half_side * floor(turn / (2.0 * half_side)) - half_side;
    return mix(settings.aperture_apothem / cos(from_middle), 1.0, settings.roundness);
}
