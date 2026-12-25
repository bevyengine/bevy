//! The passes' pipelines and bind groups.

use core::array;

use bevy_asset::{load_embedded_asset, AssetServer, Handle};
use bevy_core_pipeline::FullscreenShader;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::With,
    resource::Resource,
    system::{Commands, Query, Res, ResMut},
};
use bevy_render::{
    render_resource::{
        binding_types::{
            sampler, storage_buffer_read_only_sized, storage_buffer_sized, texture_2d,
            texture_2d_array, texture_storage_2d, texture_storage_2d_array, uniform_buffer,
        },
        BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries,
        BlendComponent, BlendFactor, BlendOperation, BlendState, Buffer, CachedComputePipelineId,
        CachedRenderPipelineId, ColorTargetState, ColorWrites, ComputePipeline,
        ComputePipelineDescriptor, FilterMode, FragmentState, PipelineCache, RenderPipeline,
        RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor, ShaderStages,
        SpecializedComputePipeline, SpecializedComputePipelines, SpecializedRenderPipeline,
        SpecializedRenderPipelines, StorageTextureAccess, TextureFormat, TextureSampleType,
        TextureView, UniformBuffer,
    },
    renderer::RenderDevice,
    view::ExtractedView,
};
use bevy_shader::{Shader, ShaderDefVal};
use bevy_utils::default;

use super::{
    kernels::{ViewKernels, BLUR_SHRINKS},
    textures::ViewTextures,
    uniforms::{Params, ViewUniforms, MAX_BLURS},
    ExtractedLensFlare, LAYER_FORMAT,
};
use crate::lens_flare::lens::MAX_GHOSTS;

/// The layouts and shaders that every view shares.
#[derive(Resource)]
pub struct LensFlarePipeline {
    /// Group 0 of every compute pass but `ghosts` and `settle`.
    compute_layout: BindGroupLayoutDescriptor,
    /// Group 0 of `ghosts`.
    ghosts_layout: BindGroupLayoutDescriptor,
    /// Group 1: an image to write.
    output_layout: BindGroupLayoutDescriptor,
    /// Group 1, for writing the blurs' layers.
    blurs_layout: BindGroupLayoutDescriptor,
    /// Group 0 of `settle`.
    settle_layout: BindGroupLayoutDescriptor,
    composite_layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    shader: Handle<Shader>,
    settle_shader: Handle<Shader>,
    composite_shader: Handle<Shader>,
    fullscreen_shader: FullscreenShader,
}

pub(super) fn init_pipeline(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    asset_server: Res<AssetServer>,
    fullscreen_shader: Res<FullscreenShader>,
) {
    let filterable = TextureSampleType::Float { filterable: true };
    commands.insert_resource(LensFlarePipeline {
        compute_layout: BindGroupLayoutDescriptor::new(
            "lens_flare_compute_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::COMPUTE,
                (
                    uniform_buffer::<Params>(false),
                    texture_2d(filterable),
                    sampler(SamplerBindingType::Filtering),
                    storage_buffer_sized(false, None),
                    storage_buffer_read_only_sized(false, None),
                    storage_buffer_read_only_sized(false, None),
                    storage_buffer_read_only_sized(false, None),
                ),
            ),
        ),
        ghosts_layout: BindGroupLayoutDescriptor::new(
            "lens_flare_ghosts_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::COMPUTE,
                (
                    (0, uniform_buffer::<Params>(false)),
                    (2, sampler(SamplerBindingType::Filtering)),
                    (7, texture_2d_array(filterable)),
                ),
            ),
        ),
        output_layout: BindGroupLayoutDescriptor::new(
            "lens_flare_output_layout",
            &BindGroupLayoutEntries::single(
                ShaderStages::COMPUTE,
                texture_storage_2d(LAYER_FORMAT, StorageTextureAccess::WriteOnly),
            ),
        ),
        blurs_layout: BindGroupLayoutDescriptor::new(
            "lens_flare_blurs_layout",
            &BindGroupLayoutEntries::single(
                ShaderStages::COMPUTE,
                texture_storage_2d_array(LAYER_FORMAT, StorageTextureAccess::WriteOnly),
            ),
        ),
        settle_layout: BindGroupLayoutDescriptor::new(
            "lens_flare_settle_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::COMPUTE,
                (
                    texture_2d(TextureSampleType::Float { filterable: false }),
                    texture_2d(TextureSampleType::Float { filterable: false }),
                ),
            ),
        ),
        composite_layout: BindGroupLayoutDescriptor::new(
            "lens_flare_composite_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    sampler(SamplerBindingType::Filtering),
                    texture_2d(filterable),
                ),
            ),
        ),
        sampler: render_device.create_sampler(&SamplerDescriptor {
            label: Some("lens_flare_sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        shader: load_embedded_asset!(asset_server.as_ref(), "lens_flare.wesl"),
        settle_shader: load_embedded_asset!(asset_server.as_ref(), "settle.wesl"),
        composite_shader: load_embedded_asset!(asset_server.as_ref(), "composite.wesl"),
        fullscreen_shader: fullscreen_shader.clone(),
    });
}

