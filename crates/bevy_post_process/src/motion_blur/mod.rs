//! Per-object, per-pixel motion blur.
//!
//! Add the [`MotionBlur`] component to a camera to enable motion blur.
//!
//! The passes, each in a shader file of its own:
//! 1. `history.wesl`: with [`MotionBlur::velocity_history`], estimates how paths curve.
//! 2. `prepare.wesl`: packs each pixel's velocity and depth, and finds each tile's largest
//!    velocity.
//! 3. `scatter.wesl`: spreads the tiles' velocities to every tile that their blur reaches, then
//!    again for those that move across the ones kept first.
//! 4. `shrink.wesl`: at [`MotionBlurResolution::Quarter`], makes small copies of what the next two
//!    passes read.
//! 5. `gather.wesl`: blurs the image.
//! 6. `smooth.wesl`: smooths the sampling noise of the blur.
//! 7. `upsample.wesl`: below [`MotionBlurResolution::Full`], fills in the full resolution image.

mod node;
pub mod pipeline;
mod settings;

pub use node::motion_blur;
pub use settings::{MotionBlur, MotionBlurResolution, MotionBlurUniform};

use crate::{
    bloom::bloom,
    motion_blur::pipeline::{MotionBlurPipeline, INTERMEDIATE_FORMAT, TILE_DEPTH_FORMAT},
};
use bevy_app::{App, Plugin};
use bevy_asset::embedded_asset;
use bevy_camera::{Camera3d, ClearColor};
use bevy_core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::With,
    schedule::IntoScheduleConfigs,
    system::{Commands, Local, Query, Res, ResMut},
};
use bevy_render::{
    camera::ExtractedCamera,
    extract_component::{ExtractComponentPlugin, UniformComponentPlugin},
    render_resource::{
        Extent3d, SpecializedComputePipelines, SpecializedRenderPipelines, TextureDescriptor,
        TextureDimension, TextureUsages,
    },
    renderer::RenderDevice,
    texture::{CachedTexture, TextureCache},
    view::{prepare_view_targets, ViewTarget},
    GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems,
};
use bevy_shader::load_shader_library;

/// The size, in pixels, of the square screen tiles that velocities are reduced to.
///
/// Must match `TILE_SIZE` in `common.wesl` and the workgroup sizes of `prepare` and `history_fit`.
/// At most 16, because `prepare` stores a pixel's place in its tile in 8 bits.
const TILE_SIZE: u32 = 16;

/// Adds support for per-object motion blur to the app. See [`MotionBlur`] for details.
#[derive(Default)]
pub struct MotionBlurPlugin;

impl Plugin for MotionBlurPlugin {
    fn build(&self, app: &mut App) {
        load_shader_library!(app, "bindings.wesl");
        load_shader_library!(app, "common.wesl");
        load_shader_library!(app, "motion.wesl");
        embedded_asset!(app, "history.wesl");
        embedded_asset!(app, "prepare.wesl");
        embedded_asset!(app, "scatter.wesl");
        embedded_asset!(app, "shrink.wesl");
        embedded_asset!(app, "gather.wesl");
        embedded_asset!(app, "smooth.wesl");
        embedded_asset!(app, "upsample.wesl");

        app.add_plugins((
            ExtractComponentPlugin::<MotionBlur>::default(),
            UniformComponentPlugin::<MotionBlurUniform>::default(),
        ));

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };

        render_app
            .init_gpu_resource::<SpecializedRenderPipelines<MotionBlurPipeline>>()
            .init_gpu_resource::<SpecializedComputePipelines<MotionBlurPipeline>>()
            .add_systems(RenderStartup, pipeline::init_motion_blur_pipeline)
            .add_systems(
                Render,
                (
                    pipeline::prepare_motion_blur_pipelines.in_set(RenderSystems::Prepare),
                    prepare_motion_blur_textures.in_set(RenderSystems::PrepareResources),
                    prepare_view_depth_texture_usages_for_motion_blur
                        .in_set(RenderSystems::PrepareViews)
                        .after(prepare_view_targets)
                        .ambiguous_with_all(),
                ),
            )
            .add_systems(
                Core3d,
                motion_blur.before(bloom).in_set(Core3dSystems::PostProcess),
            );
    }
}

/// Intermediate textures used by motion blur.
#[derive(Component)]
pub struct MotionBlurTextures {
    /// Each pixel's blur velocity, depth and curvature.
    prepared: CachedTexture,
    /// Only with [`MotionBlur::velocity_history`].
    history: Option<MotionBlurHistory>,
    /// The number of tiles.
    tile_count: Extent3d,
    /// The largest velocity of each tile.
    tile_max: CachedTexture,
    /// The largest velocity that reaches each tile, after scattering tiles along their velocity.
    neighbor_max: CachedTexture,
    /// The largest velocity that reaches each tile across [`Self::neighbor_max`].
    cross_neighbor_max: CachedTexture,
    /// Depth buffer used to keep the largest velocity while scattering.
    scatter_depth: CachedTexture,
    /// Only at [`MotionBlurResolution::Quarter`].
    small: Option<SmallTextures>,
    /// The output of the gather pass, before it is smoothed.
    gathered: CachedTexture,
    /// Not at [`MotionBlurResolution::Full`].
    smoothed: Option<SmoothedBlurTextures>,
}

