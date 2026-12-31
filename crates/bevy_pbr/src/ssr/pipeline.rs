use bevy_asset::{load_embedded_asset, AssetServer, Handle};
use bevy_core_pipeline::{
    color_history::ViewColorHistory,
    prepass::{DeferredPrepass, DepthPrepass, DepthPrepassDoubleBuffer, PreviousViewData},
    FullscreenShader,
};
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::Has,
    resource::Resource,
    system::{Commands, Query, Res, ResMut},
};
use bevy_render::{
    render_resource::{
        binding_types, AddressMode, BindGroupLayoutDescriptor, BindGroupLayoutEntries, BindingType,
        CachedComputePipelineId, CachedRenderPipelineId, ColorTargetState, ColorWrites,
        ComputePipelineDescriptor, DynamicBindGroupLayoutEntries, FilterMode, FragmentState,
        PipelineCache, RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor,
        ShaderStages, SpecializedRenderPipeline, SpecializedRenderPipelines, StorageTextureAccess,
        TextureFormat, TextureSampleType,
    },
    renderer::{RenderAdapter, RenderDevice},
    view::ExtractedView,
};
use bevy_shader::Shader;
use bevy_utils::{once, prelude::default};
use tracing::warn;

use super::ScreenSpaceReflectionsUniform;
use crate::{
    binding_arrays_are_usable, MeshPipelineViewLayoutKey, MeshPipelineViewLayouts, ViewKeyCache,
};

/// Identifies the pipeline that composites reflections for a view.
///
/// In stochastic mode at full resolution, this pipeline also traces them.
#[derive(Component, Deref, DerefMut)]
pub struct ScreenSpaceReflectionsPipelineId(pub CachedRenderPipelineId);

#[derive(Component, Deref, DerefMut)]
pub struct ScreenSpaceReflectionsTracePipelineId(pub CachedRenderPipelineId);

#[derive(Component)]
pub struct ScreenSpaceReflectionsBlurPipelineIds {
    pub far: CachedRenderPipelineId,
    pub wide: CachedRenderPipelineId,
    pub blur: CachedRenderPipelineId,
}

/// See the fragment shader in `trace.wesl` for the layout.
pub(super) const SSR_TRACE_TEXTURE_FORMAT: TextureFormat = TextureFormat::Rgba32Uint;

pub(super) const SSR_BLUR_TEXTURE_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

pub(super) const SSR_TILE_TEXTURE_FORMAT: TextureFormat = TextureFormat::Rg32Float;

/// Identifies a specific configuration of the SSR pipeline shader.
///
/// As a component of a view, this is the key of its composite pipeline.
#[derive(Component, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScreenSpaceReflectionsPipelineKey {
    mesh_pipeline_view_key: MeshPipelineViewLayoutKey,
    target_format: TextureFormat,
    use_depth_pyramid: bool,
    separate_trace_pass: bool,
    approximate: bool,
    pub(super) sample_history: bool,
    history_tonemapped: bool,
    pass: ScreenSpaceReflectionsPass,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScreenSpaceReflectionsPass {
    Trace,
    /// Mip levels 2 and up.
    BlurFar,
    /// Mip level 1.
    BlurWide,
    /// Mip level 0.
    Blur,
    Composite,
}

impl ScreenSpaceReflectionsPipelineKey {
    pub(super) fn for_pass(self, pass: ScreenSpaceReflectionsPass) -> Self {
        match pass {
            ScreenSpaceReflectionsPass::Trace | ScreenSpaceReflectionsPass::Composite => {
                Self { pass, ..self }
            }
            // Avoid compiling duplicate pipelines.
            ScreenSpaceReflectionsPass::BlurFar
            | ScreenSpaceReflectionsPass::BlurWide
            | ScreenSpaceReflectionsPass::Blur => Self {
                pass,
                target_format: SSR_BLUR_TEXTURE_FORMAT,
                use_depth_pyramid: false,
                sample_history: false,
                history_tonemapped: false,
                ..self
            },
        }
    }

    pub(super) fn bindings(self) -> SsrBindings {
        let sample_history = self.sample_history;
        match self.pass {
            ScreenSpaceReflectionsPass::BlurFar
            | ScreenSpaceReflectionsPass::BlurWide
            | ScreenSpaceReflectionsPass::Blur => SsrBindings::Blur,
            ScreenSpaceReflectionsPass::Composite if self.approximate => {
                SsrBindings::CompositeApproximate { sample_history }
            }
            ScreenSpaceReflectionsPass::Composite if self.separate_trace_pass => {
                SsrBindings::CompositeStochastic
            }
            ScreenSpaceReflectionsPass::Trace | ScreenSpaceReflectionsPass::Composite => {
                SsrBindings::Trace { sample_history }
            }
        }
    }
}

