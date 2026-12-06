use super::resource_manager::ResourceManager;
use crate::render::CORE_3D_SHADOW_MAP_FORMAT;
use bevy_asset::{load_embedded_asset, AssetServer, Handle};
use bevy_core_pipeline::{
    core_3d::CORE_3D_DEPTH_FORMAT, mip_generation::DownsampleShaders, FullscreenShader,
};
use bevy_ecs::{
    resource::Resource,
    system::{Commands, Res},
    world::World,
};
use bevy_render::{render_resource::*, renderer::RenderDevice};
use bevy_shader::{Shader, ShaderDefVal};
use bevy_utils::default;

#[derive(Resource)]
pub struct MeshletPipelines {
    clear_visibility_buffer: CachedComputePipelineId,
    clear_visibility_buffer_shadow_view: CachedComputePipelineId,
    first_instance_cull: CachedComputePipelineId,
    second_instance_cull: CachedComputePipelineId,
    first_bvh_cull: CachedComputePipelineId,
    second_bvh_cull: CachedComputePipelineId,
    first_meshlet_cull: CachedComputePipelineId,
    second_meshlet_cull: CachedComputePipelineId,
    downsample_depth_first: CachedComputePipelineId,
    downsample_depth_second: CachedComputePipelineId,
    downsample_depth_first_shadow_view: CachedComputePipelineId,
    downsample_depth_second_shadow_view: CachedComputePipelineId,
    visibility_buffer_software_raster: CachedComputePipelineId,
    visibility_buffer_software_raster_shadow_view: CachedComputePipelineId,
    visibility_buffer_hardware_raster: CachedRenderPipelineId,
    visibility_buffer_hardware_raster_shadow_view: CachedRenderPipelineId,
    visibility_buffer_hardware_raster_shadow_view_unclipped: CachedRenderPipelineId,
    first_instance_cull_octahedral: CachedComputePipelineId,
    first_bvh_cull_octahedral: CachedComputePipelineId,
    first_meshlet_cull_octahedral: CachedComputePipelineId,
    visibility_buffer_hardware_raster_shadow_view_octahedral: CachedRenderPipelineId,
    resolve_depth: CachedRenderPipelineId,
    resolve_depth_shadow_view: CachedRenderPipelineId,
    resolve_material_depth: CachedRenderPipelineId,
    remap_1d_to_2d_dispatch: Option<CachedComputePipelineId>,
    fill_counts: CachedComputePipelineId,
    pub(crate) meshlet_mesh_material: Handle<Shader>,
}

