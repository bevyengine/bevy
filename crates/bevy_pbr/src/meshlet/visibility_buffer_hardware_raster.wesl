//! Vertex/fragment shader for rasterizing large clusters into a visibility buffer.

import package::{
    meshlet::bindings::{
        meshlet_cluster_meshlet_ids,
        meshlets,
        meshlet_cluster_instance_ids,
        meshlet_instance_uniforms,
        meshlet_raster_clusters,
        meshlet_previous_raster_counts,
        meshlet_visibility_buffer,
        view,
        get_meshlet_triangle_count,
        get_meshlet_vertex_id,
        get_meshlet_vertex_position,
    },
    render::mesh_functions::mesh_position_local_to_world,
};
@if(OCTAHEDRAL_SHADOW_MAP)
import package::render::octahedral_shadows;
import bevy_render::maths::affine3_to_square;

@if(OCTAHEDRAL_SHADOW_MAP_CLIP_DISTANCES)
enable clip_distances;

var<immediate> meshlet_raster_cluster_rightmost_slot: u32;

/// The number of vertices drawn for each cluster. Point light shadow maps draw
/// this many vertices once per octant.
const VERTICES_PER_CLUSTER: u32 = 128u * 3u;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @if(MESHLET_VISIBILITY_BUFFER_RASTER_PASS_OUTPUT)
    @location(0) @interpolate(flat) packed_ids: u32,
    @if(OCTAHEDRAL_SHADOW_MAP_CLIP_DISTANCES)
    @builtin(clip_distances) clip_distances: array<f32, 3>,
    @if(OCTAHEDRAL_SHADOW_MAP_CLIP_EMULATION)
    @location(1) octahedral_shadow_clip_distances: vec3<f32>,
}

@vertex
fn vertex(@builtin(instance_index) instance_index: u32, @builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    let cluster_in_draw = meshlet_previous_raster_counts[1] + instance_index;
    let cluster_id = meshlet_raster_cluster_rightmost_slot - cluster_in_draw;
    let instanced_offset = meshlet_raster_clusters[cluster_id];
    var meshlet = meshlets[instanced_offset.offset];

    let index_id = vertex_index % VERTICES_PER_CLUSTER;
    let triangle_id = index_id / 3u;
    if triangle_id >= get_meshlet_triangle_count(&meshlet) { return dummy_vertex(); }
    let vertex_id = get_meshlet_vertex_id(meshlet.start_index_id + index_id);

    let instance_uniform = meshlet_instance_uniforms[instanced_offset.instance_id];

    let vertex_position = get_meshlet_vertex_position(&meshlet, vertex_id);
    let world_from_local = affine3_to_square(instance_uniform.world_from_local);
    let world_position = mesh_position_local_to_world(world_from_local, vec4(vertex_position, 1.0));

    var out: VertexOutput;
    @if(OCTAHEDRAL_SHADOW_MAP) {
    let octant_signs = octahedral_shadows::octahedral_shadow_octant_signs(
        vertex_index / VERTICES_PER_CLUSTER
    );
    let position = octahedral_shadows::octahedral_shadow_space(
        world_position.xyz - view.world_position
    );
    out.position = octahedral_shadows::octahedral_shadow_clip_position(
        position, octant_signs, view.clip_from_view[3][2]
    );
    let clip_distances = octahedral_shadows::octahedral_shadow_clip_distances(position, octant_signs);
    @if(OCTAHEDRAL_SHADOW_MAP_CLIP_DISTANCES)
    out.clip_distances = array(clip_distances.x, clip_distances.y, clip_distances.z);
    @if(OCTAHEDRAL_SHADOW_MAP_CLIP_EMULATION)
    out.octahedral_shadow_clip_distances = clip_distances;
    } @else {
    out.position = view.clip_from_world * vec4(world_position.xyz, 1.0);
    }

    @if(MESHLET_VISIBILITY_BUFFER_RASTER_PASS_OUTPUT)
    out.packed_ids = (cluster_id << 7u) | triangle_id;
    return out;
}

// Clip distances only exist in the vertex shader's module.
@if(!OCTAHEDRAL_SHADOW_MAP_CLIP_DISTANCES)
@fragment
fn fragment(vertex_output: VertexOutput) {
    @if(OCTAHEDRAL_SHADOW_MAP_CLIP_EMULATION)
    if any(vertex_output.octahedral_shadow_clip_distances < vec3(0.0)) {
        discard;
    }

    let depth = bitcast<u32>(vertex_output.position.z);
    @if(MESHLET_VISIBILITY_BUFFER_RASTER_PASS_OUTPUT)
    let visibility = (u64(depth) << 32u) | u64(vertex_output.packed_ids);
    @else
    let visibility = depth;
    textureAtomicMax(meshlet_visibility_buffer, vec2<u32>(vertex_output.position.xy), visibility);
}

fn dummy_vertex() -> VertexOutput {
    var out: VertexOutput;
    out.position = vec4(divide(0.0, 0.0)); // NaN vertex position
    return out;
}

/// Naga doesn't allow divide by zero literals, but this lets us work around it
fn divide(a: f32, b: f32) -> f32 {
    return a / b;
}