/// One of the compute passes: an entry point of `lens_flare.wesl`, or `settle.wesl`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum LensFlarePass {
    ClampFireflies,
    ShrinkColumns,
    /// `keep_image` stores the shrunk image for the ghosts.
    RowsForward {
        keep_image: bool,
    },
    ColumnsForward,
    /// The ghost blurs' passes, for the grid at this index of [`BLUR_SHRINKS`].
    ColumnsInverseDisk {
        grid: usize,
    },
    RowsInverseBlur {
        grid: usize,
    },
    Ghosts,
    ColumnsGlare,
    /// `ghosts` adds them to the glare.
    RowsInverseGlare {
        ghosts: bool,
    },
    Settle,
}

/// A compute pass on an FFT grid of this size.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ComputeKey {
    pass: LensFlarePass,
    n: u32,
}

impl SpecializedComputePipeline for LensFlarePipeline {
    type Key = ComputeKey;

    fn specialize(&self, ComputeKey { pass, n }: ComputeKey) -> ComputePipelineDescriptor {
        let mut blur_shrink = BLUR_SHRINKS[0];
        let mut def = None;
        let (entry_point, output) = match pass {
            LensFlarePass::ClampFireflies => ("clamp_fireflies", Some(&self.output_layout)),
            LensFlarePass::ShrinkColumns => ("shrink_columns", Some(&self.output_layout)),
            LensFlarePass::RowsForward { keep_image } => {
                def = keep_image.then_some("KEEP_IMAGE");
                (
                    "fft_rows_forward",
                    keep_image.then_some(&self.output_layout),
                )
            }
            LensFlarePass::ColumnsForward => ("fft_columns_forward", None),
            LensFlarePass::ColumnsInverseDisk { grid } => {
                blur_shrink = BLUR_SHRINKS[grid];
                ("fft_columns_inverse_disk", None)
            }
            LensFlarePass::RowsInverseBlur { grid } => {
                blur_shrink = BLUR_SHRINKS[grid];
                ("fft_rows_inverse_blur", Some(&self.blurs_layout))
            }
            LensFlarePass::Ghosts => ("ghosts", Some(&self.output_layout)),
            LensFlarePass::ColumnsGlare => ("fft_columns_glare", None),
            LensFlarePass::RowsInverseGlare { ghosts } => {
                def = ghosts.then_some("GHOSTS");
                ("fft_rows_inverse_glare", Some(&self.output_layout))
            }
            LensFlarePass::Settle => ("settle", Some(&self.output_layout)),
        };
        let (inputs, shader) = match pass {
            LensFlarePass::Ghosts => (&self.ghosts_layout, &self.shader),
            LensFlarePass::Settle => (&self.settle_layout, &self.settle_shader),
            _ => (&self.compute_layout, &self.shader),
        };
        let mut shader_defs = vec![
            ShaderDefVal::UInt("FFT_SIZE".into(), n),
            ShaderDefVal::UInt("BLUR_SHRINK".into(), blur_shrink),
            ShaderDefVal::UInt("MAX_BLURS".into(), MAX_BLURS as u32),
            ShaderDefVal::UInt("MAX_GHOSTS".into(), MAX_GHOSTS as u32),
        ];
        shader_defs.extend(def.map(ShaderDefVal::from));
        ComputePipelineDescriptor {
            label: Some(format!("lens_flare_{entry_point}").into()),
            layout: [inputs].into_iter().chain(output).cloned().collect(),
            shader: shader.clone(),
            shader_defs,
            entry_point: Some(entry_point.into()),
            // Every pass fills what it reads.
            zero_initialize_workgroup_memory: false,
            ..default()
        }
    }
}

impl SpecializedRenderPipeline for LensFlarePipeline {
    /// The main texture's format.
    type Key = TextureFormat;

