import bevy_pbr::render::pbr_functions::calculate_tbn_mikktspace;
import bevy_render::maths::affine3_to_square;
import package::scene::ray_cone::{ray_cone_texture_lod, TEXTURE_LOD_MIP_0, triangle_curvature};

enable wgpu_ray_query;
enable wgpu_binding_array;

struct InstanceGeometryIds {
    vertex_buffer_id: u32,
    vertex_buffer_offset: u32,
    index_buffer_id: u32,
    index_buffer_offset: u32,
    triangle_count: u32,
}

const INDEX_BUFFER_FLAG_U16 = 1u << 31u;

struct VertexBuffer { vertices: array<PackedVertex> }

struct IndexBuffer { indices: array<u32> }

struct PackedVertex {
    a: vec4<f32>,
    b: vec4<f32>,
    tangent: vec4<f32>,
}

struct Vertex {
    position: vec3<f32>,
    normal: vec3<f32>,
    uv: vec2<f32>,
    tangent: vec4<f32>,
}

fn unpack_vertex(packed: PackedVertex) -> Vertex {
    var vertex: Vertex;
    vertex.position = packed.a.xyz;
    vertex.normal = vec3(packed.a.w, packed.b.xy);
    vertex.uv = packed.b.zw;
    vertex.tangent = packed.tangent;
    return vertex;
}

struct Material {
    normal_map_texture_id: u32,
    base_color_texture_id: u32,
    emissive_texture_id: u32,
    metallic_roughness_texture_id: u32,
    base_color: vec3<f32>,
    perceptual_roughness: f32,
    emissive: vec3<f32>,
    metallic: f32,
    ior: f32,
    flags: u32,
    uv_translation: vec2<f32>,
    uv_transform: mat2x2<f32>,
    alpha: f32,
    alpha_cutoff: f32,
    normal_map_scale: f32,
    _padding: f32,
}

const TEXTURE_MAP_NONE = 0xFFFFFFFFu;

const MATERIAL_FLAG_DOUBLE_SIDED = 1u << 0u;
const MATERIAL_FLAG_FLIP_NORMAL_MAP_Y = 1u << 1u;

const PERFECTLY_SMOOTH_ROUGHNESS_THRESHOLD = 0.001f;

const MIN_SHADING_NDOTV = 0.01f;

struct LightCounts {
    directional: u32,
    /// Point, spot, rect, and emissive mesh lights
    local: u32,
}

struct LightSource {
    kind: u32, // LIGHT_SOURCE_KIND_BITS bits for kind, rest of the bits for extra data
    id: u32,
}

const LIGHT_SOURCE_KIND_BITS = 3u;

const LIGHT_SOURCE_KIND_EMISSIVE_MESH = 0u;
const LIGHT_SOURCE_KIND_DIRECTIONAL = 1u;
const LIGHT_SOURCE_KIND_POINT = 2u;
const LIGHT_SOURCE_KIND_RECT = 3u;

fn light_source_kind(light_source: LightSource) -> u32 {
    return light_source.kind & ((1u << LIGHT_SOURCE_KIND_BITS) - 1u);
}

fn emissive_mesh_triangle_count(light_source: LightSource) -> u32 {
    return light_source.kind >> LIGHT_SOURCE_KIND_BITS;
}

struct DirectionalLight {
    direction_to_light: vec3<f32>,
    cos_theta_max: f32,
    luminance: vec3<f32>,
    inverse_pdf: f32,
}

/// A point or spot light. Point lights have no cone, e.g. `cos_outer <= -1`.
struct PointLight {
    position: vec3<f32>,
    radius: f32,
    intensity: vec3<f32>,
    cos_inner: f32,
    axis: vec3<f32>,
    cos_outer: f32,
}

/// A one-sided rectangular light facing `cross(edge_y, edge_x)`.
struct RectLight {
    center: vec3<f32>,
    area: f32,
    edge_x: vec3<f32>,
    _padding0: f32,
    edge_y: vec3<f32>,
    _padding1: f32,
    radiance: vec3<f32>,
    _padding2: f32,
}

