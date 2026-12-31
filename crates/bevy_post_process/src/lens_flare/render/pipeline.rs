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
            texture_storage_2d, uniform_buffer,
        },
        BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries,
        BlendComponent, BlendFactor, BlendOperation, BlendState, CachedComputePipelineId,
        CachedRenderPipelineId, ColorTargetState, ColorWrites, ComputePipeline,
        ComputePipelineDescriptor, FilterMode, FragmentState, PipelineCache, RenderPipeline,
        RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor, ShaderStages,
        SpecializedComputePipeline, SpecializedComputePipelines, SpecializedRenderPipeline,
        SpecializedRenderPipelines, StorageTextureAccess, TextureFormat, TextureSampleType,
        TextureView,
    },
    renderer::RenderDevice,
    view::ExtractedView,
};
use bevy_shader::{Shader, ShaderDefVal};
use bevy_utils::default;

use super::{
    kernels::{grid_size, ViewKernels},
    textures::ViewTextures,
    uniforms::{Params, ViewUniforms},
    ExtractedLensFlare, LAYER_FORMAT,
};

#[derive(Resource)]
pub struct LensFlarePipeline {
    compute_input_layout: BindGroupLayoutDescriptor,
    output_layout: BindGroupLayoutDescriptor,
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
    DownsampleColumns,
    RowsForward,
    ColumnsGlare,
    RowsInverseGlare,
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
        let (entry_point, output) = match pass {
            Pass::DownsampleColumns => ("downsample_columns", Some(&self.output_layout)),
            Pass::RowsForward => ("fft_rows_forward", None),
            Pass::ColumnsGlare => ("fft_columns_glare", None),
            Pass::RowsInverseGlare => ("fft_rows_inverse_glare", Some(&self.output_layout)),
            Pass::TemporalAverage => ("temporal_average", Some(&self.output_layout)),
        };
        let (inputs, shader) = match pass {
            Pass::TemporalAverage => (&self.temporal_input_layout, &self.temporal_shader),
            _ => (&self.compute_input_layout, &self.shader),
        };
        ComputePipelineDescriptor {
            label: Some(format!("lens_flare_{entry_point}").into()),
            layout: [inputs].into_iter().chain(output).cloned().collect(),
            shader: shader.clone(),
            shader_defs: vec![ShaderDefVal::UInt("FFT_SIZE".into(), n)],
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
        Pass::DownsampleColumns,
        Pass::RowsForward,
        Pass::ColumnsGlare,
        Pass::RowsInverseGlare,
        Pass::TemporalAverage,
    ]
    .into_iter()
    .map(move |pass| ComputeKey { pass, n })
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
        let keys = glare_passes(n).chain(glare_passes(next_n));
        commands.entity(entity).insert(ViewPipelines {
            compute: keys
                .map(|key| (key, compute.specialize(&pipeline_cache, &pipeline, key)))
                .collect(),
            composite: render.specialize(&pipeline_cache, &pipeline, view.target_format),
        });
    }
}

/// An input is `None` if it is the view's main texture, which is only known when the passes run.
#[derive(Component)]
pub struct ViewBindGroups {
    pub(super) columns_output: Option<BindGroup>,
    pub(super) forward_input: Option<BindGroup>,
    pub(super) flare_output: BindGroup,
    pub(super) temporal: Option<TemporalBindGroups>,
    pub(super) composite: BindGroup,
}

pub(super) struct TemporalBindGroups {
    pub input: BindGroup,
    pub output: BindGroup,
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
        let output = |view: &TextureView| {
            render_device.create_bind_group(
                "lens_flare_output_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.output_layout),
                &BindGroupEntries::single(view),
            )
        };
        let columns = textures.downsampled_columns.as_ref();
        let columns = columns.map(|texture| &texture.default_view);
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
            columns_output: columns.map(output),
            forward_input: columns.map(glare_input),
            flare_output: output(flare),
            temporal,
            composite: render_device.create_bind_group(
                "lens_flare_composite_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.composite_input_layout),
                &BindGroupEntries::sequential((&pipeline.sampler, averaged.unwrap_or(flare))),
            ),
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
        render_device.create_bind_group(
            "lens_flare_compute_bind_group",
            &pipeline_cache.get_bind_group_layout(&self.compute_input_layout),
            &BindGroupEntries::sequential((
                &uniforms.glare,
                source,
                &self.sampler,
                kernels.glare.grid.as_entire_buffer_binding(),
                kernels.glare.kernel.as_entire_buffer_binding(),
            )),
        )
    }
}