    /// The composite.
    fn specialize(&self, format: TextureFormat) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("lens_flare_composite".into()),
            layout: vec![self.composite_layout.clone()],
            vertex: self.fullscreen_shader.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.composite_shader.clone(),
                entry_point: Some("composite".into()),
                targets: vec![Some(ColorTargetState {
                    format,
                    blend: Some(BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::OneMinusSrcAlpha,
                            operation: BlendOperation::Add,
                        },
                        // The image keeps its alpha.
                        alpha: BlendComponent {
                            src_factor: BlendFactor::Zero,
                            dst_factor: BlendFactor::One,
                            operation: BlendOperation::Add,
                        },
                    }),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            ..default()
        }
    }
}

/// The pipelines a view uses.
#[derive(Component)]
pub struct ViewPipelines {
    glare: GlarePipelines<CachedComputePipelineId>,
    ghosts: Option<GhostPipelines<CachedComputePipelineId>>,
    composite: CachedRenderPipelineId,
}

/// The pipelines that make the glare on one grid size, by their ID or ready to use. All of them are
/// compiled, even those that the settings and window size don't need yet: the flare would vanish
/// while a missing one compiles.
pub(super) struct GlarePipelines<P> {
    pub clamp_fireflies: P,
    pub shrink_columns: P,
    pub rows_forward: P,
    pub columns_glare: P,
    pub rows_inverse_glare: P,
    pub settle: P,
}

/// The same for the ghosts. Until they are ready, the glare is drawn alone.
pub(super) struct GhostPipelines<P> {
    /// Takes the place of the glare's `rows_forward`.
    pub keep_image: P,
    pub rows_forward: P,
    pub columns_forward: P,
    /// The columns' and rows' passes of the blurs, by their index in [`BLUR_SHRINKS`].
    pub blurs: [[P; 2]; BLUR_SHRINKS.len()],
    pub ghosts: P,
    /// Takes the place of the glare's `rows_inverse_glare`.
    pub add_to_glare: P,
}

impl ViewPipelines {
    /// The glare's pipelines and the composite's, or `None` while any is still compiling. The flare
    /// is made and added only when this returns them, so the image never loses light to a flare that
    /// isn't there.
    pub(super) fn glare<'a>(
        &self,
        cache: &'a PipelineCache,
    ) -> Option<(GlarePipelines<&'a ComputePipeline>, &'a RenderPipeline)> {
        let get = |id| cache.get_compute_pipeline(id);
        let glare = GlarePipelines {
            clamp_fireflies: get(self.glare.clamp_fireflies)?,
            shrink_columns: get(self.glare.shrink_columns)?,
            rows_forward: get(self.glare.rows_forward)?,
            columns_glare: get(self.glare.columns_glare)?,
            rows_inverse_glare: get(self.glare.rows_inverse_glare)?,
            settle: get(self.glare.settle)?,
        };
        Some((glare, cache.get_render_pipeline(self.composite)?))
    }

    pub(super) fn ghosts<'a>(
        &self,
        cache: &'a PipelineCache,
    ) -> Option<GhostPipelines<&'a ComputePipeline>> {
        let ids = self.ghosts.as_ref()?;
        let get = |id| cache.get_compute_pipeline(id);
        let [[a, b], [c, d], [e, f]] = ids.blurs;
        Some(GhostPipelines {
            keep_image: get(ids.keep_image)?,
            rows_forward: get(ids.rows_forward)?,
            columns_forward: get(ids.columns_forward)?,
            blurs: [[get(a)?, get(b)?], [get(c)?, get(d)?], [get(e)?, get(f)?]],
            ghosts: get(ids.ghosts)?,
            add_to_glare: get(ids.add_to_glare)?,
        })
    }
}

pub(super) fn prepare_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<LensFlarePipeline>,
    mut compute: ResMut<SpecializedComputePipelines<LensFlarePipeline>>,
    mut render: ResMut<SpecializedRenderPipelines<LensFlarePipeline>>,
    views: Query<(Entity, &ExtractedView, &ExtractedLensFlare, &ViewKernels)>,
) {
    for (entity, view, extracted, kernels) in &views {
        if !extracted.settings.is_on() {
            continue;
        }
        let mut get = |pass, n| {
            let key = ComputeKey { pass, n };
            compute.specialize(&pipeline_cache, &pipeline, key)
        };
        let n = kernels.glare.key.n;
        let ghosts_n = kernels.visible_ghosts().map(|ghosts| ghosts.disks_key.n);
        let (glare, ghosts) = grid_pipelines(n, ghosts_n, &mut get);
        // Those for a kernel that is still being computed start compiling now, so that they are
        // likely ready when it is.
        if let Some(next) = kernels.next_grid() {
            grid_pipelines(next, ghosts_n.map(|_| next / 2), &mut get);
        }
        commands.entity(entity).insert(ViewPipelines {
            glare,
            ghosts,
            composite: render.specialize(&pipeline_cache, &pipeline, view.target_format),
        });
    }
}

