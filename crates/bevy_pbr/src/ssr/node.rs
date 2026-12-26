//! Renders screen-space reflections.

use bevy_core_pipeline::color_history::ViewColorHistory;
use bevy_ecs::system::Res;
use bevy_render::{
    diagnostic::RecordDiagnostics,
    render_asset::RenderAssets,
    render_resource::{
        BindGroupEntries, BindGroupEntry, ComputePass, ComputePassDescriptor, ComputePipeline,
        DynamicBindGroupEntries, Extent3d, Operations, PipelineCache, RenderPassColorAttachment,
        RenderPassDescriptor, RenderPipeline, TextureView, TextureViewDescriptor,
        TextureViewDimension,
    },
    renderer::{RenderContext, ViewQuery},
    texture::{FallbackImage, FallbackImageZero, GpuImage},
    view::ViewTarget,
};
use bevy_utils::prelude::default;

use super::{
    pipeline::{
        SsrBindings, SsrDepthPyramidPipelines, SsrReflectionPyramidPipeline, SsrTilePipelines,
    },
    ScreenSpaceReflectionsBlurPipelineIds, ScreenSpaceReflectionsPass,
    ScreenSpaceReflectionsPipeline, ScreenSpaceReflectionsPipelineId,
    ScreenSpaceReflectionsPipelineKey, ScreenSpaceReflectionsTracePipelineId,
    ViewScreenSpaceReflectionsBlurTextures, ViewScreenSpaceReflectionsDepthPyramid,
    ViewScreenSpaceReflectionsTraceTexture,
};
use crate::{Bluenoise, MeshViewBindGroup};

