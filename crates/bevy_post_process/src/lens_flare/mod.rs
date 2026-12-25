//! Lens flare: the light that a camera's lens spreads around bright things.

mod aperture;
mod kernel;

use crate::{
    bloom::{bloom, Bloom, BloomCompositeMode, BloomPrefilter},
    dof::depth_of_field,
    effect_stack::post_processing,
    motion_blur::motion_blur,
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
    renderer::{RenderAdapter, RenderContext, RenderDevice, ViewQuery},
    sync_component::SyncComponent,
    view::{ExtractedView, ViewTarget},
    GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems,
};
use bevy_shader::{Shader, ShaderDefVal};
use bevy_tasks::{futures::check_ready, AsyncComputeTaskPool, Task};
use bevy_utils::{default, once};
use core::mem::discriminant;
use kernel::{
    blend_factor, packed_spectrum, same_spectrum, BlurSize, MAX_BLURRED_SIZE, WORKGROUP_THREADS,
};
use tracing::warn;

/// Adds support for [`LensFlare`].
#[derive(Default)]
pub struct LensFlarePlugin;

/// The light that a camera's lens spreads around bright things, for HDR cameras.
///
/// It is made with one large convolution, so it costs the same however far the light spreads. It is
/// drawn over depth of field and motion blur, because light that spreads inside the lens is not
/// blurred by either.
///
/// Needs compute shaders, so it does nothing on WebGL2. A camera that also has [`Bloom`] uses only
/// that.
///
/// By default it is the glare of a camera's lens. [`LensFlare::GLOW`] is a soft glow.
#[derive(Component, Reflect, Clone, Default)]
#[reflect(Component, Default, Clone)]
#[require(Hdr)]
pub struct LensFlare {
    /// How the lens spreads light.
    pub glare: Glare,
    /// The opening that light passes through.
    pub aperture: Aperture,
}

impl LensFlare {
    /// A soft, round glow: the same one as [`Bloom::NATURAL`].
    pub const GLOW: Self = Self {
        glare: Glare::Glow(Bloom::NATURAL),
        aperture: Aperture::DEFAULT,
    };
}

/// How a [`LensFlare`] spreads light.
#[derive(Reflect, Clone)]
#[reflect(Default, Clone)]
pub enum Glare {
    /// As a camera's lens does, in a starburst and a halo. It shows around things that are much
    /// brighter than the rest of the image, such as the sun.
    Lens(LensGlare),
    /// In a glow, as the [`Bloom`] settings that make the same one. The aperture has no effect.
    Glow(Bloom),
}

impl Default for Glare {
    fn default() -> Self {
        Self::Lens(LensGlare::default())
    }
}

/// The glare of a camera's lens.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct LensGlare {
    /// The strength of the starburst and the halo. At 1, the starburst's spikes are as bright as
    /// those of a full-frame camera.
    pub intensity: f32,
    /// The radius of the starburst's bright center, as a share of the view's height. A real one is
    /// smaller than a pixel. The smallest it can be is about 0.009 for a view that is 16:9.
    pub starburst_size: f32,
    /// The share of the light that the glass scatters into a smooth halo.
    pub halo: f32,
}

impl Default for LensGlare {
    fn default() -> Self {
        Self {
            intensity: 1.0,
            starburst_size: 0.009,
            halo: 0.0044,
        }
    }
}

/// The opening in a lens that light passes through. Its edges make a starburst's spikes.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct Aperture {
    /// The lens's focal length over the opening's width. A higher number is a smaller opening, which
    /// has brighter spikes.
    pub f_number: f32,
    /// The number of blades around the opening. An even number makes as many spikes, and an odd
    /// number twice as many. With fewer than 3, the opening is round.
    pub blades: u32,
    /// How far the blades are turned, in radians.
    pub rotation: f32,
    /// How curved the blades are, from 0 for straight edges to 1 for a circle.
    pub roundness: f32,
    /// How much dust and how many scratches are on the lens, from 0 to 1. They make fine streaks.
    pub dust: f32,
}

impl Aperture {
    const DEFAULT: Self = Self {
        f_number: 8.0,
        blades: 3,
        rotation: 0.0,
        roundness: 0.1,
        dust: 0.2,
    };
}

