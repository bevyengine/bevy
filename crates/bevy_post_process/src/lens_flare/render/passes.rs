//! Records the compute passes that make the flare, and the draw that adds it to the image.

use bevy_ecs::system::Res;
use bevy_render::{
    diagnostic::RecordDiagnostics,
    render_resource::{BindGroup, ComputePassDescriptor, PipelineCache, RenderPassDescriptor},
    renderer::{RenderContext, ViewQuery},
    view::{ExtractedView, ViewTarget},
};

use super::{
    kernels::ViewKernels,
    pipeline::{glare_passes, ComputeKey, LensFlarePipeline, Pass, ViewBindGroups, ViewPipelines},
    textures::ViewTextures,
    uniforms::ViewUniforms,
    ExtractedLensFlare,
};

pub(super) fn make_lens_flare(
    view: ViewQuery<(
        &ViewTarget,
        &ExtractedLensFlare,
        &ViewKernels,
        &ViewTextures,
        &ViewUniforms,
        &ViewPipelines,
        &ViewBindGroups,
    )>,
    pipeline: Res<LensFlarePipeline>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (view_target, extracted, kernels, textures, uniforms, pipelines, groups) =
        view.into_inner();
    let n = kernels.glare.key.n;
    if !extracted.settings.is_on() || !pipelines.are_ready(&pipeline_cache, glare_passes(n)) {
        return;
    }
    let image = pipeline.glare_input(
        ctx.render_device(),
        &pipeline_cache,
        uniforms,
        kernels,
        view_target.main_texture_view(),
    );
    let region = kernels.glare.key.region;

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(ctx.command_encoder(), "lens_flare");
    let mut pass = ctx
        .command_encoder()
        .begin_compute_pass(&ComputePassDescriptor {
            label: Some("lens_flare"),
            timestamp_writes: None,
        });

    let mut dispatch = |step, n, input, output: Option<&BindGroup>, [x, y]: [u32; 2]| {
        let key = ComputeKey { pass: step, n };
        let Some(pipeline) = pipelines.compute(&pipeline_cache, key) else {
            return;
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, input, &[]);
        if let Some(output) = output {
            pass.set_bind_group(1, output, &[]);
        }
        pass.dispatch_workgroups(x, y, 1);
    };

    if let (Some(output), Some(texture)) = (&groups.columns_output, &textures.downsampled_columns) {
        let tiles = [texture.texture.width().div_ceil(64), region.y];
        dispatch(Pass::DownsampleColumns, n, &image, Some(output), tiles);
    }
    let input = groups.forward_input.as_ref().unwrap_or(&image);
    let rows = [region.y, 1];
    dispatch(Pass::RowsForward, n, input, None, rows);
    dispatch(Pass::ColumnsGlare, n, input, None, [n / 2 + 1, 1]);

    dispatch(
        Pass::RowsInverseGlare,
        n,
        input,
        Some(&groups.flare_output),
        rows,
    );
    if let Some(groups) = &groups.temporal {
        let tiles = [region.x.div_ceil(8), region.y.div_ceil(8)];
        dispatch(
            Pass::TemporalAverage,
            n,
            &groups.input,
            Some(&groups.output),
            tiles,
        );
    }

    drop(pass);
    time_span.end(ctx.command_encoder());
}

pub(super) fn add_lens_flare(
    view: ViewQuery<(
        &ExtractedView,
        &ViewTarget,
        &ExtractedLensFlare,
        &ViewKernels,
        &ViewPipelines,
        &ViewBindGroups,
    )>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (view, view_target, extracted, kernels, pipelines, groups) = view.into_inner();
    let passes = glare_passes(kernels.glare.key.n);
    if !extracted.settings.is_on() || !pipelines.are_ready(&pipeline_cache, passes) {
        return;
    }
    let Some(composite) = pipelines.composite(&pipeline_cache) else {
        return;
    };

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(ctx.command_encoder(), "lens_flare_composite");
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("lens_flare_composite"),
        color_attachments: &[Some(view_target.get_unsampled_color_attachment())],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let [x, y, width, height] = view.viewport.as_vec4().to_array();
    pass.set_viewport(x, y, width, height, 0.0, 1.0);
    pass.set_render_pipeline(composite);
    pass.set_bind_group(0, &groups.composite, &[]);
    pass.draw(0..3, 0..1);
    drop(pass);
    time_span.end(ctx.command_encoder());
}
