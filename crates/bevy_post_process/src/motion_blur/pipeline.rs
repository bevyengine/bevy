use bevy_asset::{load_embedded_asset, AssetServer, Handle};
use bevy_core_pipeline::{prepass::PreviousViewData, FullscreenShader};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    resource::Resource,
    system::{Commands, Query, Res, ResMut},
};
use bevy_render::{
    render_resource::{
        binding_types::{
            sampler, texture_2d, texture_2d_array, texture_2d_multisampled, texture_storage_2d,
            uniform_buffer,
        },
        BindGroupLayoutDescriptor, BindGroupLayoutEntries, CachedComputePipelineId,
        CachedRenderPipelineId, ColorTargetState, ColorWrites, CompareFunction, ComputePipeline,
        ComputePipelineDescriptor, DepthStencilState, DownlevelFlags,
        DynamicBindGroupLayoutEntries, Extent3d, FilterMode, FragmentState, PipelineCache,
        RenderPipeline, RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor,
        ShaderStages, SpecializedComputePipeline, SpecializedComputePipelines,
        SpecializedRenderPipeline, SpecializedRenderPipelines, StorageTextureAccess,
        TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
        TextureView, TextureViewDescriptor, TextureViewDimension, VertexState,
    },
    renderer::{RenderAdapter, RenderDevice},
    view::{ExtractedView, Msaa, ViewUniform},
};
use bevy_shader::{Shader, ShaderDefVal};
use bevy_utils::default;

use super::{MotionBlur, MotionBlurUniform, TILE_SIZE};

/// The format of the texture holding each pixel's velocity, depth and curvature.
pub(super) const PREPARED_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// The format of the velocity history.
pub(super) const HISTORY_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// The format of the turn of each 2x2 block of pixels, from the velocity history.
pub(super) const TURNS_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// The format of the half resolution blur, whatever the view's format, because alpha holds coverage.
pub(super) const BLUR_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// The format of the tile-resolution velocity textures.
pub(super) const TILE_VELOCITY_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// The depth format used to keep the largest velocity while scattering tiles.
pub(super) const TILE_DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;

/// Bind group layouts and shaders shared by all motion blur pipelines.
#[derive(Resource)]
pub struct MotionBlurPipeline {
    /// Whether velocities are prepared in a compute shader. Without compute shaders (WebGL2),
    /// fragment shaders do that instead, and there is no velocity history.
    pub(super) compute_prepare: bool,
    pub(super) tile_max_layout: BindGroupLayoutDescriptor,
    pub(super) scatter_layout: BindGroupLayoutDescriptor,
    pub(super) cross_scatter_layout: BindGroupLayoutDescriptor,
    pub(super) gather_layout: BindGroupLayoutDescriptor,
    pub(super) smooth_layout: BindGroupLayoutDescriptor,
    pub(super) upsample_layout: BindGroupLayoutDescriptor,
    pub(super) linear_sampler: Sampler,
    /// Stands in for the blue noise texture where there is none.
    pub(super) fallback_noise: TextureView,
    fullscreen_shader: FullscreenShader,
    history_shader: Handle<Shader>,
    prepare_shader: Handle<Shader>,
    scatter_shader: Handle<Shader>,
    gather_shader: Handle<Shader>,
    smooth_shader: Handle<Shader>,
    upsample_shader: Handle<Shader>,
}

