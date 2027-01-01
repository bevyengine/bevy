use super::{
    resources::{FORMAT, GUESSED_FORMAT, TILE_SIZE},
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

#[derive(Resource)]
pub struct DepthOfFieldPipelines {
    downsample: [(BindGroupLayoutDescriptor, CachedComputePipelineId); 2],
    pub(super) dilate_layout: BindGroupLayoutDescriptor,
    pub(super) dilate: CachedComputePipelineId,
    pub(super) temporal_filter_layout: BindGroupLayoutDescriptor,
    pub(super) temporal_filter: CachedComputePipelineId,
    pub(super) find_lights_layout: BindGroupLayoutDescriptor,
    pub(super) find_lights: CachedComputePipelineId,
    pub(super) gather_layout: BindGroupLayoutDescriptor,
    pub(super) gather: CachedRenderPipelineId,
    pub(super) smooth_layers_layout: BindGroupLayoutDescriptor,
    pub(super) smooth_layers: CachedRenderPipelineId,
    draw_lights_layouts: [BindGroupLayoutDescriptor; 2],
    draw_lights_shader: Handle<Shader>,
    composite_layouts: [BindGroupLayoutDescriptor; 2],
    composite_shader: Handle<Shader>,
    fullscreen_shader: FullscreenShader,
    pub(super) linear_sampler: Sampler,
    pub(super) nearest_sampler: Sampler,
}

impl DepthOfFieldPipelines {
    pub(super) fn downsample(
        &self,
        multisampled: bool,
    ) -> &(BindGroupLayoutDescriptor, CachedComputePipelineId) {
        &self.downsample[multisampled as usize]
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
    // Depth textures don't support filtering samplers.
    let nearest_sampler = || sampler(SamplerBindingType::NonFiltering);
    let depth = |multisampled| {
        if multisampled {
            texture_depth_2d_multisampled()
        } else {
            texture_depth_2d()
        }
    };

    let downsample_shader = load_embedded_asset!(assets, "downsample.wesl");
    let downsample = [false, true].map(|multisampled| {
        let layout = BindGroupLayoutDescriptor::new(
            "dof_downsample_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::COMPUTE,
                (
                    settings(),
                    sampled_image(),
                    depth(multisampled),
                    written_image(),
                    written_image(),
                    linear_sampler(),
                    nearest_sampler(),
                ),
            ),
        );
        let pipeline = compute_pipeline(
            &cache,
            "dof_downsample",
            &layout,
            downsample_shader.clone(),
            shader_defs(multisampled),
        );
        (layout, pipeline)
    });

    let dilate_layout = BindGroupLayoutDescriptor::new(
        "dof_dilate_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (settings(), image(), written_image()),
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
                image(),
                image(),
                sampled_image(),
                linear_sampler(),
                written_image(),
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
                image(),
                written_image(),
                storage_buffer_sized(false, None),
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
    let gather_layout = BindGroupLayoutDescriptor::new(
        "dof_gather_layout",
        &BindGroupLayoutEntries::sequential(ShaderStages::FRAGMENT, (settings(), image(), image())),
    );
    let gather = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("dof_gather".into()),
        layout: vec![gather_layout.clone()],
        vertex: fullscreen_shader.to_vertex_state(),
        fragment: Some(FragmentState {
            shader: load_embedded_asset!(assets, "gather.wesl"),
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
            (image(), image(), image(), image()),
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
                    sampled_image(),
                    linear_sampler(),
                    storage_buffer_read_only_sized(false, None),
                ),
            ),
        )
    });

    let composite_layouts = [false, true].map(|multisampled| {
        BindGroupLayoutDescriptor::new(
            "dof_composite_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    settings(),
                    sampled_image(),
                    depth(multisampled),
                    image(),
                    sampled_image(),
                    sampled_image(),
                    sampled_image(),
                    linear_sampler(),
                    nearest_sampler(),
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
