use bevy_core_pipeline::prepass::{
    PreviousViewUniformOffset, PreviousViewUniforms, ViewPrepassTextures,
};
use bevy_ecs::system::Res;
#[cfg(feature = "bevy_pbr")]
use bevy_pbr::Bluenoise;
use bevy_render::{
    diagnostic::{DiagnosticsRecorder, RecordDiagnostics},
    extract_component::{ComponentUniforms, DynamicUniformIndex},
    render_resource::{
        BindGroup, BindGroupEntries, ComputePassDescriptor, ComputePipeline,
        DynamicBindGroupEntries, LoadOp, Operations, PipelineCache, RenderPassColorAttachment,
        RenderPassDepthStencilAttachment, RenderPassDescriptor, RenderPipeline, StoreOp,
        TextureView,
    },
    renderer::{RenderContext, ViewQuery},
    view::{ViewDepthStencilTexture, ViewTarget, ViewUniformOffset, ViewUniforms},
};
#[cfg(feature = "bevy_pbr")]
use bevy_render::{
    render_asset::RenderAssets,
    render_resource::{TextureViewDescriptor, TextureViewDimension},
    texture::GpuImage,
};

use super::{
    pipeline::{
        MotionBlurPipeline, MotionBlurPipelines, MotionBlurPreparePipelines,
        MotionBlurResolvePipelines,
    },
    MotionBlurTextures, MotionBlurUniform, TILE_SIZE,
};

