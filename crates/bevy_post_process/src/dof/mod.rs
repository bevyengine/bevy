//! Depth of field, a postprocessing effect that simulates camera focus.
//!
//! By default, Bevy renders all objects in full focus: regardless of depth, all
//! objects are rendered perfectly sharp (up to output resolution). Real lenses,
//! however, can only focus on objects at a specific distance. The distance
//! between the nearest and furthest objects that are in focus is known as
//! [depth of field], and this term is used more generally in computer graphics
//! to refer to the effect that simulates focus of lenses.
//!
//! Attaching [`DepthOfField`] to a camera causes Bevy to simulate the
//! focus of a camera lens. The implementation is based on:
//!
//! - Jorge Jimenez, [Next Generation Post Processing in Call of Duty: Advanced
//!   Warfare][Jimenez14], SIGGRAPH 2014
//! - Guillaume Abadie, [A Life of a Bokeh][Abadie18], SIGGRAPH 2018
//! - Brian Karis, [High Quality Temporal Supersampling][Karis14], SIGGRAPH 2014
//!
//! [Depth of field]: https://en.wikipedia.org/wiki/Depth_of_field
//! [Jimenez14]: http://www.iryoku.com/next-generation-post-processing-in-call-of-duty-advanced-warfare
//! [Abadie18]: https://advances.realtimerendering.com/s2018/
//! [Karis14]: https://advances.realtimerendering.com/s2014/#_HIGH-QUALITY_TEMPORAL_SUPERSAMPLING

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

/// A plugin that adds support for the depth of field effect to Bevy.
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
        embedded_asset!(app, "smooth_layers.wesl");
        embedded_asset!(app, "temporal_filter.wesl");
        app.add_plugins((
            ExtractComponentPlugin::<DepthOfField>::default(),
            UniformComponentPlugin::<DepthOfFieldUniform>::default(),
        ))
        .add_systems(
            First,
            settings::clear_reset.ambiguous_with(MessageUpdateSystems),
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
                (
                    pipeline::init_pipelines,
                    resources::remove_resources_of_lost_device,
                ),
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
            // This runs before TAA, because small lights flicker in its output when they move, and
            // blurring them would make entire discs flicker. Its output also doesn't match the
            // depth texture, which has the jitter of the current frame.
            .add_systems(
                Core3d,
                depth_of_field
                    .before(temporal_anti_alias)
                    .in_set(Core3dSystems::EarlyPostProcess),
            );
    }
}

fn missing_support(render_world: &World) -> Option<&'static str> {
    let adapter = render_world.resource::<RenderAdapter>();
    let flags = adapter.get_downlevel_capabilities().flags;
    let storage_format = adapter
        .get_texture_format_features(TextureFormat::Rgba16Float)
        .allowed_usages
        .contains(TextureUsages::STORAGE_BINDING);
    // Use the limits of the device instead of the adapter, to respect `WGPU_SETTINGS_PRIO`.
    let limits = render_world.resource::<RenderDevice>().limits();
    if !flags.contains(DownlevelFlags::COMPUTE_SHADERS) {
        Some("compute shaders")
    } else if !flags.contains(DownlevelFlags::INDIRECT_EXECUTION) {
        Some("indirect draws")
    } else if !flags.contains(DownlevelFlags::VERTEX_STORAGE) {
        Some("storage buffers in vertex shaders")
    } else if !storage_format || limits.max_storage_textures_per_shader_stage < 2 {
        Some("two TextureFormat::Rgba16Float storage textures")
    } else if limits.max_storage_buffers_per_shader_stage < 2 {
        Some("two storage buffers")
    } else {
        None
    }
}