struct EnvironmentMapLight {
    light_from_world: mat3x3<f32>,
    intensity: f32,
}

const LIGHT_NOT_PRESENT_THIS_FRAME = 0xFFFFFFFFu;

@group(0) @binding(0) var<storage> vertex_buffers: binding_array<VertexBuffer>;
@group(0) @binding(1) var<storage> index_buffers: binding_array<IndexBuffer>;
@group(0) @binding(2) var textures: binding_array<texture_2d<f32>>;
@group(0) @binding(3) var samplers: binding_array<sampler>;
@group(0) @binding(4) var<storage> materials: array<Material>;
@group(0) @binding(5) var tlas: acceleration_structure;
@group(0) @binding(6) var previous_frame_tlas: acceleration_structure;
@group(0) @binding(7) var<storage> transforms: array<mat3x4<f32>>;
@group(0) @binding(8) var<storage> previous_frame_transforms: array<mat3x4<f32>>;
@group(0) @binding(9) var<storage> geometry_ids: array<InstanceGeometryIds>;
@group(0) @binding(10) var<storage> material_ids: array<u32>;
@group(0) @binding(11) var<storage> light_sources: array<LightSource>;
@group(0) @binding(12) var<storage> directional_lights: array<DirectionalLight>;
@group(0) @binding(13) var<storage> point_lights: array<PointLight>;
@group(0) @binding(14) var<storage> rect_lights: array<RectLight>;
@group(0) @binding(15) var environment_map: texture_cube<f32>;
@group(0) @binding(16) var<storage> environment_map_light: EnvironmentMapLight;
@group(0) @binding(17) var<storage> previous_frame_light_id_translations: array<u32>;
@group(0) @binding(18) var<storage> light_counts: LightCounts;
@group(0) @binding(19) var brdf_dfg_lut: texture_2d<f32>;
@group(0) @binding(20) var linear_sampler: sampler;

const RAY_T_MIN = 0.001f;
const RAY_T_MAX = 100000.0f;

const RAY_NO_CULL = 0xFFu;

fn trace_ray(ray_origin: vec3<f32>, ray_direction: vec3<f32>, ray_t_min: f32, ray_t_max: f32, ray_flag: u32) -> RayIntersection {
    let ray = RayDesc(ray_flag, RAY_NO_CULL, ray_t_min, ray_t_max, ray_origin, ray_direction);
    var rq: ray_query;
    rayQueryInitialize(&rq, tlas, ray);
    while rayQueryProceed(&rq) {
        let candidate = rayQueryGetCandidateIntersection(&rq);
        if passes_alpha_test(candidate) {
            rayQueryConfirmIntersection(&rq);
        }
    }
    return rayQueryGetCommittedIntersection(&rq);
}

fn trace_ray_previous_frame(ray_origin: vec3<f32>, ray_direction: vec3<f32>, ray_t_min: f32, ray_t_max: f32, ray_flag: u32) -> RayIntersection {
    let ray = RayDesc(ray_flag, RAY_NO_CULL, ray_t_min, ray_t_max, ray_origin, ray_direction);
    var rq: ray_query;
    rayQueryInitialize(&rq, previous_frame_tlas, ray);
    while rayQueryProceed(&rq) {
        let candidate = rayQueryGetCandidateIntersection(&rq);
        if passes_alpha_test(candidate) {
            rayQueryConfirmIntersection(&rq);
        }
    }
    return rayQueryGetCommittedIntersection(&rq);
}

fn passes_alpha_test(candidate: RayIntersection) -> bool {
    let barycentrics = vec3(1.0 - candidate.barycentrics.x - candidate.barycentrics.y, candidate.barycentrics);
    return !resolve_triangle_data_full(candidate.instance_custom_data, candidate.primitive_index, barycentrics, vec3(0.0), 0.0).material.alpha_masked_out;
}