/// The pipelines for the glare on the `n` grid, and for ghosts on the `ghosts_n` grid.
fn grid_pipelines<P>(
    n: u32,
    ghosts_n: Option<u32>,
    mut get: impl FnMut(LensFlarePass, u32) -> P,
) -> (GlarePipelines<P>, Option<GhostPipelines<P>>) {
    let glare = GlarePipelines {
        clamp_fireflies: get(LensFlarePass::ClampFireflies, n),
        shrink_columns: get(LensFlarePass::ShrinkColumns, n),
        rows_forward: get(LensFlarePass::RowsForward { keep_image: false }, n),
        columns_glare: get(LensFlarePass::ColumnsGlare, n),
        rows_inverse_glare: get(LensFlarePass::RowsInverseGlare { ghosts: false }, n),
        settle: get(LensFlarePass::Settle, n),
    };
    let ghosts = ghosts_n.map(|ghosts_n| GhostPipelines {
        keep_image: get(LensFlarePass::RowsForward { keep_image: true }, n),
        rows_forward: get(LensFlarePass::RowsForward { keep_image: false }, ghosts_n),
        columns_forward: get(LensFlarePass::ColumnsForward, ghosts_n),
        blurs: array::from_fn(|grid| {
            [
                get(LensFlarePass::ColumnsInverseDisk { grid }, ghosts_n),
                get(LensFlarePass::RowsInverseBlur { grid }, ghosts_n),
            ]
        }),
        ghosts: get(LensFlarePass::Ghosts, ghosts_n),
        add_to_glare: get(LensFlarePass::RowsInverseGlare { ghosts: true }, n),
    });
    (glare, ghosts)
}

/// A view's bind groups, but for those that read the view's own image. Which of its two textures
/// holds that is known only as the passes run.
#[derive(Component)]
pub struct ViewBindGroups {
    pub(super) clamped_output: Option<BindGroup>,
    /// What `shrink_columns` reads, or `None` for the view's image.
    pub(super) columns_input: Option<BindGroup>,
    pub(super) columns_output: Option<BindGroup>,
    /// What the glare's `fft_rows_forward` reads, or `None` for the view's image.
    pub(super) forward_input: Option<BindGroup>,
    pub(super) flare_output: BindGroup,
    pub(super) ghosts: Option<GhostBindGroups>,
}

pub(super) struct GhostBindGroups {
    pub image_output: BindGroup,
    pub forward_input: BindGroup,
    /// For each of the ghosts' `disks`.
    pub disks: Vec<BindGroup>,
    pub blurs_output: BindGroup,
    pub ghosts_input: BindGroup,
    pub ghosts_output: BindGroup,
    /// Reads the ghosts, to add them to the glare.
    pub add_to_glare: BindGroup,
}