pub fn init_motion_blur_pipeline(
    mut commands: Commands,
    fullscreen_shader: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
    render_adapter: Res<RenderAdapter>,
    render_device: Res<RenderDevice>,
) {
    let unfilterable = || texture_2d(TextureSampleType::Float { filterable: false });
    let filterable = || texture_2d(TextureSampleType::Float { filterable: true });

    commands.insert_resource(MotionBlurPipeline {
        compute_prepare: supports_compute_prepare(&render_adapter, &render_device),
        tile_max_layout: BindGroupLayoutDescriptor::new(
            "motion_blur_tile_max_layout",
            &BindGroupLayoutEntries::with_indices(ShaderStages::FRAGMENT, ((9, unfilterable()),)),
        ),
        scatter_layout: BindGroupLayoutDescriptor::new(
            "motion_blur_scatter_layout",
            &BindGroupLayoutEntries::with_indices(ShaderStages::VERTEX, ((11, unfilterable()),)),
        ),
        cross_scatter_layout: BindGroupLayoutDescriptor::new(
            "motion_blur_cross_scatter_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::VERTEX_FRAGMENT,
                ((11, unfilterable()), (13, unfilterable())),
            ),
        ),
        gather_layout: BindGroupLayoutDescriptor::new(
            "motion_blur_gather_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                (
                    (0, uniform_buffer::<MotionBlurUniform>(true)),
                    (1, uniform_buffer::<ViewUniform>(true)),
                    (9, unfilterable()),
                    (11, unfilterable()),
                    (13, unfilterable()),
                    (14, unfilterable()),
                    (15, unfilterable()),
                    (
                        16,
                        texture_2d_array(TextureSampleType::Float { filterable: false }),
                    ),
                ),
            ),
        ),
        smooth_layout: BindGroupLayoutDescriptor::new(
            "motion_blur_smooth_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                (
                    (0, uniform_buffer::<MotionBlurUniform>(true)),
                    (1, uniform_buffer::<ViewUniform>(true)),
                    (9, unfilterable()),
                    (13, unfilterable()),
                    (15, unfilterable()),
                    (17, filterable()),
                    (19, sampler(SamplerBindingType::Filtering)),
                ),
            ),
        ),
        upsample_layout: BindGroupLayoutDescriptor::new(
            "motion_blur_upsample_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                (
                    (1, uniform_buffer::<ViewUniform>(true)),
                    (9, unfilterable()),
                    (13, unfilterable()),
                    (15, unfilterable()),
                    (17, filterable()),
                    (18, filterable()),
                    (19, sampler(SamplerBindingType::Filtering)),
                ),
            ),
        ),
        linear_sampler: render_device.create_sampler(&SamplerDescriptor {
            label: Some("motion_blur_linear_sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        fallback_noise: create_fallback_noise(&render_device),
        fullscreen_shader: fullscreen_shader.clone(),
        history_shader: load_embedded_asset!(asset_server.as_ref(), "history.wesl"),
        prepare_shader: load_embedded_asset!(asset_server.as_ref(), "prepare.wesl"),
        scatter_shader: load_embedded_asset!(asset_server.as_ref(), "scatter.wesl"),
        gather_shader: load_embedded_asset!(asset_server.as_ref(), "gather.wesl"),
        smooth_shader: load_embedded_asset!(asset_server.as_ref(), "smooth.wesl"),
        upsample_shader: load_embedded_asset!(asset_server.as_ref(), "upsample.wesl"),
    });
}

fn supports_compute_prepare(render_adapter: &RenderAdapter, render_device: &RenderDevice) -> bool {
    // The adapter's capabilities are not enough: with the limits of WebGL2 on a native GPU
    // (`WgpuSettingsPriority::WebGL2`), it still reports compute shaders.
    let limits = render_device.limits();
    limits.max_storage_textures_per_shader_stage >= 2
        && limits.max_compute_workgroup_size_x >= TILE_SIZE
        && limits.max_compute_workgroup_size_y >= TILE_SIZE
        && limits.max_compute_invocations_per_workgroup >= TILE_SIZE * TILE_SIZE
        && render_adapter
            .get_downlevel_capabilities()
            .flags
            .contains(DownlevelFlags::COMPUTE_SHADERS)
        && render_adapter
            .get_texture_format_features(PREPARED_FORMAT)
            .allowed_usages
            .contains(TextureUsages::STORAGE_BINDING)
}

