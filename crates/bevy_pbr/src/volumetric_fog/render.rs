//! Rendering of fog volumes.

use core::array;

use bevy_asset::{load_embedded_asset, AssetId, AssetServer, Handle};
use bevy_camera::{
    visibility::{InheritedVisibility, RenderLayers},
    Camera3d, MainPassResolutionOverride, Viewport,
};
use bevy_color::ColorToComponents as _;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::With,
    resource::Resource,
    system::{Commands, Local, Query, Res, ResMut},
};
use bevy_image::Image;
use bevy_light::{cluster::GlobalClusterSettings, FogVolume, VolumetricFog, VolumetricLight};
use bevy_math::{vec4, Affine3A, Mat4, Vec3, Vec3A, Vec4};
use bevy_mesh::{Mesh, MeshVertexBufferLayoutRef};
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    mesh::{allocator::MeshAllocator, RenderMesh, RenderMeshBufferInfo},
    render_asset::RenderAssets,
    render_resource::{
        binding_types::{
            sampler, texture_3d, texture_depth_2d, texture_depth_2d_multisampled, uniform_buffer,
        },
        BindGroupLayoutDescriptor, BindGroupLayoutEntries, BindingResource, BlendComponent,
        BlendFactor, BlendOperation, BlendState, CachedRenderPipelineId, ColorTargetState,
        ColorWrites, DynamicBindGroupEntries, DynamicUniformBuffer, Face, FragmentState, LoadOp,
        Operations, PipelineCache, PrimitiveState, RenderPassColorAttachment, RenderPassDescriptor,
        RenderPipelineDescriptor, SamplerBindingType, ShaderSize, ShaderStages, ShaderType,
        SpecializedRenderPipeline, SpecializedRenderPipelines, StoreOp, TextureFormat,
        TextureSampleType, TextureUsages, VertexState,
    },
    renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
    sync_world::RenderEntity,
    texture::GpuImage,
    view::{ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget},
    Extract,
};
use bevy_shader::Shader;
use bevy_transform::components::GlobalTransform;
use bevy_utils::prelude::default;
use bitflags::bitflags;

use crate::{
    ExtractedPointLight, MeshPipelineViewLayoutKey, MeshPipelineViewLayouts, MeshViewBindGroup,
    ViewKeyCache,
};

use super::FogAssets;

bitflags! {
    /// Flags that describe the bind group layout used to render volumetric fog.
    #[derive(Clone, Copy, PartialEq)]
    struct VolumetricFogBindGroupLayoutKey: u8 {
        /// The framebuffer is multisampled.
        const MULTISAMPLED = 0x1;
        /// The volumetric fog has a 3D voxel density texture.
        const DENSITY_TEXTURE = 0x2;
    }
}

/// The total number of bind group layouts.
///
/// This is the total number of combinations of all
/// [`VolumetricFogBindGroupLayoutKey`] flags.
const VOLUMETRIC_FOG_BIND_GROUP_LAYOUT_COUNT: usize =
    VolumetricFogBindGroupLayoutKey::all().bits() as usize + 1;

/// A matrix that converts from local 1×1×1 space to UVW 3D density texture
/// space.
static UVW_FROM_LOCAL: Mat4 = Mat4::from_cols(
    vec4(1.0, 0.0, 0.0, 0.0),
    vec4(0.0, 1.0, 0.0, 0.0),
    vec4(0.0, 0.0, 1.0, 0.0),
    vec4(0.5, 0.5, 0.5, 1.0),
);

/// The GPU pipeline for the volumetric fog postprocessing effect.
#[derive(Resource)]
pub struct VolumetricFogPipeline {
    /// A reference to the shared set of mesh pipeline view layouts.
    mesh_view_layouts: MeshPipelineViewLayouts,

    /// All bind group layouts.
    ///
    /// Since there aren't too many of these, we precompile them all.
    volumetric_view_bind_group_layouts:
        [BindGroupLayoutDescriptor; VOLUMETRIC_FOG_BIND_GROUP_LAYOUT_COUNT],

    // The shader asset handle.
    shader: Handle<Shader>,
}

/// The two render pipelines that we use for fog volumes: one for when a 3D
/// density texture is present and one for when it isn't.
#[derive(Component)]
pub struct ViewVolumetricFogPipelines {
    /// The render pipeline that we use when no density texture is present, and
    /// the density distribution is uniform.
    pub textureless: CachedRenderPipelineId,
    /// The render pipeline that we use when a density texture is present.
    pub textured: CachedRenderPipelineId,
}

/// Identifies a single specialization of the volumetric fog shader.
#[derive(PartialEq, Eq, Hash, Clone)]
pub struct VolumetricFogPipelineKey {
    /// The layout of the view, which is needed for the raymarching.
    mesh_pipeline_view_key: MeshPipelineViewLayoutKey,

    /// The vertex buffer layout of the primitive.
    ///
    /// Both planes (used when the camera is inside the fog volume) and cubes
    /// (used when the camera is outside the fog volume) use identical vertex
    /// buffer layouts, so we only need one of them.
    vertex_buffer_layout: MeshVertexBufferLayoutRef,