/// A single layout for all passes could exceed the 16 sampled textures per shader stage that
/// some devices are limited to.
#[derive(Clone, Copy)]
pub(super) enum SsrBindings {
    Trace { sample_history: bool },
    Blur,
    CompositeApproximate { sample_history: bool },
    CompositeStochastic,
}

impl SsrBindings {
    pub(super) fn samples_history(self) -> bool {
        matches!(
            self,
            Self::Trace {
                sample_history: true
            } | Self::CompositeApproximate {
                sample_history: true
            }
        )
    }
}

struct SsrBindGroupLayouts {
    trace: BindGroupLayoutDescriptor,
    trace_history: BindGroupLayoutDescriptor,
    blur: BindGroupLayoutDescriptor,
    composite_approximate: BindGroupLayoutDescriptor,
    composite_approximate_history: BindGroupLayoutDescriptor,
    composite_stochastic: BindGroupLayoutDescriptor,
}

impl SsrBindGroupLayouts {
    fn new() -> Self {
        let filterable = TextureSampleType::Float { filterable: true };
        let unfilterable = TextureSampleType::Float { filterable: false };

        let color = (0, binding_types::texture_2d(filterable));
        let color_sampler = (1, binding_types::sampler(SamplerBindingType::Filtering));
        let depth_linear_sampler = (2, binding_types::sampler(SamplerBindingType::Filtering));
        let depth_nearest_sampler = (3, binding_types::sampler(SamplerBindingType::NonFiltering));
        let blue_noise = (4, binding_types::texture_2d_array(unfilterable));
        let depth_pyramid = (5, binding_types::texture_2d(unfilterable));
        let trace = (6, binding_types::texture_2d(TextureSampleType::Uint));
        let reflection_pyramid = (7, binding_types::texture_2d(filterable));
        let distance_pyramid = (8, binding_types::texture_2d(filterable));
        let tile_reach = (10, binding_types::texture_2d(unfilterable));
        let blur_near = (11, binding_types::texture_2d(filterable));
        let blur_all = (12, binding_types::texture_2d(filterable));
        let blur_width = (13, binding_types::texture_2d(filterable));
        let history = (14, binding_types::texture_2d(filterable));
        let blur_environment = (15, binding_types::texture_2d(filterable));
        let previous_depth = (16, binding_types::texture_depth_2d());
        let previous_view = (17, binding_types::uniform_buffer::<PreviousViewData>(true));

        let trace_entries = DynamicBindGroupLayoutEntries::new_with_indices(
            ShaderStages::FRAGMENT,
            (
                color,
                color_sampler,
                depth_linear_sampler,
                depth_nearest_sampler,
                blue_noise,
                depth_pyramid,
            ),
        );
        let blur_entries = BindGroupLayoutEntries::with_indices(
            ShaderStages::FRAGMENT,
            (
                color_sampler,
                trace,
                reflection_pyramid,
                distance_pyramid,
                tile_reach,
                blur_all,
                blur_width,
            ),
        );
        let composite_approximate_entries = DynamicBindGroupLayoutEntries::new_with_indices(
            ShaderStages::FRAGMENT,
            (
                color,
                color_sampler,
                depth_linear_sampler,
                depth_nearest_sampler,
                depth_pyramid,
                trace,
                blur_near,
                blur_all,
                blur_width,
                blur_environment,
            ),
        );
        let composite_stochastic_entries = BindGroupLayoutEntries::with_indices(
            ShaderStages::FRAGMENT,
            (color, color_sampler, blue_noise, trace),
        );

        Self {
            trace: BindGroupLayoutDescriptor::new("ssr_trace_bind_group_layout", &trace_entries),
            trace_history: BindGroupLayoutDescriptor::new(
                "ssr_trace_history_bind_group_layout",
                &trace_entries.extend_with_indices((history, previous_depth, previous_view)),
            ),
            blur: BindGroupLayoutDescriptor::new("ssr_blur_bind_group_layout", &blur_entries),
            composite_approximate: BindGroupLayoutDescriptor::new(
                "ssr_composite_approximate_bind_group_layout",
                &composite_approximate_entries,
            ),
            composite_approximate_history: BindGroupLayoutDescriptor::new(
                "ssr_composite_approximate_history_bind_group_layout",
                &composite_approximate_entries.extend_with_indices((
                    history,
                    previous_depth,
                    previous_view,
                )),
            ),
            composite_stochastic: BindGroupLayoutDescriptor::new(
                "ssr_composite_stochastic_bind_group_layout",
                &composite_stochastic_entries,
            ),
        }
    }

