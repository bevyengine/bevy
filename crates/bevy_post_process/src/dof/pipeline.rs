use super::{
    resources::{FORMAT, GUESSED_FORMAT, MOTION_FORMAT, TILE_SIZE},
    settings::DepthOfFieldUniform,
};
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
            texture_depth_2d, texture_depth_2d_multisampled, texture_storage_2d, uniform_buffer,
        },
        BindGroupLayoutDescriptor, BindGroupLayoutEntries, BlendComponent, BlendFactor,
        BlendOperation, BlendState, CachedComputePipelineId, CachedRenderPipelineId,
        ColorTargetState, ColorWrites, ComputePipelineDescriptor, FilterMode, FragmentState,
        PipelineCache, PrimitiveState, PrimitiveTopology, RenderPipelineDescriptor, Sampler,
        SamplerBindingType, SamplerDescriptor, ShaderStages, SpecializedRenderPipeline,
        SpecializedRenderPipelines, StorageTextureAccess, TextureFormat, TextureSampleType,
        VertexState,
    },
    renderer::RenderDevice,
    view::{ExtractedView, Msaa},
};
use bevy_shader::{Shader, ShaderDefVal};
use bevy_utils::default;

/// What `downsample.wesl` reads.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum DownsampleKind {
    Plain,
    /// A depth texture with MSAA, which binds differently.
    Multisampled,
    /// Motion vectors too, for `temporal_filter.wesl`, which there is only without MSAA.
    WithMotion,
}

/// What every view's depth of field shares.
#[derive(Resource)]
pub struct DepthOfFieldPipelines {
    /// Of a [`DownsampleKind`].
    downsample: [(BindGroupLayoutDescriptor, CachedComputePipelineId); 3],
    pub(super) dilate_layout: BindGroupLayoutDescriptor,
    pub(super) dilate: CachedComputePipelineId,
    pub(super) temporal_filter_layout: BindGroupLayoutDescriptor,
    pub(super) temporal_filter: CachedComputePipelineId,
    pub(super) find_lights_layout: BindGroupLayoutDescriptor,
    pub(super) find_lights: CachedComputePipelineId,
    pub(super) quarter_layout: BindGroupLayoutDescriptor,
    pub(super) quarter: CachedComputePipelineId,
    pub(super) quarter_gather_layout: BindGroupLayoutDescriptor,
    pub(super) quarter_gather: CachedRenderPipelineId,
    pub(super) gather_layout: BindGroupLayoutDescriptor,
    pub(super) gather: CachedRenderPipelineId,
    pub(super) smooth_layers_layout: BindGroupLayoutDescriptor,
    pub(super) smooth_layers: CachedRenderPipelineId,
    pub(super) draw_lights_layout: BindGroupLayoutDescriptor,
    pub(super) draw_lights: CachedRenderPipelineId,
    /// Without and with MSAA.
    composite_layouts: [BindGroupLayoutDescriptor; 2],
    composite_shader: Handle<Shader>,
    fullscreen_shader: FullscreenShader,
    pub(super) linear_sampler: Sampler,
}

impl DepthOfFieldPipelines {
    pub(super) fn downsample(
        &self,
        kind: DownsampleKind,
    ) -> &(BindGroupLayoutDescriptor, CachedComputePipelineId) {
        &self.downsample[kind as usize]
    }

    pub(super) fn composite_layout(&self, multisampled: bool) -> &BindGroupLayoutDescriptor {
        &self.composite_layouts[multisampled as usize]
    }
}

fn shader_defs(multisampled: bool) -> Vec<ShaderDefVal> {
    let mut defs = vec![ShaderDefVal::UInt("TILE_SIZE".into(), TILE_SIZE)];
    if multisampled {
        defs.push("MULTISAMPLED".into());
    }
    defs
}

fn compute_pipeline(
    cache: &PipelineCache,
    label: &'static str,
    layout: &BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    shader_defs: Vec<ShaderDefVal>,
) -> CachedComputePipelineId {
    cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some(label.into()),
        layout: vec![layout.clone()],
        shader,
        shader_defs,
        // Every element of workgroup memory is written before it is read.
        zero_initialize_workgroup_memory: false,
        ..default()
    })
}

fn color_target(format: TextureFormat, blend: Option<BlendState>) -> Option<ColorTargetState> {
    Some(ColorTargetState {
        format,
        blend,
        write_mask: ColorWrites::ALL,
    })
}

