//! Draws the lights from `find_lights` as sprites, at full size because their sharp edges would be
//! blocky in the downsampled image.

import bevy_render::maths::PI;
import bevy_render::view::uv_to_ndc;
import package::dof::utils::{
    DepthOfField, aperture_edge_distance, background_layer_weight, blur_radius,
    foreground_layer_weight,
};
import package::dof::light::Light;

@group(0) @binding(0) var<uniform> settings: DepthOfField;
@if(MULTISAMPLED)
@group(0) @binding(1) var depth: texture_depth_multisampled_2d;
@else
@group(0) @binding(1) var depth: texture_depth_2d;
@group(0) @binding(2) var foreground: texture_2d<f32>;
@group(0) @binding(3) var linear_sampler: sampler;
@group(0) @binding(4) var<storage, read> lights: array<Light>;

struct LightVertex {
    @builtin(position) position: vec4<f32>,
    /// In full-size pixels.
    @location(0) from_center: vec2<f32>,
    @location(1) @interpolate(flat) index: u32,
}

@vertex
fn light_vertex(
    @builtin(vertex_index) corner: u32,
    @builtin(instance_index) index: u32,
) -> LightVertex {
    let light = lights[index];
    let scale = f32(settings.downsampling);
    let reach = scale * (abs(light.blur_radius) * settings.aperture_reach + 0.5 * light.width);
    var out: LightVertex;
    out.index = index;
    out.from_center = (vec2(f32(corner & 1u), f32(corner >> 1u)) * 2.0 - 1.0) * reach;
    let uv = (light.center * scale + out.from_center) / vec2<f32>(settings.viewport.zw);
    out.position = vec4(uv_to_ndc(uv), 0.0, 1.0);
    return out;
}

/// The slight blur in `composite` already adds the rest of the light.
fn layers_weight(blur_radius: f32) -> f32 {
    return max(
        background_layer_weight(settings, blur_radius),
        foreground_layer_weight(settings, blur_radius),
    );
}

@fragment
fn draw_light(in: LightVertex) -> @location(0) vec4<f32> {
    let light = lights[in.index];
    let scale = f32(settings.downsampling);
    let full_size_radius = abs(light.blur_radius) * scale;
    let is_background = light.blur_radius > 0.0;
    let full_size_distance = length(in.from_center);
    var edge = 1.0;
    // `atan2` is undefined at the center.
    if settings.blades >= 3u && full_size_distance > 0.0 {
        let direction = select(-in.from_center, in.from_center, is_background);
        edge = aperture_edge_distance(settings, atan2(-direction.y, direction.x));
    }
    var visible = layers_weight(light.blur_radius);
    if is_background {
        let position = in.position.xy - vec2<f32>(settings.viewport.xy);
        let uv = position / (scale * vec2<f32>(textureDimensions(foreground)));
        let foreground_coverage = textureSampleLevel(foreground, linear_sampler, uv, 0.0).a;
        let surface_depth = textureLoad(depth, vec2<i32>(in.position.xy), 0);
        visible = layers_weight(blur_radius(settings, surface_depth)) * (1.0 - foreground_coverage);
    }
    // Approximates a convolution of the light with the aperture.
    let full_size_width = light.width * scale;
    let coverage = saturate((full_size_radius * edge - full_size_distance) / full_size_width + 0.5);
    let inside = coverage * visible;
    // The integral of `coverage`, divided by π, so that wide lights keep their energy.
    let half_width = 0.5 * light.width;
    let size = abs(light.blur_radius);
    let outer = size + half_width;
    let area = select(
        outer * outer * outer / (6.0 * half_width),
        size * size + half_width * half_width / 3.0,
        size > half_width,
    );
    return vec4(light.color * inside / (PI * area), 0.0);
}
