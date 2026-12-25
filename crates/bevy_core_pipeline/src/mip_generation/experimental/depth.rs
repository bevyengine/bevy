//! Generation of hierarchical Z buffers for occlusion culling.
//!
//! Currently, this module only supports generation of hierarchical Z buffers
//! for occlusion culling.

use core::array;

use super::Depth2MipsFallback;
use crate::mip_generation::DownsampleShaders;

use bevy_asset::Handle;
use bevy_camera::MainPassResolutionOverride;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    prelude::Without,
    query::{Or, With},
    resource::Resource,
    system::{Commands, Local, Query, Res, ResMut},
};
use bevy_log::debug;
use bevy_math::{uvec2, URect, UVec2, Vec4Swizzles as _};
use bevy_render::{
    batching::gpu_preprocessing::GpuPreprocessingSupport,
    diagnostic::RecordDiagnostics,
    occlusion_culling::{
        OcclusionCulling, OcclusionCullingSubview, OcclusionCullingSubviewEntities,
    },
    render_resource::{
        binding_types::{
            sampler, texture_2d, texture_2d_multisampled, texture_storage_2d, uniform_buffer_sized,
        },
        BindGroup, BindGroupEntries, BindGroupLayout, BindGroupLayoutDescriptor,
        BindGroupLayoutEntries, BufferInitDescriptor, BufferSize, BufferUsages,
        CachedComputePipelineId, ComputePassDescriptor, ComputePipeline, ComputePipelineDescriptor,
        Extent3d, IntoBinding, PipelineCache, Sampler, SamplerBindingType, SamplerDescriptor,
        ShaderStages, SpecializedComputePipeline, SpecializedComputePipelines,
        StorageTextureAccess, TextureAspect, TextureDescriptor, TextureDimension, TextureFormat,
        TextureSampleType, TextureUsages, TextureView, TextureViewDescriptor, TextureViewDimension,
    },
    renderer::{RenderContext, RenderDevice, ViewQuery},
    texture::TextureCache,
    view::{ExtractedView, NoIndirectDrawing, ViewDepthStencilTexture},
};
use bevy_shader::Shader;
use bevy_utils::default;
use bitflags::bitflags;
use bytemuck::{Pod, Zeroable};

/// The maximum number of mip levels that we can produce.
///
/// Covers depth buffers up to 32767x32767 (`previous_power_of_two` = 16384, 15 mips).
pub const DEPTH_PYRAMID_MIP_COUNT: usize = 15;

/// The number of mip levels produced by each SPD dispatch pass.
pub const SPD_MIPS_PER_PASS: usize = 6;

/// The size of the immediates that `downsample_depth.wesl` takes.
pub const DOWNSAMPLE_DEPTH_IMMEDIATE_SIZE: u32 = size_of::<DownsampleDepthConstants>() as u32;

/// Matches `Constants` in `downsample_depth.wesl`.
#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
struct DownsampleDepthConstants {
    source_origin: UVec2,
    source_size: UVec2,
    max_mip_level: u32,
    _padding: u32,
}

pub(super) fn downsample_depth_constants_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "downsample depth constants layout",
        &BindGroupLayoutEntries::single(
            ShaderStages::COMPUTE,
            uniform_buffer_sized(
                false,
                BufferSize::new(u64::from(DOWNSAMPLE_DEPTH_IMMEDIATE_SIZE)),
            ),
        ),
    )
}