pub fn motion_blur(
    view: ViewQuery<(
        &ViewTarget,
        &MotionBlurPipelines,
        &MotionBlurTextures,
        &ViewPrepassTextures,
        &ViewDepthStencilTexture,
        &DynamicUniformIndex<MotionBlurUniform>,
        &ViewUniformOffset,
        Option<&PreviousViewUniformOffset>,
    )>,
    pipeline: Res<MotionBlurPipeline>,
    pipeline_cache: Res<PipelineCache>,
    settings_uniforms: Res<ComponentUniforms<MotionBlurUniform>>,
    view_uniforms: Res<ViewUniforms>,
    previous_view_uniforms: Option<Res<PreviousViewUniforms>>,
    #[cfg(feature = "bevy_pbr")] blue_noise: Option<Res<Bluenoise>>,
    #[cfg(feature = "bevy_pbr")] images: Res<RenderAssets<GpuImage>>,
    mut ctx: RenderContext,
) {
    let (
        view_target,
        pipelines,
        textures,
        prepass_textures,
        depth,
        settings_offset,
        view_offset,
        previous_view_offset,
    ) = view.into_inner();
    let (Some(pipelines), Some(motion_vectors), Some(depth), Some(settings), Some(view)) = (
        pipelines.get(&pipeline_cache),
        &prepass_textures.motion_vectors,
        depth.attachment.depth_stencil_views().depth_only_view(),
        settings_uniforms.uniforms().binding(),
        view_uniforms.uniforms.binding(),
    ) else {
        return;
    };
    let smoothed = match (&pipelines.resolve, &textures.smoothed) {
        (MotionBlurResolvePipelines::Half { .. }, None) => return,
        (_, smoothed) => smoothed,
    };
    let offsets = [settings_offset.index(), view_offset.offset];

    let mut input_offsets = offsets.to_vec();
    let previous_view = if pipelines.key.scale_camera_motion {
        let (Some(previous_view), Some(previous_view_offset)) = (
            previous_view_uniforms
                .as_ref()
                .and_then(|uniforms| uniforms.uniforms.binding()),
            previous_view_offset,
        ) else {
            return;
        };
        input_offsets.push(previous_view_offset.offset);
        Some(previous_view)
    } else {
        None
    };
    let inputs = || {
        let entries = DynamicBindGroupEntries::new_with_indices((
            (0, settings.clone()),
            (1, view.clone()),
            (3, &motion_vectors.texture.default_view),
            (4, depth),
        ));
        match &previous_view {
            Some(previous_view) => entries.extend_with_indices(((2, previous_view.clone()),)),
            None => entries,
        }
    };

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(ctx.command_encoder(), "motion_blur");

    prepare_velocities(
        &mut ctx,
        diagnostics,
        &pipeline,
        &pipeline_cache,
        &pipelines,
        textures,
        &inputs,
        &input_offsets,
    );

    let scatter_bind_group = ctx.render_device().create_bind_group(
        "motion_blur_scatter_bind_group",
        &pipeline_cache.get_bind_group_layout(&pipeline.scatter_layout),
        &BindGroupEntries::with_indices(((11, &textures.tile_max.default_view),)),
    );
    scatter_pass(
        &mut ctx,
        diagnostics,
        "motion_blur_scatter",
        textures,
        &textures.neighbor_max.default_view,
        pipelines.scatter,
        &scatter_bind_group,
    );
    let cross_scatter_bind_group = ctx.render_device().create_bind_group(
        "motion_blur_cross_scatter_bind_group",
        &pipeline_cache.get_bind_group_layout(&pipeline.cross_scatter_layout),
        &BindGroupEntries::with_indices((
            (11, &textures.tile_max.default_view),
            (13, &textures.neighbor_max.default_view),
        )),
    );
    scatter_pass(
        &mut ctx,
        diagnostics,
        "motion_blur_cross_scatter",
        textures,
        &textures.cross_neighbor_max.default_view,
        pipelines.cross_scatter,
        &cross_scatter_bind_group,
    );

    #[cfg(feature = "bevy_pbr")]
    let blue_noise = blue_noise
        .and_then(|blue_noise| images.get(&blue_noise.texture))
        // Without the `bluenoise_texture` feature, it is a placeholder with a single layer.
        .filter(|image| image.texture.depth_or_array_layers() > 1)
        .map(|image| {
            image.texture.create_view(&TextureViewDescriptor {
                label: Some("motion_blur_blue_noise_view"),
                dimension: Some(TextureViewDimension::D2Array),
                ..Default::default()
            })
        });
    #[cfg(not(feature = "bevy_pbr"))]
    let blue_noise: Option<TextureView> = None;

    let post_process = view_target.post_process_write();
    let gather_bind_group = ctx.render_device().create_bind_group(
        "motion_blur_gather_bind_group",
        &pipeline_cache.get_bind_group_layout(&pipeline.gather_layout),
        &BindGroupEntries::with_indices((
            (0, settings.clone()),
            (1, view.clone()),
            (9, &textures.prepared.default_view),
            (11, &textures.tile_max.default_view),
            (13, &textures.neighbor_max.default_view),
            (14, &textures.cross_neighbor_max.default_view),
            (15, post_process.source),
            (16, blue_noise.as_ref().unwrap_or(&pipeline.fallback_noise)),
        )),
    );
    fullscreen_pass(
        &mut ctx,
        diagnostics,
        "motion_blur_gather",
        &[&textures.gathered.default_view],
        pipelines.gather,
        &gather_bind_group,
        &offsets,
    );

    let smooth_bind_group = ctx.render_device().create_bind_group(
        "motion_blur_smooth_bind_group",
        &pipeline_cache.get_bind_group_layout(&pipeline.smooth_layout),
        &BindGroupEntries::with_indices((
            (0, settings.clone()),
            (1, view.clone()),
            (9, &textures.prepared.default_view),
            (13, &textures.neighbor_max.default_view),
            (15, post_process.source),
            (17, &textures.gathered.default_view),
            (19, &pipeline.linear_sampler),
        )),
    );
    match (pipelines.resolve, smoothed) {
        (MotionBlurResolvePipelines::Half { smooth, upsample }, Some(smoothed)) => {
            fullscreen_pass(
                &mut ctx,
                diagnostics,
                "motion_blur_smooth",
                &[&smoothed.blurred.default_view, &smoothed.layer.default_view],
                smooth,
                &smooth_bind_group,
                &offsets,
            );
            let upsample_bind_group = ctx.render_device().create_bind_group(
                "motion_blur_upsample_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.upsample_layout),
                &BindGroupEntries::with_indices((
                    (1, view.clone()),
                    (9, &textures.prepared.default_view),
                    (13, &textures.neighbor_max.default_view),
                    (15, post_process.source),
                    (17, &smoothed.blurred.default_view),
                    (18, &smoothed.layer.default_view),
                    (19, &pipeline.linear_sampler),
                )),
            );
            fullscreen_pass(
                &mut ctx,
                diagnostics,
                "motion_blur_upsample",
                &[post_process.destination],
                upsample,
                &upsample_bind_group,
                &[view_offset.offset],
            );
        }
        (MotionBlurResolvePipelines::Full { smooth }, _) => fullscreen_pass(
            &mut ctx,
            diagnostics,
            "motion_blur_smooth",
            &[post_process.destination],
            smooth,
            &smooth_bind_group,
            &offsets,
        ),
        // Returned early above, before `post_process_write` swapped the view's textures.
        (MotionBlurResolvePipelines::Half { .. }, None) => {}
    }

    time_span.end(ctx.command_encoder());
}