    fn get(&self, bindings: SsrBindings) -> &BindGroupLayoutDescriptor {
        match bindings {
            SsrBindings::Trace {
                sample_history: false,
            } => &self.trace,
            SsrBindings::Trace {
                sample_history: true,
            } => &self.trace_history,
            SsrBindings::Blur => &self.blur,
            SsrBindings::CompositeApproximate {
                sample_history: false,
            } => &self.composite_approximate,
            SsrBindings::CompositeApproximate {
                sample_history: true,
            } => &self.composite_approximate_history,
            SsrBindings::CompositeStochastic => &self.composite_stochastic,
        }
    }
}

/// Information relating to the render pipelines of the trace, blur and
/// composite passes.
#[derive(Resource)]
pub struct ScreenSpaceReflectionsPipeline {
    mesh_view_layouts: MeshPipelineViewLayouts,
    pub(super) color_sampler: Sampler,
    pub(super) depth_linear_sampler: Sampler,
    pub(super) depth_nearest_sampler: Sampler,
    bind_group_layouts: SsrBindGroupLayouts,
    binding_arrays_are_usable: bool,
    fullscreen_shader: FullscreenShader,
    trace_shader: Handle<Shader>,
    blur_shader: Handle<Shader>,
    composite_shader: Handle<Shader>,
}

impl ScreenSpaceReflectionsPipeline {
    pub(super) fn bind_group_layout(&self, bindings: SsrBindings) -> &BindGroupLayoutDescriptor {
        self.bind_group_layouts.get(bindings)
    }

    fn layouts(&self, key: ScreenSpaceReflectionsPipelineKey) -> Vec<BindGroupLayoutDescriptor> {
        let view_layout = self
            .mesh_view_layouts
            .get_view_layout(key.mesh_pipeline_view_key);
        vec![
            view_layout.main_layout,
            view_layout.binding_array_layout,
            self.bind_group_layout(key.bindings()).clone(),
        ]
    }

    /// Leaves out binding arrays, which have a limit of their own.
    fn sampled_texture_count(&self, key: ScreenSpaceReflectionsPipelineKey) -> usize {
        self.layouts(key)
            .iter()
            .flat_map(|layout| &layout.entries)
            .filter(|entry| {
                matches!(entry.ty, BindingType::Texture { .. })
                    && entry.count.is_none()
                    && entry.visibility.contains(ShaderStages::FRAGMENT)
            })
            .count()
    }
}

#[derive(Resource)]
pub struct SsrDepthPyramidPipelines {
    pub(super) first_layout: BindGroupLayoutDescriptor,
    pub(super) downsample_layout: BindGroupLayoutDescriptor,
    pub(super) first: CachedComputePipelineId,
    pub(super) downsample: CachedComputePipelineId,
}

#[derive(Resource)]
pub struct SsrReflectionPyramidPipelines {
    pub(super) first_layout: BindGroupLayoutDescriptor,
    pub(super) layout: BindGroupLayoutDescriptor,
    pub(super) first: CachedComputePipelineId,
    pub(super) downsample: CachedComputePipelineId,
}

#[derive(Resource)]
pub struct SsrTilePipelines {
    pub(super) layout: BindGroupLayoutDescriptor,
    pub(super) ids: [CachedComputePipelineId; 2],
}

