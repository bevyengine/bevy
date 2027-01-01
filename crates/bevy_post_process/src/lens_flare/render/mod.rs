//! The render world side of [`LensFlare`].

mod kernels;
mod passes;
mod pipeline;
mod textures;
mod uniforms;

use crate::{
    bloom::bloom, dof::depth_of_field, effect_stack::post_processing, motion_blur::motion_blur,
};
use bevy_app::{App, PostUpdate};
use bevy_asset::{embedded_asset, AssetEventSystems};
use bevy_camera::{Camera3d, Projection};
use bevy_core_pipeline::{
    schedule::{Core3d, Core3dSystems, TemporalAntiAliasSystems},
    tonemapping::tonemapping,
};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::{QueryItem, With},
    schedule::IntoScheduleConfigs,
    system::{Commands, Query},
};
use bevy_math::Vec4;
use bevy_render::{
    extract_component::{ExtractComponent, ExtractComponentPlugin},
    extract_resource::ExtractResourcePlugin,
    render_resource::{
        DownlevelFlags, SpecializedComputePipelines, SpecializedRenderPipelines, TextureFormat,
        TextureUsages,
    },
    renderer::{RenderAdapter, RenderDevice},
    sync_component::SyncComponent,
    GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems,
};
use tracing::warn;

use crate::lens_flare::{
    mask::{update_aperture_masks, ApertureMasks},
    LensFlare,
};
use kernels::{prepare_kernels, PendingKernels, ViewKernels};
use passes::{add_lens_flare, make_lens_flare};
use pipeline::{
    init_pipeline, prepare_bind_groups, prepare_pipelines, LensFlarePipeline, ViewBindGroups,
    ViewPipelines,
};
use textures::{prepare_textures, ViewTextures};
use uniforms::{prepare_uniforms, ViewUniforms};

const LAYER_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

const SMALLEST_GRID: u32 = 512;

fn workgroup_memory_bytes(n: u32) -> u32 {
    n * size_of::<Vec4>() as u32
}

#[derive(Component, Clone)]
#[require(PendingKernels, ViewUniforms)]
pub struct ExtractedLensFlare {
    settings: LensFlare,
    vertical_fov: f32,
}

impl SyncComponent<RenderApp> for LensFlare {
    type Target = (
        ExtractedLensFlare,
        PendingKernels,
        ViewKernels,
        ViewTextures,
        ViewUniforms,
        ViewPipelines,
        ViewBindGroups,
    );
}

impl ExtractComponent<RenderApp> for LensFlare {
    type QueryData = (&'static Self, Option<&'static Projection>);
    type QueryFilter = With<Camera3d>;
    type Out = ExtractedLensFlare;

    fn extract_component((settings, projection): QueryItem<Self::QueryData>) -> Option<Self::Out> {
        let vertical_fov = match projection {
            Some(Projection::Perspective(perspective)) => perspective.fov,
            _ => 50f32.to_radians(),
        };
        Some(ExtractedLensFlare {
            settings: settings.clone(),
            vertical_fov,
        })
    }
}

pub(crate) fn build(app: &mut App) {
    embedded_asset!(app, "lens_flare.wesl");
    embedded_asset!(app, "composite.wesl");
    embedded_asset!(app, "temporal.wesl");
    app.add_plugins(ExtractComponentPlugin::<LensFlare>::default());
    if app.get_sub_app(RenderApp).is_some() {
        app.init_resource::<ApertureMasks>()
            // Before this frame's asset events, a new image would be read now and again next frame.
            .add_systems(PostUpdate, update_aperture_masks.after(AssetEventSystems))
            .add_plugins(ExtractResourcePlugin::<ApertureMasks>::default());
    }
}

pub(crate) fn finish(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    if !is_supported(
        render_app.world().resource::<RenderAdapter>(),
        render_app.world().resource::<RenderDevice>(),
    ) {
        warn!(
            "LensFlarePlugin not loaded. It needs compute shaders with 256 threads and 8 KiB per \
             workgroup, and that can write half float textures."
        );
        return;
    }
    render_app
        .init_gpu_resource::<SpecializedComputePipelines<LensFlarePipeline>>()
        .init_gpu_resource::<SpecializedRenderPipelines<LensFlarePipeline>>()
        .add_systems(RenderStartup, (init_pipeline, forget_gpu_state))
        .add_systems(
            Render,
            (
                (
                    prepare_kernels,
                    prepare_textures,
                    (prepare_uniforms, prepare_pipelines),
                )
                    .chain()
                    .in_set(RenderSystems::PrepareResources),
                prepare_bind_groups.in_set(RenderSystems::PrepareBindGroups),
            ),
        )
        .add_systems(
            Core3d,
            (
                // TAA dims small lights, so their flares would be too dim after it.
                make_lens_flare
                    .before(TemporalAntiAliasSystems)
                    .in_set(Core3dSystems::EarlyPostProcess),
                // Flares form in the lens, so the scene's motion and depth shouldn't blur them.
                add_lens_flare
                    .after(bloom)
                    .after(motion_blur)
                    .after(depth_of_field)
                    .before(post_processing)
                    .before(tonemapping)
                    .in_set(Core3dSystems::PostProcess),
            ),
        );
}

fn is_supported(adapter: &RenderAdapter, device: &RenderDevice) -> bool {
    let limits = device.limits();
    let layer_format = adapter.get_texture_format_features(LAYER_FORMAT);
    adapter
        .get_downlevel_capabilities()
        .flags
        .contains(DownlevelFlags::COMPUTE_SHADERS)
        && layer_format
            .allowed_usages
            .contains(TextureUsages::STORAGE_BINDING)
        && limits.max_storage_textures_per_shader_stage >= 1
        && limits.max_storage_buffers_per_shader_stage >= 4
        && limits.max_compute_invocations_per_workgroup >= 256
        && limits.max_compute_workgroup_size_x >= 256
        && limits.max_compute_workgroup_storage_size >= workgroup_memory_bytes(SMALLEST_GRID)
}

/// [`RenderStartup`] runs again after the device is lost, when the views' resources are invalid.
fn forget_gpu_state(mut commands: Commands, views: Query<Entity, With<ExtractedLensFlare>>) {
    for entity in &views {
        commands
            .entity(entity)
            .remove::<<LensFlare as SyncComponent<RenderApp>>::Target>();
    }
}