/// Produces a hierarchical Z-buffer (depth pyramid) for occlusion culling.
///
/// This runs the single-pass downsampling (SPD) shader with the *min* filter in
/// order to generate a series of mipmaps for the Z buffer. The resulting
/// hierarchical Z-buffer can be used for occlusion culling.
///
/// The *early* downsample depth pass is the first hierarchical Z-buffer stage,
/// which runs after the early prepass and before the late prepass. It prepares
/// the Z-buffer for the bounding box tests that the late mesh preprocessing
/// stage will perform.
///
/// This system won't do anything if occlusion culling isn't on.
pub fn early_downsample_depth(
    view: ViewQuery<(
        &ViewDepthPyramid,
        &ViewDownsampleDepthBindGroup,
        &ViewDepthStencilTexture,
        Option<&OcclusionCullingSubviewEntities>,
    )>,
    shadow_view_query: Query<
        (&ViewDepthPyramid, &ViewDownsampleDepthBindGroup),
        With<OcclusionCullingSubview>,
    >,
    downsample_depth_pipelines: Option<Res<DownsampleDepthPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let Some(downsample_depth_pipelines) = downsample_depth_pipelines.as_deref() else {
        return;
    };

    let (
        view_depth_pyramid,
        view_downsample_depth_bind_group,
        view_depth_texture,
        maybe_view_light_entities,
    ) = view.into_inner();

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(
        ctx.command_encoder(),
        "mip_generation::early_downsample_depth",
    );

    // Downsample depth for the main Z-buffer.
    downsample_depth(
        "early_downsample_depth",
        &mut ctx,
        downsample_depth_pipelines,
        &pipeline_cache,
        view_depth_pyramid,
        view_downsample_depth_bind_group,
        view_depth_texture.texture().sample_count(),
    );

    // Downsample depth for shadow maps that have occlusion culling enabled.
    if let Some(view_light_entities) = maybe_view_light_entities {
        for &view_light_entity in &view_light_entities.0 {
            let Ok((view_depth_pyramid, view_downsample_depth_bind_group)) =
                shadow_view_query.get(view_light_entity)
            else {
                continue;
            };
            downsample_depth(
                "early_downsample_depth",
                &mut ctx,
                downsample_depth_pipelines,
                &pipeline_cache,
                view_depth_pyramid,
                view_downsample_depth_bind_group,
                1,
            );
        }
    }
    time_span.end(ctx.command_encoder());
}

/// Produces a hierarchical Z-buffer (depth pyramid) for occlusion culling.
///
/// This runs the single-pass downsampling (SPD) shader with the *min* filter in
/// order to generate a series of mipmaps for the Z buffer. The resulting
/// hierarchical Z-buffer can be used for occlusion culling.
///
/// The *late* downsample depth pass runs at the end of the main phase. It
/// prepares the Z-buffer for the occlusion culling that the early mesh
/// preprocessing phase of the *next* frame will perform.
///
/// This system won't do anything if occlusion culling isn't on.
pub fn late_downsample_depth(
    view: ViewQuery<(
        &ViewDepthPyramid,
        &ViewDownsampleDepthBindGroup,
        &ViewDepthStencilTexture,
        Option<&OcclusionCullingSubviewEntities>,
    )>,
    shadow_view_query: Query<
        (&ViewDepthPyramid, &ViewDownsampleDepthBindGroup),
        With<OcclusionCullingSubview>,
    >,
    downsample_depth_pipelines: Option<Res<DownsampleDepthPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let Some(downsample_depth_pipelines) = downsample_depth_pipelines.as_deref() else {
        return;
    };

    let (
        view_depth_pyramid,
        view_downsample_depth_bind_group,
        view_depth_texture,
        maybe_view_light_entities,
    ) = view.into_inner();

    // Downsample depth for the main Z-buffer.
    downsample_depth(
        "late_downsample_depth",
        &mut ctx,
        downsample_depth_pipelines,
        &pipeline_cache,
        view_depth_pyramid,
        view_downsample_depth_bind_group,
        view_depth_texture.texture().sample_count(),
    );

    // Downsample depth for shadow maps that have occlusion culling enabled.
    if let Some(view_light_entities) = maybe_view_light_entities {
        for &view_light_entity in &view_light_entities.0 {
            let Ok((view_depth_pyramid, view_downsample_depth_bind_group)) =
                shadow_view_query.get(view_light_entity)
            else {
                continue;
            };
            downsample_depth(
                "late_downsample_depth",
                &mut ctx,
                downsample_depth_pipelines,
                &pipeline_cache,
                view_depth_pyramid,
                view_downsample_depth_bind_group,
                1,
            );
        }
    }
}