impl Default for Aperture {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// [`LensFlare`] in the render world.
#[derive(Component, Clone)]
pub struct ExtractedLensFlare(LensFlare);

/// The uniform struct for `fft.wesl`.
#[derive(Component, ShaderType, Clone)]
pub struct LensFlareUniforms {
    threshold_precomputations: Vec4,
    viewport: Vec4,
    dims_fireflies: u32,
    mirrors_edges: u32,
}

impl SyncComponent<RenderApp> for LensFlare {
    type Target = (
        ExtractedLensFlare,
        LensFlareUniforms,
        ViewLensFlare,
        BuildSpectrum,
        LensFlarePipelineIds,
    );
}

impl ExtractComponent<RenderApp> for LensFlare {
    type QueryData = (&'static Self, &'static Camera, Has<Bloom>);
    type QueryFilter = With<Hdr>;
    type Out = (ExtractedLensFlare, LensFlareUniforms);

    fn extract_component(
        (settings, camera, has_bloom): QueryItem<'_, '_, Self::QueryData>,
    ) -> Option<Self::Out> {
        if has_bloom {
            once!(warn!(
                "A camera has both `Bloom` and `LensFlare`. Using only `Bloom`."
            ));
            return None;
        }
        let URect { min, max } = camera.physical_viewport_rect()?;
        let target_size = camera.physical_target_size()?.as_vec2();
        let size = max - min;
        let (intensity, prefilter) = match &settings.glare {
            Glare::Lens(glare) => (glare.intensity, BloomPrefilter::default()),
            Glare::Glow(bloom) => (bloom.intensity, bloom.prefilter.clone()),
        };
        let is_glow = matches!(settings.glare, Glare::Glow(_)) as u32;
        if !camera.is_active || size.min_element() == 0 || intensity == 0.0 {
            return None;
        }

        let threshold = prefilter.threshold;
        let knee = threshold * prefilter.threshold_softness.clamp(0.0, 1.0);
        Some((
            ExtractedLensFlare(settings.clone()),
            LensFlareUniforms {
                threshold_precomputations: Vec4::new(
                    threshold,
                    threshold - knee,
                    2.0 * knee,
                    0.25 / (knee + 0.00001),
                ),
                viewport: (min.as_vec2() / target_size, size.as_vec2() / target_size).into(),
                dims_fireflies: is_glow,
                mirrors_edges: is_glow,
            },
        ))
    }
}

impl Plugin for LensFlarePlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "fft.wesl");
        embedded_asset!(app, "composite.wesl");

        app.add_plugins((
            ExtractComponentPlugin::<LensFlare>::default(),
            UniformComponentPlugin::<LensFlareUniforms>::default(),
        ));

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_gpu_resource::<SpecializedComputePipelines<LensFlarePipeline>>()
            .init_gpu_resource::<SpecializedRenderPipelines<LensFlarePipeline>>()
            .add_systems(RenderStartup, init_lens_flare_pipeline)
            .add_systems(
                Render,
                (prepare_lens_flare, prepare_lens_flare_pipelines)
                    .chain()
                    .in_set(RenderSystems::PrepareResources),
            )
            .add_systems(
                Core3d,
                lens_flare
                    .after(bloom)
                    .after(motion_blur)
                    .after(depth_of_field)
                    .before(post_processing)
                    .before(tonemapping)
                    .in_set(Core3dSystems::PostProcess),
            )
            .add_systems(
                Core2d,
                lens_flare
                    .after(bloom)
                    .before(post_processing)
                    .before(tonemapping)
                    .in_set(Core2dSystems::PostProcess),
            );
    }
}

/// Exists only on devices that can run `fft.wesl`.
#[derive(Resource)]
pub struct LensFlarePipeline {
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

fn init_lens_flare_pipeline(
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

    commands.insert_resource(LensFlarePipeline {
        fft_layout: BindGroupLayoutDescriptor::new(
            "lens_flare_fft_bind_group_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::COMPUTE,
                (
                    // View
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                    uniform_buffer::<LensFlareUniforms>(true),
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
            "lens_flare_composite_bind_group_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                ),
            ),
        ),
        sampler: render_device.create_sampler(&SamplerDescriptor {
            label: Some("lens_flare_sampler"),
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            ..default()
        }),
        fft_shader: load_embedded_asset!(asset_server.as_ref(), "fft.wesl"),
        composite_shader: load_embedded_asset!(asset_server.as_ref(), "composite.wesl"),
        fullscreen_shader: fullscreen_shader.clone(),
    });
}

impl SpecializedComputePipeline for LensFlarePipeline {
    type Key = FftPipelineKey;

