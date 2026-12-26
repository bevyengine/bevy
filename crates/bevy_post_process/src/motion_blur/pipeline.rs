//! The bind group layouts and pipelines of the motion blur passes, and how they are specialized for
//! each view. The prepare pass has a compute version, and a fragment version for where compute
//! shaders are not supported, like WebGL2.

use bevy_asset::{load_embedded_asset, AssetServer, Handle};
use bevy_camera::{ClearColor, ClearColorConfig};
use bevy_color::Alpha;
use bevy_core_pipeline::{prepass::PreviousViewData, FullscreenShader};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    resource::Resource,
    system::{Commands, Query, Res, ResMut},
};
use bevy_render::{
    camera::ExtractedCamera,
    render_resource::{
        binding_types::{
            sampler, texture_2d, texture_2d_multisampled, texture_storage_2d, uniform_buffer,
        },
        BindGroupLayoutDescriptor, BindGroupLayoutEntries, CachedComputePipelineId,
        CachedRenderPipelineId, CompareFunction, ComputePipeline, ComputePipelineDescriptor,
        DepthStencilState, DownlevelFlags, DynamicBindGroupLayoutEntries, FilterMode,
        FragmentState, PipelineCache, RenderPipeline, RenderPipelineDescriptor, Sampler,
        SamplerBindingType, SamplerDescriptor, ShaderStages, SpecializedComputePipeline,
        SpecializedComputePipelines, SpecializedRenderPipeline, SpecializedRenderPipelines,
        StorageTextureAccess, TextureFormat, TextureSampleType, TextureUsages, VertexState,
    },
    renderer::{RenderAdapter, RenderDevice},
    view::{ExtractedView, Msaa, ViewUniform},
};
use bevy_shader::{Shader, ShaderDefVal};
use bevy_utils::default;

use super::{MotionBlur, MotionBlurResolution, MotionBlurUniform, TILE_SIZE};