/// Produces a depth pyramid from the current depth buffer for a single view.
/// The resulting depth pyramid can be used for occlusion testing.
fn downsample_depth(
    label: &str,
    ctx: &mut RenderContext,
    downsample_depth_pipelines: &DownsampleDepthPipelines,
    pipeline_cache: &PipelineCache,
    view_depth_pyramid: &ViewDepthPyramid,
    view_downsample_depth_bind_group: &ViewDownsampleDepthBindGroup,
    sample_count: u32,
) {
    if let Some(fallback) = &downsample_depth_pipelines.fallback {
        fallback.downsample(
            label,
            ctx,
            pipeline_cache,
            view_depth_pyramid,
            view_downsample_depth_bind_group,
            sample_count > 1,
        );
        return;
    }

    // Despite the name "single-pass downsampling", we actually need two
    // passes because of the lack of `coherent` buffers in WGPU/WGSL.
    // Between each pass, there's an implicit synchronization barrier.

    // Fetch the appropriate pipeline ID, depending on whether the depth
    // buffer is multisampled or not.
    let (Some(first_downsample_depth_pipeline_id), Some(second_downsample_depth_pipeline_id)) =
        (if sample_count > 1 {
            (
                downsample_depth_pipelines.first_multisample.pipeline_id,
                downsample_depth_pipelines.second_multisample.pipeline_id,
            )
        } else {
            (
                downsample_depth_pipelines.first.pipeline_id,
                downsample_depth_pipelines.second.pipeline_id,
            )
        })
    else {
        return;
    };

    // Fetch the pipelines for the two passes.
    let (Some(first_downsample_depth_pipeline), Some(second_downsample_depth_pipeline)) = (
        pipeline_cache.get_compute_pipeline(first_downsample_depth_pipeline_id),
        pipeline_cache.get_compute_pipeline(second_downsample_depth_pipeline_id),
    ) else {
        return;
    };

    // Run the depth downsampling.
    view_depth_pyramid.downsample_depth_with_ctx(
        label,
        ctx,
        &view_downsample_depth_bind_group.source,
        &view_downsample_depth_bind_group.mip_chain,
        first_downsample_depth_pipeline,
        second_downsample_depth_pipeline,
    );
}

/// A single depth downsample pipeline.
#[derive(Resource)]
pub struct DownsampleDepthPipeline {
    /// The bind group layout for this pipeline.
    pub bind_group_layout: BindGroupLayoutDescriptor,
    /// A handle that identifies the compiled shader.
    pub pipeline_id: Option<CachedComputePipelineId>,
    /// The shader asset handle.
    shader: Handle<Shader>,
}

impl DownsampleDepthPipeline {
    /// Creates a new [`DownsampleDepthPipeline`] from a bind group layout and the downsample
    /// shader.
    ///
    /// This doesn't actually specialize the pipeline; that must be done
    /// afterward.
    fn new(
        bind_group_layout: BindGroupLayoutDescriptor,
        shader: Handle<Shader>,
    ) -> DownsampleDepthPipeline {
        DownsampleDepthPipeline {
            bind_group_layout,
            pipeline_id: None,
            shader,
        }
    }
}

/// Stores all depth buffer downsampling pipelines.
#[derive(Resource)]
pub struct DownsampleDepthPipelines {
    /// The first pass of the pipeline, when the depth buffer is *not*
    /// multisampled.
    pub first: DownsampleDepthPipeline,
    /// The second pass of the pipeline, when the depth buffer is *not*
    /// multisampled.
    pub second: DownsampleDepthPipeline,
    /// The first pass of the pipeline, when the depth buffer is multisampled.
    pub first_multisample: DownsampleDepthPipeline,
    /// The second pass of the pipeline, when the depth buffer is multisampled.
    pub second_multisample: DownsampleDepthPipeline,
    /// The sampler that the depth downsampling shader uses to sample the depth
    /// buffer.
    pub sampler: Sampler,
    fallback: Option<Depth2MipsFallback>,
}

