//! Bloom by convolution: the whole blur is done at once, in the frequency domain.

mod kernel;

use crate::{
    bloom::{bloom, compute_blend_factor, Bloom, BloomCompositeMode},
    dof::depth_of_field,
    effect_stack::post_processing,
};
use bevy_app::{App, Plugin};
use bevy_asset::{embedded_asset, load_embedded_asset, AssetServer, Handle};
use bevy_camera::{Camera, Hdr};
use bevy_color::{Gray, LinearRgba};
use bevy_core_pipeline::{
    schedule::{Core2d, Core2dSystems, Core3d, Core3dSystems},
    tonemapping::tonemapping,
    FullscreenShader,
};
use bevy_ecs::{
    prelude::*,
    query::{Has, QueryItem},
};
use bevy_math::{URect, Vec4};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    extract_component::{
        ComponentUniforms, DynamicUniformIndex, ExtractComponent, ExtractComponentPlugin,
        UniformComponentPlugin,
    },
    render_resource::{
        binding_types::{
            sampler, storage_buffer_read_only_sized, storage_buffer_sized, texture_2d,
            texture_storage_2d, uniform_buffer,
        },
        *,
    },
    renderer::{RenderAdapter, RenderContext, RenderDevice, RenderQueue, ViewQuery},
    sync_component::SyncComponent,
    view::{ExtractedView, ViewTarget},
    GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems,
};
use bevy_shader::{Shader, ShaderDefVal};
use bevy_utils::{default, once};
use kernel::{
    blur_spectrum, mip_chain_size, same_spectrum, BlurSize, MAX_BLURRED_SIZE, WORKGROUP_THREADS,
};
use tracing::warn;

/// Adds support for [`ConvolutionBloom`].
#[derive(Default)]
pub struct ConvolutionBloomPlugin;

/// Bloom made with one large convolution, for HDR cameras. An alternative to [`Bloom`].
///
/// Needs compute shaders, so it does nothing on WebGL2. A camera that also has [`Bloom`] uses only
/// that.
#[derive(Component, Reflect, Clone, Default)]
#[reflect(Component, Default, Clone)]
#[require(Hdr)]
pub struct ConvolutionBloom {
    /// The glow, as the [`Bloom`] settings that make the same one.
    pub glow: Bloom,
}

/// [`ConvolutionBloom`] in the render world.
#[derive(Component, Clone)]
pub struct ExtractedConvolutionBloom {
    glow: Bloom,
}

/// The uniform struct for `fft.wesl`.
#[derive(Component, ShaderType, Clone)]
pub struct ConvolutionBloomUniforms {
    threshold_precomputations: Vec4,
    viewport: Vec4,
}

impl SyncComponent<RenderApp> for ConvolutionBloom {
    type Target = (
        ExtractedConvolutionBloom,
        ConvolutionBloomUniforms,
        ViewConvolutionBloom,
    );
}

impl ExtractComponent<RenderApp> for ConvolutionBloom {
    type QueryData = (&'static Self, &'static Camera, Has<Bloom>);
    type QueryFilter = With<Hdr>;
    type Out = (ExtractedConvolutionBloom, ConvolutionBloomUniforms);

    fn extract_component(
        (settings, camera, has_bloom): QueryItem<'_, '_, Self::QueryData>,
    ) -> Option<Self::Out> {
        if has_bloom {
            once!(warn!(
                "A camera has both `Bloom` and `ConvolutionBloom`. Using only `Bloom`."
            ));
            return None;
        }
        let glow = &settings.glow;
        let URect { min, max } = camera.physical_viewport_rect()?;
        let target_size = camera.physical_target_size()?.as_vec2();
        let size = max - min;
        if !camera.is_active || size.min_element() == 0 || glow.intensity == 0.0 {
            return None;
        }

        let threshold = glow.prefilter.threshold;
        let knee = threshold * glow.prefilter.threshold_softness.clamp(0.0, 1.0);
        Some((
            ExtractedConvolutionBloom { glow: glow.clone() },
            ConvolutionBloomUniforms {
                threshold_precomputations: Vec4::new(
                    threshold,
                    threshold - knee,
                    2.0 * knee,
                    0.25 / (knee + 0.00001),
                ),
                viewport: (min.as_vec2() / target_size, size.as_vec2() / target_size).into(),
            },
        ))
    }
}