pub(super) fn init_pipelines(
    mut commands: Commands,
    device: Res<RenderDevice>,
    cache: Res<PipelineCache>,
    fullscreen_shader: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
) {
    let assets = asset_server.as_ref();
    let settings = || uniform_buffer::<DepthOfFieldUniform>(true);
    let image = || texture_2d(TextureSampleType::Float { filterable: false });
    let sampled_image = || texture_2d(TextureSampleType::Float { filterable: true });
    let written_image = || texture_storage_2d(FORMAT, StorageTextureAccess::WriteOnly);
    let linear_sampler = || sampler(SamplerBindingType::Filtering);
    let depth = |multisampled| {
        if multisampled {
            texture_depth_2d_multisampled()
        } else {
            texture_depth_2d()
        }
    };

    let downsample_shader = load_embedded_asset!(assets, "downsample.wesl");
    let downsample = [
        DownsampleKind::Plain,
        DownsampleKind::Multisampled,
        DownsampleKind::WithMotion,
    ]
    .map(|kind| {
        let multisampled = kind == DownsampleKind::Multisampled;
        let mut defs = shader_defs(multisampled);
        let mut entries = BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                settings(),
                // The view's image
                image(),
                depth(multisampled),
                // Half size image (write)
                written_image(),
                // Tiles (write)
                written_image(),
            ),
        )
        .to_vec();
        if kind == DownsampleKind::WithMotion {
            defs.push("MOTION_VECTORS".into());
            entries.extend_from_slice(&BindGroupLayoutEntries::with_indices(
                ShaderStages::COMPUTE,
                (
                    // Motion vectors
                    (5, image()),
                    // Half size motion (write)
                    (
                        6,
                        texture_storage_2d(MOTION_FORMAT, StorageTextureAccess::WriteOnly),
                    ),
                ),
            ));
        }
        let layout = BindGroupLayoutDescriptor::new("dof_downsample_layout", &entries);
        let pipeline = compute_pipeline(
            &cache,
            "dof_downsample",
            &layout,
            downsample_shader.clone(),
            defs,
        );
        (layout, pipeline)
    });

    let dilate_layout = BindGroupLayoutDescriptor::new(
        "dof_dilate_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                settings(),
                // Tiles
                image(),
                // Dilated tiles (write)
                written_image(),
            ),
        ),
    );
    let dilate = compute_pipeline(
        &cache,
        "dof_dilate",
        &dilate_layout,
        load_embedded_asset!(assets, "dilate.wesl"),
        shader_defs(false),
    );

    let temporal_filter_layout = BindGroupLayoutDescriptor::new(
        "dof_temporal_filter_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                settings(),
                // Half size motion
                texture_2d(TextureSampleType::Uint),
                // Half size image
                image(),
                // History
                sampled_image(),
                linear_sampler(),
                // Filtered image (write)
                written_image(),
                // New history (write)
                written_image(),
            ),
        ),
    );
    let temporal_filter = compute_pipeline(
        &cache,
        "dof_temporal_filter",
        &temporal_filter_layout,
        load_embedded_asset!(assets, "temporal_filter.wesl"),
        shader_defs(false),
    );

    let find_lights_layout = BindGroupLayoutDescriptor::new(
        "dof_find_lights_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                // Half size image
                image(),
                // Image without lights (write)
                written_image(),
                // Lights
                storage_buffer_sized(false, None),
                // Draw arguments
                storage_buffer_sized(false, None),
            ),
        ),
    );
    let find_lights = compute_pipeline(
        &cache,
        "dof_find_lights",
        &find_lights_layout,
        load_embedded_asset!(assets, "find_lights.wesl"),
        shader_defs(false),
    );

    let layer_targets = |blend| {
        [FORMAT, FORMAT, GUESSED_FORMAT]
            .map(|format| color_target(format, blend))
            .to_vec()
    };
    let quarter_layout = BindGroupLayoutDescriptor::new(
        "dof_quarter_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                // Image without lights
                image(),
                // Quarter size image (write)
                written_image(),
            ),
        ),
    );
    let quarter = compute_pipeline(
        &cache,
        "dof_quarter",
        &quarter_layout,
        load_embedded_asset!(assets, "quarter.wesl"),
        shader_defs(false),
    );

    let gather_shader = load_embedded_asset!(assets, "gather.wesl");
    let quarter_gather_layout = BindGroupLayoutDescriptor::new(
        "dof_quarter_gather_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                settings(),
                // Quarter size image
                image(),
                // Dilated tiles
                image(),
            ),
        ),
    );
    let mut quarter_defs = shader_defs(false);
    quarter_defs.push("QUARTER".into());
    let quarter_gather = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("dof_quarter_gather".into()),
        layout: vec![quarter_gather_layout.clone()],
        vertex: fullscreen_shader.to_vertex_state(),
        fragment: Some(FragmentState {
            shader: gather_shader.clone(),
            shader_defs: quarter_defs,
            targets: vec![color_target(FORMAT, None); 3],
            ..default()
        }),
        ..default()
    });
    let gather_layout = BindGroupLayoutDescriptor::new(
        "dof_gather_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                settings(),
                // Image without lights
                image(),
                // Dilated tiles
                image(),
                // Quarter size background
                sampled_image(),
                // Quarter size foreground
                sampled_image(),
                // Quarter size guess
                sampled_image(),
                linear_sampler(),
            ),
        ),
    );
    let gather = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("dof_gather".into()),
        layout: vec![gather_layout.clone()],
        vertex: fullscreen_shader.to_vertex_state(),
        fragment: Some(FragmentState {
            shader: gather_shader,
            shader_defs: shader_defs(false),
            targets: layer_targets(None),
            ..default()
        }),
        ..default()
    });

    let smooth_layers_layout = BindGroupLayoutDescriptor::new(
        "dof_smooth_layers_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                // Dilated tiles
                image(),
                // Background
                image(),
                // Foreground
                image(),
                // Guessed
                image(),
            ),
        ),
    );
    let smooth_layers = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("dof_smooth_layers".into()),
        layout: vec![smooth_layers_layout.clone()],
        vertex: fullscreen_shader.to_vertex_state(),
        fragment: Some(FragmentState {
            shader: load_embedded_asset!(assets, "smooth_layers.wesl"),
            shader_defs: shader_defs(false),
            targets: layer_targets(None),
            ..default()
        }),
        ..default()
    });

    let draw_lights_layout = BindGroupLayoutDescriptor::new(
        "dof_draw_lights_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::VERTEX_FRAGMENT,
            (
                settings(),
                // Half size image
                image(),
                // Lights
                storage_buffer_read_only_sized(false, None),
            ),
        ),
    );
    let draw_lights_shader = load_embedded_asset!(assets, "draw_lights.wesl");
    let add = BlendComponent {
        src_factor: BlendFactor::One,
        dst_factor: BlendFactor::One,
        operation: BlendOperation::Add,
    };
    let add = Some(BlendState {
        color: add,
        alpha: add,
    });
    let draw_lights = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("dof_draw_lights".into()),
        layout: vec![draw_lights_layout.clone()],
        vertex: VertexState {
            shader: draw_lights_shader.clone(),
            shader_defs: shader_defs(false),
            ..default()
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleStrip,
            ..default()
        },
        fragment: Some(FragmentState {
            shader: draw_lights_shader,
            shader_defs: shader_defs(false),
            targets: layer_targets(add),
            ..default()
        }),
        ..default()
    });

    let composite_layouts = [false, true].map(|multisampled| {
        BindGroupLayoutDescriptor::new(
            "dof_composite_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    settings(),
                    // The view's image
                    image(),
                    depth(multisampled),
                    // Dilated tiles
                    image(),
                    // Background
                    sampled_image(),
                    // Foreground
                    sampled_image(),
                    // Guessed
                    sampled_image(),
                    linear_sampler(),
                ),
            ),
        )
    });

    commands.insert_resource(DepthOfFieldPipelines {
        downsample,
        dilate_layout,
        dilate,
        temporal_filter_layout,
        temporal_filter,
        find_lights_layout,
        find_lights,
        quarter_layout,
        quarter,
        quarter_gather_layout,
        quarter_gather,
        gather_layout,
        gather,
        smooth_layers_layout,
        smooth_layers,
        draw_lights_layout,
        draw_lights,
        composite_layouts,
        composite_shader: load_embedded_asset!(assets, "composite.wesl"),
        fullscreen_shader: fullscreen_shader.clone(),
        linear_sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("dof_linear_sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
    });
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub struct CompositePipelineKey {
    multisampled: bool,
    target_format: TextureFormat,
}

impl SpecializedRenderPipeline for DepthOfFieldPipelines {
    type Key = CompositePipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("dof_composite".into()),
            layout: vec![self.composite_layout(key.multisampled).clone()],
            vertex: self.fullscreen_shader.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.composite_shader.clone(),
                shader_defs: shader_defs(key.multisampled),
                targets: vec![color_target(key.target_format, None)],
                ..default()
            }),
            ..default()
        }
    }
}

/// The view's pipeline for `composite.wesl`.
#[derive(Component)]
pub struct CompositePipelineId(pub(super) CachedRenderPipelineId);

pub(super) fn prepare_composite_pipelines(
    mut commands: Commands,
    cache: Res<PipelineCache>,
    pipelines: Res<DepthOfFieldPipelines>,
    mut specialized: ResMut<SpecializedRenderPipelines<DepthOfFieldPipelines>>,
    views: Query<(Entity, &ExtractedView, &Msaa), With<DepthOfFieldUniform>>,
) {
    for (entity, view, &msaa) in &views {
        let key = CompositePipelineKey {
            multisampled: msaa != Msaa::Off,
            target_format: view.target_format,
        };
        let id = specialized.specialize(&cache, &pipelines, key);
        commands.entity(entity).insert(CompositePipelineId(id));
    }
}