/// Fills in the prepared velocities, the tiles' largest velocities, and the velocity history.
/// `inputs` are the bindings that `MotionBlurPrepareKey` lays out for all of these passes.
fn prepare_velocities<'b>(
    ctx: &mut RenderContext,
    diagnostics: Option<&DiagnosticsRecorder>,
    pipeline: &MotionBlurPipeline,
    pipeline_cache: &PipelineCache,
    pipelines: &MotionBlurPipelines<&ComputePipeline, &RenderPipeline>,
    textures: &'b MotionBlurTextures,
    inputs: &dyn Fn() -> DynamicBindGroupEntries<'b>,
    input_offsets: &[u32],
) {
    let key = pipelines.key;
    match pipelines.prepare {
        MotionBlurPreparePipelines::Compute {
            history_fit,
            prepare,
        } => {
            let history_fit = history_fit.zip(textures.history.as_ref());
            let history_fit_bind_group = history_fit.map(|(_, history)| {
                ctx.render_device().create_bind_group(
                    "motion_blur_history_fit_bind_group",
                    &pipeline_cache.get_bind_group_layout(&key.history_fit_layout()),
                    &inputs().extend_with_indices((
                        (5, &history.last.default_view),
                        (6, &history.current.default_view),
                        (8, &history.turns.default_view),
                    )),
                )
            });
            let mut entries = inputs().extend_with_indices((
                (10, &textures.prepared.default_view),
                (12, &textures.tile_max.default_view),
            ));
            if let Some((_, history)) = history_fit {
                entries = entries.extend_with_indices((
                    (5, &history.current.default_view),
                    (7, &history.turns.default_view),
                ));
            }
            let prepare_bind_group = ctx.render_device().create_bind_group(
                "motion_blur_prepare_bind_group",
                &pipeline_cache.get_bind_group_layout(&key.prepare_layout(true)),
                &entries,
            );

            let mut pass = ctx
                .command_encoder()
                .begin_compute_pass(&ComputePassDescriptor {
                    label: Some("motion_blur_prepare"),
                    timestamp_writes: None,
                });
            let pass_span = diagnostics.pass_span(&mut pass, "motion_blur_prepare");
            if let (Some((history_fit, history)), Some(bind_group)) =
                (history_fit, &history_fit_bind_group)
            {
                let size = history.turns.texture.size();
                pass.set_pipeline(history_fit);
                pass.set_bind_group(0, bind_group, input_offsets);
                pass.dispatch_workgroups(
                    size.width.div_ceil(TILE_SIZE),
                    size.height.div_ceil(TILE_SIZE),
                    1,
                );
            }
            // One workgroup per tile.
            pass.set_pipeline(prepare);
            pass.set_bind_group(0, &prepare_bind_group, input_offsets);
            pass.dispatch_workgroups(textures.tile_count.width, textures.tile_count.height, 1);
            pass_span.end(&mut pass);
        }
        MotionBlurPreparePipelines::Render { prepare, tile_max } => {
            let prepare_bind_group = ctx.render_device().create_bind_group(
                "motion_blur_prepare_bind_group",
                &pipeline_cache.get_bind_group_layout(&key.prepare_layout(false)),
                &inputs(),
            );
            fullscreen_pass(
                ctx,
                diagnostics,
                "motion_blur_prepare",
                &[&textures.prepared.default_view],
                prepare,
                &prepare_bind_group,
                input_offsets,
            );
            let tile_max_bind_group = ctx.render_device().create_bind_group(
                "motion_blur_tile_max_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.tile_max_layout),
                &BindGroupEntries::with_indices(((9, &textures.prepared.default_view),)),
            );
            fullscreen_pass(
                ctx,
                diagnostics,
                "motion_blur_tile_max",
                &[&textures.tile_max.default_view],
                tile_max,
                &tile_max_bind_group,
                &[],
            );
        }
    }
}

/// Draws a quad per tile, swept along its velocity, keeping the largest velocity at each pixel.
fn scatter_pass(
    ctx: &mut RenderContext,
    diagnostics: Option<&DiagnosticsRecorder>,
    label: &'static str,
    textures: &MotionBlurTextures,
    target: &TextureView,
    pipeline: &RenderPipeline,
    bind_group: &BindGroup,
) {
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(color_attachment(target))],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: &textures.scatter_depth.default_view,
            depth_ops: Some(Operations {
                load: LoadOp::Clear(0.0),
                store: StoreOp::Discard,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let pass_span = diagnostics.pass_span(&mut pass, label);
    pass.set_render_pipeline(pipeline);
    pass.set_bind_group(0, bind_group, &[]);
    let tiles = textures.tile_count.width * textures.tile_count.height;
    pass.draw(0..tiles * 6, 0..1);
    pass_span.end(&mut pass);
}

fn fullscreen_pass(
    ctx: &mut RenderContext,
    diagnostics: Option<&DiagnosticsRecorder>,
    label: &'static str,
    targets: &[&TextureView],
    pipeline: &RenderPipeline,
    bind_group: &BindGroup,
    offsets: &[u32],
) {
    let color_attachments: Vec<_> = targets
        .iter()
        .map(|target| Some(color_attachment(target)))
        .collect();
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some(label),
        color_attachments: &color_attachments,
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let pass_span = diagnostics.pass_span(&mut pass, label);
    pass.set_render_pipeline(pipeline);
    pass.set_bind_group(0, bind_group, offsets);
    pass.draw(0..3, 0..1);
    pass_span.end(&mut pass);
}

fn color_attachment(view: &TextureView) -> RenderPassColorAttachment<'_> {
    RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: Operations {
            // Black where nothing is drawn: no velocity.
            load: LoadOp::Clear(Default::default()),
            store: StoreOp::Store,
        },
    }
}
