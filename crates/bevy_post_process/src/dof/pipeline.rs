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
    pub(super) coarse_layout: BindGroupLayoutDescriptor,
    pub(super) coarse: CachedComputePipelineId,
    pub(super) coarse_gather_layout: BindGroupLayoutDescriptor,
    pub(super) coarse_gather: CachedRenderPipelineId,
    pub(super) gather_layout: BindGroupLayoutDescriptor,
    pub(super) gather: CachedRenderPipelineId,
    pub(super) smooth_layers_layout: BindGroupLayoutDescriptor,
    pub(super) smooth_layers: CachedRenderPipelineId,
    /// Without and with MSAA.
    draw_lights_layouts: [BindGroupLayoutDescriptor; 2],
    draw_lights_shader: Handle<Shader>,
    /// Without and with MSAA.
    composite_layouts: [BindGroupLayoutDescriptor; 2],
    composite_shader: Handle<Shader>,
    fullscreen_shader: FullscreenShader,
    pub(super) linear_sampler: Sampler,
    pub(super) nearest_sampler: Sampler,
}

impl DepthOfFieldPipelines {
    pub(super) fn downsample(
        &self,
        kind: DownsampleKind,
    ) -> &(BindGroupLayoutDescriptor, CachedComputePipelineId) {
        &self.downsample[kind as usize]
    }

    pub(super) fn draw_lights_layout(&self, multisampled: bool) -> &BindGroupLayoutDescriptor {
        &self.draw_lights_layouts[multisampled as usize]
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
                sampled_image(),
                depth(multisampled),
                // Small image (write)
                written_image(),
                // Tiles (write)
                written_image(),
            ),
        )
        .to_vec();
        entries.extend_from_slice(&BindGroupLayoutEntries::with_indices(
            ShaderStages::COMPUTE,
            ((7, linear_sampler()),),
        ));
        if !multisampled {
            // Depth can't be read through a sampler that filters.
            entries.extend_from_slice(&BindGroupLayoutEntries::with_indices(
                ShaderStages::COMPUTE,
                ((8, sampler(SamplerBindingType::NonFiltering)),),
            ));
        }
        if kind == DownsampleKind::WithMotion {
            defs.push("MOTION_VECTORS".into());
            entries.extend_from_slice(&BindGroupLayoutEntries::with_indices(
                ShaderStages::COMPUTE,
                (
                    // Motion vectors
                    (5, image()),
                    // Small motion (write)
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
                // Small motion
                texture_2d(TextureSampleType::Uint),
                // Small image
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
                // Small image
                image(),
                // Image without lights (write)
                written_image(),
                // Lights
                storage_buffer_sized(false, None),
                // Draw arguments
                storage_buffer_sized(false, None),
                settings(),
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

    let layer_targets = || {
        [FORMAT, FORMAT, GUESSED_FORMAT]
            .map(|format| color_target(format, None))
            .to_vec()
    };
    let coarse_layout = BindGroupLayoutDescriptor::new(
        "dof_coarse_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                // Image without lights
                image(),
                // Coarse image (write)
                written_image(),
            ),
        ),
    );
    let coarse = compute_pipeline(
        &cache,
        "dof_coarse",
        &coarse_layout,
        load_embedded_asset!(assets, "coarse.wesl"),
        shader_defs(false),
    );

    let gather_shader = load_embedded_asset!(assets, "gather.wesl");
    let coarse_gather_layout = BindGroupLayoutDescriptor::new(
        "dof_coarse_gather_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                settings(),
                // Coarse image
                image(),
                // Dilated tiles
                image(),
            ),
        ),
    );
    let mut coarse_defs = shader_defs(false);
    coarse_defs.push("COARSE".into());
    let coarse_gather = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("dof_coarse_gather".into()),
        layout: vec![coarse_gather_layout.clone()],
        vertex: fullscreen_shader.to_vertex_state(),
        fragment: Some(FragmentState {
            shader: gather_shader.clone(),
            shader_defs: coarse_defs,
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
                // Coarse background
                sampled_image(),
                // Coarse foreground
                sampled_image(),
                // Coarse guess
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
            targets: layer_targets(),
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
            targets: layer_targets(),
            ..default()
        }),
        ..default()
    });

    let draw_lights_layouts = [false, true].map(|multisampled| {
        BindGroupLayoutDescriptor::new(
            "dof_draw_lights_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::VERTEX_FRAGMENT,
                (
                    settings(),
                    depth(multisampled),
                    // Foreground
                    sampled_image(),
                    linear_sampler(),
                    // Lights
                    storage_buffer_read_only_sized(false, None),
                ),
            ),
        )
    });

    let composite_layouts = [false, true].map(|multisampled| {
        let mut entries = BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                settings(),
                // The view's image
                sampled_image(),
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
        )
        .to_vec();
        if !multisampled {
            entries.extend_from_slice(&BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                ((8, sampler(SamplerBindingType::NonFiltering)),),
            ));
        }
        BindGroupLayoutDescriptor::new("dof_composite_layout", &entries)
    });

    commands.insert_resource(DepthOfFieldPipelines {
        downsample,
        dilate_layout,
        dilate,
        temporal_filter_layout,
        temporal_filter,
        find_lights_layout,
        find_lights,
        coarse_layout,
        coarse,
        coarse_gather_layout,
        coarse_gather,
        gather_layout,
        gather,
        smooth_layers_layout,
        smooth_layers,
        draw_lights_layouts,
        draw_lights_shader: load_embedded_asset!(assets, "draw_lights.wesl"),
        composite_layouts,
        composite_shader: load_embedded_asset!(assets, "composite.wesl"),
        fullscreen_shader: fullscreen_shader.clone(),
        linear_sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("dof_linear_sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        nearest_sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("dof_nearest_sampler"),
            ..default()
        }),
    });
}