/// Creates the [`DownsampleDepthPipelines`] if downsampling is supported on the
/// current platform.
pub fn create_downsample_depth_pipelines(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    mut specialized_compute_pipelines: ResMut<SpecializedComputePipelines<DownsampleDepthPipeline>>,
    gpu_preprocessing_support: Res<GpuPreprocessingSupport>,
    downsample_depth_shader: Res<DownsampleShaders>,
    mut has_run: Local<bool>,
) {
    // Only run once.
    // We can't use a `resource_exists` or similar run condition here because
    // this function might fail to create downsample depth pipelines if the
    // current platform doesn't support compute shaders.
    if *has_run {
        return;
    }
    *has_run = true;

    if !gpu_preprocessing_support.is_culling_supported() {
        debug!("Downsample depth is not supported on this platform.");
        return;
    }

    let standard_bind_group_layout = create_downsample_depth_bind_group_layout(false);
    let multisampled_bind_group_layout = create_downsample_depth_bind_group_layout(true);
    let second_bind_group_layout = create_downsample_depth_second_bind_group_layout();

    // Create the depth pyramid sampler. This is shared among all shaders.
    let sampler = render_device.create_sampler(&SamplerDescriptor {
        label: Some("depth pyramid sampler"),
        ..SamplerDescriptor::default()
    });
    // Initialize the pipelines.
    let mut downsample_depth_pipelines = DownsampleDepthPipelines {
        first: DownsampleDepthPipeline::new(
            standard_bind_group_layout,
            downsample_depth_shader.depth.clone(),
        ),
        second: DownsampleDepthPipeline::new(
            second_bind_group_layout.clone(),
            downsample_depth_shader.depth.clone(),
        ),
        first_multisample: DownsampleDepthPipeline::new(
            multisampled_bind_group_layout,
            downsample_depth_shader.depth.clone(),
        ),
        second_multisample: DownsampleDepthPipeline::new(
            second_bind_group_layout,
            downsample_depth_shader.depth.clone(),
        ),
        sampler,
        fallback: Depth2MipsFallback::new(
            &render_device,
            &pipeline_cache,
            downsample_depth_shader.depth_2mips_fallback.clone(),
        ),
    };

    if downsample_depth_pipelines.fallback.is_some() {
        commands.insert_resource(downsample_depth_pipelines);
        return;
    }

    // Specialize each pipeline with the appropriate
    // `DownsampleDepthPipelineKey`.
    downsample_depth_pipelines.first.pipeline_id = Some(specialized_compute_pipelines.specialize(
        &pipeline_cache,
        &downsample_depth_pipelines.first,
        DownsampleDepthPipelineKey::empty(),
    ));
    let second_id = specialized_compute_pipelines.specialize(
        &pipeline_cache,
        &downsample_depth_pipelines.second,
        DownsampleDepthPipelineKey::SECOND_PHASE,
    );
    downsample_depth_pipelines.second.pipeline_id = Some(second_id);
    downsample_depth_pipelines.first_multisample.pipeline_id =
        Some(specialized_compute_pipelines.specialize(
            &pipeline_cache,
            &downsample_depth_pipelines.first_multisample,
            DownsampleDepthPipelineKey::MULTISAMPLE,
        ));
    downsample_depth_pipelines.second_multisample.pipeline_id = Some(second_id);

    commands.insert_resource(downsample_depth_pipelines);
}

/// Creates a bind group layout for the first downsample depth pass (`mip_0` -> `mip_1..mip_6`).
fn create_downsample_depth_bind_group_layout(is_multisampled: bool) -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        if is_multisampled {
            "downsample multisample depth bind group layout"
        } else {
            "downsample depth bind group layout"
        },
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                // We only care about the multisample status of the depth buffer
                // for the first mip level. After the first mip level is
                // sampled, we drop to a single sample.
                if is_multisampled {
                    texture_2d_multisampled(TextureSampleType::Depth)
                } else {
                    texture_2d(TextureSampleType::Depth)
                },
                // Six write-only output mip levels (`mip_1..mip_6`):
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                sampler(SamplerBindingType::NonFiltering),
            ),
        ),
    )
}

/// Creates a bind group layout for subsequent 6-mip downsample depth passes
/// (`mips[base - 1]` -> `mips[base..base + 6]`).
pub fn create_downsample_depth_second_bind_group_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "downsample depth second phase bind group layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
            ),
        ),
    )
}

bitflags! {
    /// Uniquely identifies a configuration of the downsample depth shader.
    ///
    /// Note that meshlets maintain their downsample depth shaders on their own
    /// and don't use this infrastructure; thus there's no flag for meshlets in
    /// here, even though the shader has defines for it.
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    pub struct DownsampleDepthPipelineKey: u8 {
        /// True if the depth buffer is multisampled.
        const MULTISAMPLE = 1;
        /// True if this shader is the second phase of the downsample depth
        /// process; false if this shader is the first phase.
        const SECOND_PHASE = 2;
    }
}

