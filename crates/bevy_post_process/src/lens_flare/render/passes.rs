//! Records the compute passes that make the flare, and the draw that adds it to the image.

use bevy_camera::MainPassResolutionOverride;
use bevy_ecs::system::Res;
use bevy_render::{
    diagnostic::RecordDiagnostics,
    render_resource::{BindGroup, ComputePassDescriptor, PipelineCache, RenderPassDescriptor},
    renderer::{RenderContext, ViewQuery},
    view::{ExtractedView, ViewTarget},
};

use super::{
    kernels::ViewKernels,
    pipeline::{
        ghost_passes, glare_passes, ComputeKey, LensFlarePipeline, Pass, ViewBindGroups,
        ViewPipelines,
    },
    textures::ViewTextures,
    uniforms::ViewUniforms,
    ExtractedLensFlare,
};

pub(super) fn make_lens_flare(
    view: ViewQuery<(
        &ExtractedView,
        &ViewTarget,
        &ExtractedLensFlare,
        &ViewKernels,
        &ViewTextures,
        &ViewUniforms,
        &ViewPipelines,
        &ViewBindGroups,
        Option<&MainPassResolutionOverride>,
    )>,
    pipeline: Res<LensFlarePipeline>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (
        extracted_view,
        view_target,
        extracted,
        kernels,
        textures,
        uniforms,
        pipelines,
        groups,
        resolution,
    ) = view.into_inner();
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
    let ghosts = kernels
        .visible_ghosts()
        .zip(groups.ghosts.as_ref())
        .filter(|(ghosts, _)| {
            pipelines.are_ready(&pipeline_cache, ghost_passes(n, ghosts.setup.n))
        });
    let size = extracted_view.main_pass_viewport(resolution);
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

    if let Some(output) = &groups.clamped_output {
        let tiles = [size.z.div_ceil(32), size.w.div_ceil(32)];
        dispatch(Pass::ClampFireflies, n, &image, Some(output), tiles);
    }
    if let (Some(output), Some(texture)) = (&groups.columns_output, &textures.downsampled_columns) {
        let input = groups.columns_input.as_ref().unwrap_or(&image);
        let tiles = [texture.texture.width().div_ceil(64), region.y];
        dispatch(Pass::DownsampleColumns, n, input, Some(output), tiles);
    }
    let mut input = groups.forward_input.as_ref().unwrap_or(&image);
    let image_output = ghosts.map(|(_, groups)| &groups.image_output);
    let keep_image = ghosts.is_some();
    let rows = [region.y, 1];
    dispatch(
        Pass::RowsForward { keep_image },
        n,
        input,
        image_output,
        rows,
    );
    dispatch(Pass::ColumnsGlare, n, input, None, [n / 2 + 1, 1]);

    if let Some((ghosts, groups)) = ghosts {
        let (n, region) = (ghosts.setup.n, ghosts.setup.region);
        let forward = Pass::RowsForward { keep_image: false };
        dispatch(forward, n, &groups.forward_input, None, [region.y, 1]);
        dispatch(Pass::ColumnsForward, n, &groups.forward_input, None, [n, 1]);
        for (disks, input) in ghosts.disks.iter().zip(&groups.disks) {
            let divisor_index = disks.divisor_index;
            let columns = [disks.size(n), disks.count];
            dispatch(
                Pass::ColumnsInverseDisk { divisor_index },
                n,
                input,
                None,
                columns,
            );
            let output = Some(&groups.blurs_output);
            let rows = [disks.max_rows, disks.count];
            dispatch(
                Pass::RowsInverseBlur { divisor_index },
                n,
                input,
                output,
                rows,
            );
        }
        let output = Some(&groups.ghosts_output);
        let tiles = [region.x.div_ceil(8), region.y.div_ceil(8)];
        dispatch(Pass::Ghosts, n, &groups.ghosts_input, output, tiles);
        input = &groups.add_to_glare;
    }

    let inverse = Pass::RowsInverseGlare { ghosts: keep_image };
    dispatch(inverse, n, input, Some(&groups.flare_output), rows);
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
