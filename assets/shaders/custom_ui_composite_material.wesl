//! Desaturates and distorts a group of UI nodes, more strongly towards the right of the group's node.
import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_ui_render::ui_composite_group::{group_texture, group_sampler, composite_group};

// x: the strength of the effect, y: time in seconds
@group(1) @binding(0) var<uniform> settings: vec4<f32>;

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let node_rect = composite_group.node_rect;
    let across = clamp((in.position.x - node_rect.x) / (node_rect.z - node_rect.x), 0.0, 1.0);
    let strength = settings.x * across;

    // The group's texture is the size of the render target.
    let offset = vec2(sin(in.position.y * 0.05 + settings.y * 4.0) * 12.0 * strength, 0.0);
    let uv = (in.position.xy + offset) / vec2<f32>(textureDimensions(group_texture));
    let color = textureSample(group_texture, group_sampler, uv);

    let grey = vec3(dot(color.rgb, vec3(0.2126, 0.7152, 0.0722)));
    return vec4(mix(color.rgb, grey, strength), color.a);
}