pub fn init_meshlet_pipelines(
    mut commands: Commands,
    resource_manager: Res<ResourceManager>,
    fullscreen_shader: Res<FullscreenShader>,
    downsample_shaders: Res<DownsampleShaders>,
    pipeline_cache: Res<PipelineCache>,
    asset_server: Res<AssetServer>,
    render_device: Res<RenderDevice>,
) {
    let clear_visibility_buffer_bind_group_layout = resource_manager
        .clear_visibility_buffer_bind_group_layout
        .clone();
    let clear_visibility_buffer_shadow_view_bind_group_layout = resource_manager
        .clear_visibility_buffer_shadow_view_bind_group_layout
        .clone();
    let first_instance_cull_bind_group_layout = resource_manager
        .first_instance_cull_bind_group_layout
        .clone();
    let second_instance_cull_bind_group_layout = resource_manager
        .second_instance_cull_bind_group_layout
        .clone();
    let first_bvh_cull_bind_group_layout =
        resource_manager.first_bvh_cull_bind_group_layout.clone();
    let second_bvh_cull_bind_group_layout =
        resource_manager.second_bvh_cull_bind_group_layout.clone();
    let first_meshlet_cull_bind_group_layout = resource_manager
        .first_meshlet_cull_bind_group_layout
        .clone();
    let second_meshlet_cull_bind_group_layout = resource_manager
        .second_meshlet_cull_bind_group_layout
        .clone();
    let downsample_depth_layout = resource_manager.downsample_depth_bind_group_layout.clone();
    let downsample_depth_shadow_view_layout = resource_manager
        .downsample_depth_shadow_view_bind_group_layout
        .clone();
    let visibility_buffer_raster_layout = resource_manager
        .visibility_buffer_raster_bind_group_layout
        .clone();
    let visibility_buffer_raster_shadow_view_layout = resource_manager
        .visibility_buffer_raster_shadow_view_bind_group_layout
        .clone();
    let resolve_depth_layout = resource_manager.resolve_depth_bind_group_layout.clone();
    let resolve_depth_shadow_view_layout = resource_manager
        .resolve_depth_shadow_view_bind_group_layout
        .clone();
    let resolve_material_depth_layout = resource_manager
        .resolve_material_depth_bind_group_layout
        .clone();
    let remap_1d_to_2d_dispatch_layout = resource_manager
        .remap_1d_to_2d_dispatch_bind_group_layout
        .clone();

    let downsample_depth_shader = downsample_shaders.depth.clone();
    let vertex_state = fullscreen_shader.to_vertex_state();
    let fill_counts_layout = resource_manager.fill_counts_bind_group_layout.clone();

    let clear_visibility_buffer =
        load_embedded_asset!(asset_server.as_ref(), "clear_visibility_buffer.wesl");
    let cull_instances = load_embedded_asset!(asset_server.as_ref(), "cull_instances.wesl");
    let cull_bvh = load_embedded_asset!(asset_server.as_ref(), "cull_bvh.wesl");
    let cull_clusters = load_embedded_asset!(asset_server.as_ref(), "cull_clusters.wesl");
    let visibility_buffer_software_raster = load_embedded_asset!(
        asset_server.as_ref(),
        "visibility_buffer_software_raster.wesl"
    );
    let visibility_buffer_hardware_raster = load_embedded_asset!(
        asset_server.as_ref(),
        "visibility_buffer_hardware_raster.wesl"
    );
    let resolve_render_targets =
        load_embedded_asset!(asset_server.as_ref(), "resolve_render_targets.wesl");
    let remap_1d_to_2d_dispatch =
        load_embedded_asset!(asset_server.as_ref(), "remap_1d_to_2d_dispatch.wesl");
    let fill_counts = load_embedded_asset!(asset_server.as_ref(), "fill_counts.wesl");
    let meshlet_mesh_material =
        load_embedded_asset!(asset_server.as_ref(), "meshlet_mesh_material.wesl");

    // Point light shadow views clip each draw to an octant, which needs either clip distances or
    // a discard in the fragment shader.
    let mut octahedral_vertex_shader_defs: Vec<ShaderDefVal> = vec![
        "MESHLET_VISIBILITY_BUFFER_RASTER_PASS".into(),
        "OCTAHEDRAL_SHADOW_MAP".into(),
    ];
    let mut octahedral_fragment_shader_defs = octahedral_vertex_shader_defs.clone();
    if render_device
        .features()
        .contains(WgpuFeatures::CLIP_DISTANCES)
    {
        octahedral_vertex_shader_defs.push("OCTAHEDRAL_SHADOW_MAP_CLIP_DISTANCES".into());
    } else {
        octahedral_vertex_shader_defs.push("OCTAHEDRAL_SHADOW_MAP_CLIP_EMULATION".into());
        octahedral_fragment_shader_defs.push("OCTAHEDRAL_SHADOW_MAP_CLIP_EMULATION".into());
    }

    commands.insert_resource(MeshletPipelines {
        clear_visibility_buffer: pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("meshlet_clear_visibility_buffer_pipeline".into()),
            layout: vec![clear_visibility_buffer_bind_group_layout],
            immediate_size: 8,
            shader: clear_visibility_buffer.clone(),
            shader_defs: vec!["MESHLET_VISIBILITY_BUFFER_RASTER_PASS_OUTPUT".into()],
            ..default()
        }),

        clear_visibility_buffer_shadow_view: pipeline_cache.queue_compute_pipeline(
            ComputePipelineDescriptor {
                label: Some("meshlet_clear_visibility_buffer_shadow_view_pipeline".into()),
                layout: vec![clear_visibility_buffer_shadow_view_bind_group_layout],
                immediate_size: 8,
                shader: clear_visibility_buffer,
                ..default()
            },
        ),

        first_instance_cull: pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("meshlet_first_instance_cull_pipeline".into()),
            layout: vec![first_instance_cull_bind_group_layout.clone()],
            immediate_size: 4,
            shader: cull_instances.clone(),
            shader_defs: vec![
                "MESHLET_INSTANCE_CULLING_PASS".into(),
                "MESHLET_FIRST_CULLING_PASS".into(),
            ],
            ..default()
        }),

        second_instance_cull: pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("meshlet_second_instance_cull_pipeline".into()),
            layout: vec![second_instance_cull_bind_group_layout.clone()],
            immediate_size: 4,
            shader: cull_instances.clone(),
            shader_defs: vec![
                "MESHLET_INSTANCE_CULLING_PASS".into(),
                "MESHLET_SECOND_CULLING_PASS".into(),
            ],
            ..default()
        }),

        first_bvh_cull: pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("meshlet_first_bvh_cull_pipeline".into()),
            layout: vec![first_bvh_cull_bind_group_layout.clone()],
            immediate_size: 8,
            shader: cull_bvh.clone(),
            shader_defs: vec![
                "MESHLET_BVH_CULLING_PASS".into(),
                "MESHLET_FIRST_CULLING_PASS".into(),
            ],
            ..default()
        }),

        second_bvh_cull: pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("meshlet_second_bvh_cull_pipeline".into()),
            layout: vec![second_bvh_cull_bind_group_layout.clone()],
            immediate_size: 8,
            shader: cull_bvh.clone(),
            shader_defs: vec![
                "MESHLET_BVH_CULLING_PASS".into(),
                "MESHLET_SECOND_CULLING_PASS".into(),
            ],
            ..default()
        }),

        first_meshlet_cull: pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("meshlet_first_meshlet_cull_pipeline".into()),
            layout: vec![first_meshlet_cull_bind_group_layout.clone()],
            immediate_size: 4,
            shader: cull_clusters.clone(),
            shader_defs: vec![
                "MESHLET_CLUSTER_CULLING_PASS".into(),
                "MESHLET_FIRST_CULLING_PASS".into(),
            ],
            ..default()
        }),

        second_meshlet_cull: pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("meshlet_second_meshlet_cull_pipeline".into()),
            layout: vec![second_meshlet_cull_bind_group_layout.clone()],
            immediate_size: 4,
            shader: cull_clusters.clone(),
            shader_defs: vec![
                "MESHLET_CLUSTER_CULLING_PASS".into(),
                "MESHLET_SECOND_CULLING_PASS".into(),
            ],
            ..default()
        }),

        first_instance_cull_octahedral: pipeline_cache.queue_compute_pipeline(
            ComputePipelineDescriptor {
                label: Some("meshlet_first_instance_cull_octahedral_pipeline".into()),
                layout: vec![first_instance_cull_bind_group_layout],
                immediate_size: 4,
                shader: cull_instances,
                shader_defs: vec![
                    "MESHLET_INSTANCE_CULLING_PASS".into(),
                    "MESHLET_FIRST_CULLING_PASS".into(),
                    "OCTAHEDRAL_SHADOW_MAP".into(),
                ],
                ..default()
            },
        ),

        first_bvh_cull_octahedral: pipeline_cache.queue_compute_pipeline(
            ComputePipelineDescriptor {
                label: Some("meshlet_first_bvh_cull_octahedral_pipeline".into()),
                layout: vec![first_bvh_cull_bind_group_layout],
                immediate_size: 8,
                shader: cull_bvh,
                shader_defs: vec![
                    "MESHLET_BVH_CULLING_PASS".into(),
                    "MESHLET_FIRST_CULLING_PASS".into(),
                    "OCTAHEDRAL_SHADOW_MAP".into(),
                ],
                ..default()
            },
        ),

        first_meshlet_cull_octahedral: pipeline_cache.queue_compute_pipeline(
            ComputePipelineDescriptor {
                label: Some("meshlet_first_meshlet_cull_octahedral_pipeline".into()),
                layout: vec![first_meshlet_cull_bind_group_layout],
                immediate_size: 4,
                shader: cull_clusters,
                shader_defs: vec![
                    "MESHLET_CLUSTER_CULLING_PASS".into(),
                    "MESHLET_FIRST_CULLING_PASS".into(),
                    "OCTAHEDRAL_SHADOW_MAP".into(),
                ],
                ..default()
            },
        ),

        downsample_depth_first: pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("meshlet_downsample_depth_first_pipeline".into()),
            layout: vec![downsample_depth_layout.clone()],
            immediate_size: 4,
            shader: downsample_depth_shader.clone(),
            shader_defs: vec![
                "MESHLET_VISIBILITY_BUFFER_RASTER_PASS_OUTPUT".into(),
                "MESHLET".into(),
            ],
            entry_point: Some("downsample_depth_first".into()),
            ..default()
        }),

        downsample_depth_second: pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("meshlet_downsample_depth_second_pipeline".into()),
            layout: vec![downsample_depth_layout.clone()],
            immediate_size: 4,
            shader: downsample_depth_shader.clone(),
            shader_defs: vec![
                "MESHLET_VISIBILITY_BUFFER_RASTER_PASS_OUTPUT".into(),
                "MESHLET".into(),
            ],
            entry_point: Some("downsample_depth_second".into()),
            ..default()
        }),

        downsample_depth_first_shadow_view: pipeline_cache.queue_compute_pipeline(
            ComputePipelineDescriptor {
                label: Some("meshlet_downsample_depth_first_pipeline".into()),
                layout: vec![downsample_depth_shadow_view_layout.clone()],
                immediate_size: 4,
                shader: downsample_depth_shader.clone(),
                shader_defs: vec!["MESHLET".into()],
                entry_point: Some("downsample_depth_first".into()),
                ..default()
            },
        ),

        downsample_depth_second_shadow_view: pipeline_cache.queue_compute_pipeline(
            ComputePipelineDescriptor {
                label: Some("meshlet_downsample_depth_second_pipeline".into()),
                layout: vec![downsample_depth_shadow_view_layout],
                immediate_size: 4,
                shader: downsample_depth_shader,
                shader_defs: vec!["MESHLET".into()],
                entry_point: Some("downsample_depth_second".into()),
                zero_initialize_workgroup_memory: false,
                constants: vec![],
            },
        ),

        visibility_buffer_software_raster: pipeline_cache.queue_compute_pipeline(
            ComputePipelineDescriptor {
                label: Some("meshlet_visibility_buffer_software_raster_pipeline".into()),
                layout: vec![visibility_buffer_raster_layout.clone()],
                immediate_size: 0,
                shader: visibility_buffer_software_raster.clone(),
                shader_defs: vec![
                    "MESHLET_VISIBILITY_BUFFER_RASTER_PASS".into(),
                    "MESHLET_VISIBILITY_BUFFER_RASTER_PASS_OUTPUT".into(),
                    if remap_1d_to_2d_dispatch_layout.is_some() {
                        "MESHLET_2D_DISPATCH"
                    } else {
                        ""
                    }
                    .into(),
                ],
                ..default()
            },
        ),

        visibility_buffer_software_raster_shadow_view: pipeline_cache.queue_compute_pipeline(
            ComputePipelineDescriptor {
                label: Some(
                    "meshlet_visibility_buffer_software_raster_shadow_view_pipeline".into(),
                ),
                layout: vec![visibility_buffer_raster_shadow_view_layout.clone()],
                immediate_size: 0,
                shader: visibility_buffer_software_raster,
                shader_defs: vec![
                    "MESHLET_VISIBILITY_BUFFER_RASTER_PASS".into(),
                    if remap_1d_to_2d_dispatch_layout.is_some() {
                        "MESHLET_2D_DISPATCH"
                    } else {
                        ""
                    }
                    .into(),
                ],
                ..default()
            },
        ),

        visibility_buffer_hardware_raster: pipeline_cache.queue_render_pipeline(
            RenderPipelineDescriptor {
                label: Some("meshlet_visibility_buffer_hardware_raster_pipeline".into()),
                layout: vec![visibility_buffer_raster_layout.clone()],
                immediate_size: 4,
                vertex: VertexState {
                    shader: visibility_buffer_hardware_raster.clone(),
                    shader_defs: vec![
                        "MESHLET_VISIBILITY_BUFFER_RASTER_PASS".into(),
                        "MESHLET_VISIBILITY_BUFFER_RASTER_PASS_OUTPUT".into(),
                    ],
                    ..default()
                },
                fragment: Some(FragmentState {
                    shader: visibility_buffer_hardware_raster.clone(),
                    shader_defs: vec![
                        "MESHLET_VISIBILITY_BUFFER_RASTER_PASS".into(),
                        "MESHLET_VISIBILITY_BUFFER_RASTER_PASS_OUTPUT".into(),
                    ],
                    targets: vec![Some(ColorTargetState {
                        format: TextureFormat::R8Uint,
                        blend: None,
                        write_mask: ColorWrites::empty(),
                    })],
                    ..default()
                }),
                ..default()
            },
        ),

        visibility_buffer_hardware_raster_shadow_view: pipeline_cache.queue_render_pipeline(
            RenderPipelineDescriptor {
                label: Some(
                    "meshlet_visibility_buffer_hardware_raster_shadow_view_pipeline".into(),
                ),
                layout: vec![visibility_buffer_raster_shadow_view_layout.clone()],
                immediate_size: 4,
                vertex: VertexState {
                    shader: visibility_buffer_hardware_raster.clone(),
                    shader_defs: vec!["MESHLET_VISIBILITY_BUFFER_RASTER_PASS".into()],
                    ..default()
                },
                fragment: Some(FragmentState {
                    shader: visibility_buffer_hardware_raster.clone(),
                    shader_defs: vec!["MESHLET_VISIBILITY_BUFFER_RASTER_PASS".into()],
                    targets: vec![Some(ColorTargetState {
                        format: TextureFormat::R8Uint,
                        blend: None,
                        write_mask: ColorWrites::empty(),
                    })],
                    ..default()
                }),
                ..default()
            },
        ),

        visibility_buffer_hardware_raster_shadow_view_unclipped: pipeline_cache
            .queue_render_pipeline(RenderPipelineDescriptor {
                label: Some(
                    "meshlet_visibility_buffer_hardware_raster_shadow_view_unclipped_pipeline"
                        .into(),
                ),
                layout: vec![visibility_buffer_raster_shadow_view_layout.clone()],
                immediate_size: 4,
                vertex: VertexState {
                    shader: visibility_buffer_hardware_raster.clone(),
                    shader_defs: vec!["MESHLET_VISIBILITY_BUFFER_RASTER_PASS".into()],
                    ..default()
                },
                fragment: Some(FragmentState {
                    shader: visibility_buffer_hardware_raster.clone(),
                    shader_defs: vec!["MESHLET_VISIBILITY_BUFFER_RASTER_PASS".into()],
                    targets: vec![Some(ColorTargetState {
                        format: TextureFormat::R8Uint,
                        blend: None,
                        write_mask: ColorWrites::empty(),
                    })],
                    ..default()
                }),
                ..default()
            }),

        visibility_buffer_hardware_raster_shadow_view_octahedral: pipeline_cache
            .queue_render_pipeline(RenderPipelineDescriptor {
                label: Some(
                    "meshlet_visibility_buffer_hardware_raster_shadow_view_octahedral_pipeline"
                        .into(),
                ),
                layout: vec![visibility_buffer_raster_shadow_view_layout],
                immediate_size: 4,
                vertex: VertexState {
                    shader: visibility_buffer_hardware_raster.clone(),
                    shader_defs: octahedral_vertex_shader_defs,
                    ..default()
                },
                fragment: Some(FragmentState {
                    shader: visibility_buffer_hardware_raster,
                    shader_defs: octahedral_fragment_shader_defs,
                    targets: vec![Some(ColorTargetState {
                        format: TextureFormat::R8Uint,
                        blend: None,
                        write_mask: ColorWrites::empty(),
                    })],
                    ..default()
                }),
                ..default()
            }),

        resolve_depth: pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("meshlet_resolve_depth_pipeline".into()),
            layout: vec![resolve_depth_layout],
            vertex: vertex_state.clone(),
            depth_stencil: Some(DepthStencilState {
                format: CORE_3D_DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Always),
                stencil: StencilState::default(),
                bias: DepthBiasState::default(),
            }),
            fragment: Some(FragmentState {
                shader: resolve_render_targets.clone(),
                shader_defs: vec!["MESHLET_VISIBILITY_BUFFER_RASTER_PASS_OUTPUT".into()],
                entry_point: Some("resolve_depth".into()),
                ..default()
            }),
            ..default()
        }),

        resolve_depth_shadow_view: pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("meshlet_resolve_depth_pipeline".into()),
            layout: vec![resolve_depth_shadow_view_layout],
            vertex: vertex_state.clone(),
            depth_stencil: Some(DepthStencilState {
                format: CORE_3D_SHADOW_MAP_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Always),
                stencil: StencilState::default(),
                bias: DepthBiasState::default(),
            }),
            fragment: Some(FragmentState {
                shader: resolve_render_targets.clone(),
                entry_point: Some("resolve_depth".into()),
                ..default()
            }),
            ..default()
        }),

        resolve_material_depth: pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("meshlet_resolve_material_depth_pipeline".into()),
            layout: vec![resolve_material_depth_layout],
            vertex: vertex_state,
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: TextureFormat::Depth16Unorm,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Always),
                stencil: StencilState::default(),
                bias: DepthBiasState::default(),
            }),
            fragment: Some(FragmentState {
                shader: resolve_render_targets,
                shader_defs: vec!["MESHLET_VISIBILITY_BUFFER_RASTER_PASS_OUTPUT".into()],
                entry_point: Some("resolve_material_depth".into()),
                targets: vec![],
                constants: vec![],
            }),
            ..default()
        }),

        fill_counts: pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("meshlet_fill_counts_pipeline".into()),
            layout: vec![fill_counts_layout],
            shader: fill_counts,
            shader_defs: vec![if remap_1d_to_2d_dispatch_layout.is_some() {
                "MESHLET_2D_DISPATCH"
            } else {
                ""
            }
            .into()],
            ..default()
        }),

        remap_1d_to_2d_dispatch: remap_1d_to_2d_dispatch_layout.map(|layout| {
            pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
                label: Some("meshlet_remap_1d_to_2d_dispatch_pipeline".into()),
                layout: vec![layout],
                immediate_size: 4,
                shader: remap_1d_to_2d_dispatch,
                ..default()
            })
        }),

        meshlet_mesh_material,
    });
}