    fn specialize(&self, key: Self::Key) -> ComputePipelineDescriptor {
        let mut shader_defs = vec![ShaderDefVal::UInt("FFT_LEN".into(), key.length)];
        if key.prefilter {
            shader_defs.push("USE_THRESHOLD".into());
        }
        ComputePipelineDescriptor {
            label: Some(format!("lens_flare_{}_pipeline", key.entry_point).into()),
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

impl SpecializedRenderPipeline for LensFlarePipeline {
    type Key = CompositePipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("lens_flare_composite_pipeline".into()),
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

/// The GPU resources for a view's [`LensFlare`].
///
/// They stay in use while the next ones are built, even if the view has a new size: the shaders
/// stretch the flare over the view.
#[derive(Component)]
pub struct ViewLensFlare {
    size: BlurSize,
    /// What the spectrum was made from.
    settings: LensFlare,
    grid: Buffer,
    spectrum: Buffer,
    blurred: TextureView,
    composite_bind_group: BindGroup,
}

/// Makes the spectrum for a view's next [`ViewLensFlare`]. A lens's takes about a tenth of a second,
/// which would be a visible pause in a frame.
#[derive(Component)]
pub struct BuildSpectrum {
    size: BlurSize,
    settings: LensFlare,
    task: Task<Vec<u32>>,
}

#[derive(Component)]
pub struct LensFlarePipelineIds {
    rows_forward: CachedComputePipelineId,
    columns: CachedComputePipelineId,
    rows_inverse: CachedComputePipelineId,
    composite: CachedRenderPipelineId,
}

fn prepare_lens_flare(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Option<Res<LensFlarePipeline>>,
    render_device: Res<RenderDevice>,
    mut views: Query<(
        Entity,
        &ExtractedCamera,
        &ExtractedLensFlare,
        Option<&ViewLensFlare>,
        Option<&mut BuildSpectrum>,
    )>,
) {
    let Some(pipeline) = pipeline else {
        if !views.is_empty() {
            once!(warn!(
                "`LensFlare` needs compute shaders, which this device doesn't fully support. \
                Use `Bloom` instead."
            ));
        }
        return;
    };

    for (entity, camera, ExtractedLensFlare(settings), prepared, build) in &mut views {
        let Some(viewport) = camera.physical_viewport_size else {
            continue;
        };
        if let Some(mut build) = build {
            if let Some(spectrum) = check_ready(&mut build.task) {
                commands
                    .entity(entity)
                    .remove::<BuildSpectrum>()
                    .insert(ViewLensFlare::new(
                        build.size,
                        build.settings.clone(),
                        &spectrum,
                        &pipeline,
                        &pipeline_cache,
                        &render_device,
                    ));
            }
            continue;
        }

        let size = BlurSize::new(viewport, &settings.glare);
        if let Some(prepared) = prepared {
            if prepared.size == size && same_spectrum(&prepared.settings, settings) {
                continue;
            }
            // One kind of glare's strength doesn't suit the other's spectrum.
            if discriminant(&prepared.settings.glare) != discriminant(&settings.glare) {
                commands.entity(entity).remove::<ViewLensFlare>();
            }
        }
        let settings = settings.clone();
        let task_settings = settings.clone();
        commands.entity(entity).insert(BuildSpectrum {
            size,
            settings,
            task: AsyncComputeTaskPool::get()
                .spawn(async move { packed_spectrum(&task_settings, size) }),
        });
    }
}

impl ViewLensFlare {
    fn new(
        size: BlurSize,
        settings: LensFlare,
        spectrum: &[u32],
        pipeline: &LensFlarePipeline,
        pipeline_cache: &PipelineCache,
        render_device: &RenderDevice,
    ) -> Self {
        let blurred = render_device
            .create_texture(&TextureDescriptor {
                label: Some("lens_flare_blurred"),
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
        Self {
            size,
            settings,
            grid: render_device.create_buffer(&BufferDescriptor {
                label: Some("lens_flare_grid"),
                size: size_of::<[f32; 4]>() as u64 * (size.grid_columns() * size.blurred.y) as u64,
                usage: BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            spectrum: render_device.create_buffer_with_data(&BufferInitDescriptor {
                label: Some("lens_flare_spectrum"),
                contents: bytemuck::cast_slice(spectrum),
                usage: BufferUsages::STORAGE,
            }),
            composite_bind_group: render_device.create_bind_group(
                "lens_flare_composite_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.composite_layout),
                &BindGroupEntries::sequential((&blurred, &pipeline.sampler)),
            ),
            blurred,
        }
    }
}

fn prepare_lens_flare_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    mut fft_pipelines: ResMut<SpecializedComputePipelines<LensFlarePipeline>>,
    mut composite_pipelines: ResMut<SpecializedRenderPipelines<LensFlarePipeline>>,
    pipeline: Option<Res<LensFlarePipeline>>,
    views: Query<(Entity, &ExtractedView, &ExtractedLensFlare, &ViewLensFlare)>,
) {
    let Some(pipeline) = pipeline else {
        return;
    };
    for (entity, view, ExtractedLensFlare(settings), prepared) in &views {
        let mut fft_pipeline = |entry_point, length, prefilter| {
            let key = FftPipelineKey {
                entry_point,
                length,
                prefilter,
            };
            fft_pipelines.specialize(&pipeline_cache, &pipeline, key)
        };
        let (prefilter, composite_mode) = match &settings.glare {
            Glare::Lens(_) => (false, BloomCompositeMode::EnergyConserving),
            Glare::Glow(bloom) => (bloom.prefilter.threshold > 0.0, bloom.composite_mode),
        };
        let grid = prepared.size.grid;
        commands.entity(entity).insert(LensFlarePipelineIds {
            rows_forward: fft_pipeline("rows_forward", grid.x, prefilter),
            columns: fft_pipeline("columns", grid.y, false),
            rows_inverse: fft_pipeline("rows_inverse", grid.x, false),
            composite: composite_pipelines.specialize(
                &pipeline_cache,
                &pipeline,
                CompositePipelineKey {
                    composite_mode,
                    target_format: view.target_format,
                },
            ),
        });
    }
}

/// Draws [`LensFlare`]: see `fft.wesl`.
pub fn lens_flare(
    view: ViewQuery<(
        &ExtractedCamera,
        &ViewTarget,
        &ExtractedLensFlare,
        &ViewLensFlare,
        &LensFlarePipelineIds,
        &DynamicUniformIndex<LensFlareUniforms>,
    )>,
    pipeline: Option<Res<LensFlarePipeline>>,
    pipeline_cache: Res<PipelineCache>,
    uniforms: Res<ComponentUniforms<LensFlareUniforms>>,
    mut ctx: RenderContext,
) {
    let (camera, view_target, ExtractedLensFlare(settings), prepared, ids, uniform_index) =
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
        pipeline_cache.get_compute_pipeline(ids.rows_forward),
        pipeline_cache.get_compute_pipeline(ids.columns),
        pipeline_cache.get_compute_pipeline(ids.rows_inverse),
        pipeline_cache.get_render_pipeline(ids.composite),
    )
    else {
        return;
    };
    if !camera.hdr {
        return;
    }

    let fft_bind_group = ctx.render_device().create_bind_group(
        "lens_flare_fft_bind_group",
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
    let time_span = diagnostics.time_span(ctx.command_encoder(), "lens_flare");

    {
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor {
                label: Some("lens_flare_fft"),
                timestamp_writes: None,
            });
        let blurred = prepared.size.blurred;
        pass.set_bind_group(0, &fft_bind_group, &[uniform_index.index()]);
        pass.set_pipeline(rows_forward);
        pass.dispatch_workgroups(blurred.y, 1, 1);
        pass.set_pipeline(columns);
        pass.dispatch_workgroups(prepared.size.grid_columns(), 1, 1);
        pass.set_pipeline(rows_inverse);
        pass.dispatch_workgroups(blurred.y, 1, 1);
    }

    {
        let mut pass = ctx
            .command_encoder()
            .begin_render_pass(&RenderPassDescriptor {
                label: Some("lens_flare_composite"),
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
        let blend = blend_factor(settings, prepared.size);
        pass.set_blend_constant(LinearRgba::gray(blend).into());
        pass.set_pipeline(composite);
        pass.set_bind_group(0, &prepared.composite_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    time_span.end(ctx.command_encoder());
}