/// A 1x1 texture, which the shader takes to mean that it should use interleaved gradient noise. It has
/// two layers because WebGL2 can't view a texture with a single layer as an array.
fn create_fallback_noise(render_device: &RenderDevice) -> TextureView {
    render_device
        .create_texture(&TextureDescriptor {
            label: Some("motion_blur_fallback_noise"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 2,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: Some(TextureViewDimension::D2Array),
        })
        .create_view(&TextureViewDescriptor {
            label: Some("motion_blur_fallback_noise_view"),
            dimension: Some(TextureViewDimension::D2Array),
            ..default()
        })
}

/// What the passes that read the prepasses are specialized for.
#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub struct MotionBlurPrepareKey {
    pub(super) multisampled: bool,
    /// Whether camera motion is blurred by a different amount than object motion.
    pub(super) scale_camera_motion: bool,
    pub(super) velocity_history: bool,
}

impl MotionBlurPrepareKey {
    fn shader_defs(&self) -> Vec<ShaderDefVal> {
        let mut shader_defs = vec![];
        if self.multisampled {
            shader_defs.push("MULTISAMPLED".into());
        }
        if self.scale_camera_motion {
            shader_defs.push("SCALE_CAMERA_MOTION".into());
        }
        if self.velocity_history {
            shader_defs.push("VELOCITY_HISTORY".into());
        }
        shader_defs
    }

    /// The bindings that the history fit and the prepare pass share.
    fn input_layout_entries(&self, visibility: ShaderStages) -> DynamicBindGroupLayoutEntries {
        let float = TextureSampleType::Float { filterable: false };
        let prepass_texture = if self.multisampled {
            texture_2d_multisampled(float)
        } else {
            texture_2d(float)
        };
        let entries = DynamicBindGroupLayoutEntries::new_with_indices(
            visibility,
            (
                (0, uniform_buffer::<MotionBlurUniform>(true)),
                (1, uniform_buffer::<ViewUniform>(true)),
                (3, prepass_texture),
                (4, prepass_texture),
            ),
        );
        if self.scale_camera_motion {
            entries.extend_with_indices(((2, uniform_buffer::<PreviousViewData>(true)),))
        } else {
            entries
        }
    }

    pub(super) fn history_fit_layout(&self) -> BindGroupLayoutDescriptor {
        let write = StorageTextureAccess::WriteOnly;
        BindGroupLayoutDescriptor::new(
            "motion_blur_history_fit_layout",
            &self
                .input_layout_entries(ShaderStages::COMPUTE)
                .extend_with_indices((
                    (
                        5,
                        texture_2d(TextureSampleType::Float { filterable: false }),
                    ),
                    (6, texture_storage_2d(HISTORY_FORMAT, write)),
                    (8, texture_storage_2d(TURNS_FORMAT, write)),
                )),
        )
    }

    pub(super) fn prepare_layout(&self, compute: bool) -> BindGroupLayoutDescriptor {
        if !compute {
            return BindGroupLayoutDescriptor::new(
                "motion_blur_prepare_layout",
                &self.input_layout_entries(ShaderStages::FRAGMENT),
            );
        }
        let write = StorageTextureAccess::WriteOnly;
        let mut entries = self
            .input_layout_entries(ShaderStages::COMPUTE)
            .extend_with_indices((
                (10, texture_storage_2d(PREPARED_FORMAT, write)),
                (12, texture_storage_2d(TILE_VELOCITY_FORMAT, write)),
            ));
        if self.velocity_history {
            let float = TextureSampleType::Float { filterable: false };
            entries = entries.extend_with_indices(((5, texture_2d(float)), (7, texture_2d(float))));
        }
        BindGroupLayoutDescriptor::new("motion_blur_prepare_layout", &entries)
    }
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub enum MotionBlurComputePipelineKey {
    HistoryFit(MotionBlurPrepareKey),
    Prepare(MotionBlurPrepareKey),
}

impl SpecializedComputePipeline for MotionBlurPipeline {
    type Key = MotionBlurComputePipelineKey;