fn sample_texture(id: u32, uv: vec2<f32>, texture_lod: f32) -> vec4<f32> {
    if texture_lod <= TEXTURE_LOD_MIP_0 {
        return textureSampleLevel(textures[id], samplers[id], uv, 0.0);
    }
    // Ray Tracing Gems chapter 20, equation 34
    let size = vec2<f32>(textureDimensions(textures[id]));
    let mip = max(texture_lod + 0.5 * log2(size.x * size.y), 0.0);

    return textureSampleLevel(textures[id], samplers[id], uv, mip);
}

struct ResolvedMaterial {
    base_color: vec3<f32>,
    emissive: vec3<f32>,
    ior: f32,
    perceptual_roughness: f32,
    roughness: f32,
    metallic: f32,
    alpha_masked_out: bool,
}

struct ResolvedRayHitFull {
    world_position: vec3<f32>,
    /// Shading normal: vertex normals blended across the triangle, with the normal map applied.
    world_normal: vec3<f32>,
    /// Vertex normals blended across the triangle, without the normal map.
    vertex_world_normal: vec3<f32>,
    /// Normal of the triangle itself, ignoring vertex normals and the normal map.
    geometric_world_normal: vec3<f32>,
    uv: vec2<f32>,
    curvature: f32,
    triangle_area: f32,
    /// `mesh_triangle_count * triangle_area * cos_theta`, where `cos_theta` is the cosine of the angle between the triangle's
    /// normal and the direction back along the ray. Negative when hitting the back side.
    mesh_projected_area: f32,
    /// Number of triangles in the whole mesh.
    mesh_triangle_count: u32,
    material: ResolvedMaterial,
    double_sided: bool,
    instance_id: u32,
    triangle_id: u32,
    barycentrics: vec3<f32>,
}

fn resolve_material(material: Material, uv: vec2<f32>, texture_lod: f32) -> ResolvedMaterial {
    var m: ResolvedMaterial;

    m.base_color = material.base_color.rgb;
    var alpha = material.alpha;
    if material.base_color_texture_id != TEXTURE_MAP_NONE {
        let base_color = sample_texture(material.base_color_texture_id, uv, texture_lod);
        m.base_color *= base_color.rgb;
        alpha *= base_color.a;
    }
    m.alpha_masked_out = alpha < material.alpha_cutoff;

    m.emissive = material.emissive.rgb;
    if material.emissive_texture_id != TEXTURE_MAP_NONE {
        m.emissive *= sample_texture(material.emissive_texture_id, uv, texture_lod).rgb;
    }

    m.ior = material.ior;

    m.perceptual_roughness = material.perceptual_roughness;
    m.metallic = material.metallic;
    if material.metallic_roughness_texture_id != TEXTURE_MAP_NONE {
        let metallic_roughness = sample_texture(material.metallic_roughness_texture_id, uv, texture_lod).rgb;
        m.perceptual_roughness *= metallic_roughness.g;
        m.metallic *= metallic_roughness.b;
    }

    m.roughness = m.perceptual_roughness * m.perceptual_roughness;

    return m;
}

fn resolve_ray_hit_full(ray_hit: RayIntersection, wo: vec3<f32>, ray_cone_width: f32) -> ResolvedRayHitFull {
    let barycentrics = vec3(1.0 - ray_hit.barycentrics.x - ray_hit.barycentrics.y, ray_hit.barycentrics);
    var resolved = resolve_triangle_data_full(ray_hit.instance_custom_data, ray_hit.primitive_index, barycentrics, -wo, ray_cone_width);

    // Orient curvature towards the side the ray arrived on
    if !ray_hit.front_face {
        resolved.curvature = -resolved.curvature;
    }

    // Flip normals for backfacing hits of double sided materials
    if !ray_hit.front_face && resolved.double_sided {
        resolved.world_normal = -resolved.world_normal;
        resolved.vertex_world_normal = -resolved.vertex_world_normal;
        resolved.geometric_world_normal = -resolved.geometric_world_normal;

        // Emissive surfaces only emit from their front side
        resolved.material.emissive = vec3(0.0);
    }

    // Only bend the normal when hitting the front of a triangle
    if ray_hit.front_face || resolved.double_sided {
        resolved.world_normal = bend_normal_towards_viewer(resolved.world_normal, wo);
    }

    return resolved;
}