/// Traces, blurs and composites screen-space reflections for a view.
pub fn screen_space_reflections(
    view: ViewQuery<(
        &ViewTarget,
        &MeshViewBindGroup,
        &ScreenSpaceReflectionsPipelineKey,
        &ScreenSpaceReflectionsPipelineId,
        Option<&ScreenSpaceReflectionsTracePipelineId>,
        Option<&ScreenSpaceReflectionsBlurPipelineIds>,
        Option<&ViewScreenSpaceReflectionsDepthPyramid>,
        Option<&ViewScreenSpaceReflectionsTraceTexture>,
        Option<&ViewScreenSpaceReflectionsBlurTextures>,
        Option<&ViewColorHistory>,
    )>,
    pipeline_cache: Res<PipelineCache>,
    ssr_pipeline: Res<ScreenSpaceReflectionsPipeline>,
    depth_pyramid_pipelines: Res<SsrDepthPyramidPipelines>,
    reflection_pyramid_pipeline: Res<SsrReflectionPyramidPipeline>,
    tile_pipelines: Res<SsrTilePipelines>,
    bluenoise: Res<Bluenoise>,
    render_images: Res<RenderAssets<GpuImage>>,
    fallback_image: Res<FallbackImage>,
    fallback_image_zero: Res<FallbackImageZero>,
    mut ctx: RenderContext,
) {
    let (
        view_target,
        view_bind_group,
        &key,
        composite_pipeline_id,
        trace_pipeline_id,
        blur_pipeline_ids,
        depth_pyramid,
        trace_texture,
        blur_textures,
        history,
    ) = view.into_inner();

    // Check that everything is ready before calling `post_process_write`, which
    // swaps the view's textures. Returning after that would leave the view with
    // a texture that nothing was drawn to.
    let Some(composite_pipeline) = pipeline_cache.get_render_pipeline(**composite_pipeline_id)
    else {
        return;
    };
    let Some(stbn_texture) = render_images.get(&bluenoise.texture) else {
        return;
    };
    let depth_pyramid_pass = match depth_pyramid {
        Some(depth_pyramid) => {
            let Some(pass) =
                DepthPyramidPass::new(depth_pyramid, &pipeline_cache, &depth_pyramid_pipelines)
            else {
                return;
            };
            Some(pass)
        }
        None => None,
    };
    let get_trace_pass = || TracePass::new(trace_texture?, trace_pipeline_id?, &pipeline_cache);
    let get_blur_passes = || {
        BlurPasses::new(
            blur_textures?,
            blur_pipeline_ids?,
            &pipeline_cache,
            &reflection_pyramid_pipeline,
            &tile_pipelines,
        )
    };
    let passes = match key.bindings() {
        SsrBindings::CompositeApproximate { .. } => {
            let (Some(trace), Some(blur)) = (get_trace_pass(), get_blur_passes()) else {
                return;
            };
            SsrPasses::Approximate { trace, blur }
        }
        SsrBindings::CompositeStochastic => {
            let Some(trace) = get_trace_pass() else {
                return;
            };
            SsrPasses::Stochastic { trace }
        }
        SsrBindings::Trace { .. } | SsrBindings::Blur => SsrPasses::Composite,
    };

    if let Some(pass) = &depth_pyramid_pass {
        pass.run(&mut ctx);
    }

    // Set up a standard pair of postprocessing textures.
    let postprocess = view_target.post_process_write();

    let stbn_view = stbn_texture.texture.create_view(&TextureViewDescriptor {
        label: Some("ssr_stbn_view"),
        dimension: Some(TextureViewDimension::D2Array),
        ..default()
    });
    let zero_view = &fallback_image_zero.texture_view;
    let view = SsrView {
        pipeline_cache: &pipeline_cache,
        ssr_pipeline: &ssr_pipeline,
        view_bind_group,
        key,
        color: postprocess.source,
        stbn: &stbn_view,
        depth_pyramid: depth_pyramid.map_or(&fallback_image.d2.texture_view, |depth_pyramid| {
            &depth_pyramid.pyramid.all_mips
        }),
        // An alpha of 0 marks the history as invalid.
        history: history
            .filter(|history| history.is_valid)
            .map_or(zero_view, |history| &history.texture),
        zero: zero_view,
    };

    match &passes {
        SsrPasses::Composite => {}
        SsrPasses::Stochastic { trace } => {
            view.trace(&mut ctx, trace, &[&trace.texture.default_view]);
        }
        SsrPasses::Approximate { trace, blur } => {
            // Also write mip level 0 of the reflection and distance pyramids.
            let targets = [
                &trace.texture.default_view,
                &blur.textures.reflection.mip_views[0],
                &blur.textures.distance.mip_views[0],
            ];
            view.trace(&mut ctx, trace, &targets);
            blur.build_pyramids(&mut ctx);
            view.blur(&mut ctx, trace, blur);
        }
    }
    view.composite(
        &mut ctx,
        composite_pipeline,
        &passes,
        postprocess.destination,
    );
}

/// The passes that a view needs besides the depth pyramid and the composite
/// pass, all ready to run.
enum SsrPasses<'a> {
    /// The composite pass traces the rays itself.
    Composite,
    /// [`ScreenSpaceReflectionsMode::Stochastic`](super::ScreenSpaceReflectionsMode::Stochastic)
    /// at reduced resolution.
    Stochastic { trace: TracePass<'a> },
    /// [`ScreenSpaceReflectionsMode::Approximate`](super::ScreenSpaceReflectionsMode::Approximate).
    Approximate {
        trace: TracePass<'a>,
        blur: BlurPasses<'a>,
    },
}

/// Builds the depth pyramid.
struct DepthPyramidPass<'a> {
    depth_pyramid: &'a ViewScreenSpaceReflectionsDepthPyramid,
    first_pipeline: &'a ComputePipeline,
    downsample_pipeline: &'a ComputePipeline,
}

impl<'a> DepthPyramidPass<'a> {
    /// Returns `None` if the pipelines aren't ready.
    fn new(
        depth_pyramid: &'a ViewScreenSpaceReflectionsDepthPyramid,
        pipeline_cache: &'a PipelineCache,
        pipelines: &SsrDepthPyramidPipelines,
    ) -> Option<Self> {
        Some(Self {
            depth_pyramid,
            first_pipeline: pipeline_cache.get_compute_pipeline(pipelines.first)?,
            downsample_pipeline: pipeline_cache.get_compute_pipeline(pipelines.downsample)?,
        })
    }

