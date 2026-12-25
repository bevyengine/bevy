//! Runs the passes: see the top of `lens_flare.wesl`.
//!
//! They are split in two, because the flare is made from the image before temporal antialiasing and
//! added to it after the rest of the post processing (see [`super::finish`]).

use bevy_camera::MainPassResolutionOverride;
use bevy_ecs::system::Res;
use bevy_render::{
    diagnostic::RecordDiagnostics,
    render_resource::{
        BindGroup, ComputePass, ComputePassDescriptor, ComputePipeline, LoadOp, Operations,
        PipelineCache, RenderPassColorAttachment, RenderPassDescriptor, StoreOp,
    },
    renderer::{RenderContext, ViewQuery},
    view::{ExtractedView, ViewTarget},
};

use super::{
    kernels::ViewKernels,
    pipeline::{LensFlarePipeline, ViewBindGroups, ViewPipelines},
    settle::{SettlePipeline, ViewHistory},
    textures::ViewTextures,
    uniforms::ViewUniforms,
    ExtractedLensFlare,
};

/// Makes the flare from the view's image.
pub(crate) fn make_lens_flare(
    view: ViewQuery<(
        &ExtractedView,
        &ViewTarget,
        &ExtractedLensFlare,
        &ViewKernels,
        &ViewTextures,
        &ViewUniforms,
        &ViewPipelines,
        &ViewBindGroups,
        Option<&ViewHistory>,
        Option<&MainPassResolutionOverride>,
    )>,
    pipeline: Res<LensFlarePipeline>,
    settle_pipeline: Res<SettlePipeline>,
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
        history,
        resolution,
    ) = view.into_inner();
    let Some(glare) = pipelines.glare(&pipeline_cache) else {
        return;
    };
    if !extracted.settings.is_on() {
        return;
    }
    let image = pipeline.glare_input(
        ctx.render_device(),
        &pipeline_cache,
        uniforms,
        kernels,
        view_target.main_texture_view(),
    );
    let ghosts = match (
        kernels.visible_ghosts(),
        pipelines.ghosts(&pipeline_cache),
        &groups.ghosts,
    ) {
        (Some(kernels), Some(pipelines), Some(groups)) => Some((kernels, pipelines, groups)),
        _ => None,
    };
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

    // Shrink the image to the grid's size.
    if let (Some(clamp), Some(output)) = (glare.clamp_fireflies, &groups.clamped_output) {
        let groups = [size.z.div_ceil(32), size.w.div_ceil(32)];
        dispatch(&mut pass, clamp, &image, Some(output), groups);
    }
    if let (Some(shrink), Some(output), Some(texture)) = (
        glare.shrink_columns,
        &groups.columns_output,
        &textures.columns,
    ) {
        let input = groups.columns_input.as_ref().unwrap_or(&image);
        let groups = [texture.texture.width().div_ceil(64), region.y];
        dispatch(&mut pass, shrink, input, Some(output), groups);
    }
    let forward_input = groups.forward_input.as_ref().unwrap_or(&image);

    // The forward transform skips the rows below the image, which are zero. The ghosts come before
    // the rest of the glare, whose last pass adds them.
    let add_ghosts = if let Some((kernels, pipelines, groups)) = &ghosts {
        let output = Some(&groups.image_output);
        let rows = [region.y, 1];
        dispatch(&mut pass, pipelines.keep_image, forward_input, output, rows);

        let input = &groups.forward_input;
        let key = &kernels.disks_key;
        let rows = [key.region.y, 1];
        dispatch(&mut pass, pipelines.rows_forward, input, None, rows);
        dispatch(
            &mut pass,
            pipelines.columns_forward,
            input,
            None,
            [key.n, 1],
        );
        for ((disks, [columns, rows]), input) in kernels
            .disks
            .iter()
            .zip(&pipelines.blurs)
            .zip(&groups.disks)
        {
            dispatch(
                &mut pass,
                columns,
                input,
                None,
                [disks.size(key.n), disks.count],
            );
            let output = Some(&groups.blurs_output);
            dispatch(&mut pass, rows, input, output, [disks.rows, disks.count]);
        }
        let output = Some(&groups.ghosts_output);
        let tiles = [key.region.x.div_ceil(8), key.region.y.div_ceil(8)];
        dispatch(
            &mut pass,
            pipelines.ghosts,
            &groups.ghosts_input,
            output,
            tiles,
        );
        Some((pipelines.add_to_glare, &groups.add_to_glare))
    } else {
        dispatch(
            &mut pass,
            glare.rows_forward,
            forward_input,
            None,
            [region.y, 1],
        );
        None
    };

    // One workgroup per pair of opposite columns.
    let columns = [kernels.glare.key.n / 2 + 1, 1];
    dispatch(&mut pass, glare.columns_glare, forward_input, None, columns);
    let (rows_inverse, input) = add_ghosts.unwrap_or((glare.rows_inverse_glare, forward_input));
    let output = Some(&groups.flare_output);
    dispatch(&mut pass, rows_inverse, input, output, [region.y, 1]);

    if let Some((settle, group)) =
        history.and_then(|history| history.pass(&settle_pipeline, &pipeline_cache))
    {
        let tiles = [region.x.div_ceil(8), region.y.div_ceil(8)];
        dispatch(&mut pass, settle, group, None, tiles);
    }

    drop(pass);
    time_span.end(ctx.command_encoder());
}

/// Adds one dispatch, with `input` as group 0 and `output` as group 1.
fn dispatch(
    pass: &mut ComputePass,
    pipeline: &ComputePipeline,
    input: &BindGroup,
    output: Option<&BindGroup>,
    [x, y]: [u32; 2],
) {
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, input, &[]);
    if let Some(output) = output {
        pass.set_bind_group(1, output, &[]);
    }
    pass.dispatch_workgroups(x, y, 1);
}

/// Adds the flare that [`make_lens_flare`] made to the view's image.
pub(crate) fn add_lens_flare(
    view: ViewQuery<(
        &ViewTarget,
        &ExtractedLensFlare,
        &ViewTextures,
        &ViewUniforms,
        &ViewPipelines,
        Option<&ViewHistory>,
    )>,
    pipeline: Res<LensFlarePipeline>,
    settle_pipeline: Res<SettlePipeline>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (view_target, extracted, textures, uniforms, pipelines, history) = view.into_inner();
    let Some(glare) = pipelines.glare(&pipeline_cache) else {
        return;
    };
    if !extracted.settings.is_on() {
        return;
    }
    let settled = history.filter(|h| h.pass(&settle_pipeline, &pipeline_cache).is_some());
    let flare = match settled {
        Some(history) => history.settled(),
        None => &textures.flare.default_view,
    };
    let post_process = view_target.post_process_write();
    let input = pipeline.composite_input(
        ctx.render_device(),
        &pipeline_cache,
        uniforms,
        post_process.source,
        flare,
    );

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(ctx.command_encoder(), "lens_flare_composite");
    let mut pass = ctx
        .command_encoder()
        .begin_render_pass(&RenderPassDescriptor {
            label: Some("lens_flare_composite"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: post_process.destination,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Default::default()),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    pass.set_pipeline(glare.composite);
    pass.set_bind_group(0, &*input, &[]);
    pass.draw(0..3, 0..1);
    drop(pass);
    time_span.end(ctx.command_encoder());
}
