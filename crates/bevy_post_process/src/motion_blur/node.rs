//! Runs the motion blur passes for a view, in the order that `mod.rs` lists them.

use super::{
    pipeline::{
        history_fit_layout, prepare_fragment_layout, prepare_layout, MotionBlurPipeline,
        MotionBlurPipelines, PreparePipelines,
    },
    MotionBlurTextures, MotionBlurUniform, TILE_SIZE,
};
use bevy_core_pipeline::prepass::{
    PreviousViewUniformOffset, PreviousViewUniforms, ViewPrepassTextures,
};
use bevy_ecs::system::Res;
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

pub fn motion_blur(
    view: ViewQuery<(
        &ViewTarget,
        &MotionBlurPipelines,
        &MotionBlurTextures,
        &ViewPrepassTextures,
        &ViewDepthStencilTexture,
        &DynamicUniformIndex<MotionBlurUniform>,
        &ViewUniformOffset,
        &PreviousViewUniformOffset,
    )>,
    pipeline: Res<MotionBlurPipeline>,
    pipeline_cache: Res<PipelineCache>,
    settings_uniforms: Res<ComponentUniforms<MotionBlurUniform>>,
    view_uniforms: Res<ViewUniforms>,
    previous_view_uniforms: Res<PreviousViewUniforms>,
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
    let (
        Some(pipelines),
        Some(motion_vectors),
        Some(depth),
        Some(settings),
        Some(view),
        Some(previous_view),
    ) = (
        pipelines.get(&pipeline_cache),
        &prepass_textures.motion_vectors,
        depth.attachment.depth_stencil_views().depth_only_view(),
        settings_uniforms.uniforms().binding(),
        view_uniforms.uniforms.binding(),
        previous_view_uniforms.uniforms.binding(),
    )
    else {
        return;
    };
    let offsets = [settings_offset.index(), view_offset.offset];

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
        DynamicBindGroupEntries::new_with_indices((
            (0, settings.clone()),
            (1, view.clone()),
            (2, previous_view),
            (3, &motion_vectors.texture.default_view),
            (4, depth),
        )),
        &[offsets[0], offsets[1], previous_view_offset.offset],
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

    let post_process = view_target.post_process_write();
    let mut source_color = post_process.source;
    let mut source_prepared = &textures.prepared.default_view;
    if let Some((shrink, small)) = pipelines.shrink.zip(textures.small.as_ref()) {
        let shrink_bind_group = ctx.render_device().create_bind_group(
            "motion_blur_shrink_bind_group",
            &pipeline_cache.get_bind_group_layout(&pipeline.shrink_layout),
            &BindGroupEntries::with_indices((
                (1, view.clone()),
                (9, source_prepared),
                (15, source_color),
            )),
        );
        fullscreen_pass(
            &mut ctx,
            diagnostics,
            "motion_blur_shrink",
            &[&small.color.default_view, &small.prepared.default_view],
            shrink,
            &shrink_bind_group,
            &[view_offset.offset],
        );
        source_color = &small.color.default_view;
        source_prepared = &small.prepared.default_view;
    }
    let gather_bind_group = ctx.render_device().create_bind_group(
        "motion_blur_gather_bind_group",
        &pipeline_cache.get_bind_group_layout(&pipeline.gather_layout),
        &BindGroupEntries::with_indices((
            (0, settings.clone()),
            (1, view.clone()),
            (9, source_prepared),
            (11, &textures.tile_max.default_view),
            (13, &textures.neighbor_max.default_view),
            (14, &textures.cross_neighbor_max.default_view),
            (15, source_color),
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
            (9, source_prepared),
            (13, &textures.neighbor_max.default_view),
            (15, source_color),
            (16, &textures.gathered.default_view),
            (18, &pipeline.linear_sampler),
        )),
    );
    if let Some((upsample, smoothed)) = pipelines.upsample.zip(textures.smoothed.as_ref()) {
        fullscreen_pass(
            &mut ctx,
            diagnostics,
            "motion_blur_smooth",
            &[&smoothed.blurred.default_view, &smoothed.layer.default_view],
            pipelines.smooth,
            &smooth_bind_group,
            &offsets,
        );
        let upsample_bind_group = ctx.render_device().create_bind_group(
            "motion_blur_upsample_bind_group",
            &pipeline_cache.get_bind_group_layout(&pipeline.upsample_layout),
            &BindGroupEntries::with_indices((
                (1, view),
                (9, &textures.prepared.default_view),
                (13, &textures.neighbor_max.default_view),
                (15, post_process.source),
                (16, &smoothed.blurred.default_view),
                (17, &smoothed.layer.default_view),
                (18, &pipeline.linear_sampler),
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
    } else {
        fullscreen_pass(
            &mut ctx,
            diagnostics,
            "motion_blur_smooth",
            &[post_process.destination],
            pipelines.smooth,
            &smooth_bind_group,
            &offsets,
        );
    }

    time_span.end(ctx.command_encoder());
}

/// Fills in the prepared velocities, the tiles' largest velocities, and the velocity history.
/// `inputs` are the bindings of `input_layout_entries`.
fn prepare_velocities<'b>(
    ctx: &mut RenderContext,
    diagnostics: Option<&DiagnosticsRecorder>,
    pipeline: &MotionBlurPipeline,
    pipeline_cache: &PipelineCache,
    pipelines: &MotionBlurPipelines<&ComputePipeline, &RenderPipeline>,
    textures: &'b MotionBlurTextures,
    inputs: DynamicBindGroupEntries<'b>,
    input_offsets: &[u32],
) {
    let multisampled = pipelines.multisampled;
    match pipelines.prepare {
        PreparePipelines::Compute {
            history_fit,
            prepare,
        } => {
            let history_fit = history_fit.zip(textures.history.as_ref());
            let history_fit_bind_group = history_fit.map(|(_, history)| {
                ctx.render_device().create_bind_group(
                    "motion_blur_history_fit_bind_group",
                    &pipeline_cache.get_bind_group_layout(&history_fit_layout(multisampled)),
                    &inputs.clone().extend_with_indices((
                        (5, &history.last.default_view),
                        (6, &history.current.default_view),
                        (8, &history.turns.default_view),
                    )),
                )
            });
            let mut entries = inputs.extend_with_indices((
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
                &pipeline_cache
                    .get_bind_group_layout(&prepare_layout(multisampled, history_fit.is_some())),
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
        PreparePipelines::Render { prepare, tile_max } => {
            let prepare_bind_group = ctx.render_device().create_bind_group(
                "motion_blur_prepare_bind_group",
                &pipeline_cache.get_bind_group_layout(&prepare_fragment_layout(multisampled)),
                &inputs,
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