fn load_indices(instance_geometry_ids: InstanceGeometryIds, triangle_id: u32) -> vec3<u32> {
    let index_buffer = &index_buffers[instance_geometry_ids.index_buffer_id].indices;
    let index_offset = instance_geometry_ids.index_buffer_offset;
    let indices_i = (triangle_id * 3u) + vec3(0u, 1u, 2u) + (index_offset & ~INDEX_BUFFER_FLAG_U16);
    var indices: vec3<u32>;
    if (index_offset & INDEX_BUFFER_FLAG_U16) != 0u {
        let words = vec3((*index_buffer)[indices_i.x >> 1u], (*index_buffer)[indices_i.y >> 1u], (*index_buffer)[indices_i.z >> 1u]);
        indices = (words >> ((indices_i & vec3(1u)) * 16u)) & vec3(0xFFFFu);
    } else {
        indices = vec3((*index_buffer)[indices_i.x], (*index_buffer)[indices_i.y], (*index_buffer)[indices_i.z]);
    }
    return indices + instance_geometry_ids.vertex_buffer_offset;
}

fn load_vertices(instance_geometry_ids: InstanceGeometryIds, triangle_id: u32) -> array<Vertex, 3> {
    let vertex_buffer = &vertex_buffers[instance_geometry_ids.vertex_buffer_id].vertices;
    let indices = load_indices(instance_geometry_ids, triangle_id);
    return array<Vertex, 3>(
        unpack_vertex((*vertex_buffer)[indices.x]),
        unpack_vertex((*vertex_buffer)[indices.y]),
        unpack_vertex((*vertex_buffer)[indices.z])
    );
}

fn transform_positions(transform: mat4x4<f32>, vertices: array<Vertex, 3>) -> array<vec3<f32>, 3> {
    return array<vec3<f32>, 3>(
        (transform * vec4(vertices[0].position, 1.0)).xyz,
        (transform * vec4(vertices[1].position, 1.0)).xyz,
        (transform * vec4(vertices[2].position, 1.0)).xyz
    );
}

fn load_normal(vertex_buffer_id: u32, index: u32) -> vec3<f32> {
    let vertex = &vertex_buffers[vertex_buffer_id].vertices[index];
    return vec3((*vertex).a.w, (*vertex).b.x, (*vertex).b.y);
}