/// The format of all intermediate color textures, except the full resolution blur. Must match the
/// storage textures in `bindings.wesl`.
///
/// The blur below full resolution uses it whatever the view's format, because its alpha holds
/// coverage.
pub(super) const INTERMEDIATE_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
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
    pub(super) shrink_layout: BindGroupLayoutDescriptor,
    pub(super) gather_layout: BindGroupLayoutDescriptor,
    pub(super) smooth_layout: BindGroupLayoutDescriptor,
    pub(super) upsample_layout: BindGroupLayoutDescriptor,
    pub(super) linear_sampler: Sampler,
    fullscreen_shader: FullscreenShader,
    history_shader: Handle<Shader>,
    prepare_shader: Handle<Shader>,
    scatter_shader: Handle<Shader>,
    shrink_shader: Handle<Shader>,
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
        shrink_layout: BindGroupLayoutDescriptor::new(
            "motion_blur_shrink_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                (
                    (1, uniform_buffer::<ViewUniform>(true)),
                    (9, unfilterable()),
                    (15, unfilterable()),
                ),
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
                    (16, filterable()),
                    (18, sampler(SamplerBindingType::Filtering)),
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
                    (16, filterable()),
                    (17, filterable()),
                    (18, sampler(SamplerBindingType::Filtering)),
                ),
            ),
        ),
        linear_sampler: render_device.create_sampler(&SamplerDescriptor {
            label: Some("motion_blur_linear_sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        fullscreen_shader: fullscreen_shader.clone(),
        history_shader: load_embedded_asset!(asset_server.as_ref(), "history.wesl"),
        prepare_shader: load_embedded_asset!(asset_server.as_ref(), "prepare.wesl"),
        scatter_shader: load_embedded_asset!(asset_server.as_ref(), "scatter.wesl"),
        shrink_shader: load_embedded_asset!(asset_server.as_ref(), "shrink.wesl"),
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
            .get_texture_format_features(INTERMEDIATE_FORMAT)
            .allowed_usages
            .contains(TextureUsages::STORAGE_BINDING)
}

/// What the prepare pass is specialized for.
#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub struct MotionBlurPrepareKey {
    multisampled: bool,
    /// Whether camera motion is blurred by a different amount than object motion.
    scale_camera_motion: bool,
    velocity_history: bool,
}

impl MotionBlurPrepareKey {
    fn shader_defs(&self) -> Vec<ShaderDefVal> {
        let mut shader_defs = velocity_history_defs(self.velocity_history);
        if self.multisampled {
            shader_defs.push("MULTISAMPLED".into());
        }
        if self.scale_camera_motion {
            shader_defs.push("SCALE_CAMERA_MOTION".into());
        }
        shader_defs
    }
}

/// The bindings that the history fit and the prepare pass share.
fn input_layout_entries(
    visibility: ShaderStages,
    multisampled: bool,
) -> DynamicBindGroupLayoutEntries {
    let float = TextureSampleType::Float { filterable: false };
    let prepass_texture = if multisampled {
        texture_2d_multisampled(float)
    } else {
        texture_2d(float)
    };
    DynamicBindGroupLayoutEntries::new_with_indices(
        visibility,
        (
            (0, uniform_buffer::<MotionBlurUniform>(true)),
            (1, uniform_buffer::<ViewUniform>(true)),
            (2, uniform_buffer::<PreviousViewData>(true)),
            (3, prepass_texture),
            (4, prepass_texture),
        ),
    )
}

pub(super) fn history_fit_layout(multisampled: bool) -> BindGroupLayoutDescriptor {
    let output = texture_storage_2d(INTERMEDIATE_FORMAT, StorageTextureAccess::WriteOnly);
    BindGroupLayoutDescriptor::new(
        "motion_blur_history_fit_layout",
        &input_layout_entries(ShaderStages::COMPUTE, multisampled).extend_with_indices((
            (
                5,
                texture_2d(TextureSampleType::Float { filterable: false }),
            ),
            (6, output),
            (8, output),
        )),
    )
}

pub(super) fn prepare_layout(
    multisampled: bool,
    velocity_history: bool,
) -> BindGroupLayoutDescriptor {
    let output = texture_storage_2d(INTERMEDIATE_FORMAT, StorageTextureAccess::WriteOnly);
    let mut entries = input_layout_entries(ShaderStages::COMPUTE, multisampled)
        .extend_with_indices(((10, output), (12, output)));
    if velocity_history {
        let input = texture_2d(TextureSampleType::Float { filterable: false });
        entries = entries.extend_with_indices(((5, input), (7, input)));
    }
    BindGroupLayoutDescriptor::new("motion_blur_prepare_layout", &entries)
}

/// The layout of the prepare pass without compute shaders.
pub(super) fn prepare_fragment_layout(multisampled: bool) -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "motion_blur_prepare_fragment_layout",
        &input_layout_entries(ShaderStages::FRAGMENT, multisampled),
    )
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub enum MotionBlurComputePipelineKey {
    HistoryFit { multisampled: bool },
    Prepare(MotionBlurPrepareKey),
}

impl SpecializedComputePipeline for MotionBlurPipeline {
    type Key = MotionBlurComputePipelineKey;

