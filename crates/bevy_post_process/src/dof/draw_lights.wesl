//! Adds the small bright things to the image, each as an image of the aperture. At full size, for
//! discs with smooth edges, which would show the texels of a smaller image.

import bevy_render::maths::PI;
import bevy_render::view::uv_to_ndc;
import package::dof::utils::{DepthOfField, aperture_edge, blur_radius, in_background, in_foreground};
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
    /// In full size pixels.
    @location(0) from_center: vec2<f32>,
    @location(1) @interpolate(flat) index: u32,
}

@vertex
fn light_vertex(
    @builtin(vertex_index) corner: u32,
    @builtin(instance_index) index: u32,
) -> LightVertex {
    let light = lights[index];
    let scale = f32(settings.scale);
    let reach = abs(light.radius) * scale * settings.aperture_reach + 0.5 * light.width * scale;
    var out: LightVertex;
    out.index = index;
    out.from_center = (vec2(f32(corner & 1u), f32(corner >> 1u)) * 2.0 - 1.0) * reach;
    let uv = (light.position * scale + out.from_center) / vec2<f32>(settings.viewport.zw);
    out.position = vec4(uv_to_ndc(uv), 0.0, 1.0);
    return out;
}

@fragment
fn draw_light(in: LightVertex) -> @location(0) vec4<f32> {
    let light = lights[in.index];
    let scale = f32(settings.scale);
    let radius = abs(light.radius) * scale;
    let beyond = light.radius > 0.0;
    let distance = length(in.from_center);
    var edge = 1.0;
    // The angle isn't defined at the center.
    if settings.blades >= 3u && distance > 0.01 {
        // As in `gather`: up is negative on screen, and nearer than the focus the image is upside
        // down.
        let direction = select(in.from_center, -in.from_center, !beyond);
        edge = aperture_edge(settings, atan2(-direction.y, direction.x));
    }
    var reach = radius;
    var visible = 1.0;
    if beyond {
        // Cut off by what is in front of it. Blurred things in the foreground cover it by how much
        // of the pixel they cover.
        let own = blur_radius(settings, textureLoad(depth, vec2<i32>(in.position.xy), 0));
        let hidden = in_foreground(settings, own);
        reach = mix(clamp(own * scale, 0.0, radius), radius, hidden);
        let position = in.position.xy - vec2<f32>(settings.viewport.xy);
        let uv = position / (scale * vec2<f32>(textureDimensions(foreground)));
        visible = 1.0 - textureSampleLevel(foreground, linear_sampler, uv, 0.0).a;
        // What is less blurred has the light already, from the slight blur of `composite`.
        visible *= max(in_background(settings, own), hidden);
    }
    // As wide an edge as the light itself, which is what blurring it would give.
    let coverage = saturate((reach * edge - distance) / (light.width * scale) + 0.5);
    let inside = coverage * saturate(reach) * visible;
    // The light's color is of a texel of the smaller image, and so is the area it is spread over.
    return vec4(light.color * inside / (PI * light.radius * light.radius), 0.0);
}
