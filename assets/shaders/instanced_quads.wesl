import bevy_sprite_render::mesh2d::functions::{get_world_from_local, mesh2d_position_local_to_clip};

struct Quad {
    position: vec2<f32>,
    size: f32,
    rotation: f32,
    color: vec4<f32>,
};

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<storage, read> quads: array<Quad>;

struct Vertex {
    @builtin(instance_index) instance_index: u32,
    // xy is the corner, z the index of the quad.
    @location(0) position: vec3<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vertex(vertex: Vertex) -> VertexOutput {
    let quad = quads[u32(vertex.position.z)];
    let c = cos(quad.rotation);
    let s = sin(quad.rotation);
    let corner = mat2x2(c, s, -s, c) * vertex.position.xy * quad.size;
    let local = vec4(quad.position + corner, 0.0, 1.0);

    var out: VertexOutput;
    out.clip_position = mesh2d_position_local_to_clip(get_world_from_local(vertex.instance_index), local);
    out.color = quad.color;
    return out;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    return in.color;
}