    fn specialize(&self, key: Self::Key) -> ComputePipelineDescriptor {
        let (label, key, layout, shader, entry_point) = match key {
            MotionBlurComputePipelineKey::HistoryFit(key) => (
                "motion_blur_history_fit_pipeline",
                key,
                key.history_fit_layout(),
                &self.history_shader,
                "history_fit",
            ),
            MotionBlurComputePipelineKey::Prepare(key) => (
                "motion_blur_prepare_pipeline",
                key,
                key.prepare_layout(true),
                &self.prepare_shader,
                "prepare",
            ),
        };
        let mut shader_defs = key.shader_defs();
        shader_defs.push("COMPUTE_PREPARE".into());
        ComputePipelineDescriptor {
            label: Some(label.into()),
            layout: vec![layout],
            shader: shader.clone(),
            shader_defs,
            entry_point: Some(entry_point.into()),
            // Every element of workgroup memory is written before it is read.
            zero_initialize_workgroup_memory: false,
            ..default()
        }
    }
}

/// The render passes of motion blur. `curved` is whether they follow curved paths, from the velocity
/// history, and `format` is that of the view.
#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub enum MotionBlurPipelineKey {
    /// Packs each pixel's velocity and depth, without compute shaders.
    Prepare(MotionBlurPrepareKey),
    /// Finds the largest velocity of each tile, without compute shaders.
    TileMax,
    /// Dilates tile velocities along their direction of motion.
    Scatter { curved: bool },
    /// Dilates them again, keeping the velocities that move across the ones `Scatter` kept.
    CrossScatter { curved: bool },
    /// Blurs the image.
    GatherFull { curved: bool, format: TextureFormat },
    /// Blurs one pixel of every 2x2 block of the image.
    GatherHalf { curved: bool },
    /// Smooths the sampling noise of the full resolution blur.
    SmoothFull { curved: bool, format: TextureFormat },
    /// Smooths the sampling noise of the half resolution blur.
    SmoothHalf { curved: bool },
    /// Fills in the full resolution image from the half resolution blur.
    Upsample { format: TextureFormat },
}

fn curved_defs(curved: bool) -> Vec<ShaderDefVal> {
    if curved {
        vec!["CURVED_MOTION".into()]
    } else {
        vec![]
    }
}

impl MotionBlurPipeline {
    fn fullscreen_pipeline(
        &self,
        label: &'static str,
        layout: BindGroupLayoutDescriptor,
        shader: &Handle<Shader>,
        shader_defs: Vec<ShaderDefVal>,
        entry_point: &'static str,
        formats: &[TextureFormat],
    ) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some(label.into()),
            layout: vec![layout],
            vertex: self.fullscreen_shader.to_vertex_state(),
            fragment: Some(fragment_state(shader, shader_defs, entry_point, formats)),
            ..default()
        }
    }

    fn scatter_pipeline(
        &self,
        label: &'static str,
        layout: &BindGroupLayoutDescriptor,
        curved: bool,
        fragment_entry_point: &'static str,
    ) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some(label.into()),
            layout: vec![layout.clone()],
            vertex: VertexState {
                shader: self.scatter_shader.clone(),
                shader_defs: curved_defs(curved),
                entry_point: Some("scatter_vertex".into()),
                ..default()
            },
            fragment: Some(fragment_state(
                &self.scatter_shader,
                curved_defs(curved),
                fragment_entry_point,
                &[TILE_VELOCITY_FORMAT],
            )),
            depth_stencil: Some(DepthStencilState {
                format: TILE_DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                // Depth encodes the velocity magnitude: keep the largest.
                depth_compare: Some(CompareFunction::Greater),
                stencil: default(),
                bias: default(),
            }),
            ..default()
        }
    }
}

fn fragment_state(
    shader: &Handle<Shader>,
    shader_defs: Vec<ShaderDefVal>,
    entry_point: &'static str,
    formats: &[TextureFormat],
) -> FragmentState {
    FragmentState {
        shader: shader.clone(),
        shader_defs,
        entry_point: Some(entry_point.into()),
        targets: formats
            .iter()
            .map(|&format| {
                Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })
            })
            .collect(),
        ..default()
    }
}

