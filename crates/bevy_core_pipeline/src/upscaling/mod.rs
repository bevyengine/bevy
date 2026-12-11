use crate::blit::{BlitPipeline, BlitPipelineKey, DisplayTargetUniform};
use bevy_app::prelude::*;
use bevy_camera::CameraOutputMode;
use bevy_color::RgbPrimaries;
use bevy_ecs::prelude::*;
use bevy_math::Mat3;
use bevy_render::{
    camera::ExtractedCamera,
    render_resource::*,
    view::{ResolvedCompositingSpace, ViewDisplayTarget, ViewTarget},
    Render, RenderApp, RenderStartup, RenderSystems,
};
use bevy_window::SurfaceColorSpace;

mod node;

pub use node::upscaling;

pub struct UpscalingPlugin;

impl Plugin for UpscalingPlugin {
    fn build(&self, app: &mut App) {
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.add_systems(
                Render,
                // This system should probably technically be run *after* all of the other systems
                // that might modify `PipelineCache` via interior mutability, but for now,
                // we've chosen to simply ignore the ambiguities out of a desire for a better refactor
                // and aversion to extensive and intrusive system ordering.
                // See https://github.com/bevyengine/bevy/issues/14770 for more context.
                prepare_view_upscaling_pipelines
                    .in_set(RenderSystems::Prepare)
                    .before(RenderSystems::PrepareResources)
                    .ambiguous_with_all(),
            );
            render_app.add_systems(RenderStartup, clear_view_upscaling_pipelines);
        }
    }
}

#[derive(Component)]
pub struct ViewUpscalingPipeline(CachedRenderPipelineId, BlitPipelineKey);

/// This is not required on first startup but is required during render recovery
fn clear_view_upscaling_pipelines(
    mut commands: Commands,
    views: Query<Entity, With<ViewUpscalingPipeline>>,
) {
    for entity in &views {
        commands.entity(entity).remove::<ViewUpscalingPipeline>();
    }
}

fn prepare_view_upscaling_pipelines(
    mut commands: Commands,
    mut pipeline_cache: ResMut<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<BlitPipeline>>,
    blit_pipeline: Res<BlitPipeline>,
    view_targets: Query<(
        Entity,
        &ViewTarget,
        Option<&ExtractedCamera>,
        Option<&ViewUpscalingPipeline>,
        Option<&ResolvedCompositingSpace>,
        Option<&ViewDisplayTarget>,
        Option<&DisplayTargetUniform>,
    )>,
) {
    for (
        entity,
        view_target,
        camera,
        maybe_pipeline,
        resolved_space,
        display_target,
        display_target_uniform,
    ) in view_targets.iter()
    {
        let blend_state = if let Some(extracted_camera) = camera {
            match extracted_camera.output_mode {
                CameraOutputMode::Skip => None,
                CameraOutputMode::Write { blend_state, .. } => {
                    match blend_state {
                        None => {
                            // Auto-detect: the first camera to render to this output
                            // (sorted_camera_index_for_target == 0) uses replace mode;
                            // subsequent cameras default to alpha blending so they don't
                            // accidentally overwrite earlier cameras' output.
                            if extracted_camera.sorted_camera_index_for_target > 0 {
                                Some(BlendState::ALPHA_BLENDING)
                            } else {
                                None
                            }
                        }
                        _ => blend_state,
                    }
                }
            }
        } else {
            None
        };

        let Some(target_format) = view_target.out_texture_view_format() else {
            continue;
        };

        let display_target = display_target.map(|target| target.0).unwrap_or_default();
        let key = BlitPipelineKey {
            target_format,
            blend_state,
            samples: 1,
            source_space: ResolvedCompositingSpace::space(resolved_space),
            display_color_space: Some(display_target.color_space),
        };

        let uniform = DisplayTargetUniform {
            gamut: gamut_matrix(display_target.color_space),
            paper_white_nits: display_target.paper_white_nits,
        };
        if display_target_uniform != Some(&uniform) {
            commands.entity(entity).insert(uniform);
        }

        if maybe_pipeline.is_none_or(|ViewUpscalingPipeline(_, cached_key)| *cached_key != key) {
            let pipeline = pipelines.specialize(&pipeline_cache, &blit_pipeline, key);

            // Ensure the pipeline is loaded before continuing the frame to prevent frames without
            // any GPU work submitted
            pipeline_cache.block_on_render_pipeline(pipeline);

            commands
                .entity(entity)
                .insert(ViewUpscalingPipeline(pipeline, key));
        }
    }
}

/// The matrix that converts linear BT.709 to the primaries of `color_space`.
fn gamut_matrix(color_space: SurfaceColorSpace) -> Mat3 {
    // `matrix_to` between equal primaries is not exactly identity.
    if color_space.primaries() == RgbPrimaries::BT709 {
        Mat3::IDENTITY
    } else {
        RgbPrimaries::BT709.matrix_to(color_space.primaries())
    }
}
