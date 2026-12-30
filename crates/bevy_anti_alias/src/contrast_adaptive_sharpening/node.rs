use bevy_ecs::prelude::*;
use bevy_render::{
    diagnostic::RecordDiagnostics,
    extract_component::DynamicUniformIndex,
    render_resource::{Operations, PipelineCache, RenderPassColorAttachment, RenderPassDescriptor},
    renderer::{RenderContext, ViewQuery},
    view::{ExtractedView, ViewTarget},
};

use super::{CasBindGroups, CasUniform, ViewCasPipeline};

pub fn cas(
    view: ViewQuery<
        (
            &ViewTarget,
            &ViewCasPipeline,
            &CasBindGroups,
            &DynamicUniformIndex<CasUniform>,
        ),
        With<ExtractedView>,
    >,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, pipeline, bind_groups, uniform_index) = view.into_inner();

    let Some(pipeline) = pipeline_cache.get_render_pipeline(pipeline.0) else {
        return;
    };

    let view_target = target.post_process_write();
    let source = view_target.source;
    let destination = view_target.destination;

    let bind_group = bind_groups.0.get_current_bind_group(source);

    let pass_descriptor = RenderPassDescriptor {
        label: Some("contrast_adaptive_sharpening"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations::default(),
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    };

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(ctx.command_encoder(), "contrast_adaptive_sharpening");

    {
        let mut render_pass = ctx.command_encoder().begin_render_pass(&pass_descriptor);
        let pass_span = diagnostics.pass_span(&mut render_pass, "contrast_adaptive_sharpening");

        render_pass.set_pipeline(pipeline);
        render_pass.set_bind_group(0, bind_group, &[uniform_index.index()]);
        render_pass.draw(0..3, 0..1);

        pass_span.end(&mut render_pass);
    }

    time_span.end(ctx.command_encoder());
}