    fn specialize(&self, key: Self::Key) -> ComputePipelineDescriptor {
        let (label, layout, shader, mut shader_defs, entry_point) = match key {
            MotionBlurComputePipelineKey::HistoryFit { multisampled } => (
                "motion_blur_history_fit_pipeline",
                history_fit_layout(multisampled),
                &self.history_shader,
                // The history is of motion before the camera's part is scaled.
                MotionBlurPrepareKey {
                    multisampled,
                    scale_camera_motion: false,
                    velocity_history: true,
                }
                .shader_defs(),
                "history_fit",
            ),
            MotionBlurComputePipelineKey::Prepare(key) => (
                "motion_blur_prepare_pipeline",
                prepare_layout(key.multisampled, key.velocity_history),
                &self.prepare_shader,
                key.shader_defs(),
                "prepare",
            ),
        };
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

/// The render passes of motion blur. `velocity_history` is whether they follow curved paths, and
/// `format` is that of the texture that they write to.
#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub enum MotionBlurPipelineKey {
    /// Packs each pixel's velocity and depth, without compute shaders.
    Prepare(MotionBlurPrepareKey),
    /// Finds the largest velocity of each tile, without compute shaders.
    TileMax,
    /// Dilates tile velocities along their direction of motion.
    Scatter { velocity_history: bool },
    /// Dilates them again, keeping the velocities that move across the ones `Scatter` kept.
    CrossScatter { velocity_history: bool },
    /// Makes small copies of what the next two passes read, at quarter resolution.
    Shrink,
    /// Blurs the image, or below full resolution, one pixel of every block.
    Gather {
        velocity_history: bool,
        resolution: MotionBlurResolution,
        format: TextureFormat,
    },
    /// Smooths the sampling noise of the blur.
    Smooth {
        velocity_history: bool,
        resolution: MotionBlurResolution,
        format: TextureFormat,
    },
    /// Fills in the full resolution image from a blur at a lower one.
    Upsample {
        resolution: MotionBlurResolution,
        format: TextureFormat,
    },
}

fn velocity_history_defs(velocity_history: bool) -> Vec<ShaderDefVal> {
    if velocity_history {
        vec!["VELOCITY_HISTORY".into()]
    } else {
        vec![]
    }
}

fn resolution_defs(resolution: MotionBlurResolution) -> Vec<ShaderDefVal> {
    match resolution {
        MotionBlurResolution::Full => vec![],
        MotionBlurResolution::Half => vec!["HALF_RESOLUTION".into()],
        MotionBlurResolution::Quarter => vec!["QUARTER_RESOLUTION".into()],
    }
}

impl MotionBlurPipeline {
    /// Whether motion blur with these settings keeps a velocity history, which takes compute
    /// shaders.
    pub(super) fn has_velocity_history(&self, motion_blur: &MotionBlur) -> bool {
        self.compute_prepare && motion_blur.velocity_history
    }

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
        velocity_history: bool,
        fragment_entry_point: &'static str,
    ) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some(label.into()),
            layout: vec![layout.clone()],
            vertex: VertexState {
                shader: self.scatter_shader.clone(),
                shader_defs: velocity_history_defs(velocity_history),
                entry_point: Some("scatter_vertex".into()),
                ..default()
            },
            fragment: Some(fragment_state(
                &self.scatter_shader,
                velocity_history_defs(velocity_history),
                fragment_entry_point,
                &[INTERMEDIATE_FORMAT],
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
        targets: formats.iter().map(|&format| Some(format.into())).collect(),
        ..default()
    }
}

impl SpecializedRenderPipeline for MotionBlurPipeline {
    type Key = MotionBlurPipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        match key {
            MotionBlurPipelineKey::Prepare(key) => self.fullscreen_pipeline(
                "motion_blur_prepare_pipeline",
                prepare_fragment_layout(key.multisampled),
                &self.prepare_shader,
                key.shader_defs(),
                "prepare_fragment",
                &[INTERMEDIATE_FORMAT],
            ),
            MotionBlurPipelineKey::TileMax => self.fullscreen_pipeline(
                "motion_blur_tile_max_pipeline",
                self.tile_max_layout.clone(),
                &self.prepare_shader,
                vec![],
                "tile_max",
                &[INTERMEDIATE_FORMAT],
            ),
            MotionBlurPipelineKey::Scatter { velocity_history } => self.scatter_pipeline(
                "motion_blur_scatter_pipeline",
                &self.scatter_layout,
                velocity_history,
                "scatter_fragment",
            ),
            MotionBlurPipelineKey::CrossScatter { velocity_history } => self.scatter_pipeline(
                "motion_blur_cross_scatter_pipeline",
                &self.cross_scatter_layout,
                velocity_history,
                "cross_scatter_fragment",
            ),
            MotionBlurPipelineKey::Shrink => self.fullscreen_pipeline(
                "motion_blur_shrink_pipeline",
                self.shrink_layout.clone(),
                &self.shrink_shader,
                resolution_defs(MotionBlurResolution::Quarter),
                "shrink",
                &[INTERMEDIATE_FORMAT, INTERMEDIATE_FORMAT],
            ),
            MotionBlurPipelineKey::Gather {
                velocity_history,
                resolution,
                format,
            } => {
                let mut shader_defs = velocity_history_defs(velocity_history);
                shader_defs.extend(resolution_defs(resolution));
                self.fullscreen_pipeline(
                    "motion_blur_gather_pipeline",
                    self.gather_layout.clone(),
                    &self.gather_shader,
                    shader_defs,
                    "gather",
                    &[format],
                )
            }
            MotionBlurPipelineKey::Smooth {
                velocity_history,
                resolution,
                format,
            } => {
                let mut shader_defs = velocity_history_defs(velocity_history);
                shader_defs.extend(resolution_defs(resolution));
                let (entry_point, formats): (_, &[_]) = match resolution {
                    MotionBlurResolution::Full => ("smooth_full", &[format]),
                    _ => ("smooth_low", &[format, format]),
                };
                self.fullscreen_pipeline(
                    "motion_blur_smooth_pipeline",
                    self.smooth_layout.clone(),
                    &self.smooth_shader,
                    shader_defs,
                    entry_point,
                    formats,
                )
            }
            MotionBlurPipelineKey::Upsample { resolution, format } => self.fullscreen_pipeline(
                "motion_blur_upsample_pipeline",
                self.upsample_layout.clone(),
                &self.upsample_shader,
                resolution_defs(resolution),
                "upsample",
                &[format],
            ),
        }
    }
}