    /// Texture format of the view target
    target_format: TextureFormat,

    /// The volumetric fog has a 3D voxel density texture.
    has_density_texture: bool,
}

// NOTE: These must match the bit flags in `volumetric_fog.wesl`!
bitflags! {
    /// Flags stored in [`VolumetricFogUniform::flags`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    #[repr(transparent)]
    struct VolumetricFogFlags: u32 {
        /// At least one volumetric shadow-casting point light intersects this view's layers.
        const VOLUMETRIC_POINT_LIGHTS = 1 << 0;
        /// At least one volumetric shadow-casting spot light intersects this view's layers.
        const VOLUMETRIC_SPOT_LIGHTS = 1 << 1;
    }
}

/// Accumulates active volumetric shadow-casting point and spot lights (and their
/// [`RenderLayers`] for CPU clustering) so each view can cheaply test whether its
/// volumetric fog pass needs to inspect clustered lights.
struct VolumetricClusteredLightLayers {
    point_lights: RenderLayers,
    spot_lights: RenderLayers,
    any_point_lights: bool,
    any_spot_lights: bool,
}

impl VolumetricClusteredLightLayers {
    const fn none() -> Self {
        Self {
            point_lights: RenderLayers::none(),
            spot_lights: RenderLayers::none(),
            any_point_lights: false,
            any_spot_lights: false,
        }
    }

    fn from_extracted_lights<'a>(
        lights: impl IntoIterator<Item = (&'a ExtractedPointLight, Option<&'a RenderLayers>)>,
    ) -> Self {
        let mut layers = Self::none();
        for (light, maybe_layers) in lights {
            if light.volumetric && light.shadow_maps_enabled {
                let light_layers = maybe_layers.unwrap_or_default();
                if light.spot_light_angles.is_some() {
                    layers.any_spot_lights = true;
                    layers.spot_lights = layers.spot_lights.union(light_layers);
                } else {
                    layers.any_point_lights = true;
                    layers.point_lights = layers.point_lights.union(light_layers);
                }
            }
        }
        layers
    }

    fn flags_for_view(
        &self,
        view_layers: &RenderLayers,
        gpu_clustering: bool,
    ) -> VolumetricFogFlags {
        // GPU clustering inserts all clustered lights into every view's clusters regardless
        // of `RenderLayers`, while CPU clustering filters per view layer.
        let has_point = if gpu_clustering {
            self.any_point_lights
        } else {
            self.point_lights.intersects(view_layers)
        };
        let has_spot = if gpu_clustering {
            self.any_spot_lights
        } else {
            self.spot_lights.intersects(view_layers)
        };

        let mut flags = VolumetricFogFlags::empty();
        if has_point {
            flags |= VolumetricFogFlags::VOLUMETRIC_POINT_LIGHTS;
        }
        if has_spot {
            flags |= VolumetricFogFlags::VOLUMETRIC_SPOT_LIGHTS;
        }
        flags
    }
}

/// The same as [`VolumetricFog`] and [`FogVolume`], but formatted for
/// the GPU.
///
/// See the documentation of those structures for more information on these
/// fields.
#[derive(ShaderType)]
pub struct VolumetricFogUniform {
    clip_from_local: Mat4,

    /// The transform from world space to 3D density texture UVW space.
    uvw_from_world: Mat4,

    /// View-space plane equations of the far faces of the fog volume cuboid.
    ///
    /// The vector takes the form V = (N, -N⋅Q), where N is the normal of the
    /// plane and Q is any point in it, in view space. The equation of the plane
    /// for homogeneous point P = (Px, Py, Pz, Pw) is V⋅P = 0.
    far_planes: [Vec4; 6],

    fog_color: Vec3,
    light_tint: Vec3,
    ambient_color: Vec3,
    ambient_intensity: f32,
    step_count: u32,

    /// The radius of a sphere that bounds the fog volume in view space.
    bounding_radius: f32,

    absorption: f32,
    scattering: f32,
    density: f32,
    density_texture_offset: Vec3,
    scattering_asymmetry: f32,
    light_intensity: f32,
    jitter_strength: f32,
    flags: u32,
}

// Uniform buffers on WebGL 2 require 16-byte alignment.
const _: () = assert!(VolumetricFogUniform::SHADER_SIZE.get().is_multiple_of(16));

/// Specifies the offset within the [`VolumetricFogUniformBuffer`] of the
/// [`VolumetricFogUniform`] for a specific view.
#[derive(Component, Deref, DerefMut)]
pub struct ViewVolumetricFog(Vec<ViewFogVolume>);

/// Information that the render world needs to maintain about each fog volume.
pub struct ViewFogVolume {
    /// The 3D voxel density texture for this volume, if present.
    density_texture: Option<AssetId<Image>>,
    /// The offset of this view's [`VolumetricFogUniform`] structure within the
    /// [`VolumetricFogUniformBuffer`].
    uniform_buffer_offset: u32,
    /// True if the camera is outside the fog volume; false if it's inside the
    /// fog volume.
    exterior: bool,
}

