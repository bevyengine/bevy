import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

@group(0) @binding(0) var group_texture: texture_2d<f32>;
@group(0) @binding(1) var<uniform> opacity: vec4<f32>;

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    return textureLoad(group_texture, vec2<i32>(in.position.xy), 0) * opacity;
}