/// The pipelines that prepare velocities, as ids or as references to the ready pipelines.
pub(super) enum PreparePipelines<C, R> {
    /// One compute pass, in which the history fit runs first if there is a velocity history.
    Compute { history_fit: Option<C>, prepare: C },
    /// Two render passes, without compute shaders.
    Render { prepare: R, tile_max: R },
}

/// The specialized pipelines of each motion blur pass for a view, as ids or as references to the
/// ready pipelines.
#[derive(Component)]
pub struct MotionBlurPipelines<C = CachedComputePipelineId, R = CachedRenderPipelineId> {
    pub(super) multisampled: bool,
    pub(super) prepare: PreparePipelines<C, R>,
    pub(super) scatter: R,
    pub(super) cross_scatter: R,
    /// Only at [`MotionBlurResolution::Quarter`].
    pub(super) shrink: Option<R>,
    pub(super) gather: R,
    pub(super) smooth: R,
    /// Not at [`MotionBlurResolution::Full`].
    pub(super) upsample: Option<R>,
}

impl MotionBlurPipelines {
    /// The pipelines, once all of them are ready.
    pub(super) fn get<'a>(
        &self,
        cache: &'a PipelineCache,
    ) -> Option<MotionBlurPipelines<&'a ComputePipeline, &'a RenderPipeline>> {
        let render = |id| cache.get_render_pipeline(id);
        let compute = |id| cache.get_compute_pipeline(id);
        Some(MotionBlurPipelines {
            multisampled: self.multisampled,
            prepare: match self.prepare {
                PreparePipelines::Compute {
                    history_fit,
                    prepare,
                } => PreparePipelines::Compute {
                    history_fit: match history_fit {
                        Some(id) => Some(compute(id)?),
                        None => None,
                    },
                    prepare: compute(prepare)?,
                },
                PreparePipelines::Render { prepare, tile_max } => PreparePipelines::Render {
                    prepare: render(prepare)?,
                    tile_max: render(tile_max)?,
                },
            },
            scatter: render(self.scatter)?,
            cross_scatter: render(self.cross_scatter)?,
            shrink: match self.shrink {
                Some(id) => Some(render(id)?),
                None => None,
            },
            gather: render(self.gather)?,
            smooth: render(self.smooth)?,
            upsample: match self.upsample {
                Some(id) => Some(render(id)?),
                None => None,
            },
        })
    }
}