/// The GPU buffer that stores the [`VolumetricFogUniform`] data.
#[derive(Resource, Default, Deref, DerefMut)]
pub struct VolumetricFogUniformBuffer(pub DynamicUniformBuffer<VolumetricFogUniform>);

pub fn init_volumetric_fog_pipeline(
    mut commands: Commands,
    mesh_view_layouts: Res<MeshPipelineViewLayouts>,
    asset_server: Res<AssetServer>,
) {
    // Create the bind group layout entries common to all bind group
    // layouts.
    let base_bind_group_layout_entries = &BindGroupLayoutEntries::single(
        ShaderStages::VERTEX_FRAGMENT,
        // `volumetric_fog`
        uniform_buffer::<VolumetricFogUniform>(true),
    );

    // For every combination of `VolumetricFogBindGroupLayoutKey` bits,
    // create a bind group layout.
    let bind_group_layouts = array::from_fn(|bits| {
        let flags = VolumetricFogBindGroupLayoutKey::from_bits_retain(bits as u8);

        let mut bind_group_layout_entries = base_bind_group_layout_entries.to_vec();

        // `depth_texture`
        bind_group_layout_entries.extend_from_slice(&BindGroupLayoutEntries::with_indices(
            ShaderStages::FRAGMENT,
            ((
                1,
                if flags.contains(VolumetricFogBindGroupLayoutKey::MULTISAMPLED) {
                    texture_depth_2d_multisampled()
                } else {
                    texture_depth_2d()
                },
            ),),
        ));

        // `density_texture` and `density_sampler`
        if flags.contains(VolumetricFogBindGroupLayoutKey::DENSITY_TEXTURE) {
            bind_group_layout_entries.extend_from_slice(&BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                (
                    (2, texture_3d(TextureSampleType::Float { filterable: true })),
                    (3, sampler(SamplerBindingType::Filtering)),
                ),
            ));
        }

        // Create the bind group layout.
        let description = flags.bind_group_layout_description();
        BindGroupLayoutDescriptor::new(description, &bind_group_layout_entries)
    });

    commands.insert_resource(VolumetricFogPipeline {
        mesh_view_layouts: mesh_view_layouts.clone(),
        volumetric_view_bind_group_layouts: bind_group_layouts,
        shader: load_embedded_asset!(asset_server.as_ref(), "volumetric_fog.wesl"),
    });
}

/// Extracts [`VolumetricFog`], [`FogVolume`], and [`VolumetricLight`]s
/// from the main world to the render world.
pub fn extract_volumetric_fog(
    mut commands: Commands,
    view_targets: Extract<Query<(RenderEntity, &VolumetricFog)>>,
    fog_volumes: Extract<
        Query<(
            RenderEntity,
            &FogVolume,
            &GlobalTransform,
            &InheritedVisibility,
        )>,
    >,
    volumetric_lights: Extract<Query<(RenderEntity, &VolumetricLight)>>,
) {
    if volumetric_lights.is_empty() {
        // TODO: needs better way to handle clean up in render world
        for (entity, ..) in view_targets.iter() {
            commands
                .entity(entity)
                .remove::<(VolumetricFog, ViewVolumetricFogPipelines, ViewVolumetricFog)>();
        }
        for (entity, ..) in fog_volumes.iter() {
            commands.entity(entity).remove::<FogVolume>();
        }
        return;
    }

    for (entity, volumetric_fog) in view_targets.iter() {
        commands
            .get_entity(entity)
            .expect("Volumetric fog entity wasn't synced.")
            .insert(*volumetric_fog);
    }

    for (entity, fog_volume, fog_transform, visibility) in fog_volumes.iter() {
        let mut render_entity = commands
            .get_entity(entity)
            .expect("Fog volume entity wasn't synced.");
        if visibility.get() {
            render_entity.insert(((*fog_volume).clone(), *fog_transform));
        } else {
            render_entity.remove::<FogVolume>();
        }
    }

    for (entity, volumetric_light) in volumetric_lights.iter() {
        commands
            .get_entity(entity)
            .expect("Volumetric light entity wasn't synced.")
            .insert(*volumetric_light);
    }
}