pub(super) fn prepare_bind_groups(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<LensFlarePipeline>,
    // A camera that is turned off has no `ExtractedView`, but keeps the rest.
    views: Query<
        (
            Entity,
            &ExtractedLensFlare,
            &ViewKernels,
            &ViewTextures,
            &ViewUniforms,
        ),
        With<ExtractedView>,
    >,
) {
    for (entity, extracted, kernels, textures, uniforms) in &views {
        if !extracted.settings.is_on() {
            continue;
        }
        let glare_input = |source: &TextureView| {
            pipeline.glare_input(&render_device, &pipeline_cache, uniforms, kernels, source)
        };
        let output = |view: &TextureView| pipeline.output(&render_device, &pipeline_cache, view);
        let [clamped, columns] = [&textures.clamped, &textures.columns]
            .map(|texture| texture.as_ref().map(|t| &t.default_view));
        let ghosts =
            kernels
                .visible_ghosts()
                .zip(textures.ghosts.as_ref())
                .map(|(ghosts, textures)| {
                    let input = |grid, spectrum, disks| {
                        pipeline.compute_input(
                            &render_device,
                            &pipeline_cache,
                            &uniforms.ghosts,
                            &textures.image.default_view,
                            [grid, spectrum, &kernels.glare.kernel, disks],
                        )
                    };
                    let unused = &kernels.glare.kernel;
                    GhostBindGroups {
                        image_output: output(&textures.image.default_view),
                        forward_input: input(&ghosts.spectrum, unused, unused),
                        disks: ghosts
                            .disks
                            .iter()
                            .map(|disks| input(&ghosts.scratch, &ghosts.spectrum, &disks.kernels))
                            .collect(),
                        blurs_output: render_device.create_bind_group(
                            "lens_flare_blurs_bind_group",
                            &pipeline_cache.get_bind_group_layout(&pipeline.blurs_layout),
                            &BindGroupEntries::single(&textures.blurs.default_view),
                        ),
                        ghosts_input: render_device.create_bind_group(
                            "lens_flare_ghosts_bind_group",
                            &pipeline_cache.get_bind_group_layout(&pipeline.ghosts_layout),
                            &BindGroupEntries::with_indices((
                                (0, &uniforms.ghosts),
                                (2, &pipeline.sampler),
                                (7, &textures.blurs.default_view),
                            )),
                        ),
                        ghosts_output: output(&textures.ghosts.default_view),
                        add_to_glare: glare_input(&textures.ghosts.default_view),
                    }
                });
        commands.entity(entity).insert(ViewBindGroups {
            clamped_output: clamped.map(output),
            columns_input: columns.and(clamped).map(glare_input),
            columns_output: columns.map(output),
            forward_input: columns.or(clamped).map(glare_input),
            flare_output: output(&textures.flare.default_view),
            ghosts,
        });
    }
}

impl LensFlarePipeline {
    /// The inputs of a pass that shrinks the image or makes the glare, reading `source`.
    pub(super) fn glare_input(
        &self,
        render_device: &RenderDevice,
        pipeline_cache: &PipelineCache,
        uniforms: &ViewUniforms,
        kernels: &ViewKernels,
        source: &TextureView,
    ) -> BindGroup {
        let glare = &kernels.glare;
        self.compute_input(
            render_device,
            pipeline_cache,
            &uniforms.glare,
            source,
            [&glare.grid, &glare.kernel, &glare.kernel, &glare.kernel],
        )
    }

    /// Group 0 of a compute pass. `buffers` are the grid it transforms, then the image's spectrum,
    /// the glare kernel and the disks. A pass that doesn't read one of these last three is given
    /// the glare kernel, since a binding can't be empty.
    fn compute_input(
        &self,
        render_device: &RenderDevice,
        pipeline_cache: &PipelineCache,
        params: &UniformBuffer<Params>,
        source: &TextureView,
        buffers: [&Buffer; 4],
    ) -> BindGroup {
        let [grid, spectrum, glare, disks] =
            buffers.map(|buffer| buffer.as_entire_buffer_binding());
        render_device.create_bind_group(
            "lens_flare_compute_bind_group",
            &pipeline_cache.get_bind_group_layout(&self.compute_layout),
            &BindGroupEntries::sequential((
                params,
                source,
                &self.sampler,
                grid,
                spectrum,
                glare,
                disks,
            )),
        )
    }

    /// Group 1 of a pass that writes the image `view`.
    pub(super) fn output(
        &self,
        render_device: &RenderDevice,
        pipeline_cache: &PipelineCache,
        view: &TextureView,
    ) -> BindGroup {
        render_device.create_bind_group(
            "lens_flare_output_bind_group",
            &pipeline_cache.get_bind_group_layout(&self.output_layout),
            &BindGroupEntries::single(view),
        )
    }

    /// Group 0 of `settle`: this frame's flare, and last frame's average.
    pub(super) fn settle_input(
        &self,
        render_device: &RenderDevice,
        pipeline_cache: &PipelineCache,
        current: &TextureView,
        previous: &TextureView,
    ) -> BindGroup {
        render_device.create_bind_group(
            "lens_flare_settle_bind_group",
            &pipeline_cache.get_bind_group_layout(&self.settle_layout),
            &BindGroupEntries::sequential((current, previous)),
        )
    }

    /// The composite's input: the flare to blend over the view's image.
    pub(super) fn composite_input(
        &self,
        render_device: &RenderDevice,
        pipeline_cache: &PipelineCache,
        flare: &TextureView,
    ) -> BindGroup {
        render_device.create_bind_group(
            "lens_flare_composite_bind_group",
            &pipeline_cache.get_bind_group_layout(&self.composite_layout),
            &BindGroupEntries::sequential((&self.sampler, flare)),
        )
    }
}
