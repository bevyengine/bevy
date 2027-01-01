//! Types and functions shared by the depth of field passes.
//!
//! Unless noted otherwise, blur radii, positions and sizes are in pixels of the downsampled image,
//! relative to the camera's viewport. Blur radii are negative in front of the focal plane.

import bevy_render::maths::PI;

/// Must match `DepthOfFieldUniform` in Rust, which documents the fields.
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
    downsampling: u32,
}

const TILE_SIZE: i32 = i32(constants::TILE_SIZE);
const GOLDEN_ANGLE: f32 = 2.39996323;
const MAX_HALF_FLOAT: f32 = 65504.0;
/// Smaller blurs stay within a single pixel.
const MIN_FULL_SIZE_RADIUS: f32 = 0.5;
/// Prevents divisions by zero. `temporal_filter` also stores it instead of 0.0, which means that
/// there is no history.
const MIN_BRIGHTNESS: f32 = 1e-4;
/// The sky has a depth of 0.0, which would divide by zero in a perspective view.
const MIN_DEPTH: f32 = 1e-9;

/// At 1.5 full-size pixels, the error compared to a reference is 58% higher at f/4, because
/// surfaces that are almost in focus become too blurry. At 3.0, it is 5% higher.
fn min_layer_radius(settings: DepthOfField) -> f32 {
    let full_size_pixels = 2.0;
    return full_size_pixels / f32(settings.downsampling);
}

/// The brightness of a light relative to its surroundings. Lower values also extract the detail of
/// ordinary surfaces, which increases the error compared to a reference by up to 3%. At twice these
/// values, lights flicker 20% more.
const LIGHT_CONTRAST: vec2<f32> = vec2(4.0, 8.0);
/// The radius from which `composite` upsamples the background with bilinear filtering, which takes
/// one sample instead of the four of `sample_b_spline`. At 1.0, edges are visibly jagged.
const MIN_BILINEAR_RADIUS: f32 = 2.0;
/// If this starts at 1.0, small blurs lose contrast, which increases the error compared to a
/// reference by 11%. A fade from 4.0 to 8.0 leaves visible grain, and one from 2.0 to 8.0 increases
/// the error by 2%.
const SMOOTHING_FADE_RADII: vec2<f32> = vec2(2.0, 4.0);

fn viewport_to_texel(settings: DepthOfField, pixel: vec2<i32>) -> vec2<i32> {
    let viewport = vec4<i32>(settings.viewport);
    return viewport.xy + clamp(pixel, vec2(0), viewport.zw - 1);
}

/// Must match `perspective_blur_radius` in the Rust tests.
fn blur_radius(settings: DepthOfField, depth: f32) -> f32 {
    let d = max(depth, MIN_DEPTH);
    let m = settings.depth_from_view;
    let z = min((m.y - d * m.w) / (m.x - d * m.z), settings.max_depth);
    // Let h be the sensor height, N the f-stops, s the focal distance, d the depth, δ = d - s, and
    // V the height of the view at the focal plane. The perspective formula from Wikipedia [1], as a
    // fraction of the view height, is:
    //
    //     coc = f² |δ| / (h N d (s - f)),  where f = h / (2 tan(fov / 2))
    //
    // V = 2 s tan(fov / 2) = s h / f, so f = s h / V and s - f = s (V - h) / V. Substituting:
    //
    //     coc = h / (N V (V - h)) · |δ| · s / d
    //
    // The first factor, halved for the radius and converted to pixels, is `blur_scale`.
    //
    // An orthographic camera is the limit of a perspective camera whose FOV goes to zero while it
    // pulls back (s → ∞), with V and the focal plane fixed in the world. δ is then unchanged, d = s
    // + δ, and s / d → 1, so the orthographic formula drops that factor. With the same
    // `blur_scale`, switching between projections doesn't change the blur.
    //
    // [1]: https://en.wikipedia.org/wiki/Circle_of_confusion#Determining_a_circle_of_confusion_diameter_from_the_object_field
    var radius = settings.blur_scale * (z - settings.focal_distance);
    if m.w != 1.0 {
        radius *= settings.focal_distance / z;
    }
    return clamp(radius, -settings.max_radius, settings.max_radius);
}

/// Prevents a single infinite pixel from being blurred into a disc of infinite pixels.
fn finite(color: vec3<f32>) -> vec3<f32> {
    return clamp(color, vec3(0.0), vec3(MAX_HALF_FLOAT));
}

fn luminance(color: vec3<f32>) -> f32 {
    return dot(color, vec3(0.2126, 0.7152, 0.0722));
}

fn background_layer_weight(settings: DepthOfField, radius: f32) -> f32 {
    let start = min_layer_radius(settings);
    return smoothstep(start, 2.0 * start, radius);
}

fn foreground_layer_weight(settings: DepthOfField, radius: f32) -> f32 {
    let start = min_layer_radius(settings);
    return smoothstep(start, 2.0 * start, -radius);
}

/// This starts where `foreground_layer_weight` reaches 1.0, because the full-size image is still
/// partially visible before that.
fn foreground_only_weight(settings: DepthOfField, radius: f32) -> f32 {
    return foreground_layer_weight(settings, radius + min_layer_radius(settings));
}

/// One sample for each pixel that the blur covers, plus 8. With 1 instead of 8, the error compared
/// to a reference is 5% higher at f/4.
fn sample_count(settings: DepthOfField, radius: f32) -> u32 {
    return min(settings.samples, u32(8.0 + PI * radius * radius));
}

fn disc_coverage(radius: f32, distance: f32) -> f32 {
    return saturate(radius - distance + 0.5);
}

/// The angle is counterclockwise, with y pointing up.
fn aperture_edge_distance(settings: DepthOfField, angle: f32) -> f32 {
    if settings.blades < 3u {
        return 1.0;
    }
    let half_side = PI / f32(settings.blades);
    let turn = angle - settings.rotation;
    let from_middle = turn - 2.0 * half_side * floor(turn / (2.0 * half_side)) - half_side;
    return mix(settings.aperture_apothem / cos(from_middle), 1.0, settings.roundness);
}