pub fn volumetric_fog(
    view: ViewQuery<(
        &ExtractedCamera,
        Option<&MainPassResolutionOverride>,
        &ViewTarget,
        &ViewDepthStencilTexture,
        &ViewVolumetricFogPipelines,
        &ViewVolumetricFog,
        &MeshViewBindGroup,
        &Msaa,
    )>,
    pipeline_cache: Res<PipelineCache>,
    volumetric_lighting_pipeline: Res<VolumetricFogPipeline>,
    volumetric_lighting_uniform_buffers: Res<VolumetricFogUniformBuffer>,
    image_assets: Res<RenderAssets<GpuImage>>,
    mesh_allocator: Res<MeshAllocator>,
    fog_assets: Res<FogAssets>,
    render_meshes: Res<RenderAssets<RenderMesh>>,
    mut ctx: RenderContext,
) {
    let (
        camera,
        resolution_override,
        view_target,
        view_depth_texture,
        view_volumetric_lighting_pipelines,
        view_fog_volumes,
        view_bind_group,
        msaa,
    ) = view.into_inner();

    // Fetch the uniform buffer and binding.
    let (
        Some(textureless_pipeline),
        Some(textured_pipeline),
        Some(volumetric_lighting_uniform_buffer_binding),
    ) = (
        pipeline_cache.get_render_pipeline(view_volumetric_lighting_pipelines.textureless),
        pipeline_cache.get_render_pipeline(view_volumetric_lighting_pipelines.textured),
        volumetric_lighting_uniform_buffers.binding(),
    )
    else {
        return;
    };

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(ctx.command_encoder(), "volumetric_lighting");

    let command_encoder = ctx.command_encoder();
    command_encoder.push_debug_group("volumetric_lighting");

    for view_fog_volume in view_fog_volumes.iter() {
        let Some(depth_view) = view_depth_texture
            .attachment
            .depth_stencil_views()
            .depth_only_view()
        else {
            time_span.end(ctx.command_encoder());
            return;
        };

        // If the camera is outside the fog volume, pick the cube mesh;
        // otherwise, pick the plane mesh. In the latter case we'll be
        // effectively rendering a full-screen quad.
        let mesh_handle = if view_fog_volume.exterior {
            fog_assets.cube_mesh.clone()
        } else {
            fog_assets.plane_mesh.clone()
        };

        let Some(vertex_buffer_slice) = mesh_allocator.mesh_vertex_slice(&mesh_handle.id()) else {
            continue;
        };

        let density_image = view_fog_volume
            .density_texture
            .and_then(|density_texture| image_assets.get(density_texture));

        // Pick the right pipeline, depending on whether a density texture
        // is present or not.
        let pipeline = if density_image.is_some() {
            textured_pipeline
        } else {
            textureless_pipeline
        };

        // This should always succeed, but if the asset was unloaded don't
        // panic.
        let Some(render_mesh) = render_meshes.get(&mesh_handle) else {
            time_span.end(ctx.command_encoder());
            return;
        };

        // Create the bind group for the view.
        //
        // TODO: Cache this.

        let mut bind_group_layout_key = VolumetricFogBindGroupLayoutKey::empty();
        bind_group_layout_key.set(
            VolumetricFogBindGroupLayoutKey::MULTISAMPLED,
            !matches!(*msaa, Msaa::Off),
        );

        // Create the bind group entries. The ones relating to the density
        // texture will only be filled in if that texture is present.
        let mut bind_group_entries = DynamicBindGroupEntries::sequential((
            volumetric_lighting_uniform_buffer_binding.clone(),
            BindingResource::TextureView(depth_view),
        ));
        if let Some(density_image) = density_image {
            bind_group_layout_key.insert(VolumetricFogBindGroupLayoutKey::DENSITY_TEXTURE);
            bind_group_entries = bind_group_entries.extend_sequential((
                BindingResource::TextureView(&density_image.texture_view),
                BindingResource::Sampler(&density_image.sampler),
            ));
        }

        let volumetric_view_bind_group_layout = &volumetric_lighting_pipeline
            .volumetric_view_bind_group_layouts[bind_group_layout_key.bits() as usize];

        let volumetric_view_bind_group = ctx.render_device().create_bind_group(
            None,
            &pipeline_cache.get_bind_group_layout(volumetric_view_bind_group_layout),
            &bind_group_entries,
        );

        let render_pass_descriptor = RenderPassDescriptor {
            label: Some("volumetric lighting pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: view_target.main_texture_view(),
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        };

        let command_encoder = ctx.command_encoder();
        let mut render_pass = command_encoder.begin_render_pass(&render_pass_descriptor);

        if let Some(viewport) =
            Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override)
        {
            render_pass.set_viewport(
                viewport.physical_position.x as f32,
                viewport.physical_position.y as f32,
                viewport.physical_size.x as f32,
                viewport.physical_size.y as f32,
                viewport.depth.start,
                viewport.depth.end,
            );
        }
        render_pass.set_vertex_buffer(0, *vertex_buffer_slice.buffer.slice(..));
        render_pass.set_pipeline(pipeline);

        render_pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
        render_pass.set_bind_group(
            1,
            &volumetric_view_bind_group,
            &[view_fog_volume.uniform_buffer_offset],
        );

        // Draw elements or arrays, as appropriate.
        match &render_mesh.buffer_info {
            RenderMeshBufferInfo::Indexed {
                index_format,
                count,
            } => {
                let Some(index_buffer_slice) = mesh_allocator.mesh_index_slice(&mesh_handle.id())
                else {
                    continue;
                };

                render_pass.set_index_buffer(*index_buffer_slice.buffer.slice(..), *index_format);
                render_pass.draw_indexed(
                    index_buffer_slice.range.start..(index_buffer_slice.range.start + count),
                    vertex_buffer_slice.range.start as i32,
                    0..1,
                );
            }
            RenderMeshBufferInfo::NonIndexed => {
                render_pass.draw(vertex_buffer_slice.range, 0..1);
            }
        }
    }

    ctx.command_encoder().pop_debug_group();
    time_span.end(ctx.command_encoder());
}

