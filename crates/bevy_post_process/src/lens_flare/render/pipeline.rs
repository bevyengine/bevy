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
use bevy_platform::collections::HashMap;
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
    kernels::{ghost_grid_size, grid_size, ViewKernels, BLUR_GRID_DIVISORS},
    textures::ViewTextures,
    uniforms::{Params, ViewUniforms, MAX_BLURS},
    ExtractedLensFlare, LAYER_FORMAT,
};
use crate::lens_flare::{lens::MAX_GHOSTS, Fireflies};

#[derive(Resource)]
pub struct LensFlarePipeline {
    compute_input_layout: BindGroupLayoutDescriptor,
    ghosts_input_layout: BindGroupLayoutDescriptor,
    output_layout: BindGroupLayoutDescriptor,
    blurs_output_layout: BindGroupLayoutDescriptor,
    temporal_input_layout: BindGroupLayoutDescriptor,
    composite_input_layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    shader: Handle<Shader>,
    temporal_shader: Handle<Shader>,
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
        compute_input_layout: BindGroupLayoutDescriptor::new(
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
        ghosts_input_layout: BindGroupLayoutDescriptor::new(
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
        blurs_output_layout: BindGroupLayoutDescriptor::new(
            "lens_flare_blurs_layout",
            &BindGroupLayoutEntries::single(
                ShaderStages::COMPUTE,
                texture_storage_2d_array(LAYER_FORMAT, StorageTextureAccess::WriteOnly),
            ),
        ),
        temporal_input_layout: BindGroupLayoutDescriptor::new(
            "lens_flare_temporal_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::COMPUTE,
                (
                    texture_2d(TextureSampleType::Float { filterable: false }),
                    texture_2d(TextureSampleType::Float { filterable: false }),
                ),
            ),
        ),
        composite_input_layout: BindGroupLayoutDescriptor::new(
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
        temporal_shader: load_embedded_asset!(asset_server.as_ref(), "temporal.wesl"),
        composite_shader: load_embedded_asset!(asset_server.as_ref(), "composite.wesl"),
        fullscreen_shader: fullscreen_shader.clone(),
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pass {
    ClampFireflies,
    DownsampleColumns,
    RowsForward { keep_image: bool },
    ColumnsForward,
    ColumnsInverseDisk { divisor_index: usize },
    RowsInverseBlur { divisor_index: usize },
    Ghosts,
    ColumnsGlare,
    RowsInverseGlare { ghosts: bool },
    TemporalAverage,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ComputeKey {
    pub pass: Pass,
    pub n: u32,
}

impl SpecializedComputePipeline for LensFlarePipeline {
    type Key = ComputeKey;

    fn specialize(&self, ComputeKey { pass, n }: ComputeKey) -> ComputePipelineDescriptor {
        let mut blur_grid_divisor = BLUR_GRID_DIVISORS[0];
        let mut def = None;
        let (entry_point, output) = match pass {
            Pass::ClampFireflies => ("clamp_fireflies", Some(&self.output_layout)),
            Pass::DownsampleColumns => ("downsample_columns", Some(&self.output_layout)),
            Pass::RowsForward { keep_image } => {
                def = keep_image.then_some("KEEP_IMAGE");
                (
                    "fft_rows_forward",
                    keep_image.then_some(&self.output_layout),
                )
            }
            Pass::ColumnsForward => ("fft_columns_forward", None),
            Pass::ColumnsInverseDisk { divisor_index } => {
                blur_grid_divisor = BLUR_GRID_DIVISORS[divisor_index];
                ("fft_columns_inverse_disk", None)
            }
            Pass::RowsInverseBlur { divisor_index } => {
                blur_grid_divisor = BLUR_GRID_DIVISORS[divisor_index];
                ("fft_rows_inverse_blur", Some(&self.blurs_output_layout))
            }
            Pass::Ghosts => ("ghosts", Some(&self.output_layout)),
            Pass::ColumnsGlare => ("fft_columns_glare", None),
            Pass::RowsInverseGlare { ghosts } => {
                def = ghosts.then_some("GHOSTS");
                ("fft_rows_inverse_glare", Some(&self.output_layout))
            }
            Pass::TemporalAverage => ("temporal_average", Some(&self.output_layout)),
        };
        let (inputs, shader) = match pass {
            Pass::Ghosts => (&self.ghosts_input_layout, &self.shader),
            Pass::TemporalAverage => (&self.temporal_input_layout, &self.temporal_shader),
            _ => (&self.compute_input_layout, &self.shader),
        };
        let mut shader_defs = vec![
            ShaderDefVal::UInt("FFT_SIZE".into(), n),
            ShaderDefVal::UInt("BLUR_GRID_DIVISOR".into(), blur_grid_divisor),
            ShaderDefVal::UInt("MAX_BLURS".into(), MAX_BLURS as u32),
            ShaderDefVal::UInt("MAX_GHOSTS".into(), MAX_GHOSTS as u32),
            ShaderDefVal::UInt("FIREFLIES_CLAMP".into(), Fireflies::Clamp as u32),
            ShaderDefVal::UInt("FIREFLIES_BLOOM".into(), Fireflies::Bloom as u32),
        ];
        shader_defs.extend(def.map(ShaderDefVal::from));
        ComputePipelineDescriptor {
            label: Some(format!("lens_flare_{entry_point}").into()),
            layout: [inputs].into_iter().chain(output).cloned().collect(),
            shader: shader.clone(),
            shader_defs,
            entry_point: Some(entry_point.into()),
            // Every pass writes this memory before reading it, so clearing it is wasted time.
            zero_initialize_workgroup_memory: false,
            ..default()
        }
    }
}

impl SpecializedRenderPipeline for LensFlarePipeline {
    type Key = TextureFormat;

    fn specialize(&self, format: TextureFormat) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("lens_flare_composite".into()),
            layout: vec![self.composite_input_layout.clone()],
            vertex: self.fullscreen_shader.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.composite_shader.clone(),
                entry_point: Some("composite".into()),
                targets: vec![Some(ColorTargetState {
                    format,
                    blend: Some(BlendState {
                        color: BlendComponent::OVER,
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

/// All variants are compiled up front, or the flare would disappear while a new one compiles.
pub(super) fn glare_passes(n: u32) -> impl Iterator<Item = ComputeKey> {
    [
        Pass::ClampFireflies,
        Pass::DownsampleColumns,
        Pass::RowsForward { keep_image: false },
        Pass::ColumnsGlare,
        Pass::RowsInverseGlare { ghosts: false },
        Pass::TemporalAverage,
    ]
    .into_iter()
    .map(move |pass| ComputeKey { pass, n })
}

pub(super) fn ghost_passes(n: u32, ghosts_n: u32) -> impl Iterator<Item = ComputeKey> {
    let on_glare_grid = [
        Pass::RowsForward { keep_image: true },
        Pass::RowsInverseGlare { ghosts: true },
    ];
    let blurs = (0..BLUR_GRID_DIVISORS.len()).flat_map(|divisor_index| {
        [
            Pass::ColumnsInverseDisk { divisor_index },
            Pass::RowsInverseBlur { divisor_index },
        ]
    });
    let on_ghost_grid = [
        Pass::RowsForward { keep_image: false },
        Pass::ColumnsForward,
        Pass::Ghosts,
    ];
    let on_ghost_grid = on_ghost_grid.into_iter().chain(blurs);
    on_glare_grid
        .into_iter()
        .map(move |pass| ComputeKey { pass, n })
        .chain(on_ghost_grid.map(move |pass| ComputeKey { pass, n: ghosts_n }))
}

#[derive(Component)]
pub struct ViewPipelines {
    compute: HashMap<ComputeKey, CachedComputePipelineId>,
    composite: CachedRenderPipelineId,
}

impl ViewPipelines {
    pub(super) fn compute<'a>(
        &self,
        cache: &'a PipelineCache,
        key: ComputeKey,
    ) -> Option<&'a ComputePipeline> {
        cache.get_compute_pipeline(*self.compute.get(&key)?)
    }

    pub(super) fn are_ready(
        &self,
        cache: &PipelineCache,
        mut passes: impl Iterator<Item = ComputeKey>,
    ) -> bool {
        passes.all(|key| self.compute(cache, key).is_some())
    }

    pub(super) fn composite<'a>(&self, cache: &'a PipelineCache) -> Option<&'a RenderPipeline> {
        cache.get_render_pipeline(self.composite)
    }
}

pub(super) fn prepare_pipelines(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<LensFlarePipeline>,
    mut compute: ResMut<SpecializedComputePipelines<LensFlarePipeline>>,
    mut render: ResMut<SpecializedRenderPipelines<LensFlarePipeline>>,
    views: Query<(Entity, &ExtractedView, &ExtractedLensFlare, &ViewKernels)>,
) {
    for (entity, view, extracted, kernels) in &views {
        let settings = &extracted.settings;
        if !settings.is_on() {
            continue;
        }
        let n = kernels.glare.key.n;
        // Compiled ahead, or the flare would disappear when the new kernel is ready.
        let next_n = grid_size(settings.resolution, &render_device);
        let mut keys: Vec<_> = glare_passes(n).chain(glare_passes(next_n)).collect();
        if let Some(ghosts) = kernels.visible_ghosts() {
            keys.extend(ghost_passes(n, ghosts.setup.n));
            keys.extend(ghost_passes(next_n, ghost_grid_size(next_n)));
        }
        commands.entity(entity).insert(ViewPipelines {
            compute: keys
                .into_iter()
                .map(|key| (key, compute.specialize(&pipeline_cache, &pipeline, key)))
                .collect(),
            composite: render.specialize(&pipeline_cache, &pipeline, view.target_format),
        });
    }
}

/// An input is `None` if it is the view's main texture, which is only known when the passes run.
#[derive(Component)]
pub struct ViewBindGroups {
    pub(super) clamped_output: Option<BindGroup>,
    pub(super) columns_input: Option<BindGroup>,
    pub(super) columns_output: Option<BindGroup>,
    pub(super) forward_input: Option<BindGroup>,
    pub(super) flare_output: BindGroup,
    pub(super) temporal: Option<TemporalBindGroups>,
    pub(super) composite: BindGroup,
    pub(super) ghosts: Option<GhostBindGroups>,
}

pub(super) struct TemporalBindGroups {
    pub input: BindGroup,
    pub output: BindGroup,
}

pub(super) struct GhostBindGroups {
    pub image_output: BindGroup,
    pub forward_input: BindGroup,
    pub disks: Vec<BindGroup>,
    pub blurs_output: BindGroup,
    pub ghosts_input: BindGroup,
    pub ghosts_output: BindGroup,
    pub add_to_glare: BindGroup,
}

pub(super) fn prepare_bind_groups(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<LensFlarePipeline>,
    // Inactive cameras have no `ExtractedView`.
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
        let output_to = |layout, view: &TextureView| {
            render_device.create_bind_group(
                "lens_flare_output_bind_group",
                &pipeline_cache.get_bind_group_layout(layout),
                &BindGroupEntries::single(view),
            )
        };
        let output = |view: &TextureView| output_to(&pipeline.output_layout, view);
        let [clamped, columns] = [&textures.clamped, &textures.downsampled_columns]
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
                            &textures.downsampled_image.default_view,
                            [grid, spectrum, &kernels.glare.kernel, disks],
                        )
                    };
                    let unused = &kernels.glare.kernel;
                    GhostBindGroups {
                        image_output: output(&textures.downsampled_image.default_view),
                        forward_input: input(&ghosts.spectrum, unused, unused),
                        disks: ghosts
                            .disks
                            .iter()
                            .map(|disks| {
                                input(&ghosts.blur_grids, &ghosts.spectrum, &disks.kernels)
                            })
                            .collect(),
                        blurs_output: output_to(
                            &pipeline.blurs_output_layout,
                            &textures.blur_layers.default_view,
                        ),
                        ghosts_input: render_device.create_bind_group(
                            "lens_flare_ghosts_bind_group",
                            &pipeline_cache.get_bind_group_layout(&pipeline.ghosts_input_layout),
                            &BindGroupEntries::with_indices((
                                (0, &uniforms.ghosts),
                                (2, &pipeline.sampler),
                                (7, &textures.blur_layers.default_view),
                            )),
                        ),
                        ghosts_output: output(&textures.ghosts.default_view),
                        add_to_glare: glare_input(&textures.ghosts.default_view),
                    }
                });
        let flare = &textures.flare.default_view;
        let temporal = textures.history.as_ref().map(|history| TemporalBindGroups {
            input: render_device.create_bind_group(
                "lens_flare_temporal_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.temporal_input_layout),
                &BindGroupEntries::sequential((flare, &history.previous.default_view)),
            ),
            output: output(&history.averaged.default_view),
        });
        let averaged = textures.history.as_ref().map(|h| &h.averaged.default_view);
        commands.entity(entity).insert(ViewBindGroups {
            clamped_output: clamped.map(output),
            columns_input: columns.and(clamped).map(glare_input),
            columns_output: columns.map(output),
            forward_input: columns.or(clamped).map(glare_input),
            flare_output: output(flare),
            temporal,
            composite: render_device.create_bind_group(
                "lens_flare_composite_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.composite_input_layout),
                &BindGroupEntries::sequential((&pipeline.sampler, averaged.unwrap_or(flare))),
            ),
            ghosts,
        });
    }
}

impl LensFlarePipeline {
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

    /// Bindings can't be empty, so the glare kernel fills in for unused buffers.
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
            &pipeline_cache.get_bind_group_layout(&self.compute_input_layout),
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
}