impl SpecializedComputePipeline for DownsampleDepthPipeline {
    type Key = DownsampleDepthPipelineKey;

    fn specialize(&self, key: Self::Key) -> ComputePipelineDescriptor {
        let mut shader_defs = vec![];
        if key.contains(DownsampleDepthPipelineKey::MULTISAMPLE) {
            shader_defs.push("MULTISAMPLE".into());
        }
        if key.contains(DownsampleDepthPipelineKey::SECOND_PHASE) {
            shader_defs.push("SECOND_PHASE".into());
        }

        let label = format!(
            "downsample depth{}{} pipeline",
            if key.contains(DownsampleDepthPipelineKey::MULTISAMPLE) {
                " multisample"
            } else {
                ""
            },
            if key.contains(DownsampleDepthPipelineKey::SECOND_PHASE) {
                " second phase"
            } else {
                " first phase"
            }
        )
        .into();

        ComputePipelineDescriptor {
            label: Some(label),
            layout: vec![self.bind_group_layout.clone()],
            immediate_size: DOWNSAMPLE_DEPTH_IMMEDIATE_SIZE,
            shader: self.shader.clone(),
            shader_defs,
            entry_point: Some(if key.contains(DownsampleDepthPipelineKey::SECOND_PHASE) {
                "downsample_depth_second".into()
            } else {
                "downsample_depth_first".into()
            }),
            ..default()
        }
    }
}

/// Stores placeholder textures that can be bound to depth pyramid bindings if
/// no depth pyramid is needed.
#[derive(Resource, Deref, DerefMut)]
pub struct DepthPyramidDummyTexture([TextureView; DEPTH_PYRAMID_MIP_COUNT]);

pub fn init_depth_pyramid_dummy_texture(mut commands: Commands, render_device: Res<RenderDevice>) {
    commands.insert_resource(DepthPyramidDummyTexture(
        create_depth_pyramid_dummy_texture(
            &render_device,
            "depth pyramid dummy texture",
            "depth pyramid dummy texture view",
        ),
    ));
}

