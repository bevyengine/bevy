mod atmosphere;
mod binder;
mod blas;
mod extract;
mod types;

pub use atmosphere::AtmosphereBindings;
use bevy_asset::embedded_asset;
use bevy_shader::load_shader_library;
pub use binder::prepare_raytracing_scene_resources;
pub use binder::{RaytracingSceneBindings, RaytracingSceneNeedsPreviousFrameData};
pub use types::{RaytracingMaterial3d, RaytracingMesh3d};

use crate::SolariPlugins;
use atmosphere::AtmosphereFallbackUniform;
use bevy_app::{App, Plugin};
use bevy_ecs::schedule::IntoScheduleConfigs;
use bevy_render::{
    mesh::{
        allocator::{allocate_and_free_meshes, MeshAllocatorSettings},
        RenderMesh,
    },
    render_asset::prepare_assets,
    render_resource::{update_sparse_buffers, BufferUsages},
    renderer::{RenderDevice, RenderGraph, RenderGraphSystems},
    ExtractSchedule, GpuResourceAppExt, Render, RenderApp, RenderSystems,
};
use binder::{
    build_raytracing_tlas, prepare_raytracing_scene_bind_group, TlasInstanceSetupPipeline,
};
use blas::{compact_raytracing_blas, delete_raytracing_blas, prepare_raytracing_blas, BlasManager};
use extract::{
    extract_raytracing_directional_lights, extract_raytracing_environment_map_light,
    extract_raytracing_material_assets, extract_raytracing_point_lights,
    extract_raytracing_rect_lights, extract_raytracing_scene_meshes_and_materials,
    extract_raytracing_scene_structural, extract_raytracing_scene_transforms,
    extract_raytracing_spot_lights, ExtractedEnvironmentMapLight, StandardMaterialAssets,
};
use tracing::warn;

/// Creates acceleration structures and binding arrays of resources for raytracing.
pub struct RaytracingScenePlugin;

impl Plugin for RaytracingScenePlugin {
    fn build(&self, app: &mut App) {
        load_shader_library!(app, "bsdf.wesl");
        load_shader_library!(app, "bindings.wesl");
        load_shader_library!(app, "atmosphere.wesl");
        load_shader_library!(app, "ray_cone.wesl");
        load_shader_library!(app, "light_sampling.wesl");
        embedded_asset!(app, "binder/setup_tlas_instances.wesl");
    }

    fn finish(&self, app: &mut App) {
        let render_app = app.sub_app_mut(RenderApp);

        let render_device = render_app.world().resource::<RenderDevice>();
        let features = render_device.features();
        if !features.contains(SolariPlugins::required_wgpu_features()) {
            warn!(
                "RaytracingScenePlugin not loaded. GPU lacks support for required features: {:?}.",
                SolariPlugins::required_wgpu_features().difference(features)
            );
            return;
        }

        render_app
            .world_mut()
            .resource_mut::<MeshAllocatorSettings>()
            .extra_buffer_usages |= BufferUsages::BLAS_INPUT | BufferUsages::STORAGE;

        render_app
            .init_resource::<ExtractedEnvironmentMapLight>()
            .init_gpu_resource::<BlasManager>()
            .init_gpu_resource::<StandardMaterialAssets>()
            .init_gpu_resource::<RaytracingSceneBindings>()
            .init_gpu_resource::<TlasInstanceSetupPipeline>()
            .init_gpu_resource::<AtmosphereFallbackUniform>()
            .add_systems(
                ExtractSchedule,
                (
                    extract_raytracing_scene_structural,
                    extract_raytracing_scene_transforms,
                    extract_raytracing_scene_meshes_and_materials,
                    extract_raytracing_material_assets,
                    extract_raytracing_directional_lights,
                    extract_raytracing_point_lights,
                    extract_raytracing_spot_lights,
                    extract_raytracing_rect_lights,
                    extract_raytracing_environment_map_light,
                ),
            )
            .add_systems(
                Render,
                (
                    prepare_raytracing_blas
                        .in_set(RenderSystems::PrepareAssets)
                        .before(prepare_assets::<RenderMesh>)
                        .after(allocate_and_free_meshes),
                    compact_raytracing_blas
                        .in_set(RenderSystems::PrepareAssets)
                        .after(prepare_raytracing_blas),
                    prepare_raytracing_scene_resources.in_set(RenderSystems::PrepareResources),
                    prepare_raytracing_scene_bind_group.in_set(RenderSystems::PrepareBindGroups),
                ),
            )
            .add_systems(
                RenderGraph,
                (
                    build_raytracing_tlas
                        .after(update_sparse_buffers)
                        .in_set(RenderGraphSystems::Begin),
                    delete_raytracing_blas.in_set(RenderGraphSystems::Finish),
                ),
            );
    }
}
