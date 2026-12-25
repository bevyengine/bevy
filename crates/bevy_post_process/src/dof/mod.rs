//! Depth of field, a post-processing effect that simulates the focus of a camera lens.
//!
//! Add the [`DepthOfField`] component to a camera to blur what it isn't focused on.
//!
//! The technique is after Jimenez, "Next Generation Post Processing in Call of Duty: Advanced
//! Warfare" (SIGGRAPH 2014), and Abadie, "A Life of a Bokeh" (SIGGRAPH 2018). Its passes, each in
//! the shader of the same name:
//!
//! 1. `downsample` shrinks the image with each pixel's blur radius, and finds the
//!    largest radii in each tile.
//! 2. `dilate` finds the largest radii that reach each tile from the tiles around it.
//! 3. `temporal_filter` averages the image over the last frames, if there are motion vectors.
//! 4. `find_lights` takes small bright things out of the image.
//! 5. `gather` blurs the image into a background and a foreground layer.
//! 6. `smooth_layers` averages out the gather's noise.
//! 7. `composite` puts the layers together at full size, with what is in focus.
//! 8. `draw_lights` adds the small bright things, each as an image of the aperture.

mod node;
mod pipeline;
mod resources;
mod settings;

pub use node::depth_of_field;
pub use settings::{
    calculate_focal_length, DepthOfField, DepthOfFieldResolution, DepthOfFieldUniform,
};

use bevy_anti_alias::taa::temporal_anti_alias;
use bevy_app::{App, First, Plugin};
use bevy_asset::embedded_asset;
use bevy_core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy_ecs::{message::MessageUpdateSystems, schedule::IntoScheduleConfigs, world::World};
use bevy_render::{
    extract_component::{ExtractComponentPlugin, UniformComponentPlugin},
    render_resource::{DownlevelFlags, SpecializedRenderPipelines, TextureFormat, TextureUsages},
    renderer::{RenderAdapter, RenderDevice},
    GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems,
};
use bevy_shader::load_shader_library;
use pipeline::DepthOfFieldPipelines;
use tracing::warn;

/// Adds support for depth of field to the app. See [`DepthOfField`] for details.
#[derive(Default)]
pub struct DepthOfFieldPlugin;

impl Plugin for DepthOfFieldPlugin {
    fn build(&self, app: &mut App) {
        load_shader_library!(app, "layers.wesl");
        load_shader_library!(app, "light.wesl");
        load_shader_library!(app, "utils.wesl");
        embedded_asset!(app, "composite.wesl");
        embedded_asset!(app, "dilate.wesl");
        embedded_asset!(app, "downsample.wesl");
        embedded_asset!(app, "draw_lights.wesl");
        embedded_asset!(app, "find_lights.wesl");
        embedded_asset!(app, "gather.wesl");
        embedded_asset!(app, "coarse.wesl");
        embedded_asset!(app, "smooth_layers.wesl");
        embedded_asset!(app, "temporal_filter.wesl");
        app.add_plugins((
            ExtractComponentPlugin::<DepthOfField>::default(),
            UniformComponentPlugin::<DepthOfFieldUniform>::default(),
        ))
        .add_systems(
            First,
            settings::finish_reset.ambiguous_with(MessageUpdateSystems),
        );
    }

    fn finish(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        if let Some(missing) = missing_support(render_app.world()) {
            warn!("DepthOfFieldPlugin not loaded. GPU lacks support for {missing}.");
            return;
        }

        render_app
            .init_gpu_resource::<SpecializedRenderPipelines<DepthOfFieldPipelines>>()
            .add_systems(
                RenderStartup,
                (pipeline::init_pipelines, resources::remove_lost_resources),
            )
            .add_systems(
                Render,
                (
                    resources::configure_depth_usages
                        .in_set(RenderSystems::PrepareViews)
                        .ambiguous_with(RenderSystems::PrepareViews),
                    pipeline::prepare_composite_pipelines.in_set(RenderSystems::Prepare),
                    (
                        resources::prepare_textures,
                        resources::prepare_history.after(pipeline::prepare_composite_pipelines),
                        resources::prepare_lights,
                    )
                        .in_set(RenderSystems::PrepareResources),
                ),
            )
            // Temporal antialiasing makes small bright things flicker, which would show in the whole
            // disc each blurs into. Its depth is also of this frame, unlike the image after it.
            // Motion blur and bloom are in the next set, `PostProcess`: things blur by their
            // motion while the shutter is open, however sharp the lens made them.
            .add_systems(
                Core3d,
                depth_of_field
                    .before(temporal_anti_alias)
                    .in_set(Core3dSystems::EarlyPostProcess),
            );
    }
}

/// What the effect needs and the GPU doesn't have.
fn missing_support(render_world: &World) -> Option<&'static str> {
    let adapter = render_world.resource::<RenderAdapter>();
    let flags = adapter.get_downlevel_capabilities().flags;
    let storage_format = adapter
        .get_texture_format_features(TextureFormat::Rgba16Float)
        .allowed_usages
        .contains(TextureUsages::STORAGE_BINDING);
    // The device's limits, unlike the adapter's, take `WGPU_SETTINGS_PRIO` into account.
    let limits = render_world.resource::<RenderDevice>().limits();
    if !flags.contains(DownlevelFlags::COMPUTE_SHADERS) {
        Some("compute shaders")
    } else if !flags.contains(DownlevelFlags::INDIRECT_EXECUTION) {
        Some("indirect draws")
    } else if !flags.contains(DownlevelFlags::VERTEX_STORAGE) {
        Some("storage buffers in vertex shaders")
    } else if !storage_format || limits.max_storage_textures_per_shader_stage < 3 {
        Some("three storage textures, and TextureFormat::Rgba16Float for them")
    } else if limits.max_storage_buffers_per_shader_stage < 2 {
        Some("two storage buffers")
    } else {
        None
    }
}