// Be careful changing this function - it is very easy to bloat register usage!
fn resolve_triangle_data_full(instance_id: u32, triangle_id: u32, barycentrics: vec3<f32>, ray_direction: vec3<f32>, ray_cone_width: f32) -> ResolvedRayHitFull {
    let instance_geometry_ids = geometry_ids[instance_id];
    let indices = load_indices(instance_geometry_ids, triangle_id);
    let vertices = &vertex_buffers[instance_geometry_ids.vertex_buffer_id].vertices;

    let transform = affine3_to_square(transforms[instance_id]);
    let transform_3x3 = mat3x3(transform[0].xyz, transform[1].xyz, transform[2].xyz);

    // Positions
    let world_vertices = array<vec3<f32>, 3>(
        (transform * vec4((*vertices)[indices.x].a.xyz, 1.0)).xyz,
        (transform * vec4((*vertices)[indices.y].a.xyz, 1.0)).xyz,
        (transform * vec4((*vertices)[indices.z].a.xyz, 1.0)).xyz,
    );
    let world_position = mat3x3(world_vertices[0], world_vertices[1], world_vertices[2]) * barycentrics;

    let transform_determinant = determinant(transform_3x3);
    let determinant_sign = select(sign(transform_determinant), 1.0, transform_determinant == 0.0);

    // Calculate the triangle's area and geometric normal
    let edge01 = world_vertices[1] - world_vertices[0];
    let edge02 = world_vertices[2] - world_vertices[0];
    let triangle_cross = cross(edge01, edge02);
    let triangle_area = length(triangle_cross) / 2.0;
    let mesh_projected_area = -0.5 * f32(instance_geometry_ids.triangle_count) * determinant_sign * dot(triangle_cross, ray_direction);
    let geometric_world_normal = determinant_sign * normalize_or_zero(triangle_cross);

    // Mesh UVs
    let uvs = array(
        vec2((*vertices)[indices.x].b.z, (*vertices)[indices.x].b.w),
        vec2((*vertices)[indices.y].b.z, (*vertices)[indices.y].b.w),
        vec2((*vertices)[indices.z].b.z, (*vertices)[indices.z].b.w),
    );
    let mesh_uv = mat3x2(uvs[0], uvs[1], uvs[2]) * barycentrics;
    var texture_lod = ray_cone_texture_lod(triangle_cross, uvs, ray_direction, ray_cone_width);

    // Tangents
    let material_id = material_ids[instance_id];
    var world_tangent = vec4(0.0);
    if materials[material_id].normal_map_texture_id != TEXTURE_MAP_NONE {
        let tangent0 = (*vertices)[indices.x].tangent;
        let world_tangents = mat3x3(
            normalize_or_zero(transform_3x3 * tangent0.xyz),
            normalize_or_zero(transform_3x3 * (*vertices)[indices.y].tangent.xyz),
            normalize_or_zero(transform_3x3 * (*vertices)[indices.z].tangent.xyz),
        );
        world_tangent = vec4(world_tangents * barycentrics, tangent0.w * determinant_sign);
    }

    // Blend the vertex normals across the triangle. Normalize per vertex before interpolating, like the raster vertex shader does.
    let cofactor = mat3x3(cross(transform_3x3[1], transform_3x3[2]), cross(transform_3x3[2], transform_3x3[0]), cross(transform_3x3[0], transform_3x3[1]));
    let world_normals = mat3x3(
        normalize_or_zero(determinant_sign * (cofactor * load_normal(instance_geometry_ids.vertex_buffer_id, indices.x))),
        normalize_or_zero(determinant_sign * (cofactor * load_normal(instance_geometry_ids.vertex_buffer_id, indices.y))),
        normalize_or_zero(determinant_sign * (cofactor * load_normal(instance_geometry_ids.vertex_buffer_id, indices.z))),
    );
    let interpolated_world_normal = world_normals * barycentrics;
    let curvature = triangle_curvature(edge01, edge02, array(world_normals[0], world_normals[1], world_normals[2]));

    // Material pointer (make sure to keep this as a pointer to reduce register bloat)
    let material = &materials[material_id];

    // Material UVs
    let uv = material.uv_transform * mesh_uv + material.uv_translation;
    if texture_lod > TEXTURE_LOD_MIP_0 {
        texture_lod += 0.5 * log2(max(abs(determinant(material.uv_transform)), 1e-12));
    }

    // Apply the normal map
    let vertex_world_normal = normalize(interpolated_world_normal);
    var world_normal = vertex_world_normal;
    if material.normal_map_texture_id != TEXTURE_MAP_NONE {
        let TBN = calculate_tbn_mikktspace(interpolated_world_normal, world_tangent);
        let T = TBN[0];
        let B = TBN[1];
        let N = TBN[2];
        var Nt = sample_texture(material.normal_map_texture_id, uv, texture_lod).rgb * 2.0 - 1.0;
        if (material.flags & MATERIAL_FLAG_FLIP_NORMAL_MAP_Y) != 0u {
            Nt.y = -Nt.y;
        }
        Nt.z = sqrt(max(1.0 - dot(Nt.xy, Nt.xy), 0.0)); // Reconstruct Z to support two-channel normal maps
        Nt = vec3(Nt.xy * material.normal_map_scale, Nt.z);
        world_normal = normalize(Nt.x * T + Nt.y * B + Nt.z * N);
    }

    // Load the full material (kept last to reduce register bloat)
    let resolved_material = resolve_material(*material, uv, texture_lod);

    return ResolvedRayHitFull(
        world_position,
        world_normal,
        vertex_world_normal,
        geometric_world_normal,
        uv,
        curvature,
        triangle_area,
        mesh_projected_area,
        instance_geometry_ids.triangle_count,
        resolved_material,
        (material.flags & MATERIAL_FLAG_DOUBLE_SIDED) != 0u,
        instance_id,
        triangle_id,
        barycentrics,
    );
}