impl Plugin for ConvolutionBloomPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "fft.wesl");
        embedded_asset!(app, "composite.wesl");

        app.add_plugins((
            ExtractComponentPlugin::<ConvolutionBloom>::default(),
            UniformComponentPlugin::<ConvolutionBloomUniforms>::default(),
        ));

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_gpu_resource::<SpecializedComputePipelines<ConvolutionBloomPipeline>>()
            .init_gpu_resource::<SpecializedRenderPipelines<ConvolutionBloomPipeline>>()
            .add_systems(RenderStartup, init_convolution_bloom_pipeline)
            .add_systems(
                Render,
                prepare_convolution_bloom.in_set(RenderSystems::PrepareResources),
            )
            .add_systems(
                Core3d,
                convolution_bloom
                    .after(bloom)
                    .before(depth_of_field)
                    .before(tonemapping)
                    .in_set(Core3dSystems::PostProcess),
            )
            .add_systems(
                Core2d,
                convolution_bloom
                    .after(bloom)
                    .before(post_processing)
                    .before(tonemapping)
                    .in_set(Core2dSystems::PostProcess),
            );
    }
}

/// Exists only on devices that can run `fft.wesl`.
#[derive(Resource)]
pub struct ConvolutionBloomPipeline {
    fft_layout: BindGroupLayoutDescriptor,
    composite_layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    fft_shader: Handle<Shader>,
    composite_shader: Handle<Shader>,
    fullscreen_shader: FullscreenShader,
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub struct FftPipelineKey {
    entry_point: &'static str,
    /// The length of the rows or columns to transform.
    length: u32,
    prefilter: bool,
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub struct CompositePipelineKey {
    composite_mode: BloomCompositeMode,
    target_format: TextureFormat,
}

fn init_convolution_bloom_pipeline(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    render_adapter: Res<RenderAdapter>,
    asset_server: Res<AssetServer>,
    fullscreen_shader: Res<FullscreenShader>,
) {
    let limits = render_device.limits();
    // One complex number for red and green, and one for blue.
    let longest_line = 2 * MAX_BLURRED_SIZE * size_of::<[f32; 4]>() as u32;
    // WebGPU guarantees these limits. WebGL2 has no compute shaders.
    if !render_adapter
        .get_downlevel_capabilities()
        .flags
        .contains(DownlevelFlags::COMPUTE_SHADERS)
        || limits.max_compute_workgroup_storage_size < longest_line
        || limits.max_compute_invocations_per_workgroup < WORKGROUP_THREADS
        || limits.max_compute_workgroup_size_x < WORKGROUP_THREADS
    {
        return;
    }

    commands.insert_resource(ConvolutionBloomPipeline {
        fft_layout: BindGroupLayoutDescriptor::new(
            "convolution_bloom_fft_bind_group_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::COMPUTE,
                (
                    // View
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                    uniform_buffer::<ConvolutionBloomUniforms>(true),
                    // Grid
                    storage_buffer_sized(false, None),
                    // Spectrum
                    storage_buffer_read_only_sized(false, None),
                    // Blurred image
                    texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                ),
            ),
        ),
        composite_layout: BindGroupLayoutDescriptor::new(
            "convolution_bloom_composite_bind_group_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                ),
            ),
        ),
        sampler: render_device.create_sampler(&SamplerDescriptor {
            label: Some("convolution_bloom_sampler"),
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            ..default()
        }),
        fft_shader: load_embedded_asset!(asset_server.as_ref(), "fft.wesl"),
        composite_shader: load_embedded_asset!(asset_server.as_ref(), "composite.wesl"),
        fullscreen_shader: fullscreen_shader.clone(),
    });
}

impl SpecializedComputePipeline for ConvolutionBloomPipeline {
    type Key = FftPipelineKey;

