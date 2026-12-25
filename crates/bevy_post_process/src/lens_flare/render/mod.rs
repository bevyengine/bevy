//! The flare's render world side. Each frame, for each view: [`kernels`] keeps the convolution
//! kernels up to date, [`textures`] and [`uniforms`] set up what the passes work on, [`pipeline`]
//! picks the shaders, and [`passes`] makes the flare and adds it to the image. [`settle`]
//! averages it over frames in between.

mod kernels;
mod passes;
mod pipeline;
mod settle;
mod textures;
mod uniforms;

use crate::{
    bloom::bloom, dof::depth_of_field, effect_stack::post_processing, motion_blur::motion_blur,
};
use bevy_anti_alias::TemporalAntiAliasSystems;
use bevy_app::{App, PostUpdate};
use bevy_asset::{embedded_asset, AssetEventSystems};
use bevy_camera::{Camera3d, Projection};
use bevy_core_pipeline::{
    schedule::{Core3d, Core3dSystems},
    tonemapping::tonemapping,
};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::{QueryItem, With},
    schedule::IntoScheduleConfigs,
    system::{Commands, Query},
};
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
use kernels::{prepare_kernels, ViewKernels};
pub(crate) use passes::{add_lens_flare, make_lens_flare};
use pipeline::{
    init_pipeline, prepare_bind_groups, prepare_pipelines, LensFlarePipeline, ViewBindGroups,
    ViewPipelines,
};
use settle::{init_settle_pipeline, prepare_history, ViewHistory};
use textures::prepare_textures;
pub(crate) use textures::ViewTextures;
use uniforms::{prepare_uniforms, ViewUniforms};

/// The format of the flare and of every image it is made from.
const LAYER_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

/// The smallest FFT grid.
const SMALLEST_GRID: u32 = 512;

/// The workgroup memory that the `n` grid needs: one row or column, 16 bytes a texel. On the
/// smallest grid, `clamp_fireflies` needs a little more.
fn workgroup_memory(n: u32) -> u32 {
    (n * 16).max(34 * 34 * 8)
}

/// [`LensFlare`] and the camera's vertical field of view, in the render world.
#[derive(Component, Clone)]
#[require(ViewUniforms)]
pub struct ExtractedLensFlare {
    pub(crate) settings: LensFlare,
    vertical_fov: f32,
}

impl SyncComponent<RenderApp> for LensFlare {
    type Target = (
        ExtractedLensFlare,
        ViewKernels,
        ViewTextures,
        ViewUniforms,
        ViewPipelines,
        ViewBindGroups,
        ViewHistory,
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

/// The parts that don't depend on the GPU.
pub(crate) fn build(app: &mut App) {
    embedded_asset!(app, "lens_flare.wesl");
    embedded_asset!(app, "composite.wesl");
    embedded_asset!(app, "settle.wesl");
    app.add_plugins(ExtractComponentPlugin::<LensFlare>::default());
    if app.get_sub_app(RenderApp).is_some() {
        app.init_resource::<ApertureMasks>()
            // Reads this frame's image events, so an image is not read again on the next frame.
            .add_systems(PostUpdate, update_aperture_masks.after(AssetEventSystems))
            .add_plugins(ExtractResourcePlugin::<ApertureMasks>::default());
    }
}

/// Adds the rendering, once the GPU is known and Bevy's own passes are in the schedule.
pub(crate) fn finish(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    if let Some(missing) = unsupported(
        render_app.world().resource::<RenderAdapter>(),
        render_app.world().resource::<RenderDevice>(),
    ) {
        warn!("LensFlarePlugin not loaded. GPU lacks support for {missing}.");
        return;
    }
    render_app
        .init_gpu_resource::<SpecializedComputePipelines<LensFlarePipeline>>()
        .init_gpu_resource::<SpecializedRenderPipelines<LensFlarePipeline>>()
        .add_systems(
            RenderStartup,
            (init_pipeline, init_settle_pipeline, forget_gpu_state),
        )
        .add_systems(
            Render,
            // The kernels set the textures' sizes, and together they decide what to run.
            (
                (
                    prepare_kernels,
                    prepare_textures,
                    (prepare_uniforms, prepare_pipelines, prepare_history),
                )
                    .chain()
                    .in_set(RenderSystems::PrepareResources),
                prepare_bind_groups.in_set(RenderSystems::PrepareBindGroups),
            ),
        )
        .add_systems(
            Core3d,
            (
                // Temporal antialiasing dims small lights, and an upscaler leaves an image of
                // another size.
                make_lens_flare
                    .before(TemporalAntiAliasSystems)
                    .in_set(Core3dSystems::EarlyPostProcess),
                // Flares form in the lens, so nothing in the scene is in front of them or behind
                // them. The vignette and lens distortion apply to flares too.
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

/// What the effect needs and the GPU lacks, if anything.
fn unsupported(adapter: &RenderAdapter, device: &RenderDevice) -> Option<&'static str> {
    if !adapter
        .get_downlevel_capabilities()
        .flags
        .contains(DownlevelFlags::COMPUTE_SHADERS)
    {
        return Some("compute shaders");
    }
    if !adapter
        .get_texture_format_features(LAYER_FORMAT)
        .allowed_usages
        .contains(TextureUsages::STORAGE_BINDING)
    {
        return Some("writing half float textures from compute shaders");
    }
    let limits = device.limits();
    if limits.max_storage_textures_per_shader_stage < 1
        || limits.max_storage_buffers_per_shader_stage < 4
    {
        return Some("enough storage textures and buffers per shader");
    }
    if limits.max_compute_invocations_per_workgroup < 256
        || limits.max_compute_workgroup_size_x < 256
        || limits.max_compute_workgroup_storage_size < workgroup_memory(SMALLEST_GRID)
    {
        return Some("compute workgroups of 256 threads and 9 KiB");
    }
    None
}

/// Drops buffers and textures that belong to an earlier render device. `RenderStartup` runs again
/// when a lost device is replaced.
fn forget_gpu_state(mut commands: Commands, views: Query<Entity, With<ExtractedLensFlare>>) {
    for entity in &views {
        commands
            .entity(entity)
            .remove::<<LensFlare as SyncComponent<RenderApp>>::Target>();
    }
}