pub(super) fn init_screen_space_reflections_pipeline(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    render_adapter: Res<RenderAdapter>,
    mesh_view_layouts: Res<MeshPipelineViewLayouts>,
    fullscreen_shader: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
) {
    let color_sampler = render_device.create_sampler(&SamplerDescriptor {
        label: "SSR color sampler".into(),
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..default()
    });

    let depth_linear_sampler = render_device.create_sampler(&SamplerDescriptor {
        label: "SSR depth linear sampler".into(),
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..default()
    });

    let depth_nearest_sampler = render_device.create_sampler(&SamplerDescriptor {
        label: "SSR depth nearest sampler".into(),
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        mag_filter: FilterMode::Nearest,
        min_filter: FilterMode::Nearest,
        ..default()
    });

    commands.insert_resource(ScreenSpaceReflectionsPipeline {
        mesh_view_layouts: mesh_view_layouts.clone(),
        color_sampler,
        depth_linear_sampler,
        depth_nearest_sampler,
        bind_group_layouts: SsrBindGroupLayouts::new(),
        binding_arrays_are_usable: binding_arrays_are_usable(&render_device, &render_adapter),
        fullscreen_shader: fullscreen_shader.clone(),
        trace_shader: load_embedded_asset!(asset_server.as_ref(), "trace.wesl"),
        blur_shader: load_embedded_asset!(asset_server.as_ref(), "blur.wesl"),
        // Even though ssr was loaded using load_shader_library, we can still access it like a
        // normal embedded asset (so we can use it as both a library or a kernel).
        composite_shader: asset_server.load("embedded://bevy_pbr/ssr.wesl"),
    });
}

pub(super) fn init_ssr_depth_pyramid_pipelines(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    pipeline_cache: Res<PipelineCache>,
) {
    let destination =
        binding_types::texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly);
    let layout = |label: &'static str, source| {
        BindGroupLayoutDescriptor::new(
            label,
            &BindGroupLayoutEntries::sequential(
                ShaderStages::COMPUTE,
                (source, destination, destination, destination, destination),
            ),
        )
    };
    let first_layout = layout(
        "SSR depth pyramid first levels bind group layout",
        binding_types::texture_depth_2d(),
    );
    let downsample_layout = layout(
        "SSR depth pyramid downsample bind group layout",
        binding_types::texture_2d(TextureSampleType::Float { filterable: false }),
    );
    let shader = load_embedded_asset!(asset_server.as_ref(), "depth_pyramid.wesl");
    let first = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("SSR depth pyramid first levels pipeline".into()),
        layout: vec![first_layout.clone()],
        shader: shader.clone(),
        shader_defs: vec!["FIRST_LEVELS".into()],
        ..default()
    });
    let downsample = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("SSR depth pyramid downsample pipeline".into()),
        layout: vec![downsample_layout.clone()],
        shader,
        ..default()
    });

    commands.insert_resource(SsrDepthPyramidPipelines {
        first_layout,
        downsample_layout,
        first,
        downsample,
    });
}

pub(super) fn init_ssr_reflection_pyramid_pipelines(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    pipeline_cache: Res<PipelineCache>,
) {
    let source = binding_types::texture_2d(TextureSampleType::Float { filterable: true });
    let destination =
        |format| binding_types::texture_storage_2d(format, StorageTextureAccess::WriteOnly);
    let pyramid_destination = destination(SSR_BLUR_TEXTURE_FORMAT);
    let layout_entries = DynamicBindGroupLayoutEntries::sequential(
        ShaderStages::COMPUTE,
        (
            source,
            pyramid_destination,
            source,
            pyramid_destination,
            binding_types::sampler(SamplerBindingType::Filtering),
        ),
    );
    let layout =
        BindGroupLayoutDescriptor::new("SSR reflection pyramid bind group layout", &layout_entries);
    let first_layout = BindGroupLayoutDescriptor::new(
        "SSR reflection pyramid first level bind group layout",
        &layout_entries.extend_sequential((destination(SSR_TILE_TEXTURE_FORMAT),)),
    );
    let shader = load_embedded_asset!(asset_server.as_ref(), "reflection_pyramid.wesl");
    let first = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("SSR reflection pyramid first level pipeline".into()),
        layout: vec![first_layout.clone()],
        shader: shader.clone(),
        shader_defs: vec!["FIRST_LEVEL".into()],
        ..default()
    });
    let downsample = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("SSR reflection pyramid pipeline".into()),
        layout: vec![layout.clone()],
        shader,
        ..default()
    });

    commands.insert_resource(SsrReflectionPyramidPipelines {
        first_layout,
        layout,
        first,
        downsample,
    });
}

pub(super) fn init_ssr_tile_pipelines(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    pipeline_cache: Res<PipelineCache>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "SSR tile bind group layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                binding_types::texture_2d(TextureSampleType::Float { filterable: false }),
                binding_types::texture_storage_2d(
                    SSR_TILE_TEXTURE_FORMAT,
                    StorageTextureAccess::WriteOnly,
                ),
            ),
        ),
    );
    let shader = load_embedded_asset!(asset_server.as_ref(), "tiles.wesl");
    let ids = ["tile_dilate_x", "tile_dilate_y"].map(|entry| {
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(format!("SSR {entry} pipeline").into()),
            layout: vec![layout.clone()],
            shader: shader.clone(),
            entry_point: Some(entry.into()),
            ..default()
        })
    });

    commands.insert_resource(SsrTilePipelines { layout, ids });
}

