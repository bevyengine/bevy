import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::ui_composite_group::group_texture;

@group(1) @binding(0) var<uniform> opacity: f32;

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    return textureLoad(group_texture, vec2<i32>(in.position.xy), 0) * opacity;
}