/// Creates placeholder textures that can be bound to depth pyramid bindings if
/// no depth pyramid is needed.
///
/// One texture is created per mip level.
pub fn create_depth_pyramid_dummy_texture(
    render_device: &RenderDevice,
    texture_label: &'static str,
    texture_view_label: &'static str,
) -> [TextureView; DEPTH_PYRAMID_MIP_COUNT] {
    array::from_fn(|_| {
        render_device
            .create_texture(&TextureDescriptor {
                label: Some(texture_label),
                size: Extent3d::default(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R32Float,
                usage: TextureUsages::STORAGE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&TextureViewDescriptor {
                label: Some(texture_view_label),
                format: Some(TextureFormat::R32Float),
                dimension: Some(TextureViewDimension::D2),
                usage: None,
                aspect: TextureAspect::All,
                base_mip_level: 0,
                mip_level_count: Some(1),
                base_array_layer: 0,
                array_layer_count: Some(1),
                swizzle: Default::default(),
            })
    })
}

/// Stores a hierarchical Z-buffer for a view, which is a series of mipmaps
/// useful for efficient occlusion culling.
///
/// This will only be present on a view when occlusion culling is enabled.
#[derive(Component)]
pub struct ViewDepthPyramid {
    /// A texture view containing the entire depth texture.
    pub all_mips: TextureView,
    /// A series of texture views containing one mip level each.
    pub mips: [TextureView; DEPTH_PYRAMID_MIP_COUNT],
    /// The total number of mipmap levels.
    ///
    /// This is the base-2 logarithm of the greatest dimension of the pyramid,
    /// rounded up.
    pub mip_count: u32,
    /// The region of the depth buffer that the pyramid covers.
    source_rect: URect,
}

impl ViewDepthPyramid {
    /// Allocates a new depth pyramid covering the given region of a depth buffer.
    pub fn new(
        render_device: &RenderDevice,
        texture_cache: &mut TextureCache,
        depth_pyramid_dummy_texture: &[TextureView; DEPTH_PYRAMID_MIP_COUNT],
        source_rect: URect,
        texture_label: &'static str,
        texture_view_label: &'static str,
    ) -> ViewDepthPyramid {
        // Calculate the size of the depth pyramid. This is the size of the
        // source region rounded down to the previous power of two.
        let size = source_rect.size();
        let depth_pyramid_size = Extent3d {
            width: previous_power_of_two(size.x),
            height: previous_power_of_two(size.y),
            depth_or_array_layers: 1,
        };

        // Calculate the number of mip levels we need.
        let depth_pyramid_mip_count = depth_pyramid_size.max_mips(TextureDimension::D2);

        // Create the depth pyramid.
        let depth_pyramid = texture_cache.get(
            render_device,
            TextureDescriptor {
                label: Some(texture_label),
                size: depth_pyramid_size,
                mip_level_count: depth_pyramid_mip_count,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R32Float,
                usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
        );

        // Create individual views for each level of the depth pyramid.
        let depth_pyramid_mips = array::from_fn(|i| {
            if (i as u32) < depth_pyramid_mip_count {
                depth_pyramid.texture.create_view(&TextureViewDescriptor {
                    label: Some(texture_view_label),
                    format: Some(TextureFormat::R32Float),
                    dimension: Some(TextureViewDimension::D2),
                    usage: None,
                    aspect: TextureAspect::All,
                    base_mip_level: i as u32,
                    mip_level_count: Some(1),
                    base_array_layer: 0,
                    array_layer_count: Some(1),
                    swizzle: Default::default(),
                })
            } else {
                depth_pyramid_dummy_texture[i].clone()
            }
        });

        // Create the view for the depth pyramid as a whole.
        let depth_pyramid_all_mips = depth_pyramid.default_view.clone();

        Self {
            all_mips: depth_pyramid_all_mips,
            mips: depth_pyramid_mips,
            mip_count: depth_pyramid_mip_count,
            source_rect,
        }
    }

    /// Creates a bind group for the first pass of `downsample_depth.wesl`
    /// (`source_image` -> `mips[0..6]`).
    pub fn create_bind_group<'a, R>(
        &'a self,
        render_device: &RenderDevice,
        label: &'static str,
        bind_group_layout: &BindGroupLayout,
        source_image: R,
        sampler: &'a Sampler,
    ) -> BindGroup
    where
        R: IntoBinding<'a>,
    {
        render_device.create_bind_group(
            label,
            bind_group_layout,
            &BindGroupEntries::sequential((
                source_image,
                &self.mips[0],
                &self.mips[1],
                &self.mips[2],
                &self.mips[3],
                &self.mips[4],
                &self.mips[5],
                sampler,
            )),
        )
    }

    /// Creates bind groups for each subsequent 6-mip pass of `downsample_depth.wesl`
    /// (`mips[base - 1]` -> `mips[base..base + 6]`), for `base = 6, 12, ...`.
    pub fn create_mip_chain_bind_groups(
        &self,
        render_device: &RenderDevice,
        label: &'static str,
        bind_group_layout: &BindGroupLayout,
        dummy_textures: &[TextureView; DEPTH_PYRAMID_MIP_COUNT],
    ) -> Vec<BindGroup> {
        let mut bind_groups = Vec::new();
        let mip_count = (self.mip_count as usize).min(DEPTH_PYRAMID_MIP_COUNT);
        let mut base = SPD_MIPS_PER_PASS;
        while base < mip_count {
            let out = |offset: usize| -> &TextureView {
                let idx = base + offset;
                if idx < mip_count {
                    &self.mips[idx]
                } else {
                    &dummy_textures[offset]
                }
            };
            bind_groups.push(render_device.create_bind_group(
                label,
                bind_group_layout,
                &BindGroupEntries::sequential((
                    &self.mips[base - 1],
                    out(0),
                    out(1),
                    out(2),
                    out(3),
                    out(4),
                    out(5),
                )),
            ));
            base += SPD_MIPS_PER_PASS;
        }
        bind_groups
    }

    fn constants(&self) -> DownsampleDepthConstants {
        DownsampleDepthConstants {
            source_origin: self.source_rect.min,
            source_size: self.source_rect.size(),
            max_mip_level: self.mip_count,
            _padding: 0,
        }
    }

    pub fn downsample_depth_with_ctx(
        &self,
        label: &str,
        ctx: &mut RenderContext,
        downsample_depth_bind_group: &BindGroup,
        mip_chain_bind_groups: &[BindGroup],
        downsample_depth_first_pipeline: &ComputePipeline,
        downsample_depth_second_pipeline: &ComputePipeline,
    ) {
        // We need to make sure that every mip level the single-pass
        // downsampling (SPD) shader sees has lengths that are powers of two for
        // correct conservative depth buffer downsampling. To do this, we
        // maintain the fiction that we're downsampling a depth buffer scaled up
        // so that it has side lengths rounded up to the next power of two. (If
        // the depth buffer already has a side length that's a power of two,
        // then we double it anyway; this ensures that we don't lose any
        // precision in the top level of the depth pyramid.) The
        // `downsample_depth` shader's `load_mip_0` function returns the value
        // that sampling such a depth buffer would yield, without actually
        // having to construct such a scaled depth buffer.
        let source_size = self.source_rect.size();
        let virtual_view_size = uvec2(
            (source_size.x + 1).next_power_of_two(),
            (source_size.y + 1).next_power_of_two(),
        );

        let command_encoder = ctx.command_encoder();
        let mut downsample_pass = command_encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some(label),
            timestamp_writes: None,
        });
        downsample_pass.set_pipeline(downsample_depth_first_pipeline);
        downsample_pass.set_immediates(0, bytemuck::bytes_of(&self.constants()));
        downsample_pass.set_bind_group(0, downsample_depth_bind_group, &[]);
        downsample_pass.dispatch_workgroups(
            virtual_view_size.x.div_ceil(64),
            virtual_view_size.y.div_ceil(64),
            1,
        );

        let base_size = self.all_mips.texture().size();
        let mip_count = self.mip_count.min(DEPTH_PYRAMID_MIP_COUNT as u32);
        for (chunk_index, bind_group) in mip_chain_bind_groups.iter().enumerate() {
            let base_mip = ((chunk_index + 1) * SPD_MIPS_PER_PASS) as u32;
            if base_mip >= mip_count {
                break;
            }
            let input_mip = base_mip - 1;
            let input_width = (base_size.width >> input_mip).max(1);
            let input_height = (base_size.height >> input_mip).max(1);
            let remaining_mips = (mip_count - base_mip).min(SPD_MIPS_PER_PASS as u32);
            downsample_pass.set_pipeline(downsample_depth_second_pipeline);
            downsample_pass.set_immediates(
                0,
                bytemuck::bytes_of(&DownsampleDepthConstants {
                    source_origin: UVec2::ZERO,
                    source_size: uvec2(input_width, input_height),
                    max_mip_level: remaining_mips,
                    _padding: 0,
                }),
            );
            downsample_pass.set_bind_group(0, bind_group, &[]);
            downsample_pass.dispatch_workgroups(
                input_width.div_ceil(64),
                input_height.div_ceil(64),
                1,
            );
        }
    }
}