struct ResolvedEmissiveTriangle {
    world_position: vec3<f32>,
    /// Normal of the triangle itself, ignoring vertex normals and the normal map.
    geometric_world_normal: vec3<f32>,
    triangle_area: f32,
    /// Zero if masked out by alpha testing.
    emissive: vec3<f32>,
}

/// Like `resolve_triangle_data_full`, but only loads data needed for light sampling.
fn resolve_emissive_triangle(instance_id: u32, triangle_id: u32, barycentrics: vec3<f32>) -> ResolvedEmissiveTriangle {
    let instance_geometry_ids = geometry_ids[instance_id];
    let indices = load_indices(instance_geometry_ids, triangle_id);
    let vertices = &vertex_buffers[instance_geometry_ids.vertex_buffer_id].vertices;

    // Positions
    let transform = affine3_to_square(transforms[instance_id]);
    let world_vertices = array<vec3<f32>, 3>(
        (transform * vec4((*vertices)[indices.x].a.xyz, 1.0)).xyz,
        (transform * vec4((*vertices)[indices.y].a.xyz, 1.0)).xyz,
        (transform * vec4((*vertices)[indices.z].a.xyz, 1.0)).xyz,
    );
    let world_position = mat3x3(world_vertices[0], world_vertices[1], world_vertices[2]) * barycentrics;

    // Calculate the triangle's area and geometric normal
    let transform_determinant = determinant(mat3x3(transform[0].xyz, transform[1].xyz, transform[2].xyz));
    let determinant_sign = select(sign(transform_determinant), 1.0, transform_determinant == 0.0);
    let triangle_cross = cross(world_vertices[1] - world_vertices[0], world_vertices[2] - world_vertices[0]);
    let triangle_area = length(triangle_cross) / 2.0;
    let geometric_world_normal = determinant_sign * normalize_or_zero(triangle_cross);

    // UVs
    let material = &materials[material_ids[instance_id]];
    let mesh_uv = mat3x2((*vertices)[indices.x].b.zw, (*vertices)[indices.y].b.zw, (*vertices)[indices.z].b.zw) * barycentrics;
    let uv = material.uv_transform * mesh_uv + material.uv_translation;

    // Alpha test
    var alpha = material.alpha;
    if material.base_color_texture_id != TEXTURE_MAP_NONE {
        alpha *= sample_texture(material.base_color_texture_id, uv, TEXTURE_LOD_MIP_0).a;
    }
    let alpha_masked_out = alpha < material.alpha_cutoff;

    // Emissive
    var emissive = material.emissive.rgb;
    if material.emissive_texture_id != TEXTURE_MAP_NONE {
        emissive *= sample_texture(material.emissive_texture_id, uv, TEXTURE_LOD_MIP_0).rgb;
    }

    return ResolvedEmissiveTriangle(
        world_position,
        geometric_world_normal,
        triangle_area,
        select(emissive, vec3(0.0), alpha_masked_out),
    );
}

/// The BSDF only scatters light toward viewers on the side the normal points to, and returns zero otherwise.
/// At grazing angles, interpolated or normal-mapped normals can point away from the viewer even though
/// the triangle faces the viewer, which renders as a black outline. Bend the normal just enough to face the viewer.
fn bend_normal_towards_viewer(world_normal: vec3<f32>, wo: vec3<f32>) -> vec3<f32> {
    let NdotV = dot(world_normal, wo);
    return normalize(world_normal + max(MIN_SHADING_NDOTV - NdotV, 0.0) * wo);
}

/// Like `normalize`, but returns zero instead of NaN for a zero vector, e.g. a degenerate vertex normal.
fn normalize_or_zero(v: vec3<f32>) -> vec3<f32> {
    let length_squared = dot(v, v);
    return select(vec3(0.0), v * inverseSqrt(length_squared), length_squared > 0.0);
}