    fn run(&self, ctx: &mut RenderContext) {
        run_compute_pass(ctx, "ssr_depth_pyramid", |pass| {
            let ViewScreenSpaceReflectionsDepthPyramid {
                pyramid,
                bind_groups,
            } = self.depth_pyramid;
            for (mip, (bind_group, &size)) in bind_groups.iter().zip(&pyramid.mip_sizes).enumerate()
            {
                pass.set_pipeline(if mip == 0 {
                    self.first_pipeline
                } else {
                    self.downsample_pipeline
                });
                pass.set_bind_group(0, bind_group, &[]);
                dispatch(pass, size);
            }
        });
    }
}

/// Traces the rays to a texture.
struct TracePass<'a> {
    texture: &'a ViewScreenSpaceReflectionsTraceTexture,
    pipeline: &'a RenderPipeline,
}

impl<'a> TracePass<'a> {
    /// Returns `None` if the pipeline isn't ready.
    fn new(
        texture: &'a ViewScreenSpaceReflectionsTraceTexture,
        pipeline_id: &ScreenSpaceReflectionsTracePipelineId,
        pipeline_cache: &'a PipelineCache,
    ) -> Option<Self> {
        Some(Self {
            texture,
            pipeline: pipeline_cache.get_render_pipeline(**pipeline_id)?,
        })
    }
}

/// Blurs the traced reflections, in approximate mode.
struct BlurPasses<'a> {
    textures: &'a ViewScreenSpaceReflectionsBlurTextures,
    pyramid_pipeline: &'a ComputePipeline,
    /// One for each of the `tile_bind_groups`.
    tile_pipelines: [&'a ComputePipeline; 3],
    far_pipeline: &'a RenderPipeline,
    wide_pipeline: &'a RenderPipeline,
    pipeline: &'a RenderPipeline,
}

impl<'a> BlurPasses<'a> {
    /// Returns `None` if the pipelines aren't ready.
    fn new(
        textures: &'a ViewScreenSpaceReflectionsBlurTextures,
        pipeline_ids: &ScreenSpaceReflectionsBlurPipelineIds,
        pipeline_cache: &'a PipelineCache,
        pyramid_pipeline: &SsrReflectionPyramidPipeline,
        tile_pipelines: &SsrTilePipelines,
    ) -> Option<Self> {
        let [far, wide, blur] = **pipeline_ids;
        let [max, dilate_x, dilate_y] = tile_pipelines.ids;
        Some(Self {
            textures,
            pyramid_pipeline: pipeline_cache.get_compute_pipeline(pyramid_pipeline.id)?,
            tile_pipelines: [
                pipeline_cache.get_compute_pipeline(max)?,
                pipeline_cache.get_compute_pipeline(dilate_x)?,
                pipeline_cache.get_compute_pipeline(dilate_y)?,
            ],
            far_pipeline: pipeline_cache.get_render_pipeline(far)?,
            wide_pipeline: pipeline_cache.get_render_pipeline(wide)?,
            pipeline: pipeline_cache.get_render_pipeline(blur)?,
        })
    }

    /// Builds the rest of the reflection and distance pyramids, and computes how
    /// far the blur reaches into each tile.
    fn build_pyramids(&self, ctx: &mut RenderContext) {
        let textures = self.textures;
        run_compute_pass(ctx, "ssr_reflection_pyramid", |pass| {
            pass.set_pipeline(self.pyramid_pipeline);
            for (bind_group, &size) in textures
                .bind_groups
                .iter()
                .zip(&textures.reflection.mip_sizes[1..])
            {
                pass.set_bind_group(0, bind_group, &[]);
                dispatch(pass, size);
            }
            for (pipeline, bind_group) in self.tile_pipelines.iter().zip(&textures.tile_bind_groups)
            {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, bind_group, &[]);
                dispatch(pass, textures.tile_count);
            }
        });
    }
}