impl SpecializedRenderPipeline for MotionBlurPipeline {
    type Key = MotionBlurPipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        match key {
            MotionBlurPipelineKey::Prepare(key) => self.fullscreen_pipeline(
                "motion_blur_prepare_pipeline",
                key.prepare_layout(false),
                &self.prepare_shader,
                key.shader_defs(),
                "prepare_fragment",
                &[PREPARED_FORMAT],
            ),
            MotionBlurPipelineKey::TileMax => self.fullscreen_pipeline(
                "motion_blur_tile_max_pipeline",
                self.tile_max_layout.clone(),
                &self.prepare_shader,
                vec![],
                "tile_max",
                &[TILE_VELOCITY_FORMAT],
            ),
            MotionBlurPipelineKey::Scatter { curved } => self.scatter_pipeline(
                "motion_blur_scatter_pipeline",
                &self.scatter_layout,
                curved,
                "scatter_fragment",
            ),
            MotionBlurPipelineKey::CrossScatter { curved } => self.scatter_pipeline(
                "motion_blur_cross_scatter_pipeline",
                &self.cross_scatter_layout,
                curved,
                "cross_scatter_fragment",
            ),
            MotionBlurPipelineKey::GatherFull { curved, format } => self.fullscreen_pipeline(
                "motion_blur_gather_full_pipeline",
                self.gather_layout.clone(),
                &self.gather_shader,
                curved_defs(curved),
                "gather",
                &[format],
            ),
            MotionBlurPipelineKey::GatherHalf { curved } => {
                let mut shader_defs = curved_defs(curved);
                shader_defs.push("HALF_RESOLUTION".into());
                self.fullscreen_pipeline(
                    "motion_blur_gather_half_pipeline",
                    self.gather_layout.clone(),
                    &self.gather_shader,
                    shader_defs,
                    "gather",
                    &[BLUR_FORMAT],
                )
            }
            MotionBlurPipelineKey::SmoothFull { curved, format } => self.fullscreen_pipeline(
                "motion_blur_smooth_full_pipeline",
                self.smooth_layout.clone(),
                &self.smooth_shader,
                curved_defs(curved),
                "smooth_full",
                &[format],
            ),
            MotionBlurPipelineKey::SmoothHalf { curved } => self.fullscreen_pipeline(
                "motion_blur_smooth_half_pipeline",
                self.smooth_layout.clone(),
                &self.smooth_shader,
                curved_defs(curved),
                "smooth_half",
                &[BLUR_FORMAT, BLUR_FORMAT],
            ),
            MotionBlurPipelineKey::Upsample { format } => self.fullscreen_pipeline(
                "motion_blur_upsample_pipeline",
                self.upsample_layout.clone(),
                &self.upsample_shader,
                vec![],
                "upsample",
                &[format],
            ),
        }
    }
}

/// The pipelines that prepare velocities, as ids or as references to the ready pipelines.
pub enum MotionBlurPreparePipelines<C, R> {
    /// One compute pass, in which the history fit runs first if there is a velocity history.
    Compute { history_fit: Option<C>, prepare: C },
    /// Two render passes, without compute shaders.
    Render { prepare: R, tile_max: R },
}

/// The pipelines that write the final image from the output of the gather pass.
pub enum MotionBlurResolvePipelines<R> {
    Full { smooth: R },
    Half { smooth: R, upsample: R },
}

/// The specialized pipelines of each motion blur pass for a view, as ids or as references to the
/// ready pipelines.
#[derive(Component)]
pub struct MotionBlurPipelines<C = CachedComputePipelineId, R = CachedRenderPipelineId> {
    pub key: MotionBlurPrepareKey,
    pub prepare: MotionBlurPreparePipelines<C, R>,
    pub scatter: R,
    pub cross_scatter: R,
    pub gather: R,
    pub resolve: MotionBlurResolvePipelines<R>,
}