impl MeshletPipelines {
    pub fn get(
        world: &World,
    ) -> Option<(
        &ComputePipeline,
        &ComputePipeline,
        &ComputePipeline,
        &ComputePipeline,
        &ComputePipeline,
        &ComputePipeline,
        &ComputePipeline,
        &ComputePipeline,
        &ComputePipeline,
        &ComputePipeline,
        &ComputePipeline,
        &ComputePipeline,
        &ComputePipeline,
        &ComputePipeline,
        &RenderPipeline,
        &RenderPipeline,
        &RenderPipeline,
        &RenderPipeline,
        &RenderPipeline,
        &RenderPipeline,
        Option<&ComputePipeline>,
        &ComputePipeline,
        MeshletOctahedralPipelines<'_>,
    )> {
        let pipeline_cache = world.get_resource::<PipelineCache>()?;
        let pipeline = world.get_resource::<Self>()?;
        Some((
            pipeline_cache.get_compute_pipeline(pipeline.clear_visibility_buffer)?,
            pipeline_cache.get_compute_pipeline(pipeline.clear_visibility_buffer_shadow_view)?,
            pipeline_cache.get_compute_pipeline(pipeline.first_instance_cull)?,
            pipeline_cache.get_compute_pipeline(pipeline.second_instance_cull)?,
            pipeline_cache.get_compute_pipeline(pipeline.first_bvh_cull)?,
            pipeline_cache.get_compute_pipeline(pipeline.second_bvh_cull)?,
            pipeline_cache.get_compute_pipeline(pipeline.first_meshlet_cull)?,
            pipeline_cache.get_compute_pipeline(pipeline.second_meshlet_cull)?,
            pipeline_cache.get_compute_pipeline(pipeline.downsample_depth_first)?,
            pipeline_cache.get_compute_pipeline(pipeline.downsample_depth_second)?,
            pipeline_cache.get_compute_pipeline(pipeline.downsample_depth_first_shadow_view)?,
            pipeline_cache.get_compute_pipeline(pipeline.downsample_depth_second_shadow_view)?,
            pipeline_cache.get_compute_pipeline(pipeline.visibility_buffer_software_raster)?,
            pipeline_cache
                .get_compute_pipeline(pipeline.visibility_buffer_software_raster_shadow_view)?,
            pipeline_cache.get_render_pipeline(pipeline.visibility_buffer_hardware_raster)?,
            pipeline_cache
                .get_render_pipeline(pipeline.visibility_buffer_hardware_raster_shadow_view)?,
            pipeline_cache.get_render_pipeline(
                pipeline.visibility_buffer_hardware_raster_shadow_view_unclipped,
            )?,
            pipeline_cache.get_render_pipeline(pipeline.resolve_depth)?,
            pipeline_cache.get_render_pipeline(pipeline.resolve_depth_shadow_view)?,
            pipeline_cache.get_render_pipeline(pipeline.resolve_material_depth)?,
            match pipeline.remap_1d_to_2d_dispatch {
                Some(id) => Some(pipeline_cache.get_compute_pipeline(id)?),
                None => None,
            },
            pipeline_cache.get_compute_pipeline(pipeline.fill_counts)?,
            MeshletOctahedralPipelines {
                first_instance_cull: pipeline_cache
                    .get_compute_pipeline(pipeline.first_instance_cull_octahedral)?,
                first_bvh_cull: pipeline_cache
                    .get_compute_pipeline(pipeline.first_bvh_cull_octahedral)?,
                first_meshlet_cull: pipeline_cache
                    .get_compute_pipeline(pipeline.first_meshlet_cull_octahedral)?,
                hardware_raster: pipeline_cache.get_render_pipeline(
                    pipeline.visibility_buffer_hardware_raster_shadow_view_octahedral,
                )?,
            },
        ))
    }
}

/// The pipelines used to rasterize point light shadow maps, which use an
/// octahedral projection.
pub struct MeshletOctahedralPipelines<'a> {
    pub first_instance_cull: &'a ComputePipeline,
    pub first_bvh_cull: &'a ComputePipeline,
    pub first_meshlet_cull: &'a ComputePipeline,
    pub hardware_raster: &'a RenderPipeline,
}
