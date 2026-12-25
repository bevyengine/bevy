//! Adds the small bright things to the layers, each as an image of the aperture.

import bevy_render::maths::PI;
import bevy_render::view::uv_to_ndc;
import package::dof::utils::{DepthOfField, aperture_edge, disc_coverage, in_foreground};
import package::dof::layers::Layers;
import package::dof::light::Light;

@group(0) @binding(0) var<uniform> settings: DepthOfField;
@group(0) @binding(1) var half_image: texture_2d<f32>;
@group(0) @binding(2) var<storage, read> lights: array<Light>;

struct LightVertex {
    @builtin(position) position: vec4<f32>,
    @location(0) from_center: vec2<f32>,
    @location(1) @interpolate(flat) index: u32,
}

@vertex
fn light_vertex(
    @builtin(vertex_index) corner: u32,
    @builtin(instance_index) index: u32,
) -> LightVertex {
    let light = lights[index];
    let reach = abs(light.radius) * settings.aperture_reach + 0.5;
    var out: LightVertex;
    out.index = index;
    out.from_center = (vec2(f32(corner & 1u), f32(corner >> 1u)) * 2.0 - 1.0) * reach;
    let uv = (light.position + out.from_center) / vec2<f32>(textureDimensions(half_image));
    out.position = vec4(uv_to_ndc(uv), 0.0, 1.0);
    return out;
}

@fragment
fn draw_light(in: LightVertex) -> Layers {
    let light = lights[in.index];
    let radius = abs(light.radius);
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
    if beyond {
        // Cut off by what is in front of it, but for blurred things in the foreground, which are
        // drawn over the whole background.
        let own = textureLoad(half_image, vec2<i32>(in.position.xy), 0).a;
        reach = mix(clamp(own, 0.0, radius), radius, in_foreground(own));
    }
    let inside = disc_coverage(reach * edge, distance) * saturate(reach);
    let color = vec4(light.color * inside / (PI * radius * radius), 0.0);
    // Adds nothing to `guessed`, which is a target because `smooth_layers` is in the same pass.
    return Layers(select(vec4(0.0), color, beyond), select(color, vec4(0.0), beyond), 0.0);
}
