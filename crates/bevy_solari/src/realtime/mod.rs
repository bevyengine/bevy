mod extract;
mod node;
mod prepare;

use crate::{
    scene::{prepare_raytracing_scene_resources, RaytracingSceneBindings},
    SolariPlugins,
};
use bevy_app::{App, Plugin, PostUpdate};
use bevy_asset::embedded_asset;
use bevy_camera::Hdr;
use bevy_core_pipeline::{
    core_3d::main_opaque_pass_3d,
    prepass::{
        DeferredPrepass, DeferredPrepassDoubleBuffer, DepthPrepass, DepthPrepassDoubleBuffer,
        MotionVectorPrepass,
    },
    schedule::{Core3d, Core3dSystems},
};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::{Has, With},
    reflect::ReflectComponent,
    schedule::IntoScheduleConfigs,
    system::{Commands, Query},
};
use bevy_light::AtmosphereEnvironmentMapLight;
use bevy_pbr::DefaultOpaqueRendererMethod;
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_render::{
    init_gpu_resource, renderer::RenderDevice, ExtractSchedule, Render, RenderApp, RenderStartup,
    RenderSystems,
};
use bevy_shader::load_shader_library;
use extract::extract_solari_lighting;
use node::{init_solari_lighting_pipelines, solari_lighting};
use prepare::{
    prepare_solari_lighting_resources, setup_raytracing_scene_needs_previous_frame_data,
};
use tracing::warn;

/// Raytraced direct and indirect lighting.
///
/// When using this plugin, it's highly recommended to set `shadow_maps_enabled: false` on all lights, as Solari replaces
/// traditional shadow mapping.
pub struct SolariLightingPlugin;

impl Plugin for SolariLightingPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "no_restir_entry.wesl");
        embedded_asset!(app, "restir_entry.wesl");
        embedded_asset!(app, "world_cache_compact.wesl");
        embedded_asset!(app, "world_cache_update.wesl");
        load_shader_library!(app, "bindings.wesl");
        load_shader_library!(app, "gbuffer_utils.wesl");
        load_shader_library!(app, "initial_path.wesl");
        load_shader_library!(app, "light_candidates.wesl");
        load_shader_library!(app, "presample_light_tiles.wesl");
        load_shader_library!(app, "resolve_denoiser_guides.wesl");
        load_shader_library!(app, "restir.wesl");
        load_shader_library!(app, "world_cache_query.wesl");

        app.insert_resource(DefaultOpaqueRendererMethod::deferred());
    }

    fn finish(&self, app: &mut App) {
        let features = app
            .sub_app(RenderApp)
            .world()
            .resource::<RenderDevice>()
            .features();
        if !features.contains(SolariPlugins::required_wgpu_features()) {
            warn!(
                "SolariLightingPlugin not loaded. GPU lacks support for required features: {:?}.",
                SolariPlugins::required_wgpu_features().difference(features)
            );
            return;
        }

        app.add_systems(
            PostUpdate,
            (
                manage_prepass_double_buffers,
                disable_atmosphere_env_map_filtering,
            ),
        );

        app.sub_app_mut(RenderApp)
            .add_systems(
                RenderStartup,
                init_solari_lighting_pipelines.after(init_gpu_resource::<RaytracingSceneBindings>),
            )
            .add_systems(ExtractSchedule, extract_solari_lighting)
            .add_systems(
                Render,
                (
                    prepare_solari_lighting_resources,
                    setup_raytracing_scene_needs_previous_frame_data
                        .before(prepare_raytracing_scene_resources),
                )
                    .in_set(RenderSystems::PrepareResources),
            )
            .add_systems(
                Core3d,
                solari_lighting
                    .before(main_opaque_pass_3d)
                    .in_set(Core3dSystems::MainPass),
            );
    }
}