/// The resolution that a view blurs at. Below full resolution, coverage is stored where alpha would
/// go, so not with a transparent background.
pub(super) fn blur_resolution(
    motion_blur: &MotionBlur,
    camera: &ExtractedCamera,
    clear_color: &ClearColor,
) -> MotionBlurResolution {
    let opaque = match camera.clear_color {
        ClearColorConfig::Default => clear_color.0.is_fully_opaque(),
        ClearColorConfig::Custom(color) => color.is_fully_opaque(),
        ClearColorConfig::None => true,
    };
    if opaque {
        motion_blur.resolution
    } else {
        MotionBlurResolution::Full
    }
}

pub(super) fn prepare_motion_blur_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    mut render_pipelines: ResMut<SpecializedRenderPipelines<MotionBlurPipeline>>,
    mut compute_pipelines: ResMut<SpecializedComputePipelines<MotionBlurPipeline>>,
    pipeline: Res<MotionBlurPipeline>,
    clear_color: Res<ClearColor>,
    views: Query<(Entity, &ExtractedView, &ExtractedCamera, &Msaa, &MotionBlur)>,
) {
    for (entity, view, camera, msaa, motion_blur) in &views {
        let mut render = |key| render_pipelines.specialize(&pipeline_cache, &pipeline, key);
        let mut compute = |key| compute_pipelines.specialize(&pipeline_cache, &pipeline, key);

        let multisampled = msaa.samples() > 1;
        let velocity_history = pipeline.has_velocity_history(motion_blur);
        let resolution = blur_resolution(motion_blur, camera, &clear_color);
        let full_resolution = resolution == MotionBlurResolution::Full;
        let blur_format = if full_resolution {
            view.target_format
        } else {
            INTERMEDIATE_FORMAT
        };
        let prepare_key = MotionBlurPrepareKey {
            multisampled,
            scale_camera_motion: motion_blur.scales_camera_motion(),
            velocity_history,
        };
        let prepare = if pipeline.compute_prepare {
            PreparePipelines::Compute {
                history_fit: velocity_history
                    .then(|| compute(MotionBlurComputePipelineKey::HistoryFit { multisampled })),
                prepare: compute(MotionBlurComputePipelineKey::Prepare(prepare_key)),
            }
        } else {
            PreparePipelines::Render {
                prepare: render(MotionBlurPipelineKey::Prepare(prepare_key)),
                tile_max: render(MotionBlurPipelineKey::TileMax),
            }
        };
        commands.entity(entity).insert(MotionBlurPipelines {
            multisampled,
            prepare,
            scatter: render(MotionBlurPipelineKey::Scatter { velocity_history }),
            cross_scatter: render(MotionBlurPipelineKey::CrossScatter { velocity_history }),
            shrink: (resolution == MotionBlurResolution::Quarter)
                .then(|| render(MotionBlurPipelineKey::Shrink)),
            gather: render(MotionBlurPipelineKey::Gather {
                velocity_history,
                resolution,
                format: blur_format,
            }),
            smooth: render(MotionBlurPipelineKey::Smooth {
                velocity_history,
                resolution,
                format: blur_format,
            }),
            upsample: (!full_resolution).then(|| {
                render(MotionBlurPipelineKey::Upsample {
                    resolution,
                    format: view.target_format,
                })
            }),
        });
    }
}