    fn specialize(&self, key: Self::Key) -> ComputePipelineDescriptor {
        let mut shader_defs = vec![ShaderDefVal::UInt("FFT_LEN".into(), key.length)];
        if key.prefilter {
            shader_defs.push("USE_THRESHOLD".into());
        }
        ComputePipelineDescriptor {
            label: Some(format!("convolution_bloom_{}_pipeline", key.entry_point).into()),
            layout: vec![self.fft_layout.clone()],
            shader: self.fft_shader.clone(),
            shader_defs,
            entry_point: Some(key.entry_point.into()),
            // Every element is written before it is read.
            zero_initialize_workgroup_memory: false,
            ..default()
        }
    }
}

impl SpecializedRenderPipeline for ConvolutionBloomPipeline {
    type Key = CompositePipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("convolution_bloom_composite_pipeline".into()),
            layout: vec![self.composite_layout.clone()],
            vertex: self.fullscreen_shader.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.composite_shader.clone(),
                targets: vec![Some(ColorTargetState {
                    format: key.target_format,
                    // Blending in place saves a copy of the view.
                    blend: Some(BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::Constant,
                            dst_factor: match key.composite_mode {
                                BloomCompositeMode::EnergyConserving => {
                                    BlendFactor::OneMinusConstant
                                }
                                BloomCompositeMode::Additive => BlendFactor::One,
                            },
                            operation: BlendOperation::Add,
                        },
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

/// The GPU resources for a view's [`ConvolutionBloom`].
#[derive(Component)]
pub struct ViewConvolutionBloom {
    size: BlurSize,
    grid: Buffer,
    spectrum: Buffer,
    /// What `spectrum` was made from.
    spectrum_settings: Bloom,
    blurred: TextureView,
    composite_bind_group: BindGroup,
    rows_forward: CachedComputePipelineId,
    columns: CachedComputePipelineId,
    rows_inverse: CachedComputePipelineId,
    composite: CachedRenderPipelineId,
}

fn prepare_convolution_bloom(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    mut fft_pipelines: ResMut<SpecializedComputePipelines<ConvolutionBloomPipeline>>,
    mut composite_pipelines: ResMut<SpecializedRenderPipelines<ConvolutionBloomPipeline>>,
    pipeline: Option<Res<ConvolutionBloomPipeline>>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    mut views: Query<(
        Entity,
        &ExtractedCamera,
        &ExtractedView,
        &ExtractedConvolutionBloom,
        Option<&mut ViewConvolutionBloom>,
    )>,
) {
    let Some(pipeline) = pipeline else {
        if !views.is_empty() {
            once!(warn!(
                "`ConvolutionBloom` needs compute shaders, which this device doesn't fully support. \
                Use `Bloom` instead."
            ));
        }
        return;
    };

    for (entity, camera, view, ExtractedConvolutionBloom { glow }, prepared) in &mut views {
        let Some(viewport) = camera.physical_viewport_size else {
            continue;
        };
        let size = BlurSize::new(viewport, glow.max_mip_dimension);
        let mut fft_pipeline = |entry_point, length, prefilter| {
            let key = FftPipelineKey {
                entry_point,
                length,
                prefilter,
            };
            fft_pipelines.specialize(&pipeline_cache, &pipeline, key)
        };
        let prefilter = glow.prefilter.threshold > 0.0;
        let rows_forward = fft_pipeline("rows_forward", size.grid.x, prefilter);
        let composite = composite_pipelines.specialize(
            &pipeline_cache,
            &pipeline,
            CompositePipelineKey {
                composite_mode: glow.composite_mode,
                target_format: view.target_format,
            },
        );

        if let Some(mut prepared) = prepared
            && prepared.size == size
        {
            prepared.rows_forward = rows_forward;
            prepared.composite = composite;
            if !same_spectrum(&prepared.spectrum_settings, glow) {
                let spectrum = blur_spectrum(glow, size);
                render_queue.write_buffer(&prepared.spectrum, 0, bytemuck::cast_slice(&spectrum));
                prepared.spectrum_settings = glow.clone();
            }
            continue;
        }

        let blurred = render_device
            .create_texture(&TextureDescriptor {
                label: Some("convolution_bloom_blurred"),
                size: Extent3d {
                    width: size.blurred.x,
                    height: size.blurred.y,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba16Float,
                usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&default());
        commands.entity(entity).insert(ViewConvolutionBloom {
            size,
            grid: render_device.create_buffer(&BufferDescriptor {
                label: Some("convolution_bloom_grid"),
                size: size_of::<[f32; 4]>() as u64 * (size.grid.x * size.blurred.y) as u64,
                usage: BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            spectrum: render_device.create_buffer_with_data(&BufferInitDescriptor {
                label: Some("convolution_bloom_spectrum"),
                contents: bytemuck::cast_slice(&blur_spectrum(glow, size)),
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            }),
            spectrum_settings: glow.clone(),
            composite_bind_group: render_device.create_bind_group(
                "convolution_bloom_composite_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.composite_layout),
                &BindGroupEntries::sequential((&blurred, &pipeline.sampler)),
            ),
            blurred,
            rows_forward,
            columns: fft_pipeline("columns", size.grid.y, false),
            rows_inverse: fft_pipeline("rows_inverse", size.grid.x, false),
            composite,
        });
    }
}

/// Draws [`ConvolutionBloom`]: see `fft.wesl`.
pub fn convolution_bloom(
    view: ViewQuery<(
        &ExtractedCamera,
        &ViewTarget,
        &ExtractedConvolutionBloom,
        &ViewConvolutionBloom,
        &DynamicUniformIndex<ConvolutionBloomUniforms>,
    )>,
    pipeline: Option<Res<ConvolutionBloomPipeline>>,
    pipeline_cache: Res<PipelineCache>,
    uniforms: Res<ComponentUniforms<ConvolutionBloomUniforms>>,
    mut ctx: RenderContext,
) {
    let (camera, view_target, ExtractedConvolutionBloom { glow }, prepared, uniform_index) =
        view.into_inner();
    let (
        Some(pipeline),
        Some(uniforms),
        Some(rows_forward),
        Some(columns),
        Some(rows_inverse),
        Some(composite),
    ) = (
        pipeline,
        uniforms.binding(),
        pipeline_cache.get_compute_pipeline(prepared.rows_forward),
        pipeline_cache.get_compute_pipeline(prepared.columns),
        pipeline_cache.get_compute_pipeline(prepared.rows_inverse),
        pipeline_cache.get_render_pipeline(prepared.composite),
    )
    else {
        return;
    };
    if !camera.hdr {
        return;
    }

    let fft_bind_group = ctx.render_device().create_bind_group(
        "convolution_bloom_fft_bind_group",
        &pipeline_cache.get_bind_group_layout(&pipeline.fft_layout),
        &BindGroupEntries::sequential((
            view_target.main_texture_view(),
            &pipeline.sampler,
            uniforms,
            prepared.grid.as_entire_binding(),
            prepared.spectrum.as_entire_binding(),
            &prepared.blurred,
        )),
    );

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(ctx.command_encoder(), "convolution_bloom");

    {
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor {
                label: Some("convolution_bloom_fft"),
                timestamp_writes: None,
            });
        let BlurSize { blurred, grid, .. } = prepared.size;
        pass.set_bind_group(0, &fft_bind_group, &[uniform_index.index()]);
        pass.set_pipeline(rows_forward);
        pass.dispatch_workgroups(blurred.y, 1, 1);
        pass.set_pipeline(columns);
        pass.dispatch_workgroups(grid.x, 1, 1);
        pass.set_pipeline(rows_inverse);
        pass.dispatch_workgroups(blurred.y, 1, 1);
    }

    {
        let mut pass = ctx
            .command_encoder()
            .begin_render_pass(&RenderPassDescriptor {
                label: Some("convolution_bloom_composite"),
                color_attachments: &[Some(view_target.get_unsampled_color_attachment())],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        if let Some(viewport) = &camera.viewport {
            pass.set_viewport(
                viewport.physical_position.x as f32,
                viewport.physical_position.y as f32,
                viewport.physical_size.x as f32,
                viewport.physical_size.y as f32,
                viewport.depth.start,
                viewport.depth.end,
            );
        }
        let last_mip = mip_chain_size(glow, prepared.size.viewport).1 - 1;
        let blend = compute_blend_factor(glow, 0.0, last_mip as f32);
        pass.set_blend_constant(LinearRgba::gray(blend).into());
        pass.set_pipeline(composite);
        pass.set_bind_group(0, &prepared.composite_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    time_span.end(ctx.command_encoder());
}