/// Sets up screen space reflection pipelines for each applicable view.
pub fn prepare_ssr_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    view_key_cache: Res<ViewKeyCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<ScreenSpaceReflectionsPipeline>>,
    ssr_pipeline: Res<ScreenSpaceReflectionsPipeline>,
    render_device: Res<RenderDevice>,
    views: Query<(
        Entity,
        &ExtractedView,
        &ScreenSpaceReflectionsUniform,
        Option<&ViewColorHistory>,
        Has<DepthPrepass>,
        Has<DepthPrepassDoubleBuffer>,
        Has<DeferredPrepass>,
    )>,
) {
    for (
        entity,
        extracted_view,
        ssr_uniform,
        history,
        depth_prepass,
        previous_depth,
        deferred_prepass,
    ) in &views
    {
        if !depth_prepass || !deferred_prepass {
            remove_pipelines(&mut commands, entity);
            continue;
        }
        let Some(view_key) = view_key_cache.get(&extracted_view.retained_view_entity) else {
            continue;
        };
        let history = history.filter(|_| previous_depth && ssr_uniform.approximate != 0);
        let key = ScreenSpaceReflectionsPipelineKey {
            mesh_pipeline_view_key: (*view_key).into(),
            target_format: extracted_view.target_format,
            use_depth_pyramid: ssr_uniform.depth_pyramid_max_steps > 0,
            separate_trace_pass: ssr_uniform.trace_block_size > 1 || ssr_uniform.approximate != 0,
            approximate: ssr_uniform.approximate != 0,
            sample_history: history.is_some(),
            history_tonemapped: history.is_some_and(|history| history.tonemapped),
            pass: ScreenSpaceReflectionsPass::Composite,
        };
        let max_textures = render_device.limits().max_sampled_textures_per_shader_stage as usize;
        // No other pass binds more textures than the composite pass.
        let texture_count = ssr_pipeline.sampled_texture_count(key);
        if texture_count > max_textures {
            once!(warn!(
                "Screen space reflections are disabled, because they need {texture_count} textures \
                with this camera's other effects, and this device supports {max_textures}."
            ));
            remove_pipelines(&mut commands, entity);
            continue;
        }
        let pipeline_id = pipelines.specialize(&pipeline_cache, &ssr_pipeline, key);

        commands
            .entity(entity)
            .insert((key, ScreenSpaceReflectionsPipelineId(pipeline_id)));

        if key.separate_trace_pass {
            let trace_pipeline_id = pipelines.specialize(
                &pipeline_cache,
                &ssr_pipeline,
                key.for_pass(ScreenSpaceReflectionsPass::Trace),
            );
            commands
                .entity(entity)
                .insert(ScreenSpaceReflectionsTracePipelineId(trace_pipeline_id));
        } else {
            commands
                .entity(entity)
                .remove::<ScreenSpaceReflectionsTracePipelineId>();
        }

        if key.approximate {
            let mut specialize =
                |pass| pipelines.specialize(&pipeline_cache, &ssr_pipeline, key.for_pass(pass));
            commands
                .entity(entity)
                .insert(ScreenSpaceReflectionsBlurPipelineIds {
                    far: specialize(ScreenSpaceReflectionsPass::BlurFar),
                    wide: specialize(ScreenSpaceReflectionsPass::BlurWide),
                    blur: specialize(ScreenSpaceReflectionsPass::Blur),
                });
        } else {
            commands
                .entity(entity)
                .remove::<ScreenSpaceReflectionsBlurPipelineIds>();
        }
    }
}

fn remove_pipelines(commands: &mut Commands, view: Entity) {
    commands.entity(view).remove::<(
        ScreenSpaceReflectionsPipelineKey,
        ScreenSpaceReflectionsPipelineId,
        ScreenSpaceReflectionsTracePipelineId,
        ScreenSpaceReflectionsBlurPipelineIds,
    )>();
}

impl SpecializedRenderPipeline for ScreenSpaceReflectionsPipeline {
    type Key = ScreenSpaceReflectionsPipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        let mut shader_defs = vec![
            "DEPTH_PREPASS".into(),
            "DEFERRED_PREPASS".into(),
            "SCREEN_SPACE_REFLECTIONS".into(),
        ];