impl SpecializedRenderPipeline for VolumetricFogPipeline {
    type Key = VolumetricFogPipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        // We always use hardware 2x2 filtering for sampling the shadow map; the
        // more accurate versions with percentage-closer filtering aren't worth
        // the overhead.
        let mut shader_defs = vec!["SHADOW_FILTER_METHOD_HARDWARE_2X2".into()];

        // We need a separate layout for MSAA and non-MSAA, as well as one for
        // the presence or absence of the density texture.
        let mut bind_group_layout_key = VolumetricFogBindGroupLayoutKey::empty();
        bind_group_layout_key.set(
            VolumetricFogBindGroupLayoutKey::MULTISAMPLED,
            key.mesh_pipeline_view_key
                .contains(MeshPipelineViewLayoutKey::MULTISAMPLED),
        );
        bind_group_layout_key.set(
            VolumetricFogBindGroupLayoutKey::DENSITY_TEXTURE,
            key.has_density_texture,
        );

        let volumetric_view_bind_group_layout =
            self.volumetric_view_bind_group_layouts[bind_group_layout_key.bits() as usize].clone();

        // Both the cube and plane have the same vertex layout, so we don't need
        // to distinguish between the two.
        let vertex_format = key
            .vertex_buffer_layout
            .0
            .get_layout(&[Mesh::ATTRIBUTE_POSITION.at_shader_location(0)])
            .expect("Failed to get vertex layout for volumetric fog hull");

        if key
            .mesh_pipeline_view_key
            .contains(MeshPipelineViewLayoutKey::MULTISAMPLED)
        {
            shader_defs.push("MULTISAMPLED".into());
        }

        if key
            .mesh_pipeline_view_key
            .contains(MeshPipelineViewLayoutKey::ATMOSPHERE)
        {
            shader_defs.push("ATMOSPHERE".into());
        }

        if key.has_density_texture {
            shader_defs.push("DENSITY_TEXTURE".into());
        }

        let layout = self
            .mesh_view_layouts
            .get_view_layout(key.mesh_pipeline_view_key);
        let layout = vec![
            layout.main_layout,
            volumetric_view_bind_group_layout.clone(),
        ];