/// What the fullscreen passes of a view share.
struct SsrView<'a> {
    pipeline_cache: &'a PipelineCache,
    ssr_pipeline: &'a ScreenSpaceReflectionsPipeline,
    view_bind_group: &'a MeshViewBindGroup,
    /// The key of the composite pipeline.
    key: ScreenSpaceReflectionsPipelineKey,
    color: &'a TextureView,
    stbn: &'a TextureView,
    depth_pyramid: &'a TextureView,
    history: &'a TextureView,
    /// Bound in place of textures that a pass doesn't read.
    zero: &'a TextureView,
}

impl SsrView<'_> {
    fn trace(&self, ctx: &mut RenderContext, trace: &TracePass, targets: &[&TextureView]) {
        self.draw(
            ctx,
            "ssr_trace",
            ScreenSpaceReflectionsPass::Trace,
            trace.pipeline,
            &self.trace_entries(),
            targets,
        );
    }

    /// Blurs the reflections at the trace resolution.
    fn blur(&self, ctx: &mut RenderContext, trace: &TracePass, blur: &BlurPasses) {
        // Blur the wider mip levels at lower resolutions first. Each pass interpolates
        // the output of the one before it.
        let [far_hit, far_width] = &blur.textures.blur_far;
        self.draw(
            ctx,
            "ssr_blur_far",
            ScreenSpaceReflectionsPass::BlurFar,
            blur.far_pipeline,
            &self.blur_entries(trace, blur, [self.zero, self.zero]),
            &[far_hit, far_width],
        );
        let [wide_hit, wide_width] = &blur.textures.blur_wide;
        self.draw(
            ctx,
            "ssr_blur_wide",
            ScreenSpaceReflectionsPass::BlurWide,
            blur.wide_pipeline,
            &self.blur_entries(trace, blur, [far_hit, far_width]),
            &[wide_hit, wide_width],
        );
        self.draw(
            ctx,
            "ssr_blur",
            ScreenSpaceReflectionsPass::Blur,
            blur.pipeline,
            &self.blur_entries(trace, blur, [wide_hit, wide_width]),
            &blur.textures.blur.each_ref(),
        );
    }

    fn composite(
        &self,
        ctx: &mut RenderContext,
        pipeline: &RenderPipeline,
        passes: &SsrPasses,
        target: &TextureView,
    ) {
        let entries = match passes {
            SsrPasses::Composite => self.trace_entries(),
            SsrPasses::Stochastic { trace } => self.composite_stochastic_entries(trace),
            SsrPasses::Approximate { trace, blur } => {
                self.composite_approximate_entries(trace, blur)
            }
        };
        self.draw(
            ctx,
            "ssr",
            ScreenSpaceReflectionsPass::Composite,
            pipeline,
            &entries,
            &[target],
        );
    }

    /// The entries for [`SsrBindings::Trace`].
    fn trace_entries(&self) -> DynamicBindGroupEntries<'_> {
        let entries = DynamicBindGroupEntries::new_with_indices((
            (0, self.color),
            (1, &self.ssr_pipeline.color_sampler),
            (2, &self.ssr_pipeline.depth_linear_sampler),
            (3, &self.ssr_pipeline.depth_nearest_sampler),
            (4, self.stbn),
            (5, self.depth_pyramid),
        ));
        self.with_history(entries)
    }

    /// The entries for [`SsrBindings::Blur`], given the output of the previous
    /// blur pass, if any.
    fn blur_entries<'a>(
        &'a self,
        trace: &TracePass<'a>,
        blur: &BlurPasses<'a>,
        [wide_hit, wide_width]: [&'a TextureView; 2],
    ) -> BindGroupEntries<'a, 9> {
        BindGroupEntries::with_indices((
            (1, &self.ssr_pipeline.color_sampler),
            (2, &self.ssr_pipeline.depth_linear_sampler),
            (3, &self.ssr_pipeline.depth_nearest_sampler),
            (6, &trace.texture.default_view),
            (7, &blur.textures.reflection.all_mips),
            (8, &blur.textures.distance.all_mips),
            (10, &blur.textures.tile_reach),
            (12, wide_hit),
            (13, wide_width),
        ))
    }

    /// The entries for [`SsrBindings::CompositeApproximate`].
    fn composite_approximate_entries<'a>(
        &'a self,
        trace: &TracePass<'a>,
        blur: &BlurPasses<'a>,
    ) -> DynamicBindGroupEntries<'a> {
        let [near, all, width, environment] = &blur.textures.blur;
        let entries = DynamicBindGroupEntries::new_with_indices((
            (0, self.color),
            (1, &self.ssr_pipeline.color_sampler),
            (2, &self.ssr_pipeline.depth_linear_sampler),
            (3, &self.ssr_pipeline.depth_nearest_sampler),
            (5, self.depth_pyramid),
            (6, &trace.texture.default_view),
            (11, near),
            (12, all),
            (13, width),
            (15, environment),
        ));
        self.with_history(entries)
    }

    /// The entries for [`SsrBindings::CompositeStochastic`].
    fn composite_stochastic_entries<'a>(
        &'a self,
        trace: &TracePass<'a>,
    ) -> DynamicBindGroupEntries<'a> {
        DynamicBindGroupEntries::new_with_indices((
            (0, self.color),
            (1, &self.ssr_pipeline.color_sampler),
            (2, &self.ssr_pipeline.depth_linear_sampler),
            (3, &self.ssr_pipeline.depth_nearest_sampler),
            (4, self.stbn),
            (6, &trace.texture.default_view),
        ))
    }

    /// Adds the history, if the view's pipelines sample it.
    fn with_history<'a>(
        &'a self,
        entries: DynamicBindGroupEntries<'a>,
    ) -> DynamicBindGroupEntries<'a> {
        if self.key.history {
            entries.extend_with_indices(((14, self.history),))
        } else {
            entries
        }
    }

    /// Draws a fullscreen pass.
    fn draw(
        &self,
        ctx: &mut RenderContext,
        label: &'static str,
        pass: ScreenSpaceReflectionsPass,
        pipeline: &RenderPipeline,
        entries: &[BindGroupEntry],
        targets: &[&TextureView],
    ) {
        let layout = self
            .ssr_pipeline
            .bind_group_layout(self.key.for_pass(pass).bindings());
        let bind_group = ctx.render_device().create_bind_group(
            label,
            &self.pipeline_cache.get_bind_group_layout(layout),
            entries,
        );

        let color_attachments: Vec<_> = targets
            .iter()
            .map(|view| {
                Some(RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations::default(),
                })
            })
            .collect();
        let descriptor = RenderPassDescriptor {
            label: Some(label),
            color_attachments: &color_attachments,
            ..default()
        };

        let diagnostics = ctx.diagnostic_recorder();
        let diagnostics = diagnostics.as_deref();
        let mut render_pass = ctx.begin_tracked_render_pass(descriptor);
        let pass_span = diagnostics.pass_span(&mut render_pass, label);
        render_pass.set_render_pipeline(pipeline);
        render_pass.set_bind_group(
            0,
            &self.view_bind_group.main,
            &self.view_bind_group.main_offsets,
        );
        render_pass.set_bind_group(1, &self.view_bind_group.binding_array, &[]);
        render_pass.set_bind_group(2, &bind_group, &[]);
        render_pass.draw(0..3, 0..1);
        pass_span.end(&mut render_pass);
    }
}

/// Runs a compute pass, which `record` sets the commands of.
fn run_compute_pass(
    ctx: &mut RenderContext,
    label: &'static str,
    record: impl FnOnce(&mut ComputePass),
) {
    let descriptor = ComputePassDescriptor {
        label: Some(label),
        timestamp_writes: None,
    };
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut pass = ctx.command_encoder().begin_compute_pass(&descriptor);
    let pass_span = diagnostics.pass_span(&mut pass, label);
    record(&mut pass);
    pass_span.end(&mut pass);
}

/// Dispatches a shader whose workgroups cover 8x8 texels, over a texture.
fn dispatch(pass: &mut ComputePass, size: Extent3d) {
    pass.dispatch_workgroups(size.width.div_ceil(8), size.height.div_ceil(8), 1);
}