        if key
            .mesh_pipeline_view_key
            .contains(MeshPipelineViewLayoutKey::SCREEN_SPACE_AMBIENT_OCCLUSION)
        {
            shader_defs.push("SCREEN_SPACE_AMBIENT_OCCLUSION".into());
        }

        if key
            .mesh_pipeline_view_key
            .contains(MeshPipelineViewLayoutKey::ENVIRONMENT_MAP)
        {
            shader_defs.push("ENVIRONMENT_MAP".into());
        }

        if self.binding_arrays_are_usable {
            shader_defs.push("MULTIPLE_LIGHT_PROBES_IN_ARRAY".into());
        }

        if key
            .mesh_pipeline_view_key
            .contains(MeshPipelineViewLayoutKey::ATMOSPHERE)
        {
            shader_defs.push("ATMOSPHERE".into());
        }

        if key.sample_history {
            shader_defs.push("SSR_HISTORY".into());
        }
        if key.history_tonemapped {
            shader_defs.push("SSR_HISTORY_TONEMAPPED".into());
        }

        if key
            .mesh_pipeline_view_key
            .contains(MeshPipelineViewLayoutKey::MOTION_VECTOR_PREPASS)
        {
            shader_defs.push("MOTION_VECTOR_PREPASS".into());
        }

        if key.use_depth_pyramid {
            shader_defs.push("DEPTH_PYRAMID_RAYMARCH".into());
        }

        if key.approximate {
            shader_defs.push("SSR_APPROXIMATE".into());
        }

        match key.pass {
            ScreenSpaceReflectionsPass::Trace => {}
            _ if key.separate_trace_pass => shader_defs.push("SSR_READ_TRACE".into()),
            _ => {}
        }
        if matches!(
            key.pass,
            ScreenSpaceReflectionsPass::BlurFar | ScreenSpaceReflectionsPass::BlurWide
        ) {
            shader_defs.push("SSR_BLUR_WIDE".into());
        }
        if key.pass == ScreenSpaceReflectionsPass::BlurFar {
            shader_defs.push("SSR_BLUR_FAR".into());
        }

        if cfg!(feature = "bluenoise_texture") {
            shader_defs.push("BLUE_NOISE_TEXTURE".into());
        }
        if cfg!(feature = "dfg_lut") {
            shader_defs.push("DFG_LUT".into());
        }
        if cfg!(feature = "area_light_luts") {
            shader_defs.push("AREA_LIGHT_LUTS".into());
        }

        #[cfg(not(target_family = "wasm"))]
        shader_defs.push("USE_DEPTH_SAMPLERS".into());

        shader_defs.push("STANDARD_MATERIAL_CLEARCOAT".into());

        let (label, shader) = match key.pass {
            ScreenSpaceReflectionsPass::Trace => ("SSR trace pipeline", &self.trace_shader),
            ScreenSpaceReflectionsPass::BlurFar => ("SSR far blur pipeline", &self.blur_shader),
            ScreenSpaceReflectionsPass::BlurWide => ("SSR wide blur pipeline", &self.blur_shader),
            ScreenSpaceReflectionsPass::Blur => ("SSR blur pipeline", &self.blur_shader),
            ScreenSpaceReflectionsPass::Composite => ("SSR pipeline", &self.composite_shader),
        };

        RenderPipelineDescriptor {
            label: Some(label.into()),
            layout: self.layouts(key),
            vertex: self.fullscreen_shader.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.clone(),
                shader_defs,
                targets: match key.pass {
                    ScreenSpaceReflectionsPass::Trace if key.approximate => vec![
                        SSR_TRACE_TEXTURE_FORMAT,
                        SSR_BLUR_TEXTURE_FORMAT,
                        SSR_BLUR_TEXTURE_FORMAT,
                    ],
                    ScreenSpaceReflectionsPass::Trace => vec![SSR_TRACE_TEXTURE_FORMAT],
                    ScreenSpaceReflectionsPass::BlurFar | ScreenSpaceReflectionsPass::BlurWide => {
                        vec![SSR_BLUR_TEXTURE_FORMAT; 2]
                    }
                    ScreenSpaceReflectionsPass::Blur => vec![SSR_BLUR_TEXTURE_FORMAT; 4],
                    ScreenSpaceReflectionsPass::Composite => vec![key.target_format],
                }
                .into_iter()
                .map(|format| {
                    Some(ColorTargetState {
                        format,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })
                })
                .collect(),
                ..default()
            }),
            ..default()
        }
    }
}
