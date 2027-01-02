import bevy_render::view::View;
import bevy_pbr::prepass::bindings::PreviousViewUniforms;
import package::scene::light_sampling::{LightSample, NULL_LIGHT_ID};
import constants::WORLD_CACHE_SIZE;

enable wgpu_ray_query;

@group(1) @binding(0) var view_output: texture_storage_2d<rgba16float, read_write>;
@group(1) @binding(1) var<storage, read_write> light_tile_samples: array<LightSample>;
@group(1) @binding(2) var<storage, read_write> light_tile_resolved_samples: array<ResolvedLightSamplePacked>;
@group(1) @binding(3) var gbuffer: texture_2d<u32>;
@group(1) @binding(4) var depth_buffer: texture_depth_2d;
@if(MOTION_VECTORS_READ_WRITE)
@group(1) @binding(5) var motion_vectors: texture_storage_2d<rg16float, read_write>;
@else
@group(1) @binding(5) var motion_vectors: texture_2d<f32>;
@group(1) @binding(6) var<uniform> view: View;
@group(1) @binding(7) var<uniform> previous_view: PreviousViewUniforms;
@group(1) @binding(8) var<storage, read_write> world_cache: WorldCache;
@group(1) @binding(9) var<uniform> constants: SolariLightingSettings;

@if(RESTIR) {
@group(1) @binding(13) var previous_gbuffer: texture_2d<u32>;
@group(1) @binding(14) var previous_depth_buffer: texture_depth_2d;
@group(1) @binding(15) var<storage, read_write> reservoirs_a: array<Reservoir>;
@group(1) @binding(16) var<storage, read_write> reservoirs_b: array<Reservoir>;
}

@if(DENOISER_GUIDE_BUFFERS) {
@group(2) @binding(0) var diffuse_albedo: texture_storage_2d<rgba8unorm, write>;
@group(2) @binding(1) var specular_albedo: texture_storage_2d<rgba8unorm, write>;
@group(2) @binding(2) var normal_roughness: texture_storage_2d<rgba16float, write>;
@group(2) @binding(3) var denoiser_depth: texture_storage_2d<r32float, write>;
@group(2) @binding(4) var specular_motion_vectors: texture_storage_2d<rg16float, write>;
@group(2) @binding(5) var<storage, read_write> psr_records_a: array<PsrRecordA>;
@group(2) @binding(6) var<storage, read_write> psr_records_b: array<PsrRecordB>;
@group(2) @binding(7) var<storage, read_write> psr_records_c: array<PsrRecordC>;

/// Where a mirror chain ended
struct PsrRecordA {
    /// Instance ID in bits 0-23, `PSR_RECORD_*` flags in bits 24+. 0 if the pixel has no record.
    instance_id_and_flags: u32,
    triangle_id: u32,
    /// 2x unorm16
    barycentrics: u32,
    reflection_length: f32,
}

/// Mirror chain past the primary surface
struct PsrRecordB {
    /// Mirror chain rotor, 4x f16
    mirror_rotor_xy: u32,
    mirror_rotor_zw: u32,
    /// RGB unorm10x3
    throughput: u32,
    /// Hit world normal, octahedral 2x unorm16
    hit_normal: u32,
}

/// Material at the hit
struct PsrRecordC {
    /// sqrt(base_color) and metallic, 4x unorm8
    base_color_metallic: u32,
    /// perceptual_roughness and sqrt(F0) of the dielectric, 2x unorm16
    roughness_F0_sqrt: u32,
}
}

fn load_motion_vector(pixel_id: vec2<u32>) -> vec2<f32> {
    @if(MOTION_VECTORS_READ_WRITE)
    return textureLoad(motion_vectors, pixel_id).xy;
    @else
    return textureLoad(motion_vectors, pixel_id, 0).xy;
}

/// User-configurable settings from the `SolariLighting` component, plus per-frame
/// state. Field order and types must match `SolariLightingUniforms` in `prepare.rs`.
struct SolariLightingSettings {
    confidence_weight_cap: f32,
    primary_local_light_samples: u32,
    secondary_local_light_samples: u32,
    max_bounces: u32,
    world_cache_max_temporal_samples: f32,
    world_cache_local_light_sample_count: u32,
    world_cache_max_gi_ray_distance: f32,
    world_cache_max_cell_updates_per_frame: u32,
    world_cache_position_base_cell_size: f32,
    world_cache_position_lod_scale: f32,
    frame_rng: u32,
    reset: u32,
}

/// Don't adjust the size of this struct without also adjusting `prepare::RESOLVED_LIGHT_SAMPLE_STRUCT_SIZE`.
struct ResolvedLightSamplePacked {
    a: vec4<u32>,
    b: vec4<u32>,
}

/// Don't adjust the size of this struct without also adjusting `prepare::RESERVOIR_STRUCT_SIZE`.
struct Reservoir {
    sample_point_world_position: vec3<f32>,
    unbiased_contribution_weight: f32,
    radiance: vec3<f32>,
    confidence_weight: f32,
    sample_point_world_normal: vec2<f32>,
    light_sample: LightSample,
}

fn empty_reservoir() -> Reservoir {
    return Reservoir(
        vec3(0.0),
        0.0,
        vec3(0.0),
        0.0,
        vec2(0.0),
        LightSample(NULL_LIGHT_ID, 0u),
    );
}

struct WorldCacheGeometryData {
    world_position: vec3<f32>,
    padding_a: u32,
    world_normal: vec3<f32>,
    padding_b: u32,
}

/// Keep in sync with the packed world-cache layout constants in `prepare.rs`.
struct WorldCache {
    checksums: array<atomic<u32>, WORLD_CACHE_SIZE>,
    @if(WORLD_CACHE_NON_ATOMIC_LIFE_BUFFER)
    life: array<u32, WORLD_CACHE_SIZE>,
    @else
    life: array<atomic<u32>, WORLD_CACHE_SIZE>,
    radiance: array<vec4<f32>, WORLD_CACHE_SIZE>,
    geometry_data: array<WorldCacheGeometryData, WORLD_CACHE_SIZE>,
    luminance_deltas: array<f32, WORLD_CACHE_SIZE>,
    a: array<u32, WORLD_CACHE_SIZE>,
    b: array<u32, WORLD_CACHE_SIZE / 1024u>,
    active_cell_indices: array<u32, WORLD_CACHE_SIZE>,
    active_cells_count: u32,
    update_window_start: u32,
}