/// Creates depth pyramids for views that have occlusion culling enabled.
pub fn prepare_view_depth_pyramids(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    mut texture_cache: ResMut<TextureCache>,
    depth_pyramid_dummy_texture: Res<DepthPyramidDummyTexture>,
    views: Query<
        (Entity, &ExtractedView, Option<&MainPassResolutionOverride>),
        (With<OcclusionCulling>, Without<NoIndirectDrawing>),
    >,
    stale_views: Query<Entity, (With<ViewDepthPyramid>, Without<OcclusionCulling>)>,
) {
    // Remove old resources when occlusion culling gets disabled
    for view_entity in &stale_views {
        commands
            .entity(view_entity)
            .remove::<(ViewDepthPyramid, ViewDownsampleDepthBindGroup)>();
    }

    for (view_entity, view, resolution_override) in &views {
        // The pyramid covers only the region the main pass renders to.
        let viewport = view.main_pass_viewport(resolution_override);
        commands.entity(view_entity).insert(ViewDepthPyramid::new(
            &render_device,
            &mut texture_cache,
            &depth_pyramid_dummy_texture,
            URect::from_corners(viewport.xy(), viewport.xy() + viewport.zw()),
            "view depth pyramid texture",
            "view depth pyramid texture view",
        ));
    }
}