impl MotionBlurPipelines {
    /// The pipelines, once all of them are ready.
    pub fn get<'a>(
        &self,
        cache: &'a PipelineCache,
    ) -> Option<MotionBlurPipelines<&'a ComputePipeline, &'a RenderPipeline>> {
        Some(MotionBlurPipelines {
            key: self.key,
            prepare: match self.prepare {
                MotionBlurPreparePipelines::Compute {
                    history_fit,
                    prepare,
                } => MotionBlurPreparePipelines::Compute {
                    history_fit: match history_fit {
                        Some(id) => Some(cache.get_compute_pipeline(id)?),
                        None => None,
                    },
                    prepare: cache.get_compute_pipeline(prepare)?,
                },
                MotionBlurPreparePipelines::Render { prepare, tile_max } => {
                    MotionBlurPreparePipelines::Render {
                        prepare: cache.get_render_pipeline(prepare)?,
                        tile_max: cache.get_render_pipeline(tile_max)?,
                    }
                }
            },
            scatter: cache.get_render_pipeline(self.scatter)?,
            cross_scatter: cache.get_render_pipeline(self.cross_scatter)?,
            gather: cache.get_render_pipeline(self.gather)?,
            resolve: match self.resolve {
                MotionBlurResolvePipelines::Full { smooth } => MotionBlurResolvePipelines::Full {
                    smooth: cache.get_render_pipeline(smooth)?,
                },
                MotionBlurResolvePipelines::Half { smooth, upsample } => {
                    MotionBlurResolvePipelines::Half {
                        smooth: cache.get_render_pipeline(smooth)?,
                        upsample: cache.get_render_pipeline(upsample)?,
                    }
                }
            },
        })
    }
}

pub(super) fn prepare_motion_blur_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    mut render_pipelines: ResMut<SpecializedRenderPipelines<MotionBlurPipeline>>,
    mut compute_pipelines: ResMut<SpecializedComputePipelines<MotionBlurPipeline>>,
    pipeline: Res<MotionBlurPipeline>,
    views: Query<(Entity, &ExtractedView, &Msaa, &MotionBlur)>,
) {
    for (entity, view, msaa, motion_blur) in &views {
        let mut render = |key| render_pipelines.specialize(&pipeline_cache, &pipeline, key);
        let mut compute = |key| compute_pipelines.specialize(&pipeline_cache, &pipeline, key);

        let format = view.target_format;
        let curved = motion_blur.velocity_history && pipeline.compute_prepare;
        let key = MotionBlurPrepareKey {
            multisampled: msaa.samples() > 1,
            scale_camera_motion: motion_blur.scales_camera_motion(),
            velocity_history: curved,
        };
        let prepare = if pipeline.compute_prepare {
            MotionBlurPreparePipelines::Compute {
                history_fit: curved.then(|| compute(MotionBlurComputePipelineKey::HistoryFit(key))),
                prepare: compute(MotionBlurComputePipelineKey::Prepare(key)),
            }
        } else {
            MotionBlurPreparePipelines::Render {
                prepare: render(MotionBlurPipelineKey::Prepare(key)),
                tile_max: render(MotionBlurPipelineKey::TileMax),
            }
        };
        let (gather, resolve) = if motion_blur.half_resolution {
            (
                MotionBlurPipelineKey::GatherHalf { curved },
                MotionBlurResolvePipelines::Half {
                    smooth: render(MotionBlurPipelineKey::SmoothHalf { curved }),
                    upsample: render(MotionBlurPipelineKey::Upsample { format }),
                },
            )
        } else {
            (
                MotionBlurPipelineKey::GatherFull { curved, format },
                MotionBlurResolvePipelines::Full {
                    smooth: render(MotionBlurPipelineKey::SmoothFull { curved, format }),
                },
            )
        };
        commands.entity(entity).insert(MotionBlurPipelines {
            key,
            prepare,
            scatter: render(MotionBlurPipelineKey::Scatter { curved }),
            cross_scatter: render(MotionBlurPipelineKey::CrossScatter { curved }),
            gather: render(gather),
            resolve,
        });
    }
}