/// The velocity history of a view, at half resolution.
struct MotionBlurHistory {
    /// Each pixel's motion and depth in the last frame.
    last: CachedTexture,
    /// The same in this frame, kept for the next.
    current: CachedTexture,
    /// How the path of each 2x2 block of pixels turns.
    turns: CachedTexture,
}

/// Copies of the scene and [`MotionBlurTextures::prepared`] with only the pixels that are blurred.
struct SmallTextures {
    color: CachedTexture,
    prepared: CachedTexture,
}

/// The blur after smoothing, before it is upsampled: `SmoothedBlur` in `smooth.wesl`.
struct SmoothedBlurTextures {
    blurred: CachedTexture,
    layer: CachedTexture,
}

fn prepare_motion_blur_textures(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    mut texture_cache: ResMut<TextureCache>,
    pipeline: Res<MotionBlurPipeline>,
    views: Query<(Entity, &ViewTarget, &MotionBlur, &ExtractedCamera)>,
    clear_color: Res<ClearColor>,
    mut swap_history: Local<bool>,
) {
    *swap_history = !*swap_history;
    for (entity, view_target, motion_blur, camera) in &views {
        let resolution = pipeline::blur_resolution(motion_blur, camera, &clear_color);
        let size = view_target.main_texture().size();
        let divided_size = |divisor| Extent3d {
            width: size.width.div_ceil(divisor),
            height: size.height.div_ceil(divisor),
            depth_or_array_layers: 1,
        };
        let half_size = divided_size(2);
        let blur_size = divided_size(resolution.scale());
        let tile_count = divided_size(TILE_SIZE);

        let mut texture = |label, format, size, usage| {
            texture_cache.get(
                &render_device,
                TextureDescriptor {
                    label: Some(label),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage: usage | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
            )
        };
        let storage = TextureUsages::STORAGE_BINDING;
        let attachment = TextureUsages::RENDER_ATTACHMENT;
        let prepare_output = if pipeline.compute_prepare {
            storage
        } else {
            attachment
        };

        let history = pipeline.has_velocity_history(motion_blur).then(|| {
            let a = texture(
                "motion_blur_history_a",
                INTERMEDIATE_FORMAT,
                half_size,
                storage,
            );
            let b = texture(
                "motion_blur_history_b",
                INTERMEDIATE_FORMAT,
                half_size,
                storage,
            );
            let (last, current) = if *swap_history { (b, a) } else { (a, b) };
            MotionBlurHistory {
                last,
                current,
                turns: texture("motion_blur_turns", INTERMEDIATE_FORMAT, half_size, storage),
            }
        });
        let small = (resolution == MotionBlurResolution::Quarter).then(|| SmallTextures {
            color: texture(
                "motion_blur_small_color",
                INTERMEDIATE_FORMAT,
                blur_size,
                attachment,
            ),
            prepared: texture(
                "motion_blur_small_prepared",
                INTERMEDIATE_FORMAT,
                blur_size,
                attachment,
            ),
        });
        let full_resolution = resolution == MotionBlurResolution::Full;
        let smoothed = (!full_resolution).then(|| SmoothedBlurTextures {
            blurred: texture(
                "motion_blur_smoothed",
                INTERMEDIATE_FORMAT,
                blur_size,
                attachment,
            ),
            layer: texture(
                "motion_blur_smoothed_layer",
                INTERMEDIATE_FORMAT,
                blur_size,
                attachment,
            ),
        });
        let gathered_format = if full_resolution {
            view_target.main_texture_format()
        } else {
            INTERMEDIATE_FORMAT
        };

        commands.entity(entity).insert(MotionBlurTextures {
            prepared: texture(
                "motion_blur_prepared",
                INTERMEDIATE_FORMAT,
                size,
                prepare_output,
            ),
            history,
            tile_count,
            tile_max: texture(
                "motion_blur_tile_max",
                INTERMEDIATE_FORMAT,
                tile_count,
                prepare_output,
            ),
            neighbor_max: texture(
                "motion_blur_neighbor_max",
                INTERMEDIATE_FORMAT,
                tile_count,
                attachment,
            ),
            cross_neighbor_max: texture(
                "motion_blur_cross_neighbor_max",
                INTERMEDIATE_FORMAT,
                tile_count,
                attachment,
            ),
            scatter_depth: texture(
                "motion_blur_scatter_depth",
                TILE_DEPTH_FORMAT,
                tile_count,
                attachment,
            ),
            small,
            gathered: texture(
                "motion_blur_gathered",
                gathered_format,
                blur_size,
                attachment,
            ),
            smoothed,
        });
    }
}

fn prepare_view_depth_texture_usages_for_motion_blur(
    mut view_targets: Query<&mut Camera3d, With<MotionBlur>>,
) {
    for mut camera in view_targets.iter_mut() {
        camera.depth_texture_usages.0 |= TextureUsages::TEXTURE_BINDING.bits();
    }
}