        RenderPipelineDescriptor {
            label: Some("volumetric lighting pipeline".into()),
            layout,
            vertex: VertexState {
                shader: self.shader.clone(),
                shader_defs: shader_defs.clone(),
                buffers: vec![vertex_format],
                ..default()
            },
            primitive: PrimitiveState {
                cull_mode: Some(Face::Back),
                ..default()
            },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs,
                targets: vec![Some(ColorTargetState {
                    format: key.target_format,
                    // Blend on top of what's already in the framebuffer. Doing
                    // the alpha blending with the hardware blender allows us to
                    // avoid having to use intermediate render targets.
                    blend: Some(BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::OneMinusSrcAlpha,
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

/// Specializes volumetric fog pipelines for all views with that effect enabled.
pub fn prepare_volumetric_fog_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<VolumetricFogPipeline>>,
    volumetric_lighting_pipeline: Res<VolumetricFogPipeline>,
    fog_assets: Res<FogAssets>,
    view_targets: Query<(Entity, &ExtractedView), With<VolumetricFog>>,
    meshes: Res<RenderAssets<RenderMesh>>,
    view_key_cache: Res<ViewKeyCache>,
) {
    let Some(plane_mesh) = meshes.get(&fog_assets.plane_mesh) else {
        // There's an off chance that the mesh won't be prepared yet if `RenderAssetBytesPerFrame` limiting is in use.
        return;
    };

    for (entity, view) in view_targets.iter() {
        let Some(mesh_pipeline_key) = view_key_cache.get(&view.retained_view_entity) else {
            continue;
        };

        // Specialize the pipeline.
        let textureless_pipeline_key = VolumetricFogPipelineKey {
            mesh_pipeline_view_key: (*mesh_pipeline_key).into(),
            vertex_buffer_layout: plane_mesh.layout.clone(),
            target_format: view.target_format,
            has_density_texture: false,
        };
        let textureless_pipeline_id = pipelines.specialize(
            &pipeline_cache,
            &volumetric_lighting_pipeline,
            textureless_pipeline_key.clone(),
        );
        let textured_pipeline_id = pipelines.specialize(
            &pipeline_cache,
            &volumetric_lighting_pipeline,
            VolumetricFogPipelineKey {
                has_density_texture: true,
                ..textureless_pipeline_key
            },
        );

        commands.entity(entity).insert(ViewVolumetricFogPipelines {
            textureless: textureless_pipeline_id,
            textured: textured_pipeline_id,
        });
    }
}

/// A system that converts [`VolumetricFog`] into [`VolumetricFogUniform`]s.
pub fn prepare_volumetric_fog_uniforms(
    mut commands: Commands,
    mut volumetric_lighting_uniform_buffer: ResMut<VolumetricFogUniformBuffer>,
    view_targets: Query<(
        Entity,
        &ExtractedView,
        &VolumetricFog,
        Option<&RenderLayers>,
    )>,
    fog_volumes: Query<(Entity, &FogVolume, &GlobalTransform)>,
    point_lights: Query<(&ExtractedPointLight, Option<&RenderLayers>)>,
    global_cluster_settings: Option<Res<GlobalClusterSettings>>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    mut local_from_world_matrices: Local<Vec<Affine3A>>,
) {
    // Do this up front to avoid O(n^2) matrix inversion.
    local_from_world_matrices.clear();
    for (_, _, fog_transform) in fog_volumes.iter() {
        local_from_world_matrices.push(fog_transform.affine().inverse());
    }

    let uniform_count = view_targets.iter().len() * local_from_world_matrices.len();

    let Some(mut writer) =
        volumetric_lighting_uniform_buffer.get_writer(uniform_count, &render_device, &render_queue)
    else {
        return;
    };

    let gpu_clustering =
        global_cluster_settings.is_some_and(|settings| settings.gpu_clustering.is_some());
    let volumetric_clustered_light_layers = if uniform_count > 0 {
        VolumetricClusteredLightLayers::from_extracted_lights(point_lights.iter())
    } else {
        VolumetricClusteredLightLayers::none()
    };

    for (view_entity, extracted_view, volumetric_fog, maybe_view_layers) in view_targets.iter() {
        let world_from_view = extracted_view.world_from_view.affine();
        let flags = volumetric_clustered_light_layers
            .flags_for_view(maybe_view_layers.unwrap_or_default(), gpu_clustering)
            .bits();

        let mut view_fog_volumes = vec![];

        for ((_, fog_volume, _), local_from_world) in
            fog_volumes.iter().zip(local_from_world_matrices.iter())
        {
            // Calculate the transforms to and from 1×1×1 local space.
            let local_from_view = *local_from_world * world_from_view;
            let view_from_local = local_from_view.inverse();

            // Determine whether the volume reaches the near plane, and
            // calculate the clip space transform.
            let interior =
                fog_volume_reaches_near_plane(&view_from_local, &extracted_view.clip_from_view);
            let hull_clip_from_local = calculate_fog_volume_clip_from_local_transforms(
                interior,
                &extracted_view.clip_from_view,
                &view_from_local,
            );

            // Calculate the radius of the sphere that bounds the fog volume.
            let bounding_radius = view_from_local
                .transform_vector3a(Vec3A::splat(0.5))
                .length();

            // Write out our uniform.
            let uniform_buffer_offset = writer.write(&VolumetricFogUniform {
                clip_from_local: hull_clip_from_local,
                uvw_from_world: UVW_FROM_LOCAL * *local_from_world,
                far_planes: get_far_planes(&view_from_local),
                fog_color: fog_volume.fog_color.to_linear().to_vec3(),
                light_tint: fog_volume.light_tint.to_linear().to_vec3(),
                ambient_color: volumetric_fog.ambient_color.to_linear().to_vec3(),
                ambient_intensity: volumetric_fog.ambient_intensity,
                step_count: volumetric_fog.step_count,
                bounding_radius,
                absorption: fog_volume.absorption,
                scattering: fog_volume.scattering,
                density: fog_volume.density_factor,
                density_texture_offset: fog_volume.density_texture_offset,
                scattering_asymmetry: fog_volume.scattering_asymmetry,
                light_intensity: fog_volume.light_intensity,
                jitter_strength: volumetric_fog.jitter,
                flags,
            });

            view_fog_volumes.push((
                ViewFogVolume {
                    uniform_buffer_offset,
                    exterior: !interior,
                    density_texture: fog_volume.density_texture.as_ref().map(Handle::id),
                },
                fog_volume_sort_key(&view_from_local),
            ));
        }

        // Sort back to front as required for alpha blending.
        // ECS query order doesn't guarantee spatial ordering.
        view_fog_volumes.sort_by(|a, b| b.1.total_cmp(&a.1));

        let view_fog_volumes = view_fog_volumes.into_iter().map(|a| a.0).collect();

        commands
            .entity(view_entity)
            .insert(ViewVolumetricFog(view_fog_volumes));
    }
}

/// A system that marks all view depth textures as readable in shaders.
///
/// The volumetric lighting pass needs to do this, and it doesn't happen by
/// default.
pub fn prepare_view_depth_textures_for_volumetric_fog(
    mut view_targets: Query<&mut Camera3d>,
    fog_volumes: Query<&VolumetricFog>,
) {
    if fog_volumes.is_empty() {
        return;
    }

    for mut camera in view_targets.iter_mut() {
        camera.depth_texture_usages.0 |= TextureUsages::TEXTURE_BINDING.bits();
    }
}

fn get_far_planes(view_from_local: &Affine3A) -> [Vec4; 6] {
    let (mut far_planes, mut next_index) = ([Vec4::ZERO; 6], 0);

    for &local_normal in &[
        Vec3A::X,
        Vec3A::NEG_X,
        Vec3A::Y,
        Vec3A::NEG_Y,
        Vec3A::Z,
        Vec3A::NEG_Z,
    ] {
        let view_normal = view_from_local
            .transform_vector3a(local_normal)
            .normalize_or_zero();

        let view_position = view_from_local.transform_point3a(-local_normal * 0.5);
        let plane_coords = view_normal.extend(-view_normal.dot(view_position));

        far_planes[next_index] = plane_coords;
        next_index += 1;
    }

    far_planes
}

impl VolumetricFogBindGroupLayoutKey {
    /// Creates an appropriate debug description for the bind group layout with
    /// these flags.
    fn bind_group_layout_description(&self) -> String {
        if self.is_empty() {
            return "volumetric lighting view bind group layout".to_owned();
        }

        format!(
            "volumetric lighting view bind group layout ({})",
            self.iter()
                .filter_map(|flag| {
                    if flag == VolumetricFogBindGroupLayoutKey::DENSITY_TEXTURE {
                        Some("density texture")
                    } else if flag == VolumetricFogBindGroupLayoutKey::MULTISAMPLED {
                        Some("multisampled")
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

/// Returns true if any corner of the fog volume is on or in front of the near plane.
fn fog_volume_reaches_near_plane(view_from_local: &Affine3A, clip_from_view: &Mat4) -> bool {
    let clip_from_local = *clip_from_view * Mat4::from(*view_from_local);
    (0..8).any(|i| {
        let corner = Vec3::new((i & 1) as f32, (i >> 1 & 1) as f32, (i >> 2 & 1) as f32) - 0.5;
        let clip = clip_from_local * corner.extend(1.0);
        clip.z >= clip.w
    })
}

/// Calculates the farthest depth of the fog volume in view space.
fn fog_volume_sort_key(view_from_local: &Affine3A) -> f32 {
    -view_from_local.translation.z + 0.5 * view_from_local.matrix3.row(2).abs().element_sum()
}

/// Given the local transforms, returns the matrix that transforms model space
/// to clip space.
fn calculate_fog_volume_clip_from_local_transforms(
    interior: bool,
    clip_from_view: &Mat4,
    view_from_local: &Affine3A,
) -> Mat4 {
    if !interior {
        return *clip_from_view * Mat4::from(*view_from_local);
    }

    // If the camera is inside the fog volume, then we'll be rendering a full
    // screen quad. The shader will start its raymarch at the fragment depth
    // value, however, so we need to make sure that the depth of the full screen
    // quad is at the near clip plane `z_near`.
    let z_near = clip_from_view.w_axis[2];
    Mat4::from_cols(
        vec4(z_near, 0.0, 0.0, 0.0),
        vec4(0.0, z_near, 0.0, 0.0),
        vec4(0.0, 0.0, 0.0, 0.0),
        vec4(0.0, 0.0, z_near, z_near),
    )
}

#[cfg(test)]
mod tests {
    use std::f32::consts::FRAC_PI_4;

    use super::*;
    use bevy_color::LinearRgba;
    use bevy_ecs::{system::RunSystemOnce, world::World};
    use bevy_math::{proj, Quat};
    use bevy_render::MainWorld;

    #[test]
    fn fog_volume_extraction_tracks_visibility() {
        let mut render_world = World::new();
        let render_volume = render_world.spawn_empty().id();
        let render_light = render_world.spawn_empty().id();
        let mut main_world = MainWorld::default();
        main_world.spawn((RenderEntity::from(render_light), VolumetricLight));
        let volume = main_world
            .spawn((
                RenderEntity::from(render_volume),
                FogVolume::default(),
                GlobalTransform::default(),
                InheritedVisibility::VISIBLE,
            ))
            .id();
        render_world.insert_resource(main_world);

        for visibility in [
            InheritedVisibility::VISIBLE,
            InheritedVisibility::HIDDEN,
            InheritedVisibility::VISIBLE,
        ] {
            render_world
                .resource_mut::<MainWorld>()
                .entity_mut(volume)
                .insert(visibility);
            render_world
                .run_system_once(extract_volumetric_fog)
                .unwrap();
            assert_eq!(
                render_world.get::<FogVolume>(render_volume).is_some(),
                visibility.get()
            );
        }
    }

    // A rotated fog volume that doesn't reach the near plane shouldn't be treated as interior.
    #[test]
    fn orthographic_camera_outside_rotated_fog_volume() {
        let clip_from_view = proj::orthographic(-5.0, 5.0, -5.0, 5.0, 1000.0, 0.0);
        let world_from_local = Affine3A::from_rotation_translation(
            Quat::from_rotation_y(FRAC_PI_4),
            Vec3::new(1.0, 0.0, -2.0),
        );
        assert!(!fog_volume_reaches_near_plane(
            &world_from_local,
            &clip_from_view
        ));
    }

    #[test]
    fn nested_fog_volumes_ordering() {
        let inner_volume = Affine3A::from_scale_rotation_translation(
            Vec3::splat(2.0),
            Quat::IDENTITY,
            Vec3::new(0.0, 0.0, -3.0),
        );
        let outer_volume = Affine3A::from_scale_rotation_translation(
            Vec3::splat(20.0),
            Quat::IDENTITY,
            Vec3::ZERO,
        );
        let inner_volume_sort_key = fog_volume_sort_key(&inner_volume);
        let outer_volume_sort_key = fog_volume_sort_key(&outer_volume);
        assert!(outer_volume_sort_key > inner_volume_sort_key);
    }

    #[test]
    fn wide_fog_volume_ordering() {
        let wide_volume = Affine3A::from_scale_rotation_translation(
            Vec3::new(20.0, 8.0, 0.5),
            Quat::IDENTITY,
            Vec3::new(0.0, 0.0, -8.0),
        );
        let small_volume = Affine3A::from_scale_rotation_translation(
            Vec3::splat(2.5),
            Quat::IDENTITY,
            Vec3::new(0.0, 0.0, -16.0),
        );
        let wide_volume_sort_key = fog_volume_sort_key(&wide_volume);
        let small_volume_sort_key = fog_volume_sort_key(&small_volume);
        assert!(small_volume_sort_key > wide_volume_sort_key);
    }

    fn make_extracted_point_light(
        volumetric: bool,
        shadow_maps_enabled: bool,
        is_spot: bool,
    ) -> ExtractedPointLight {
        ExtractedPointLight {
            color: LinearRgba::WHITE,
            intensity: 1.0,
            range: 10.0,
            radius: 0.1,
            transform: GlobalTransform::default(),
            shadow_maps_enabled,
            contact_shadows_enabled: false,
            shadow_depth_bias: 0.0,
            shadow_normal_bias: 0.0,
            shadow_map_near_z: 0.1,
            spot_light_angles: is_spot.then_some((0.5, 0.7)),
            volumetric,
            soft_shadows_enabled: false,
            affects_lightmapped_mesh_diffuse: true,
        }
    }

    #[test]
    fn volumetric_clustered_light_layers_ignores_non_volumetric_and_unshadowed_lights() {
        let non_volumetric_point = make_extracted_point_light(false, true, false);
        let non_volumetric_spot = make_extracted_point_light(false, true, true);
        let unshadowed_volumetric_point = make_extracted_point_light(true, false, false);
        let unshadowed_volumetric_spot = make_extracted_point_light(true, false, true);

        let layers = VolumetricClusteredLightLayers::from_extracted_lights([
            (&non_volumetric_point, None),
            (&non_volumetric_spot, None),
            (&unshadowed_volumetric_point, None),
            (&unshadowed_volumetric_spot, None),
        ]);

        assert_eq!(
            layers.flags_for_view(&RenderLayers::default(), false),
            VolumetricFogFlags::empty()
        );
        assert_eq!(
            layers.flags_for_view(&RenderLayers::default(), true),
            VolumetricFogFlags::empty()
        );
    }

    #[test]
    fn volumetric_clustered_light_layers_tracks_point_spot_and_render_layers() {
        let point_layer_0 = make_extracted_point_light(true, true, false);
        let spot_layer_1 = make_extracted_point_light(true, true, true);
        let spot_layer_70 = make_extracted_point_light(true, true, true);
        let layer_1 = RenderLayers::layer(1);
        let layer_70 = RenderLayers::from_layers(&[70]);

        let layers = VolumetricClusteredLightLayers::from_extracted_lights([
            (&point_layer_0, None),
            (&spot_layer_1, Some(&layer_1)),
            (&spot_layer_70, Some(&layer_70)),
        ]);

        // CPU clustering filters clustered lights by view `RenderLayers`.
        assert_eq!(
            layers.flags_for_view(&RenderLayers::default(), false),
            VolumetricFogFlags::VOLUMETRIC_POINT_LIGHTS
        );
        assert_eq!(
            layers.flags_for_view(&layer_1, false),
            VolumetricFogFlags::VOLUMETRIC_SPOT_LIGHTS
        );
        assert_eq!(
            layers.flags_for_view(&layer_70, false),
            VolumetricFogFlags::VOLUMETRIC_SPOT_LIGHTS
        );
        assert_eq!(
            layers.flags_for_view(&RenderLayers::from_layers(&[0, 1]), false),
            VolumetricFogFlags::VOLUMETRIC_POINT_LIGHTS
                | VolumetricFogFlags::VOLUMETRIC_SPOT_LIGHTS
        );
        assert_eq!(
            layers.flags_for_view(&RenderLayers::layer(2), false),
            VolumetricFogFlags::empty()
        );
        assert_eq!(
            layers.flags_for_view(&RenderLayers::none(), false),
            VolumetricFogFlags::empty()
        );

        // GPU clustering includes every clustered light in every view regardless of `RenderLayers`.
        let both = VolumetricFogFlags::VOLUMETRIC_POINT_LIGHTS
            | VolumetricFogFlags::VOLUMETRIC_SPOT_LIGHTS;
        assert_eq!(layers.flags_for_view(&RenderLayers::layer(2), true), both);
        assert_eq!(layers.flags_for_view(&RenderLayers::none(), true), both);
    }
}