/// A component for a 3d camera entity to enable the Solari raytraced lighting system.
///
/// Must be used with `CameraMainTextureUsages::default().with(TextureUsages::STORAGE_BINDING)`, and
/// `Msaa::Off`.
#[derive(Component, Reflect, Clone)]
#[reflect(Component, Default, Clone)]
#[require(Hdr, DeferredPrepass, DepthPrepass, MotionVectorPrepass)]
pub struct SolariLighting {
    /// [ReSTIR](https://en.wikipedia.org/wiki/Spatiotemporal_reservoir_resampling) is a technique to reuse path samples
    /// between pixels and frames. This dramatically reduces noise, at the cost of a few extra rays per pixel.
    ///
    /// However, modern denoisers cope well with very noisy input. In many cases, turning this on
    /// won't dramatically improve quality after denoising.
    ///
    /// If you want more fine shadow detail, or have scenes with more difficult lighting conditions,
    /// turning this on may improve quality and stability, at the cost of a decent chunk of performance.
    ///
    /// Whether to enable this setting or not will be very scene dependent.
    ///
    /// Defaults to `false`.
    pub restir: bool,

    /// Maximum confidence weight (effective temporal history length) a pixel
    /// can accumulate during temporal resampling.
    ///
    /// Has no effect when [`SolariLighting::restir`] is `false`.
    ///
    /// Higher values are more stable but slower to react to lighting changes
    /// and will lead to increased artifacts.
    pub confidence_weight_cap: f32,

    /// Number of local (point, spot, rect, and emissive mesh) light samples taken for the
    /// camera's primary hit during pathtracing. Directional lights get one sample of their own
    /// on top of these.
    ///
    /// Higher values reduce noise in directly-lit areas at the cost of more work
    /// per frame. Lower values are faster but noisier.
    pub primary_local_light_samples: u32,

    /// Number of local (point, spot, rect, and emissive mesh) light samples taken at each indirect
    /// bounce during pathtracing. Directional lights get one sample of their own on top of these.
    ///
    /// Higher values reduce noise in indirect lighting at the cost of more work
    /// per frame. Lower values are faster but noisier.
    pub secondary_local_light_samples: u32,

    /// Maximum number of bounces traced when pathtracing.
    ///
    /// Higher values capture more detail in nested reflections and more indirect lighting,
    /// at the cost of more rays traced per frame. Lower values are faster but lose
    /// multi-bounce lighting for specular reflection paths.
    pub max_bounces: u32,

    /// How responsive the world cache is to changes in lighting.
    ///
    /// Higher values accumulate more temporal history, giving more stable but
    /// less responsive (slower to update) lighting. Lower values react faster
    /// but are noisier and less stable.
    pub world_cache_max_temporal_samples: f32,

    /// How many local (point, spot, rect, and emissive mesh) light samples each world cache cell
    /// takes when updating each frame. Directional lights get one sample of their own on top of
    /// these.
    ///
    /// Higher values reduce noise in cached lighting at the cost of more work
    /// per frame. Lower values are faster but noisier.
    pub world_cache_local_light_sample_count: u32,

    /// Maximum distance to trace GI rays between two world cache cells.
    ///
    /// Higher values capture indirect light from farther away for more accurate
    /// GI at the cost of longer (more expensive) ray traversal and increased noise.
    /// Lower values are faster and less noisy but may miss distant lighting or leak sky lighting.
    ///
    /// Rays that miss within this distance are treated as reaching the environment
    /// map light, and leak sky lighting into the cache.
    pub world_cache_max_gi_ray_distance: f32,

    /// Maximum number of world cache cells to update each frame.
    ///
    /// Higher values let the cache converge faster after lighting changes at the
    /// cost of more work per frame. Lower values are cheaper but make the cache
    /// slower to update.
    ///
    /// When there are more active cells than this number, this many of them are updated
    /// per frame, taking turns, so each active cell is updated about once every
    /// `active_cells / world_cache_max_cell_updates_per_frame` frames (rounded up).
    ///
    /// When there are fewer active cells than this, all of them update every frame.
    pub world_cache_max_cell_updates_per_frame: u32,