/// The bind group that we use to attach the depth buffer and depth pyramid for
/// a view to the `downsample_depth.wesl` shader.
///
/// This will only be present for a view if occlusion culling is enabled.
#[derive(Component, Deref, DerefMut)]
pub struct ViewDownsampleDepthBindGroup {
    #[deref]
    pub(super) source: BindGroup,
    pub(super) mip_chain: Vec<BindGroup>,
    pub(super) constants: Option<BindGroup>,
}

/// Creates the [`ViewDownsampleDepthBindGroup`]s for all views with occlusion
/// culling enabled.
pub fn prepare_downsample_depth_view_bind_groups(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    downsample_depth_pipelines: Res<DownsampleDepthPipelines>,
    depth_pyramid_dummy_texture: Res<DepthPyramidDummyTexture>,
    pipeline_cache: Res<PipelineCache>,
    view_depth_textures: Query<
        (
            Entity,
            &ViewDepthPyramid,
            Option<&ViewDepthStencilTexture>,
            Option<&OcclusionCullingSubview>,
        ),
        Or<(With<ViewDepthStencilTexture>, With<OcclusionCullingSubview>)>,
    >,
) {
    for (view_entity, view_depth_pyramid, view_depth_texture, shadow_occlusion_culling) in
        &view_depth_textures
    {
        let depth_view =
            view_depth_texture.map(|t| t.attachment.depth_stencil_views().depth_only_view());
        let source_image = match (depth_view, shadow_occlusion_culling) {
            (Some(Some(depth_view)), _) => depth_view,
            (Some(None), _) => {
                // Depth texture doesn't have depth aspect
                continue;
            }
            (None, Some(shadow_occlusion_culling)) => &shadow_occlusion_culling.depth_texture_view,
            (None, None) => {
                // No depth texture
                continue;
            }
        };
        let is_multisampled = view_depth_texture
            .is_some_and(|view_depth_texture| view_depth_texture.texture().sample_count() > 1);
        let fallback = downsample_depth_pipelines.fallback.as_ref();
        let (source, mip_chain) = if let Some(fallback) = fallback {
            fallback.create_bind_groups(
                &render_device,
                view_depth_pyramid,
                source_image,
                is_multisampled,
            )
        } else {
            (
                view_depth_pyramid.create_bind_group(
                    &render_device,
                    if is_multisampled {
                        "downsample multisample depth bind group"
                    } else {
                        "downsample depth bind group"
                    },
                    &pipeline_cache.get_bind_group_layout(if is_multisampled {
                        &downsample_depth_pipelines
                            .first_multisample
                            .bind_group_layout
                    } else {
                        &downsample_depth_pipelines.first.bind_group_layout
                    }),
                    source_image,
                    &downsample_depth_pipelines.sampler,
                ),
                view_depth_pyramid.create_mip_chain_bind_groups(
                    &render_device,
                    "downsample depth second phase bind group",
                    &pipeline_cache.get_bind_group_layout(
                        &downsample_depth_pipelines.second.bind_group_layout,
                    ),
                    &depth_pyramid_dummy_texture,
                ),
            )
        };

        let constants = fallback.map(|_| {
            let buffer = render_device.create_buffer_with_data(&BufferInitDescriptor {
                label: Some("downsample depth constants"),
                contents: bytemuck::bytes_of(&view_depth_pyramid.constants()),
                usage: BufferUsages::UNIFORM,
            });
            render_device.create_bind_group(
                "downsample depth constants bind group",
                &pipeline_cache.get_bind_group_layout(&downsample_depth_constants_layout()),
                &BindGroupEntries::single(buffer.as_entire_binding()),
            )
        });

        commands
            .entity(view_entity)
            .insert(ViewDownsampleDepthBindGroup {
                source,
                mip_chain,
                constants,
            });
    }
}

/// Returns the previous power of two of x, or, if x is exactly a power of two,
/// returns x unchanged.
fn previous_power_of_two(x: u32) -> u32 {
    1 << (31 - x.leading_zeros())
}
