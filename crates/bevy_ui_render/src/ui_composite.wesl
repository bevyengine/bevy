import bevy_render::view::View;

struct CompositeGroup {
    // The bounds of the group in the target's space: (min.x, min.y, max.x, max.y)
    bounds: vec4<f32>,
    opacity: f32,
}

@group(0) @binding(0) var<uniform> view: View;
@group(1) @binding(0) var group_texture: texture_2d<f32>;
@group(1) @binding(1) var<uniform> composite_group: CompositeGroup;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vertex(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    let uv = vec2<f32>(f32(vertex_index & 1u), f32(vertex_index >> 1u));
    let position = mix(composite_group.bounds.xy, composite_group.bounds.zw, uv);
    var out: VertexOutput;
    out.position = view.clip_from_world * vec4<f32>(position, 0.0, 1.0);
    out.uv = uv;
    return out;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(group_texture));
    return textureLoad(group_texture, vec2<i32>(in.uv * size), 0) * composite_group.opacity;
}