    /// Size of a world cache cell at the lowest LOD, in meters.
    ///
    /// Smaller values give finer spatial resolution and more detailed indirect
    /// lighting at the cost of more cells to fill and update. Larger values are
    /// cheaper but coarser, which can cause light leaking.
    pub world_cache_position_base_cell_size: f32,

    /// How fast the world cache transitions between LODs as a function of
    /// distance to the camera.
    ///
    /// Higher values keep cells small (high detail) out to greater distances for
    /// better quality at the cost of more cells to fill. Lower values transition
    /// to larger cells sooner, which is cheaper but coarser farther from the
    /// camera.
    pub world_cache_position_lod_scale: f32,

    /// Treat all geometry as opaque when tracing rays to update the world cache.
    ///
    /// When enabled, world cache rays skip alpha testing, which makes them cheaper to trace,
    /// at the cost of alpha-masked geometry (such as foliage) being treated as fully opaque
    /// by the world cache.
    ///
    /// This can cause a slight loss of energy in indirect lighting for alpha-masked geometry,
    /// in exchange for increasing performance a bit.
    ///
    /// Defaults to `true`.
    pub world_cache_force_opaque: bool,

    /// Set to true to delete Solari's temporal history (data from previous frames),
    /// including cached lighting in the world cache.
    ///
    /// Useful for preventing ghosting when the history is no longer
    /// representative of the current frame, such as in sudden camera cuts.
    ///
    /// Also useful when switching the scene's primary light (such as the sun) off.
    /// Setting this on the frame of the switch removes stale cached light
    /// immediately, instead of letting it fade out over many frames.
    ///
    /// After setting this to true, it will automatically be toggled
    /// back to false at the end of the frame.
    pub reset: bool,
}

impl Default for SolariLighting {
    fn default() -> Self {
        Self {
            restir: false,
            confidence_weight_cap: 8.0,
            primary_local_light_samples: 8,
            secondary_local_light_samples: 4,
            max_bounces: 3,
            world_cache_max_temporal_samples: 24.0,
            world_cache_local_light_sample_count: 32,
            world_cache_max_gi_ray_distance: 50.0,
            world_cache_max_cell_updates_per_frame: 40000,
            world_cache_position_base_cell_size: 0.15,
            world_cache_position_lod_scale: 15.0,
            world_cache_force_opaque: true,
            reset: true, // No temporal history on the first frame
        }
    }
}

/// Adds or removes the prepass double-buffer components according to [`SolariLighting::restir`].
fn manage_prepass_double_buffers(
    views: Query<(
        Entity,
        &SolariLighting,
        Has<DeferredPrepassDoubleBuffer>,
        Has<DepthPrepassDoubleBuffer>,
    )>,
    mut commands: Commands,
) {
    for (entity, solari_lighting, deferred_double_buffered, depth_double_buffered) in &views {
        let mut entity = commands.entity(entity);
        if solari_lighting.restir {
            if !deferred_double_buffered {
                entity.insert(DeferredPrepassDoubleBuffer);
            }
            if !depth_double_buffered {
                entity.insert(DepthPrepassDoubleBuffer);
            }
        } else {
            if deferred_double_buffered {
                entity.remove::<DeferredPrepassDoubleBuffer>();
            }
            if depth_double_buffered {
                entity.remove::<DepthPrepassDoubleBuffer>();
            }
        }
    }
}

/// Turn off atmosphere cubemap filtering for Solari cameras to save performance, since Solari does not require it.
fn disable_atmosphere_env_map_filtering(
    mut commands: Commands,
    lights: Query<(Entity, &AtmosphereEnvironmentMapLight), With<SolariLighting>>,
) {
    for (entity, light) in &lights {
        if !light.filtered {
            continue;
        }

        // Re-insert so the insert observer rebuilds the env map without filtering.
        commands
            .entity(entity)
            .insert(AtmosphereEnvironmentMapLight {
                filtered: false,
                ..light.clone()
            });
    }
}
