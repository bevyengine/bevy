//! The passes' pipelines and bind groups.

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
    /// Group 0 of every compute pass but `ghosts`.
    compute_layout: BindGroupLayoutDescriptor,
    /// Group 0 of `ghosts`.
    ghosts_layout: BindGroupLayoutDescriptor,
    /// Group 1: an image to write.
    output_layout: BindGroupLayoutDescriptor,
    /// Group 1, for writing the blurs' layers.
    blurs_layout: BindGroupLayoutDescriptor,
    composite_layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    shader: Handle<Shader>,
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
        composite_layout: BindGroupLayoutDescriptor::new(
            "lens_flare_composite_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    uniform_buffer::<f32>(false),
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
        composite_shader: load_embedded_asset!(asset_server.as_ref(), "composite.wesl"),
        fullscreen_shader: fullscreen_shader.clone(),
    });
}

/// One of the compute passes: an entry point of `lens_flare.wesl`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComputePass {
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
}

/// A compute pass on an FFT grid of this size.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ComputeKey {
    pass: ComputePass,
    n: u32,
}

impl SpecializedComputePipeline for LensFlarePipeline {
    type Key = ComputeKey;

    fn specialize(&self, ComputeKey { pass, n }: ComputeKey) -> ComputePipelineDescriptor {
        let mut blur_shrink = BLUR_SHRINKS[0];
        let mut def = None;
        let (entry_point, output) = match pass {
            ComputePass::ClampFireflies => ("clamp_fireflies", Some(&self.output_layout)),
            ComputePass::ShrinkColumns => ("shrink_columns", Some(&self.output_layout)),
            ComputePass::RowsForward { keep_image } => {
                def = keep_image.then_some("KEEP_IMAGE");
                (
                    "fft_rows_forward",
                    keep_image.then_some(&self.output_layout),
                )
            }
            ComputePass::ColumnsForward => ("fft_columns_forward", None),
            ComputePass::ColumnsInverseDisk { grid } => {
                blur_shrink = BLUR_SHRINKS[grid];
                ("fft_columns_inverse_disk", None)
            }
            ComputePass::RowsInverseBlur { grid } => {
                blur_shrink = BLUR_SHRINKS[grid];
                ("fft_rows_inverse_blur", Some(&self.blurs_layout))
            }
            ComputePass::Ghosts => ("ghosts", Some(&self.output_layout)),
            ComputePass::ColumnsGlare => ("fft_columns_glare", None),
            ComputePass::RowsInverseGlare { ghosts } => {
                def = ghosts.then_some("GHOSTS");
                ("fft_rows_inverse_glare", Some(&self.output_layout))
            }
        };
        let inputs = match pass {
            ComputePass::Ghosts => &self.ghosts_layout,
            _ => &self.compute_layout,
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
            shader: self.shader.clone(),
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
    clamp_fireflies: Option<CachedComputePipelineId>,
    shrink_columns: Option<CachedComputePipelineId>,
    rows_forward: CachedComputePipelineId,
    columns_glare: CachedComputePipelineId,
    rows_inverse_glare: CachedComputePipelineId,
    ghosts: Option<GhostPipelineIds>,
    composite: CachedRenderPipelineId,
}

struct GhostPipelineIds {
    keep_image: CachedComputePipelineId,
    rows_forward: CachedComputePipelineId,
    columns_forward: CachedComputePipelineId,
    /// The columns' and rows' passes of each of the ghosts' `disks`.
    blurs: Vec<[CachedComputePipelineId; 2]>,
    ghosts: CachedComputePipelineId,
    add_to_glare: CachedComputePipelineId,
}

/// A view's pipelines, once they have all compiled.
pub(super) struct GlarePipelines<'a> {
    pub clamp_fireflies: Option<&'a ComputePipeline>,
    pub shrink_columns: Option<&'a ComputePipeline>,
    pub rows_forward: &'a ComputePipeline,
    pub columns_glare: &'a ComputePipeline,
    pub rows_inverse_glare: &'a ComputePipeline,
    pub composite: &'a RenderPipeline,
}

/// The same for the ghosts. Until they are ready, the glare is drawn alone.
pub(super) struct GhostPipelines<'a> {
    /// Takes the place of the glare's `rows_forward`.
    pub keep_image: &'a ComputePipeline,
    pub rows_forward: &'a ComputePipeline,
    pub columns_forward: &'a ComputePipeline,
    pub blurs: Vec<[&'a ComputePipeline; 2]>,
    pub ghosts: &'a ComputePipeline,
    /// Takes the place of the glare's `rows_inverse_glare`.
    pub add_to_glare: &'a ComputePipeline,
}

impl ViewPipelines {
    /// The glare's pipelines, or `None` while any is still compiling. The flare is made and added
    /// only when this returns them, so the image never loses light to a flare that isn't there.
    pub(super) fn glare<'a>(&self, cache: &'a PipelineCache) -> Option<GlarePipelines<'a>> {
        let optional = |id: Option<_>| match id {
            Some(id) => cache.get_compute_pipeline(id).map(Some),
            None => Some(None),
        };
        Some(GlarePipelines {
            clamp_fireflies: optional(self.clamp_fireflies)?,
            shrink_columns: optional(self.shrink_columns)?,
            rows_forward: cache.get_compute_pipeline(self.rows_forward)?,
            columns_glare: cache.get_compute_pipeline(self.columns_glare)?,
            rows_inverse_glare: cache.get_compute_pipeline(self.rows_inverse_glare)?,
            composite: cache.get_render_pipeline(self.composite)?,
        })
    }

    pub(super) fn ghosts<'a>(&self, cache: &'a PipelineCache) -> Option<GhostPipelines<'a>> {
        let ids = self.ghosts.as_ref()?;
        let get = |id| cache.get_compute_pipeline(id);
        Some(GhostPipelines {
            keep_image: get(ids.keep_image)?,
            rows_forward: get(ids.rows_forward)?,
            columns_forward: get(ids.columns_forward)?,
            blurs: ids
                .blurs
                .iter()
                .map(|&[columns, rows]| Some([get(columns)?, get(rows)?]))
                .collect::<Option<_>>()?,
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
    views: Query<(
        Entity,
        &ExtractedView,
        &ExtractedLensFlare,
        &ViewKernels,
        &ViewTextures,
    )>,
) {
    for (entity, view, extracted, kernels, textures) in &views {
        if !extracted.settings.is_on() {
            continue;
        }
        let mut get = |pass, n| {
            let key = ComputeKey { pass, n };
            compute.specialize(&pipeline_cache, &pipeline, key)
        };
        let n = kernels.glare.key.n;
        let ghosts = kernels.visible_ghosts().map(|ghosts| {
            let ghost_n = ghosts.disks_key.n;
            GhostPipelineIds {
                keep_image: get(ComputePass::RowsForward { keep_image: true }, n),
                rows_forward: get(ComputePass::RowsForward { keep_image: false }, ghost_n),
                columns_forward: get(ComputePass::ColumnsForward, ghost_n),
                blurs: ghosts
                    .disks
                    .iter()
                    .map(|disks| {
                        let grid = disks.grid;
                        [
                            get(ComputePass::ColumnsInverseDisk { grid }, ghost_n),
                            get(ComputePass::RowsInverseBlur { grid }, ghost_n),
                        ]
                    })
                    .collect(),
                ghosts: get(ComputePass::Ghosts, ghost_n),
                add_to_glare: get(ComputePass::RowsInverseGlare { ghosts: true }, n),
            }
        });
        commands.entity(entity).insert(ViewPipelines {
            clamp_fireflies: textures
                .clamped
                .as_ref()
                .map(|_| get(ComputePass::ClampFireflies, n)),
            shrink_columns: textures
                .columns
                .as_ref()
                .map(|_| get(ComputePass::ShrinkColumns, n)),
            rows_forward: get(ComputePass::RowsForward { keep_image: false }, n),
            columns_glare: get(ComputePass::ColumnsGlare, n),
            rows_inverse_glare: get(ComputePass::RowsInverseGlare { ghosts: false }, n),
            ghosts,
            composite: render.specialize(&pipeline_cache, &pipeline, view.target_format),
        });
    }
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
        let output = |view: &TextureView| {
            render_device.create_bind_group(
                "lens_flare_output_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.output_layout),
                &BindGroupEntries::single(view),
            )
        };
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

    /// Reads the view's image from `source`, and the flare to add to it.
    pub(super) fn composite_input(
        &self,
        render_device: &RenderDevice,
        pipeline_cache: &PipelineCache,
        uniforms: &ViewUniforms,
        flare: &TextureView,
    ) -> BindGroup {
        render_device.create_bind_group(
            "lens_flare_composite_bind_group",
            &pipeline_cache.get_bind_group_layout(&self.composite_layout),
            &BindGroupEntries::sequential((&uniforms.composite, &self.sampler, flare)),
        )
    }
}