/// What is drawn to the view's image.
#[derive(PartialEq, Eq, Hash, Clone, Copy)]
enum CompositeStep {
    Layers,
    Lights,
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub struct CompositePipelineKey {
    step: CompositeStep,
    multisampled: bool,
    target_format: TextureFormat,
}

impl SpecializedRenderPipeline for DepthOfFieldPipelines {
    type Key = CompositePipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        let shader_defs = shader_defs(key.multisampled);
        match key.step {
            CompositeStep::Layers => RenderPipelineDescriptor {
                label: Some("dof_composite".into()),
                layout: vec![self.composite_layout(key.multisampled).clone()],
                vertex: self.fullscreen_shader.to_vertex_state(),
                fragment: Some(FragmentState {
                    shader: self.composite_shader.clone(),
                    shader_defs,
                    targets: vec![color_target(key.target_format, None)],
                    ..default()
                }),
                ..default()
            },
            CompositeStep::Lights => {
                let add = BlendComponent {
                    src_factor: BlendFactor::One,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                };
                let add = Some(BlendState {
                    color: add,
                    alpha: add,
                });
                RenderPipelineDescriptor {
                    label: Some("dof_draw_lights".into()),
                    layout: vec![self.draw_lights_layout(key.multisampled).clone()],
                    vertex: VertexState {
                        shader: self.draw_lights_shader.clone(),
                        shader_defs: shader_defs.clone(),
                        ..default()
                    },
                    primitive: PrimitiveState {
                        topology: PrimitiveTopology::TriangleStrip,
                        ..default()
                    },
                    fragment: Some(FragmentState {
                        shader: self.draw_lights_shader.clone(),
                        shader_defs,
                        targets: vec![color_target(key.target_format, add)],
                        ..default()
                    }),
                    ..default()
                }
            }
        }
    }
}

/// The view's pipelines for `composite.wesl` and `draw_lights.wesl`.
#[derive(Component)]
pub struct CompositePipelineIds {
    pub(super) composite: CachedRenderPipelineId,
    pub(super) draw_lights: CachedRenderPipelineId,
}

pub(super) fn prepare_composite_pipelines(
    mut commands: Commands,
    cache: Res<PipelineCache>,
    pipelines: Res<DepthOfFieldPipelines>,
    mut specialized: ResMut<SpecializedRenderPipelines<DepthOfFieldPipelines>>,
    views: Query<(Entity, &ExtractedView, &Msaa), With<DepthOfFieldUniform>>,
) {
    for (entity, view, &msaa) in &views {
        let [composite, draw_lights] = [CompositeStep::Layers, CompositeStep::Lights].map(|step| {
            let key = CompositePipelineKey {
                step,
                multisampled: msaa != Msaa::Off,
                target_format: view.target_format,
            };
            specialized.specialize(&cache, &pipelines, key)
        });
        commands.entity(entity).insert(CompositePipelineIds {
            composite,
            draw_lights,
        });
    }
}
