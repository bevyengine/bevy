use crate::*;
use alloc::sync::Arc;
use bevy_asset::UntypedAssetId;
use bevy_camera::primitives::{
    face_index_to_name, CascadesFrusta, CubeMapFace, CubemapFrusta, Frustum, CUBE_MAP_FACES,
};
use bevy_camera::visibility::{
    CascadesVisibleEntities, CubemapVisibleEntities, RenderLayers, ViewVisibility,
    VisibleMeshEntities,
};
use bevy_camera::{Camera, Camera3d, RenderTarget, ShadowLodOrigin};
use bevy_color::ColorToComponents;
use bevy_core_pipeline::schedule::RootNonCameraView;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::schedule::ScheduleLabel;
use bevy_ecs::system::SystemChangeTick;
use bevy_ecs::{
    entity::{EntityHashMap, EntityHashSet},
    prelude::*,
    system::{SystemParam, SystemState},
};
use bevy_light::cascade::Cascade;
use bevy_light::cluster::assign::{calculate_cluster_factors, ClusterableObjectType};
use bevy_light::SunDisk;
use bevy_light::{
    spot_light_clip_from_view, spot_light_world_from_view, AmbientLight, CascadeShadowConfig,
    Cascades, DirectionalLight, DirectionalLightShadowMap, GlobalAmbientLight, PointLight,
    PointLightShadowMap, RectLight, ShadowFilteringMethod, SpotLight, VolumetricLight,
};
use bevy_log::warn_once;
use bevy_material::{
    key::{ErasedMaterialPipelineKey, ErasedMeshPipelineKey},
    MaterialProperties,
};
use bevy_math::{ops, proj, Mat4, UVec4, Vec3, Vec3Swizzles, Vec4, Vec4Swizzles};
use bevy_mesh::{Mesh3d, MeshVertexBufferLayoutRef};
use bevy_platform::collections::{HashMap, HashSet};
use bevy_platform::hash::FixedHasher;
use bevy_render::batching::gpu_preprocessing::{
    BuildIndirectParametersMetadata, IndirectParametersBuffers,
};
use bevy_render::camera::{DirtySpecializations, PendingQueues};
use bevy_render::diagnostic::RecordDiagnostics;
use bevy_render::erased_render_asset::ErasedRenderAssets;
use bevy_render::mesh::allocator::MeshSlabs;
use bevy_render::occlusion_culling::{
    OcclusionCulling, OcclusionCullingSubview, OcclusionCullingSubviewEntities,
};
use bevy_render::sync_world::{MainEntity, MainEntityHashMap, MainEntityHashSet, RenderEntity};
use bevy_render::view::{
    RenderExtractedShadowMapVisibleEntities, RenderShadowLodOrigin, RenderShadowMapVisibleEntities,
    RenderVisibleEntities, VisibilityExtractionSystemParam,
};
use bevy_render::{
    batching::gpu_preprocessing::{GpuPreprocessingMode, GpuPreprocessingSupport},
    camera::SortedCameras,
    mesh::allocator::MeshAllocator,
    view::{NoIndirectDrawing, RetainedViewEntity},
};
use bevy_render::{
    mesh::RenderMesh,
    render_asset::RenderAssets,
    render_phase::*,
    render_resource::*,
    renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
    texture::*,
    view::ExtractedView,
    Extract,
};
use bevy_shape::{HalfSpace, ViewFrustum};
use bevy_transform::{components::GlobalTransform, prelude::Transform};
use bevy_utils::default;
use core::{any::TypeId, hash::Hash, mem, ops::Range};
use decal::clustered::RenderClusteredDecals;
#[cfg(feature = "trace")]
use tracing::info_span;
use tracing::{error, warn};

#[derive(Component)]
#[require(PointAndSpotLightViewEntities)]
pub struct ExtractedPointLight {
    pub color: LinearRgba,
    /// luminous intensity in lumens per steradian
    pub intensity: f32,
    pub range: f32,
    pub radius: f32,
    pub transform: GlobalTransform,
    pub shadow_maps_enabled: bool,
    pub contact_shadows_enabled: bool,
    pub shadow_depth_bias: f32,
    pub shadow_normal_bias: f32,
    pub shadow_map_near_z: f32,
    pub spot_light_angles: Option<(f32, f32)>,
    pub volumetric: bool,
    pub soft_shadows_enabled: bool,
    /// whether this point light contributes diffuse light to lightmapped meshes
    pub affects_lightmapped_mesh_diffuse: bool,
}

#[derive(Component, Debug)]
pub struct ExtractedRectLight {
    pub color: LinearRgba,
    pub intensity: f32,
    pub range: f32,
    pub width: f32,
    pub height: f32,
    pub transform: GlobalTransform,
}

#[derive(Component, Debug)]
#[require(DirectionalLightViewEntities)]
pub struct ExtractedDirectionalLight {
    pub color: LinearRgba,
    pub illuminance: f32,
    pub transform: GlobalTransform,
    pub shadow_maps_enabled: bool,
    pub contact_shadows_enabled: bool,
    pub volumetric: bool,
    /// whether this directional light contributes diffuse light to lightmapped
    /// meshes
    pub affects_lightmapped_mesh_diffuse: bool,
    pub shadow_depth_bias: f32,
    pub shadow_normal_bias: f32,
    pub cascade_shadow_config: CascadeShadowConfig,
    pub cascades: EntityHashMap<Vec<Cascade>>,
    pub frusta: EntityHashMap<Vec<Frustum>>,
    pub soft_shadow_size: Option<f32>,
    /// True if this light is using two-phase occlusion culling.
    pub occlusion_culling: bool,
    pub sun_disk_angular_size: f32,
    pub sun_disk_intensity: f32,
}

// NOTE: These must match the bit flags in bevy_pbr/src/render/mesh_view_types.wesl!
bitflags::bitflags! {
    #[repr(transparent)]
    struct PointLightFlags: u32 {
        const SHADOW_MAPS_ENABLED               = 1 << 0;
        const SPOT_LIGHT_Y_NEGATIVE             = 1 << 1;
        const VOLUMETRIC                        = 1 << 2;
        const AFFECTS_LIGHTMAPPED_MESH_DIFFUSE  = 1 << 3;
        const CONTACT_SHADOWS_ENABLED           = 1 << 4;
        const SPOT_LIGHT                        = 1 << 5;
        const RECT_LIGHT                        = 1 << 6;
        const NONE                              = 0;
        const UNINITIALIZED                     = 0xFFFF;
    }
}

#[derive(Copy, Clone, ShaderType, Default, Debug)]
pub struct GpuDirectionalCascade {
    clip_from_world: Mat4,
    texel_size: f32,
    far_bound: f32,
}

#[derive(Copy, Clone, ShaderType, Default, Debug)]
pub struct GpuDirectionalLight {
    cascades: [GpuDirectionalCascade; MAX_CASCADES_PER_LIGHT],
    color: Vec4,
    dir_to_light: Vec3,
    flags: u32,
    soft_shadow_size: f32,
    shadow_depth_bias: f32,
    shadow_normal_bias: f32,
    num_cascades: u32,
    cascades_overlap_proportion: f32,
    depth_texture_base_index: u32,
    decal_index: u32,
    sun_disk_angular_size: f32,
    sun_disk_intensity: f32,
}

// NOTE: These must match the bit flags in bevy_pbr/src/render/mesh_view_types.wesl!
bitflags::bitflags! {
    #[repr(transparent)]
    struct DirectionalLightFlags: u32 {
        const SHADOW_MAPS_ENABLED               = 1 << 0;
        const VOLUMETRIC                        = 1 << 1;
        const AFFECTS_LIGHTMAPPED_MESH_DIFFUSE  = 1 << 2;
        const CONTACT_SHADOWS_ENABLED           = 1 << 3;
        const NONE                              = 0;
        const UNINITIALIZED                     = 0xFFFF;
    }
}

#[derive(Copy, Clone, ShaderType, Default, Debug)]
pub struct GpuRectLight {
    color: Vec4,
    position: Vec3,
    width: f32,
    right: Vec3,
    height: f32,
    up: Vec3,
    range: f32,
}

// NOTE: These must match the bit flags in bevy_pbr/src/render/mesh_view_types.wesl!
bitflags::bitflags! {
    #[repr(transparent)]
    struct AmbientLightFlags: u32 {
        const AFFECTS_LIGHTMAPPED_MESHES        = 1 << 0;
        const NONE                              = 0;
        const UNINITIALIZED                     = 0xFFFF;
    }
}

#[derive(Copy, Clone, Debug, ShaderType)]
pub struct GpuLights {
    directional_lights: [GpuDirectionalLight; MAX_DIRECTIONAL_LIGHTS],
    ambient_color: Vec4,
    // xyz are x/y/z cluster dimensions and w is the number of clusters
    cluster_dimensions: UVec4,
    // xy are vec2<f32>(cluster_dimensions.xy) / vec2<f32>(view.width, view.height)
    // z is cluster_dimensions.z / log(far / near)
    // w is cluster_dimensions.z * log(near) / log(far / near)
    cluster_factors: Vec4,
    n_directional_lights: u32,
    // offset from spot light's light index to spot light's shadow map index
    spot_light_shadowmap_offset: i32,
    ambient_light_flags: u32,
    // this is unused if we have access to storage buffers, in which case rect lights are clustered
    n_rect_lights: u32,
    rect_lights: [GpuRectLight; MAX_RECT_LIGHTS],
}

// NOTE: When running bevy on Adreno GPU chipsets in WebGL, any value above 1 will result in a crash
// when loading "pbr_functions.wesl" in the function apply_fog.
#[cfg(all(feature = "webgl", target_family = "wasm", not(feature = "webgpu")))]
pub const MAX_DIRECTIONAL_LIGHTS: usize = 1;
#[cfg(any(
    not(feature = "webgl"),
    not(target_family = "wasm"),
    feature = "webgpu"
))]
pub const MAX_DIRECTIONAL_LIGHTS: usize = 10;
#[cfg(any(
    not(feature = "webgl"),
    not(target_family = "wasm"),
    feature = "webgpu"
))]
pub const MAX_CASCADES_PER_LIGHT: usize = 4;
#[cfg(all(feature = "webgl", target_family = "wasm", not(feature = "webgpu")))]
pub const MAX_CASCADES_PER_LIGHT: usize = 1;

pub const MAX_RECT_LIGHTS: usize = 8;

#[derive(Resource, Clone)]
pub struct ShadowSamplers {
    pub shadow_comparison_sampler: Sampler,
}

pub fn init_shadow_samplers(mut commands: Commands, render_device: Res<RenderDevice>) {
    let base_sampler_descriptor = SamplerDescriptor {
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        address_mode_w: AddressMode::ClampToEdge,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Nearest,
        ..default()
    };

    commands.insert_resource(ShadowSamplers {
        shadow_comparison_sampler: render_device.create_sampler(&SamplerDescriptor {
            compare: Some(CompareFunction::GreaterEqual),
            ..base_sampler_descriptor
        }),
    });
}

// This is needed because of the orphan rule not allowing implementing
// foreign trait ExtractComponent on foreign type ShadowFilteringMethod
pub fn extract_shadow_filtering_method(
    mut commands: Commands,
    mut previous_len: Local<usize>,
    query: Extract<Query<(RenderEntity, &ShadowFilteringMethod)>>,
) {
    let mut values = Vec::with_capacity(*previous_len);
    for (entity, query_item) in &query {
        values.push((entity, *query_item));
    }
    *previous_len = values.len();
    commands.try_insert_batch(values);
}

// This is needed because of the orphan rule not allowing implementing
// foreign trait ExtractResource on foreign type AmbientLight
pub fn extract_ambient_light_resource(
    mut commands: Commands,
    main_resource: Extract<Option<Res<GlobalAmbientLight>>>,
    target_resource: Option<ResMut<GlobalAmbientLight>>,
) {
    if let Some(main_resource) = main_resource.as_ref() {
        if let Some(mut target_resource) = target_resource {
            if main_resource.is_changed() {
                *target_resource = (*main_resource).clone();
            }
        } else {
            commands.insert_resource((*main_resource).clone());
        }
    }
}

// This is needed because of the orphan rule not allowing implementing
// foreign trait ExtractComponent on foreign type AmbientLight
pub fn extract_ambient_light(
    mut commands: Commands,
    mut previous_len: Local<usize>,
    query: Extract<Query<(RenderEntity, &AmbientLight)>>,
) {
    let mut values = Vec::with_capacity(*previous_len);
    for (entity, query_item) in &query {
        values.push((entity, query_item.clone()));
    }
    *previous_len = values.len();
    commands.try_insert_batch(values);
}

pub fn extract_lights(
    mut commands: Commands,
    point_light_shadow_map: Extract<Res<PointLightShadowMap>>,
    directional_light_shadow_map: Extract<Res<DirectionalLightShadowMap>>,
    point_lights: Extract<
        Query<
            (
                Entity,
                RenderEntity,
                &PointLight,
                &CubemapVisibleEntities,
                &GlobalTransform,
                &ViewVisibility,
                &CubemapFrusta,
                Option<&RenderLayers>,
                Option<&VolumetricLight>,
            ),
            Or<(
                Changed<PointLight>,
                Changed<CubemapVisibleEntities>,
                Changed<GlobalTransform>,
                Changed<ViewVisibility>,
                Changed<RenderLayers>,
                Changed<CubemapFrusta>,
                Changed<VolumetricLight>,
            )>,
        >,
    >,
    spot_lights: Extract<
        Query<
            (
                Entity,
                RenderEntity,
                &SpotLight,
                &VisibleMeshEntities,
                &GlobalTransform,
                &ViewVisibility,
                &Frustum,
                Option<&RenderLayers>,
                Option<&VolumetricLight>,
            ),
            Or<(
                Changed<SpotLight>,
                Changed<VisibleMeshEntities>,
                Changed<GlobalTransform>,
                Changed<ViewVisibility>,
                Changed<RenderLayers>,
                Changed<Frustum>,
                Changed<VolumetricLight>,
            )>,
        >,
    >,
    directional_lights: Extract<
        Query<
            (
                Entity,
                RenderEntity,
                &DirectionalLight,
                &CascadesVisibleEntities,
                &Cascades,
                &CascadeShadowConfig,
                &CascadesFrusta,
                &GlobalTransform,
                &ViewVisibility,
                Option<&RenderLayers>,
                Option<&VolumetricLight>,
                Has<OcclusionCulling>,
                Option<&SunDisk>,
            ),
            (
                Without<SpotLight>,
                Or<(
                    Changed<DirectionalLight>,
                    Changed<CascadesVisibleEntities>,
                    Changed<Cascades>,
                    Changed<CascadeShadowConfig>,
                    Changed<CascadesFrusta>,
                    Changed<GlobalTransform>,
                    Changed<ViewVisibility>,
                    Changed<RenderLayers>,
                    Changed<VolumetricLight>,
                    Changed<OcclusionCulling>,
                    Changed<SunDisk>,
                )>,
            ),
        >,
    >,
    rect_lights: Extract<
        Query<
            (
                Entity,
                RenderEntity,
                &RectLight,
                &GlobalTransform,
                &ViewVisibility,
                Option<&RenderLayers>,
            ),
            Or<(
                Changed<RectLight>,
                Changed<GlobalTransform>,
                Changed<ViewVisibility>,
                Changed<RenderLayers>,
            )>,
        >,
    >,
    visibility_extraction_system_param: VisibilityExtractionSystemParam,
    mut existing_render_shadow_map_visible_entities: Query<(
        Entity,
        &mut RenderExtractedShadowMapVisibleEntities,
        &mut RenderShadowMapVisibleEntities,
    )>,
    mut all_lights_found: Local<EntityHashSet>,
    mut rect_light_missing_luts_warning_emitted: Local<bool>,
    system_change_tick: SystemChangeTick,
) {
    let mapper = &visibility_extraction_system_param.mapper;

    // NOTE: These shadow map resources are extracted here as they are used here too so this avoids
    // races between scheduling of ExtractResourceSystems and this system.
    if point_light_shadow_map.is_changed() {
        commands.insert_resource(point_light_shadow_map.clone());
    }
    if directional_light_shadow_map.is_changed() {
        commands.insert_resource(directional_light_shadow_map.clone());
    }

    // This is the point light shadow map texel size for one face of the cube as a distance of 1.0
    // world unit from the light.
    // point_light_texel_size = 2.0 * 1.0 * tan(PI / 4.0) / cube face width in texels
    // PI / 4.0 is half the cube face fov, tan(PI / 4.0) = 1.0, so this simplifies to:
    // point_light_texel_size = 2.0 / cube face width in texels
    // NOTE: When using various PCF kernel sizes, this will need to be adjusted, according to:
    // https://catlikecoding.com/unity/tutorials/custom-srp/point-and-spot-shadows/
    let point_light_texel_size = 2.0 / point_light_shadow_map.size as f32;

    all_lights_found.clear();

    for (
        main_entity,
        render_entity,
        point_light,
        cubemap_visible_entities,
        transform,
        view_visibility,
        frusta,
        maybe_render_layers,
        volumetric_light,
    ) in point_lights.iter()
    {
        if !view_visibility.get() {
            if let Ok(mut entity_commands) = commands.get_entity(render_entity) {
                entity_commands.remove::<(ExtractedPointLight, PointAndSpotLightViewEntities)>();
            }
            continue;
        }

        if point_light.shadow_maps_enabled {
            // Fetch or create the visible entities for each cubemap face.
            let (
                mut render_extracted_shadow_map_visible_entities,
                mut render_shadow_map_visible_entities,
            ) = match existing_render_shadow_map_visible_entities.get_mut(render_entity) {
                Ok((
                    _,
                    ref mut existing_extracted_shadow_map_visible_entities,
                    ref mut existing_shadow_map_visible_entities,
                )) => (
                    mem::take(&mut **existing_extracted_shadow_map_visible_entities),
                    mem::take(&mut **existing_shadow_map_visible_entities),
                ),
                Err(_) => (
                    RenderExtractedShadowMapVisibleEntities::default(),
                    RenderShadowMapVisibleEntities::default(),
                ),
            };

            all_lights_found.insert(render_entity);

            for face_index in 0..6 {
                let retained_view_entity = RetainedViewEntity {
                    main_entity: MainEntity::from(main_entity),
                    auxiliary_entity: None,
                    subview_index: face_index,
                };
                render_shadow_map_visible_entities
                    .subviews
                    .entry(retained_view_entity)
                    .or_insert_with(|| (system_change_tick.this_run(), Default::default()));

                // Extract the visible entities to the list for this face.
                let extracted_entities = &mut render_extracted_shadow_map_visible_entities
                    .subviews
                    .entry(retained_view_entity)
                    .or_default()
                    .classes
                    .entry(TypeId::of::<Mesh3d>())
                    .or_default()
                    .entities;
                extracted_entities.clear();
                let visible_mesh_entities = cubemap_visible_entities.get(face_index as usize);
                extracted_entities.extend(visible_mesh_entities.entities.iter().map(
                    |main_entity| {
                        let render_entity = match mapper.get(*main_entity) {
                            Ok(render_entity) => **render_entity,
                            Err(_) => Entity::PLACEHOLDER,
                        };
                        (render_entity, MainEntity::from(*main_entity))
                    },
                ));
            }

            // Clear out visible entity lists corresponding to subviews that no
            // longer exist.
            render_extracted_shadow_map_visible_entities
                .subviews
                .retain(|view_entity, _| {
                    view_entity.main_entity.entity() == main_entity
                        && view_entity.auxiliary_entity.is_none()
                        && view_entity.subview_index < 6
                });
            render_shadow_map_visible_entities
                .subviews
                .retain(|view_entity, _| {
                    view_entity.main_entity.entity() == main_entity
                        && view_entity.auxiliary_entity.is_none()
                        && view_entity.subview_index < 6
                });

            let mut entity_commands = commands.entity(render_entity);
            entity_commands.insert((
                render_extracted_shadow_map_visible_entities,
                render_shadow_map_visible_entities,
            ));
        }

        let mut entity_commands = commands.entity(render_entity);
        let extracted_point_light = ExtractedPointLight {
            color: point_light.color.into(),
            // NOTE: Map from luminous power in lumens to luminous intensity in lumens per steradian
            // for a point light. See https://google.github.io/filament/Filament.md.html#mjx-eqn-pointLightLuminousPower
            // for details.
            intensity: point_light.intensity / (4.0 * core::f32::consts::PI),
            range: point_light.range,
            radius: point_light.radius,
            transform: *transform,
            shadow_maps_enabled: point_light.shadow_maps_enabled,
            contact_shadows_enabled: point_light.contact_shadows_enabled,
            shadow_depth_bias: point_light.shadow_depth_bias,
            // The factor of SQRT_2 is for the worst-case diagonal offset
            shadow_normal_bias: point_light.shadow_normal_bias
                * point_light_texel_size
                * core::f32::consts::SQRT_2,
            shadow_map_near_z: point_light.shadow_map_near_z,
            spot_light_angles: None,
            volumetric: volumetric_light.is_some(),
            affects_lightmapped_mesh_diffuse: point_light.affects_lightmapped_mesh_diffuse,
            #[cfg(feature = "experimental_pbr_pcss")]
            soft_shadows_enabled: point_light.soft_shadows_enabled,
            #[cfg(not(feature = "experimental_pbr_pcss"))]
            soft_shadows_enabled: false,
        };
        entity_commands.insert((
            extracted_point_light,
            (*frusta).clone(),
            MainEntity::from(main_entity),
            maybe_render_layers.unwrap_or_default().clone(),
        ));
    }

    for (
        main_entity,
        render_entity,
        spot_light,
        visible_entities,
        transform,
        view_visibility,
        frustum,
        maybe_render_layers,
        volumetric_light,
    ) in spot_lights.iter()
    {
        if !view_visibility.get() {
            if let Ok(mut entity_commands) = commands.get_entity(render_entity) {
                entity_commands.remove::<(ExtractedPointLight, PointAndSpotLightViewEntities)>();
            }
            continue;
        }

        if spot_light.shadow_maps_enabled {
            // Fetch or create the visible entities.
            let (
                mut render_extracted_shadow_map_visible_entities,
                mut render_shadow_map_visible_entities,
            ) = match existing_render_shadow_map_visible_entities.get_mut(render_entity) {
                Ok((
                    _,
                    ref mut existing_extracted_shadow_map_visible_entities,
                    ref mut existing_shadow_map_visible_entities,
                )) => (
                    mem::take(&mut **existing_extracted_shadow_map_visible_entities),
                    mem::take(&mut **existing_shadow_map_visible_entities),
                ),
                Err(_) => (
                    RenderExtractedShadowMapVisibleEntities::default(),
                    RenderShadowMapVisibleEntities::default(),
                ),
            };

            all_lights_found.insert(render_entity);

            let retained_view_entity = RetainedViewEntity {
                main_entity: MainEntity::from(main_entity),
                auxiliary_entity: None,
                subview_index: 0,
            };
            render_shadow_map_visible_entities
                .subviews
                .entry(retained_view_entity)
                .or_insert_with(|| (system_change_tick.this_run(), Default::default()));

            // Extract the visible CPU culled entities to the list.
            let entities_cpu_culling = &mut render_extracted_shadow_map_visible_entities
                .subviews
                .entry(retained_view_entity)
                .or_default()
                .classes
                .entry(TypeId::of::<Mesh3d>())
                .or_default()
                .entities;
            entities_cpu_culling.clear();
            entities_cpu_culling.extend(visible_entities.entities.iter().map(|main_entity| {
                let render_entity = match mapper.get(*main_entity) {
                    Ok(render_entity) => **render_entity,
                    Err(_) => Entity::PLACEHOLDER,
                };
                (render_entity, MainEntity::from(*main_entity))
            }));

            // Clear out visible entity lists corresponding to subviews that no
            // longer exist.
            render_extracted_shadow_map_visible_entities
                .subviews
                .retain(|view_entity, _| retained_view_entity == *view_entity);
            render_shadow_map_visible_entities
                .subviews
                .retain(|view_entity, _| retained_view_entity == *view_entity);

            let mut entity_commands = commands.entity(render_entity);
            entity_commands.insert((
                render_extracted_shadow_map_visible_entities,
                render_shadow_map_visible_entities,
            ));
        }

        // `outer_angle` must be <π/2.
        let (inner_angle, outer_angle) = {
            let mut outer_angle = spot_light.outer_angle;
            if outer_angle >= core::f32::consts::FRAC_PI_2 {
                warn_once!(
                    "A `SpotLight` has `outer_angle` {} >= π/2 (~1.57079), clamping it to just below π/2. \
                     Spot lights require `outer_angle < π/2`",
                    outer_angle
                );
                outer_angle = core::f32::consts::FRAC_PI_2 - 1e-4;
            }
            // Keep inner_angle <= outer_angle after clamping.
            (spot_light.inner_angle.min(outer_angle), outer_angle)
        };

        let texel_size = 2.0 * ops::tan(outer_angle) / directional_light_shadow_map.size as f32;

        let mut entity_commands = commands.entity(render_entity);
        let extracted_spot_light = ExtractedPointLight {
            color: spot_light.color.into(),
            // NOTE: Map from luminous power in lumens to luminous intensity in lumens per steradian
            // for a point light. See https://google.github.io/filament/Filament.md.html#mjx-eqn-pointLightLuminousPower
            // for details.
            // Note: Filament uses a divisor of PI for spot lights. We choose to use the same 4*PI divisor
            // in both cases so that toggling between point light and spot light keeps lit areas lit equally,
            // which seems least surprising for users
            intensity: spot_light.intensity / (4.0 * core::f32::consts::PI),
            range: spot_light.range,
            radius: spot_light.radius,
            transform: *transform,
            shadow_maps_enabled: spot_light.shadow_maps_enabled,
            contact_shadows_enabled: spot_light.contact_shadows_enabled,
            shadow_depth_bias: spot_light.shadow_depth_bias,
            // The factor of SQRT_2 is for the worst-case diagonal offset
            shadow_normal_bias: spot_light.shadow_normal_bias
                * texel_size
                * core::f32::consts::SQRT_2,
            shadow_map_near_z: spot_light.shadow_map_near_z,
            spot_light_angles: Some((inner_angle, outer_angle)),
            volumetric: volumetric_light.is_some(),
            affects_lightmapped_mesh_diffuse: spot_light.affects_lightmapped_mesh_diffuse,
            #[cfg(feature = "experimental_pbr_pcss")]
            soft_shadows_enabled: spot_light.soft_shadows_enabled,
            #[cfg(not(feature = "experimental_pbr_pcss"))]
            soft_shadows_enabled: false,
        };
        entity_commands.insert((
            extracted_spot_light,
            *frustum,
            MainEntity::from(main_entity),
            maybe_render_layers.unwrap_or_default().clone(),
        ));
    }

    for (
        main_entity,
        render_entity,
        directional_light,
        visible_entities,
        cascades,
        cascade_config,
        frusta,
        transform,
        view_visibility,
        maybe_render_layers,
        volumetric_light,
        occlusion_culling,
        sun_disk,
    ) in &directional_lights
    {
        if !view_visibility.get() {
            commands
                .get_entity(render_entity)
                .expect("Light entity wasn't synced.")
                .remove::<(
                    ExtractedDirectionalLight,
                    RenderExtractedShadowMapVisibleEntities,
                )>();
            continue;
        }

        // TODO: update in place instead of reinserting.
        let mut extracted_cascades = EntityHashMap::default();
        let mut extracted_frusta = EntityHashMap::default();

        if directional_light.shadow_maps_enabled {
            // Fetch or create the visible entities set for each cascade.
            let (
                mut existing_extracted_shadow_map_visible_entities,
                mut existing_shadow_map_visible_entities,
            ) = match existing_render_shadow_map_visible_entities.get_mut(render_entity) {
                Ok((
                    _,
                    ref mut existing_extracted_shadow_map_visible_entities,
                    ref mut existing_shadow_map_visible_entities,
                )) => (
                    mem::take(&mut **existing_extracted_shadow_map_visible_entities),
                    mem::take(&mut **existing_shadow_map_visible_entities),
                ),
                Err(_) => (
                    RenderExtractedShadowMapVisibleEntities::default(),
                    RenderShadowMapVisibleEntities::default(),
                ),
            };

            all_lights_found.insert(render_entity);

            for (e, v) in cascades.cascades.iter() {
                if let Ok(entity) = mapper.get(*e) {
                    extracted_cascades.insert(**entity, v.clone());
                }
            }
            for (e, v) in frusta.frusta.iter() {
                if let Ok(entity) = mapper.get(*e) {
                    extracted_frusta.insert(**entity, v.clone());
                }
            }
            // Calculate the added and removed entities for each cascade.
            let mut all_cascades_seen = HashSet::new();
            for (main_auxiliary_entity, visible_mesh_entities_list) in
                visible_entities.entities.iter()
            {
                for subview_index in 0..(cascade_config.bounds.len() as u32) {
                    let retained_view_entity = RetainedViewEntity {
                        main_entity: MainEntity::from(main_entity),
                        auxiliary_entity: (*main_auxiliary_entity != Entity::PLACEHOLDER)
                            .then_some(MainEntity::from(*main_auxiliary_entity)),
                        subview_index,
                    };
                    all_cascades_seen.insert(retained_view_entity);

                    existing_shadow_map_visible_entities
                        .subviews
                        .entry(retained_view_entity)
                        .or_insert_with(|| (system_change_tick.this_run(), Default::default()));

                    // Extract the visible CPU culled entities to the list.
                    let extracted_entities = &mut existing_extracted_shadow_map_visible_entities
                        .subviews
                        .entry(retained_view_entity)
                        .or_default()
                        .classes
                        .entry(TypeId::of::<Mesh3d>())
                        .or_default()
                        .entities;
                    extracted_entities.clear();
                    let Some(visible_mesh_entities) =
                        visible_mesh_entities_list.get(subview_index as usize)
                    else {
                        continue;
                    };
                    extracted_entities.extend(visible_mesh_entities.entities.iter().map(
                        |main_entity| {
                            let render_entity = match mapper.get(*main_entity) {
                                Ok(render_entity) => **render_entity,
                                Err(_) => Entity::PLACEHOLDER,
                            };
                            (render_entity, MainEntity::from(*main_entity))
                        },
                    ));
                }
            }

            // Clear out visible entity lists corresponding to cascades that no
            // longer exist.
            existing_extracted_shadow_map_visible_entities
                .subviews
                .retain(|cascade_entity, _| all_cascades_seen.contains(cascade_entity));
            existing_shadow_map_visible_entities
                .subviews
                .retain(|cascade_entity, _| all_cascades_seen.contains(cascade_entity));

            let mut entity_commands = commands.entity(render_entity);
            entity_commands.insert((
                existing_extracted_shadow_map_visible_entities,
                existing_shadow_map_visible_entities,
            ));
        }

        let extracted_directional_light = ExtractedDirectionalLight {
            color: directional_light.color.into(),
            illuminance: directional_light.illuminance,
            transform: *transform,
            volumetric: volumetric_light.is_some(),
            affects_lightmapped_mesh_diffuse: directional_light.affects_lightmapped_mesh_diffuse,
            #[cfg(feature = "experimental_pbr_pcss")]
            soft_shadow_size: directional_light.soft_shadow_size,
            #[cfg(not(feature = "experimental_pbr_pcss"))]
            soft_shadow_size: None,
            shadow_maps_enabled: directional_light.shadow_maps_enabled,
            contact_shadows_enabled: directional_light.contact_shadows_enabled,
            shadow_depth_bias: directional_light.shadow_depth_bias,
            // The factor of SQRT_2 is for the worst-case diagonal offset
            shadow_normal_bias: directional_light.shadow_normal_bias * core::f32::consts::SQRT_2,
            cascade_shadow_config: cascade_config.clone(),
            cascades: extracted_cascades,
            frusta: extracted_frusta,
            occlusion_culling,
            sun_disk_angular_size: sun_disk.unwrap_or_default().angular_size,
            sun_disk_intensity: sun_disk.unwrap_or_default().intensity,
        };

        let mut entity_commands = commands
            .get_entity(render_entity)
            .expect("Light entity wasn't synced.");
        entity_commands.insert((
            extracted_directional_light,
            MainEntity::from(main_entity),
            maybe_render_layers.unwrap_or_default().clone(),
        ));
    }

    for (main_entity, render_entity, rect_light, transform, view_visibility, maybe_render_layers) in
        &rect_lights
    {
        if !cfg!(feature = "area_light_luts") && !*rect_light_missing_luts_warning_emitted {
            warn!(
                "RectLight will not work properly because the `area_light_luts` cargo feature is not enabled. Ignore this warning if you are using bevy_solari."
            );
            *rect_light_missing_luts_warning_emitted = true;
        }
        if !view_visibility.get() {
            if let Ok(mut entity_commands) = commands.get_entity(render_entity) {
                entity_commands.remove::<ExtractedRectLight>();
            }
            continue;
        }

        all_lights_found.insert(render_entity);

        let affine = transform.affine();
        let effective_width = rect_light.width * affine.matrix3.x_axis.length();
        let effective_height = rect_light.height * affine.matrix3.y_axis.length();
        let mut entity_commands = commands
            .get_entity(render_entity)
            .expect("RectLight entity wasn't synced.");
        entity_commands.insert((
            ExtractedRectLight {
                color: rect_light.color.into(),
                intensity: rect_light.intensity
                    / (effective_width * effective_height * core::f32::consts::PI),
                width: effective_width,
                height: effective_height,
                range: rect_light.range,
                transform: *transform,
            },
            MainEntity::from(main_entity),
            maybe_render_layers.unwrap_or_default().clone(),
        ));
    }

    // Clear out any shadow maps that correspond to lights that have become
    // invisible or have their shadow mapping turned off.
    for (render_entity, _, _) in existing_render_shadow_map_visible_entities
        .iter()
        .filter(|(render_entity, _, _)| !all_lights_found.contains(render_entity))
    {
        let Ok(mut entity_commands) = commands.get_entity(render_entity) else {
            return;
        };
        entity_commands.remove::<(
            RenderExtractedShadowMapVisibleEntities,
            RenderShadowMapVisibleEntities,
        )>();
    }
}

#[derive(Component, Default, Deref, DerefMut)]
/// Component automatically attached to a light entity to track light-view entities
/// for each view.
pub struct DirectionalLightViewEntities(EntityHashMap<Vec<Entity>>);

pub(crate) fn remove_light_view_entities(
    remove: On<Remove<DirectionalLightViewEntities>>,
    query: Query<&DirectionalLightViewEntities>,
    mut commands: Commands,
) {
    if let Ok(entities) = query.get(remove.entity) {
        for v in entities.0.values() {
            for e in v.iter().copied() {
                if let Ok(mut v) = commands.get_entity(e) {
                    v.despawn();
                }
            }
        }
    }
}

pub(crate) fn remove_point_and_spot_light_view_entities(
    remove: On<Remove<PointAndSpotLightViewEntities>>,
    query: Query<&PointAndSpotLightViewEntities>,
    mut commands: Commands,
) {
    if let Ok(entities) = query.get(remove.entity) {
        for e in entities.0.iter().copied() {
            if let Ok(mut v) = commands.get_entity(e) {
                v.despawn();
            }
        }
    }
}

/// A component that stores the shadow maps associated with a point or spot
/// light.
///
/// This component is placed on the light, because these types of shadow maps
/// aren't associated with views.
#[derive(Component, Default, Deref, DerefMut)]
pub struct PointAndSpotLightViewEntities(Vec<Entity>);

#[derive(Component)]
pub struct ShadowView {
    pub depth_attachment: DepthStencilViewAttachment,
    pub pass_name: String,
}

#[derive(Component)]
pub struct ViewShadowBindings {
    pub point_light_depth_texture: Texture,
    pub point_light_depth_texture_view: TextureView,
    pub directional_light_depth_texture: Texture,
    pub directional_light_depth_texture_view: TextureView,
}

/// A component that holds the shadow cascade views for all shadow cascades
/// associated with a camera.
///
/// Note: Despite the name, this component actually holds the shadow cascade
/// views, not the lights themselves.
#[derive(Component)]
pub struct ViewLightEntities {
    /// The shadow cascade views for all shadow cascades associated with a
    /// camera.
    ///
    /// Note: Despite the name, this component actually holds the shadow cascade
    /// views, not the lights themselves.
    pub lights: Vec<Entity>,
}

#[derive(Component)]
pub struct ViewLightsUniformOffset {
    pub offset: u32,
}

#[derive(Resource, Default)]
pub struct LightMeta {
    pub view_gpu_lights: DynamicUniformBuffer<GpuLights>,
}

/// How many consecutive frames the needed layer count must stay below the allocated count before
/// a shadow texture array shrinks.
///
/// `TextureCache` drops a texture after it goes unused for 3 frames, so any request that changes
/// the array size from frame to frame creates a new texture. Lights that flicker in and out of view
/// for a frame or two (as in #26598) would then reallocate the array every cycle. 60 frames is
/// about one second at 60 FPS: long enough that short visibility changes never shrink the array,
/// and short enough that memory is given back soon after the lights are actually gone.
pub const SHADOW_MAP_ARRAY_SHRINK_DELAY_FRAMES: u32 = 60;

/// The layer count of one shadow texture array, kept stable across short visibility changes.
///
/// The count grows at once to the number of layers needed. When fewer layers are needed for
/// [`SHADOW_MAP_ARRAY_SHRINK_DELAY_FRAMES`] consecutive frames, it shrinks to the largest count
/// needed during those frames, or back to the `1x1x1` placeholder if no layers were needed.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShadowMapArrayLayers {
    map_size: u32,
    layers: u32,
    frames_below: u32,
    max_needed_while_below: u32,
}

impl ShadowMapArrayLayers {
    /// Updates the count for this frame and returns the number of layers to allocate.
    ///
    /// Returns 0 when the array should be the `1x1x1` placeholder. A change of `map_size` starts
    /// over at `needed`, since the texture has to be recreated anyway.
    pub fn update(&mut self, map_size: u32, needed: u32) -> u32 {
        if map_size != self.map_size || needed >= self.layers {
            *self = Self {
                map_size,
                layers: needed,
                frames_below: 0,
                max_needed_while_below: 0,
            };
            return self.layers;
        }

        self.frames_below += 1;
        self.max_needed_while_below = self.max_needed_while_below.max(needed);
        if self.frames_below >= SHADOW_MAP_ARRAY_SHRINK_DELAY_FRAMES {
            self.layers = self.max_needed_while_below;
            self.frames_below = 0;
            self.max_needed_while_below = 0;
        }
        self.layers
    }
}

/// Layer counts of the shadow texture arrays requested from `TextureCache` in [`prepare_lights`].
///
/// This is reset in `RenderStartup` when the render device is recreated.
#[derive(Resource, Default)]
pub struct ShadowMapArrayCache {
    /// Point light cube maps, counted in cubes (each cube is 6 array layers).
    pub point: ShadowMapArrayLayers,
    /// Directional light cascades and spot light shadow maps, which share one array.
    pub directional_and_spot: ShadowMapArrayLayers,
}

#[derive(Component)]
pub enum LightEntity {
    Directional {
        light_entity: Entity,
        cascade_index: usize,
    },
    Point {
        light_entity: Entity,
        face_index: usize,
    },
    Spot {
        light_entity: Entity,
    },
}

pub fn prepare_lights(
    mut commands: Commands,
    mut texture_cache: ResMut<TextureCache>,
    (render_device, render_queue): (Res<RenderDevice>, Res<RenderQueue>),
    mut global_clusterable_object_meta: ResMut<GlobalClusterableObjectMeta>,
    mut light_meta: ResMut<LightMeta>,
    mut shadow_map_array_cache: ResMut<ShadowMapArrayCache>,
    views: Query<
        (
            Entity,
            MainEntity,
            &ExtractedView,
            &ExtractedClusterConfig,
            Option<&RenderLayers>,
            Has<NoIndirectDrawing>,
            Option<&AmbientLight>,
        ),
        With<Camera3d>,
    >,
    ambient_light: Res<GlobalAmbientLight>,
    point_light_shadow_map: Res<PointLightShadowMap>,
    directional_light_shadow_map: Res<DirectionalLightShadowMap>,
    mut shadow_render_phases: ResMut<ViewBinnedRenderPhases<Shadow>>,
    (
        mut max_directional_lights_warning_emitted,
        mut max_rect_lights_warning_emitted,
        mut max_cascades_per_light_warning_emitted,
        mut live_shadow_mapping_lights,
    ): (
        Local<bool>,
        Local<bool>,
        Local<bool>,
        Local<HashSet<RetainedViewEntity>>,
    ),
    (
        mut point_lights,
        changed_point_lights,
        directional_lights,
        rect_lights,
        mut directional_light_view_entities,
    ): (
        Query<(
            Entity,
            &MainEntity,
            &ExtractedPointLight,
            &mut PointAndSpotLightViewEntities,
            &RenderLayers,
            AnyOf<(&CubemapFrusta, &Frustum)>,
        )>,
        Query<
            (),
            Or<(
                Changed<ExtractedPointLight>,
                Changed<CubemapFrusta>,
                Changed<Frustum>,
                Changed<RenderLayers>,
            )>,
        >,
        Query<(
            Entity,
            &MainEntity,
            &ExtractedDirectionalLight,
            &RenderLayers,
        )>,
        Query<(Entity, &MainEntity, &ExtractedRectLight, &RenderLayers)>,
        Query<&mut DirectionalLightViewEntities>,
    ),
    sorted_cameras: Res<SortedCameras>,
    (gpu_preprocessing_support, decals): (
        Res<GpuPreprocessingSupport>,
        Option<Res<RenderClusteredDecals>>,
    ),
    (existing_shadow_views, mut light_key_cache, mut specialized_shadow_material_pipeline_cache): (
        Query<&ShadowView>,
        ResMut<LightKeyCache>,
        ResMut<SpecializedShadowMaterialPipelineCache>,
    ),
) {
    let views_iter = views.iter();
    let views_count = views_iter.len();
    let Some(mut view_gpu_lights_writer) =
        light_meta
            .view_gpu_lights
            .get_writer(views_count, &render_device, &render_queue)
    else {
        return;
    };

    // Pre-calculate for PointLights
    let cube_face_rotations = CUBE_MAP_FACES
        .iter()
        .map(|CubeMapFace { target, up }| Transform::IDENTITY.looking_at(*target, *up))
        .collect::<Vec<_>>();

    global_clusterable_object_meta.entity_to_index.clear();

    let mut point_light_entities: Vec<_> = point_lights
        .iter()
        .map(|(entity, _, _, _, _, _)| entity)
        .collect::<Vec<_>>();
    let mut directional_light_entities: Vec<_> = directional_lights
        .iter()
        .map(|(entity, _, _, _)| entity)
        .collect::<Vec<_>>();
    let rect_light_entities: Vec<_> = rect_lights
        .iter()
        .map(|(entity, _, _, _)| entity)
        .collect::<Vec<_>>();

    #[cfg(any(
        not(feature = "webgl"),
        not(target_family = "wasm"),
        feature = "webgpu"
    ))]
    let max_texture_array_layers = render_device.limits().max_texture_array_layers as usize;
    #[cfg(any(
        not(feature = "webgl"),
        not(target_family = "wasm"),
        feature = "webgpu"
    ))]
    let max_texture_cubes = max_texture_array_layers / 6;
    #[cfg(all(feature = "webgl", target_family = "wasm", not(feature = "webgpu")))]
    let max_texture_array_layers = 1;
    #[cfg(all(feature = "webgl", target_family = "wasm", not(feature = "webgpu")))]
    let max_texture_cubes = 1;

    // When storage buffers are available, rect lights are clustered.
    // Otherwise they fall back to a non-clustered uniform capped at `MAX_RECT_LIGHTS`.
    let rect_lights_are_clustered = global_clusterable_object_meta
        .gpu_clustered_lights
        .is_storage_buffer();

    if !*max_directional_lights_warning_emitted
        && directional_light_entities.len() > MAX_DIRECTIONAL_LIGHTS
    {
        warn!(
            "The amount of directional lights of {} is exceeding the supported limit of {}.",
            directional_light_entities.len(),
            MAX_DIRECTIONAL_LIGHTS
        );
        *max_directional_lights_warning_emitted = true;
    }

    // The `MAX_RECT_LIGHTS` cap only applies on the non-clustered path.
    if !rect_lights_are_clustered
        && !*max_rect_lights_warning_emitted
        && rect_light_entities.len() > MAX_RECT_LIGHTS
    {
        warn!(
            "The amount of rectangle area lights of {} is exceeding the supported limit of {}.",
            rect_light_entities.len(),
            MAX_RECT_LIGHTS
        );
        *max_rect_lights_warning_emitted = true;
    }

    if !*max_cascades_per_light_warning_emitted
        && directional_lights.iter().any(|(_, _, light, _)| {
            light.cascade_shadow_config.bounds.len() > MAX_CASCADES_PER_LIGHT
        })
    {
        warn!(
            "The number of cascades configured for a directional light exceeds the supported limit of {}.",
            MAX_CASCADES_PER_LIGHT
        );
        *max_cascades_per_light_warning_emitted = true;
    }

    let point_light_count = point_lights
        .iter()
        .filter(|light| light.2.spot_light_angles.is_none())
        .count();

    let point_light_volumetric_enabled_count = point_lights
        .iter()
        .filter(|(_, _, light, _, _, _)| light.volumetric && light.spot_light_angles.is_none())
        .count()
        .min(max_texture_cubes);

    let point_light_shadow_maps_count = point_lights
        .iter()
        .filter(|light| light.2.shadow_maps_enabled && light.2.spot_light_angles.is_none())
        .count()
        .min(max_texture_cubes);

    let directional_volumetric_enabled_count = directional_lights
        .iter()
        .take(MAX_DIRECTIONAL_LIGHTS)
        .filter(|(_, _, light, _)| light.volumetric)
        .count()
        .min(max_texture_array_layers / MAX_CASCADES_PER_LIGHT);

    let directional_shadow_enabled_count = directional_lights
        .iter()
        .take(MAX_DIRECTIONAL_LIGHTS)
        .filter(|(_, _, light, _)| light.shadow_maps_enabled)
        .count()
        .min(max_texture_array_layers / MAX_CASCADES_PER_LIGHT);

    let spot_light_count = point_lights
        .iter()
        .filter(|(_, _, light, _, _, _)| light.spot_light_angles.is_some())
        .count()
        .min(max_texture_array_layers - directional_shadow_enabled_count * MAX_CASCADES_PER_LIGHT);

    let spot_light_volumetric_enabled_count = point_lights
        .iter()
        .filter(|(_, _, light, _, _, _)| light.volumetric && light.spot_light_angles.is_some())
        .count()
        .min(max_texture_array_layers - directional_shadow_enabled_count * MAX_CASCADES_PER_LIGHT);

    let spot_light_shadow_maps_count = point_lights
        .iter()
        .filter(|(_, _, light, _, _, _)| {
            light.shadow_maps_enabled && light.spot_light_angles.is_some()
        })
        .count()
        .min(max_texture_array_layers - directional_shadow_enabled_count * MAX_CASCADES_PER_LIGHT);

    // Sort lights by
    // - point-light vs spot-light, so that we can iterate point lights and spot lights in contiguous blocks in the fragment shader,
    // - then those with shadows enabled first, so that the index can be used to render at most `point_light_shadow_maps_count`
    //   point light shadows and `spot_light_shadow_maps_count` spot light shadow maps,
    // - then by entity as a stable key to ensure that a consistent set of lights are chosen if the light count limit is exceeded.
    point_light_entities.sort_by_cached_key(|entity| {
        (
            point_or_spot_light_to_clusterable(point_lights.get(*entity).unwrap().2).ordering(),
            *entity,
        )
    });

    // Sort lights by
    // - those with volumetric (and shadows) enabled first, so that the
    //   volumetric lighting pass can quickly find the volumetric lights;
    // - then those with shadows enabled second, so that the index can be used
    //   to render at most `directional_light_shadow_maps_count` directional light
    //   shadows
    // - then by entity as a stable key to ensure that a consistent set of
    //   lights are chosen if the light count limit is exceeded.
    directional_light_entities.sort_by_cached_key(|entity| {
        let light = directional_lights.get(*entity).unwrap().2;
        (!light.volumetric, !light.shadow_maps_enabled, *entity)
    });

    if global_clusterable_object_meta.entity_to_index.capacity() < point_light_entities.len() {
        global_clusterable_object_meta
            .entity_to_index
            .reserve(point_light_entities.len());
    }

    global_clusterable_object_meta.gpu_clustered_lights.clear();

    for (index, entity) in point_light_entities.iter().enumerate() {
        let light = point_lights.get(*entity).unwrap().2;

        let mut flags = PointLightFlags::NONE;

        // Lights are sorted, shadow enabled lights are first
        if light.shadow_maps_enabled
            && (index < point_light_shadow_maps_count
                || (light.spot_light_angles.is_some()
                    && index - point_light_count < spot_light_shadow_maps_count))
        {
            flags |= PointLightFlags::SHADOW_MAPS_ENABLED;
        }

        if light.contact_shadows_enabled {
            flags |= PointLightFlags::CONTACT_SHADOWS_ENABLED;
        }

        let cube_face_projection = proj::perspective_infinite_reverse(
            core::f32::consts::FRAC_PI_2,
            1.0,
            light.shadow_map_near_z,
        );
        if light.shadow_maps_enabled
            && light.volumetric
            && (index < point_light_volumetric_enabled_count
                || (light.spot_light_angles.is_some()
                    && index - point_light_count < spot_light_volumetric_enabled_count))
        {
            flags |= PointLightFlags::VOLUMETRIC;
        }

        if light.affects_lightmapped_mesh_diffuse {
            flags |= PointLightFlags::AFFECTS_LIGHTMAPPED_MESH_DIFFUSE;
        }

        let (light_custom_data, spot_light_tan_angle) = match light.spot_light_angles {
            Some((inner, outer)) => {
                flags |= PointLightFlags::SPOT_LIGHT;

                let light_direction = light.transform.forward();
                if light_direction.y.is_sign_negative() {
                    flags |= PointLightFlags::SPOT_LIGHT_Y_NEGATIVE;
                }

                let cos_outer = ops::cos(outer);
                let spot_scale = 1.0 / f32::max(ops::cos(inner) - cos_outer, 1e-4);
                let spot_offset = -cos_outer * spot_scale;

                (
                    // For spot lights: the direction (x,z), spot_scale and spot_offset
                    light_direction.xz().extend(spot_scale).extend(spot_offset),
                    ops::tan(outer),
                )
            }
            None => {
                (
                    // For point lights: the lower-right 2x2 values of the projection matrix [2][2] [2][3] [3][2] [3][3]
                    Vec4::new(
                        cube_face_projection.z_axis.z,
                        cube_face_projection.z_axis.w,
                        cube_face_projection.w_axis.z,
                        cube_face_projection.w_axis.w,
                    ),
                    // unused
                    0.0,
                )
            }
        };

        global_clusterable_object_meta
            .gpu_clustered_lights
            .add(GpuClusteredLight {
                light_custom_data,
                // premultiply color by intensity
                // we don't use the alpha at all, so no reason to multiply only [0..3]
                color_inverse_square_range: (light.color.to_vec4() * light.intensity)
                    .xyz()
                    .extend(1.0 / (light.range * light.range)),
                position_radius: light.transform.translation().extend(light.radius),
                flags: flags.bits(),
                shadow_depth_bias: light.shadow_depth_bias,
                shadow_normal_bias: light.shadow_normal_bias,
                shadow_map_near_z: light.shadow_map_near_z,
                spot_light_tan_angle,
                decal_index: decals
                    .as_ref()
                    .and_then(|decals| decals.get(*entity))
                    .and_then(|index| index.try_into().ok())
                    .unwrap_or(u32::MAX),
                range: light.range,
                soft_shadow_size: if light.soft_shadows_enabled {
                    light.radius
                } else {
                    0.0
                },
            });
        global_clusterable_object_meta
            .entity_to_index
            .insert(*entity, index);
        debug_assert_eq!(
            global_clusterable_object_meta.entity_to_index.len(),
            global_clusterable_object_meta.gpu_clustered_lights.len()
        );
    }

    if rect_lights_are_clustered {
        for entity in &rect_light_entities {
            let light = rect_lights.get(*entity).unwrap().2;

            let index = global_clusterable_object_meta.gpu_clustered_lights.len();
            global_clusterable_object_meta
                .gpu_clustered_lights
                .add(GpuClusteredLight {
                    light_custom_data: Vec4::from(light.transform.rotation()),
                    color_inverse_square_range: (light.color.to_vec4() * light.intensity)
                        .xyz()
                        .extend(light.height),
                    position_radius: light.transform.translation().extend(light.width),
                    flags: PointLightFlags::RECT_LIGHT.bits(),
                    shadow_depth_bias: 0.0,
                    shadow_normal_bias: 0.0,
                    shadow_map_near_z: 0.0,
                    spot_light_tan_angle: 0.0,
                    decal_index: u32::MAX,
                    range: light.range,
                    soft_shadow_size: 0.0,
                });
            global_clusterable_object_meta
                .entity_to_index
                .insert(*entity, index);
            debug_assert_eq!(
                global_clusterable_object_meta.entity_to_index.len(),
                global_clusterable_object_meta.gpu_clustered_lights.len()
            );
        }
    }

    // iterate the views once to find the maximum number of cascade shadowmaps we will need
    let mut num_directional_cascades_enabled = 0usize;
    for (
        _entity,
        _camera_main_entity,
        _extracted_view,
        _clusters,
        maybe_layers,
        _no_indirect_drawing,
        _maybe_ambient_override,
    ) in sorted_cameras
        .0
        .iter()
        .filter_map(|sorted_camera| views.get(sorted_camera.entity).ok())
    {
        let mut num_directional_cascades_for_this_view = 0usize;
        let render_layers = maybe_layers.unwrap_or_default();

        for light_entity in directional_light_entities.iter() {
            let (_, _, light, light_render_layers) = directional_lights.get(*light_entity).unwrap();
            if light.shadow_maps_enabled && light_render_layers.intersects(render_layers) {
                num_directional_cascades_for_this_view += light
                    .cascade_shadow_config
                    .bounds
                    .len()
                    .min(MAX_CASCADES_PER_LIGHT);
            }
        }

        num_directional_cascades_enabled = num_directional_cascades_enabled
            .max(num_directional_cascades_for_this_view)
            .min(max_texture_array_layers);
    }

    global_clusterable_object_meta
        .gpu_clustered_lights
        .write_buffer(&render_device, &render_queue);

    live_shadow_mapping_lights.clear();

    let mut point_light_depth_attachments = HashMap::<u32, DepthStencilViewAttachment>::default();
    let mut directional_light_depth_attachments =
        HashMap::<u32, DepthStencilViewAttachment>::default();

    let point_light_cubes = shadow_map_array_cache.point.update(
        point_light_shadow_map.size as u32,
        point_light_shadow_maps_count as u32,
    );
    let point_shadow_map_size = if point_light_cubes == 0 {
        1
    } else {
        point_light_shadow_map.size as u32
    };

    // NOTE: iOS Simulator is missing CubeArray support so we use Cube instead.
    // See https://github.com/bevyengine/bevy/pull/12052 - remove if support is added.
    #[cfg(all(
        not(target_abi = "sim"),
        any(
            not(feature = "webgl"),
            not(target_family = "wasm"),
            feature = "webgpu"
        )
    ))]
    let point_light_view_dimension = TextureViewDimension::CubeArray;
    #[cfg(any(
        target_abi = "sim",
        all(feature = "webgl", target_family = "wasm", not(feature = "webgpu"))
    ))]
    let point_light_view_dimension = TextureViewDimension::Cube;

    let point_light_depth_texture = texture_cache.get(
        &render_device,
        TextureDescriptor {
            size: Extent3d {
                width: point_shadow_map_size,
                height: point_shadow_map_size,
                depth_or_array_layers: point_light_cubes.max(1) * 6,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: CORE_3D_SHADOW_MAP_FORMAT,
            label: Some("point_light_shadow_map_texture"),
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: Some(point_light_view_dimension),
        },
    );

    let point_light_depth_texture_view =
        point_light_depth_texture
            .texture
            .create_view(&TextureViewDescriptor {
                label: Some("point_light_shadow_map_array_texture_view"),
                format: None,
                dimension: Some(point_light_view_dimension),
                usage: None,
                aspect: TextureAspect::DepthOnly,
                base_mip_level: 0,
                mip_level_count: None,
                base_array_layer: 0,
                array_layer_count: None,
                swizzle: Default::default(),
            });

    let directional_and_spot_count =
        num_directional_cascades_enabled + spot_light_shadow_maps_count;
    let configured_shadow_map_size = (directional_light_shadow_map.size as u32)
        .min(render_device.limits().max_texture_dimension_2d);
    let directional_and_spot_layers = shadow_map_array_cache.directional_and_spot.update(
        configured_shadow_map_size,
        directional_and_spot_count as u32,
    );
    let directional_shadow_map_size = if directional_and_spot_layers == 0 {
        1
    } else {
        configured_shadow_map_size
    };
    #[cfg(any(
        not(feature = "webgl"),
        not(target_family = "wasm"),
        feature = "webgpu"
    ))]
    let directional_light_view_dimension = TextureViewDimension::D2Array;
    #[cfg(all(feature = "webgl", target_family = "wasm", not(feature = "webgpu")))]
    let directional_light_view_dimension = TextureViewDimension::D2;

    let directional_light_depth_texture = texture_cache.get(
        &render_device,
        TextureDescriptor {
            size: Extent3d {
                width: directional_shadow_map_size,
                height: directional_shadow_map_size,
                depth_or_array_layers: directional_and_spot_layers.max(1),
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: CORE_3D_SHADOW_MAP_FORMAT,
            label: Some("directional_light_shadow_map_texture"),
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: Some(directional_light_view_dimension),
        },
    );

    let directional_light_depth_texture_view =
        directional_light_depth_texture
            .texture
            .create_view(&TextureViewDescriptor {
                label: Some("directional_light_shadow_map_array_texture_view"),
                format: None,
                dimension: Some(directional_light_view_dimension),
                usage: None,
                aspect: TextureAspect::DepthOnly,
                base_mip_level: 0,
                mip_level_count: None,
                base_array_layer: 0,
                array_layer_count: None,
                swizzle: Default::default(),
            });

    let mut live_views = EntityHashSet::with_capacity(views_count);

    // TODO: this should select lights based on relevance to the view instead of the first ones that show up in a query
    for light_entity in point_light_entities
        .iter()
        // Lights are sorted, shadow enabled lights are first
        .take(point_light_count.min(max_texture_cubes))
    {
        let (
            _,
            light_main_entity,
            light,
            mut point_and_spot_light_view_entities,
            light_render_layers,
            (point_light_frusta, _),
        ) = point_lights.get_mut(*light_entity).unwrap();

        if !light.shadow_maps_enabled {
            despawn_entities(
                &mut commands,
                mem::take(&mut point_and_spot_light_view_entities.0),
            );
            continue;
        }

        if point_and_spot_light_view_entities.0.is_empty() {
            // For each face of a cube we spawn a light entity
            let light_view_entities: Vec<_> = (0..6).map(|_| commands.spawn_empty().id()).collect();

            create_point_shadow_maps(
                &mut commands,
                &mut point_light_depth_attachments,
                &global_clusterable_object_meta,
                (
                    &cube_face_rotations,
                    point_light_frusta,
                    &light_view_entities,
                ),
                &point_light_depth_texture,
                (light_entity, light_main_entity, light, light_render_layers),
                point_light_shadow_map.size as u32,
                gpu_preprocessing_support.max_supported_mode,
            );

            point_and_spot_light_view_entities.0 = light_view_entities;
        } else if changed_point_lights.get(*light_entity).is_ok() {
            // Update the point shadow maps with the changes.
            create_point_shadow_maps(
                &mut commands,
                &mut point_light_depth_attachments,
                &global_clusterable_object_meta,
                (
                    &cube_face_rotations,
                    point_light_frusta,
                    &point_and_spot_light_view_entities.0,
                ),
                &point_light_depth_texture,
                (light_entity, light_main_entity, light, light_render_layers),
                point_light_shadow_map.size as u32,
                gpu_preprocessing_support.max_supported_mode,
            );
        }

        // Initialize the shadow render phases. We have to do this even if we've
        // already created the views in order to clear out old data.
        for face_index in 0..6 {
            let retained_view_entity =
                RetainedViewEntity::new(*light_main_entity, None, face_index);
            shadow_render_phases.prepare_for_new_frame(
                retained_view_entity,
                gpu_preprocessing_support.max_supported_mode,
            );
            live_shadow_mapping_lights.insert(retained_view_entity);
        }
    }

    // spot lights
    for (light_index, light_entity) in point_light_entities
        .iter()
        .skip(point_light_count)
        .take(spot_light_count)
        .enumerate()
    {
        let (
            _,
            light_main_entity,
            light,
            mut point_and_spot_light_view_entities,
            light_render_layers,
            (_, spot_light_frustum),
        ) = point_lights.get_mut(*light_entity).unwrap();

        if !light.shadow_maps_enabled {
            despawn_entities(
                &mut commands,
                mem::take(&mut point_and_spot_light_view_entities.0),
            );
            continue;
        }

        // Spot light shadow maps are shared across all cameras,
        // so the retained view entity must not include the camera.
        let retained_view_entity = RetainedViewEntity::new(*light_main_entity, None, 0);

        if point_and_spot_light_view_entities.0.is_empty() {
            let view_light_entity = commands.spawn_empty().id();

            create_spot_shadow_map(
                &mut commands,
                &mut directional_light_depth_attachments,
                (num_directional_cascades_enabled, light_index),
                &directional_light_depth_texture,
                view_light_entity,
                (light_entity, light_main_entity, light, light_render_layers),
                spot_light_frustum,
                directional_light_shadow_map.size as u32,
                gpu_preprocessing_support.max_supported_mode,
            );

            point_and_spot_light_view_entities.0 = vec![view_light_entity];
        } else if changed_point_lights.get(*light_entity).is_ok() {
            create_spot_shadow_map(
                &mut commands,
                &mut directional_light_depth_attachments,
                (num_directional_cascades_enabled, light_index),
                &directional_light_depth_texture,
                // There should only be one view light entity for spotlights
                point_and_spot_light_view_entities.0[0],
                (light_entity, light_main_entity, light, light_render_layers),
                spot_light_frustum,
                directional_light_shadow_map.size as u32,
                gpu_preprocessing_support.max_supported_mode,
            );
        }

        shadow_render_phases.prepare_for_new_frame(
            retained_view_entity,
            gpu_preprocessing_support.max_supported_mode,
        );
        live_shadow_mapping_lights.insert(retained_view_entity);
    }

    // set up light data for each view
    for (
        entity,
        camera_main_entity,
        extracted_view,
        clusters,
        maybe_layers,
        no_indirect_drawing,
        maybe_ambient_override,
    ) in sorted_cameras
        .0
        .iter()
        .filter_map(|sorted_camera| views.get(sorted_camera.entity).ok())
    {
        live_views.insert(entity);

        let view_layers = maybe_layers.unwrap_or_default();
        let mut view_lights = Vec::new();
        let mut view_occlusion_culling_lights = Vec::new();

        let gpu_preprocessing_mode = gpu_preprocessing_support.min(if !no_indirect_drawing {
            GpuPreprocessingMode::Culling
        } else {
            GpuPreprocessingMode::PreprocessingOnly
        });

        let is_orthographic = extracted_view.clip_from_view.w_axis.w == 1.0;
        let cluster_factors_zw = calculate_cluster_factors(
            clusters.near,
            clusters.far,
            clusters.dimensions.z as f32,
            is_orthographic,
        );

        let n_clusters = clusters.dimensions.x * clusters.dimensions.y * clusters.dimensions.z;
        let ambient_light = AmbientLight {
            color: ambient_light.color,
            brightness: ambient_light.brightness,
            affects_lightmapped_meshes: ambient_light.affects_lightmapped_meshes,
        };
        let ambient_light = maybe_ambient_override.unwrap_or(&ambient_light);

        let mut gpu_directional_lights = [GpuDirectionalLight::default(); MAX_DIRECTIONAL_LIGHTS];
        let mut num_directional_cascades_enabled_for_this_view = 0usize;
        let mut num_directional_lights_for_this_view = 0usize;
        for (index, light_entity) in directional_light_entities
            .iter()
            .filter(|light_entity| {
                directional_lights
                    .get(**light_entity)
                    .unwrap()
                    .3
                    .intersects(view_layers)
            })
            .enumerate()
            .take(MAX_DIRECTIONAL_LIGHTS)
        {
            let light = directional_lights.get(*light_entity).unwrap().2;

            num_directional_lights_for_this_view += 1;

            let mut flags = DirectionalLightFlags::NONE;

            // Lights are sorted, volumetric and shadow enabled lights are first
            if light.volumetric
                && light.shadow_maps_enabled
                && (index < directional_volumetric_enabled_count)
            {
                flags |= DirectionalLightFlags::VOLUMETRIC;
            }

            // Shadow enabled lights are second
            let mut num_cascades = 0;
            if light.shadow_maps_enabled
                && light.cascades.contains_key(&entity)
                && light.frusta.contains_key(&entity)
            {
                let cascades = light
                    .cascade_shadow_config
                    .bounds
                    .len()
                    .min(MAX_CASCADES_PER_LIGHT);

                if num_directional_cascades_enabled_for_this_view + cascades
                    <= max_texture_array_layers
                {
                    flags |= DirectionalLightFlags::SHADOW_MAPS_ENABLED;
                    num_cascades += cascades;
                }
            }

            if light.contact_shadows_enabled {
                flags |= DirectionalLightFlags::CONTACT_SHADOWS_ENABLED;
            }

            if light.affects_lightmapped_mesh_diffuse {
                flags |= DirectionalLightFlags::AFFECTS_LIGHTMAPPED_MESH_DIFFUSE;
            }

            gpu_directional_lights[index] = GpuDirectionalLight {
                // Filled in later.
                cascades: [GpuDirectionalCascade::default(); MAX_CASCADES_PER_LIGHT],
                // premultiply color by illuminance
                // we don't use the alpha at all, so no reason to multiply only [0..3]
                color: Vec4::from_slice(&light.color.to_f32_array()) * light.illuminance,
                // direction is negated to be ready for N.L
                dir_to_light: light.transform.back().into(),
                flags: flags.bits(),
                soft_shadow_size: light.soft_shadow_size.unwrap_or_default(),
                shadow_depth_bias: light.shadow_depth_bias,
                shadow_normal_bias: light.shadow_normal_bias,
                num_cascades: num_cascades as u32,
                cascades_overlap_proportion: light.cascade_shadow_config.overlap_proportion,
                depth_texture_base_index: num_directional_cascades_enabled_for_this_view as u32,
                sun_disk_angular_size: light.sun_disk_angular_size,
                sun_disk_intensity: light.sun_disk_intensity,
                decal_index: decals
                    .as_ref()
                    .and_then(|decals| decals.get(*light_entity))
                    .and_then(|index| index.try_into().ok())
                    .unwrap_or(u32::MAX),
            };
            num_directional_cascades_enabled_for_this_view += num_cascades;
        }

        let mut ambient_light_flags = AmbientLightFlags::NONE;

        if ambient_light.affects_lightmapped_meshes {
            ambient_light_flags |= AmbientLightFlags::AFFECTS_LIGHTMAPPED_MESHES;
        }

        let mut gpu_lights = GpuLights {
            directional_lights: gpu_directional_lights,
            ambient_color: Vec4::from_slice(&LinearRgba::from(ambient_light.color).to_f32_array())
                * ambient_light.brightness,
            cluster_factors: Vec4::new(
                clusters.dimensions.x as f32 / extracted_view.viewport.z as f32,
                clusters.dimensions.y as f32 / extracted_view.viewport.w as f32,
                cluster_factors_zw.x,
                cluster_factors_zw.y,
            ),
            cluster_dimensions: clusters.dimensions.extend(n_clusters),
            n_directional_lights: num_directional_lights_for_this_view as u32,
            // spotlight shadow maps are stored in the directional light array, starting at num_directional_cascades_enabled.
            // the spot lights themselves start in the light array at point_light_count. so to go from light
            // index to shadow map index, we need to subtract point light count and add directional shadowmap count.
            spot_light_shadowmap_offset: num_directional_cascades_enabled as i32
                - point_light_count as i32,
            ambient_light_flags: ambient_light_flags.bits(),
            n_rect_lights: 0,
            rect_lights: [GpuRectLight::default(); MAX_RECT_LIGHTS],
        };

        // directional lights
        // clear entities for lights that don't intersect the layer
        for light_entity in directional_light_entities.iter().filter(|light_entity| {
            !directional_lights
                .get(**light_entity)
                .unwrap()
                .3
                .intersects(view_layers)
        }) {
            let Ok(mut light_view_entities) =
                directional_light_view_entities.get_mut(*light_entity)
            else {
                continue;
            };
            if let Some(entities) = light_view_entities.remove(&entity) {
                despawn_entities(&mut commands, entities);
            }
        }

        let mut directional_depth_texture_array_index = 0u32;
        for (light_index, light_entity) in directional_light_entities
            .iter()
            .filter(|light_entity| {
                directional_lights
                    .get(**light_entity)
                    .unwrap()
                    .3
                    .intersects(view_layers)
            })
            .enumerate()
            .take(MAX_DIRECTIONAL_LIGHTS)
        {
            let (_, light_main_entity, light, light_render_layers) =
                directional_lights.get(*light_entity).unwrap();

            let Ok(mut light_view_entities) =
                directional_light_view_entities.get_mut(*light_entity)
            else {
                continue;
            };

            let gpu_light = &mut gpu_lights.directional_lights[light_index];

            // Only deal with cascades when shadows are enabled.
            if (gpu_light.flags & DirectionalLightFlags::SHADOW_MAPS_ENABLED.bits()) == 0u32 {
                if let Some(entities) = light_view_entities.remove(&entity) {
                    despawn_entities(&mut commands, entities);
                }
                continue;
            }

            let (Some(cascades), Some(frusta)) =
                (light.cascades.get(&entity), light.frusta.get(&entity))
            else {
                continue;
            };
            let cascades = cascades.iter().take(MAX_CASCADES_PER_LIGHT);
            let frusta = frusta.iter().take(MAX_CASCADES_PER_LIGHT);

            let iter = cascades
                .zip(frusta)
                .zip(&light.cascade_shadow_config.bounds);

            let light_view_entities = light_view_entities.entry(entity).or_insert_with(|| {
                (0..iter.len())
                    .map(|_| commands.spawn_empty().id())
                    .collect()
            });
            if light_view_entities.len() != iter.len() {
                let entities = mem::take(light_view_entities);
                despawn_entities(&mut commands, entities);
                light_view_entities.extend((0..iter.len()).map(|_| commands.spawn_empty().id()));
            }

            for (cascade_index, (((cascade, frustum), bound), view_light_entity)) in
                iter.zip(light_view_entities.iter().copied()).enumerate()
            {
                gpu_lights.directional_lights[light_index].cascades[cascade_index] =
                    GpuDirectionalCascade {
                        clip_from_world: cascade.clip_from_world,
                        texel_size: cascade.texel_size,
                        far_bound: *bound,
                    };

                let depth_texture_view =
                    directional_light_depth_texture
                        .texture
                        .create_view(&TextureViewDescriptor {
                            label: Some("directional_light_shadow_map_array_texture_view"),
                            format: None,
                            dimension: Some(TextureViewDimension::D2),
                            usage: None,
                            aspect: TextureAspect::All,
                            base_mip_level: 0,
                            mip_level_count: None,
                            base_array_layer: directional_depth_texture_array_index,
                            array_layer_count: Some(1u32),
                            swizzle: Default::default(),
                        });

                // NOTE: For point and spotlights, we reuse the same depth attachment for all views.
                // However, for directional lights, we want a new depth attachment for each view,
                // so that the view is cleared for each view.
                let depth_attachment = DepthStencilViewAttachment::new(
                    DepthStencilViews::DepthOnly {
                        depth_view: depth_texture_view.clone(),
                    },
                    Some(0.0),
                    None,
                );

                directional_depth_texture_array_index += 1;

                let mut frustum = *frustum;
                // Push the near clip plane out to infinity for directional lights
                frustum.half_spaces[ViewFrustum::NEAR_PLANE_IDX] = HalfSpace::new(
                    frustum.half_spaces[ViewFrustum::NEAR_PLANE_IDX]
                        .normal()
                        .extend(f32::INFINITY),
                );

                let retained_view_entity = RetainedViewEntity::new(
                    *light_main_entity,
                    Some(camera_main_entity.into()),
                    cascade_index as u32,
                );

                commands.entity(view_light_entity).insert((
                    ShadowView {
                        depth_attachment,
                        pass_name: format!(
                            "shadow_directional_light_{light_index}_cascade_{cascade_index}"
                        ),
                    },
                    ExtractedView {
                        retained_view_entity,
                        viewport: UVec4::new(
                            0,
                            0,
                            directional_light_shadow_map.size as u32,
                            directional_light_shadow_map.size as u32,
                        ),
                        world_from_view: GlobalTransform::from(cascade.world_from_cascade),
                        clip_from_view: cascade.clip_from_cascade,
                        clip_from_world: Some(cascade.clip_from_world),
                        target_format: CORE_3D_SHADOW_MAP_FORMAT,
                        color_grading: Default::default(),
                        invert_culling: false,
                    },
                    frustum,
                    LightEntity::Directional {
                        light_entity: *light_entity,
                        cascade_index,
                    },
                    (*light_render_layers).clone(),
                ));

                if !matches!(gpu_preprocessing_mode, GpuPreprocessingMode::Culling) {
                    commands.entity(view_light_entity).insert(NoIndirectDrawing);
                }

                view_lights.push(view_light_entity);

                // If this light is using occlusion culling, add the appropriate components.
                if light.occlusion_culling {
                    commands.entity(view_light_entity).insert((
                        OcclusionCulling,
                        OcclusionCullingSubview { depth_texture_view },
                    ));
                    view_occlusion_culling_lights.push(view_light_entity);
                }

                // Subsequent views with the same light entity will **NOT** reuse the same shadow map
                // (Because the cascades are unique to each view)
                // TODO: Implement GPU culling for shadow passes.
                shadow_render_phases
                    .prepare_for_new_frame(retained_view_entity, gpu_preprocessing_mode);
                live_shadow_mapping_lights.insert(retained_view_entity);
            }
        }

        // Make a link from the camera to all shadow cascades with occlusion
        // culling enabled.
        if !view_occlusion_culling_lights.is_empty() {
            commands
                .entity(entity)
                .insert(OcclusionCullingSubviewEntities(
                    view_occlusion_culling_lights,
                ));
        }

        // Set up rect lights.
        //
        // These are per-view because we have no mechanism for "non-clustered but non-view-specific" lights.
        // We could introduce such a thing, but it may not be worth it for this fallback path that's only used
        // when we have too few storage buffers to cluster area lights.
        gpu_lights.n_rect_lights = 0;
        if !rect_lights_are_clustered {
            // TODO use light_render_layers whenever that is supported for rect_lights
            for (index, (_, _, rect_light, _)) in
                rect_lights.iter().enumerate().take(MAX_RECT_LIGHTS)
            {
                let right = rect_light.transform.right().into();
                let up = rect_light.transform.up().into();
                gpu_lights.rect_lights[index] = GpuRectLight {
                    color: rect_light.color.to_vec4() * rect_light.intensity,
                    position: rect_light.transform.translation(),
                    right,
                    up,
                    width: rect_light.width,
                    height: rect_light.height,
                    range: rect_light.range,
                };
                gpu_lights.n_rect_lights += 1;
            }
        }

        commands.entity(entity).insert((
            ViewShadowBindings {
                point_light_depth_texture: point_light_depth_texture.texture.clone(),
                point_light_depth_texture_view: point_light_depth_texture_view.clone(),
                directional_light_depth_texture: directional_light_depth_texture.texture.clone(),
                directional_light_depth_texture_view: directional_light_depth_texture_view.clone(),
            },
            ViewLightEntities {
                lights: view_lights,
            },
            ViewLightsUniformOffset {
                offset: view_gpu_lights_writer.write(&gpu_lights),
            },
        ));
    }

    // Mark the existing shadow maps as unused this frame so that the first
    // drawcall to them will clear them.
    for existing_shadow_view in &existing_shadow_views {
        existing_shadow_view
            .depth_attachment
            .prepare_for_new_frame();
    }

    // Despawn light-view entities for views that no longer exist
    for mut entities in &mut directional_light_view_entities {
        for (_, light_view_entities) in
            entities.extract_if(|entity, _| !live_views.contains(entity))
        {
            despawn_entities(&mut commands, light_view_entities);
        }
    }

    shadow_render_phases.retain(|entity, _| live_shadow_mapping_lights.contains(entity));
    light_key_cache.retain(|entity, _| live_shadow_mapping_lights.contains(entity));
    specialized_shadow_material_pipeline_cache
        .retain(|entity, _| live_shadow_mapping_lights.contains(entity));
}

/// Creates six point shadow maps for a `RetainedViewEntity` identified by the `light_main_entity`
/// and the six cube face rotation indices. These shadow maps are shared across
/// all cameras.
fn create_point_shadow_maps(
    commands: &mut Commands,
    point_light_depth_attachments: &mut HashMap<u32, DepthStencilViewAttachment>,
    global_clusterable_object_meta: &ResMut<GlobalClusterableObjectMeta>,
    (cube_face_rotations, point_light_frusta, light_view_entities): (
        &Vec<Transform>,
        Option<&CubemapFrusta>,
        &Vec<Entity>,
    ),
    point_light_depth_texture: &CachedTexture,
    (light_entity, light_main_entity, light, light_render_layers): (
        &Entity,
        &MainEntity,
        &ExtractedPointLight,
        &RenderLayers,
    ),
    point_light_shadow_map_size: u32,
    gpu_preprocessing_support_max_supported_mode: GpuPreprocessingMode,
) {
    let light_index = *global_clusterable_object_meta
        .entity_to_index
        .get(light_entity)
        .unwrap();
    // ignore scale because we don't want to effectively scale light radius and range
    // by applying those as a view transform to shadow map rendering of objects
    // and ignore rotation because we want the shadow map projections to align with the axes
    let view_translation = GlobalTransform::from_translation(light.transform.translation());

    let cube_face_projection = proj::perspective_infinite_reverse(
        core::f32::consts::FRAC_PI_2,
        1.0,
        light.shadow_map_near_z,
    );

    for (face_index, ((view_rotation, frustum), view_light_entity)) in cube_face_rotations
        .iter()
        .zip(&point_light_frusta.unwrap().frusta)
        .zip(light_view_entities.iter().copied())
        .enumerate()
    {
        let base_array_layer = (light_index * 6 + face_index) as u32;

        let depth_attachment = point_light_depth_attachments
            .entry(base_array_layer)
            .or_insert_with(|| {
                let depth_texture_view =
                    point_light_depth_texture
                        .texture
                        .create_view(&TextureViewDescriptor {
                            label: Some("point_light_shadow_map_texture_view"),
                            format: None,
                            dimension: Some(TextureViewDimension::D2),
                            usage: None,
                            aspect: TextureAspect::All,
                            base_mip_level: 0,
                            mip_level_count: None,
                            base_array_layer,
                            array_layer_count: Some(1u32),
                            swizzle: Default::default(),
                        });

                DepthStencilViewAttachment::new(
                    DepthStencilViews::DepthOnly {
                        depth_view: depth_texture_view,
                    },
                    Some(0.0),
                    None,
                )
            })
            .clone();

        // Point light shadow maps are shared across all cameras,
        // so the retained view entity must not include the camera.
        let retained_view_entity =
            RetainedViewEntity::new(*light_main_entity, None, face_index as u32);

        commands.entity(view_light_entity).insert((
            ShadowView {
                depth_attachment,
                pass_name: format!(
                    "shadow_point_light_{}_{}",
                    light_index,
                    face_index_to_name(face_index)
                ),
            },
            ExtractedView {
                retained_view_entity,
                viewport: UVec4::new(
                    0,
                    0,
                    point_light_shadow_map_size,
                    point_light_shadow_map_size,
                ),
                world_from_view: view_translation * *view_rotation,
                clip_from_world: None,
                clip_from_view: cube_face_projection,
                target_format: CORE_3D_SHADOW_MAP_FORMAT,
                color_grading: Default::default(),
                invert_culling: false,
            },
            *frustum,
            LightEntity::Point {
                light_entity: *light_entity,
                face_index,
            },
            (*light_render_layers).clone(),
            RootNonCameraView(Core3d.intern()),
        ));

        if !matches!(
            gpu_preprocessing_support_max_supported_mode,
            GpuPreprocessingMode::Culling
        ) {
            commands.entity(view_light_entity).insert(NoIndirectDrawing);
        }
    }
}

/// Creates the spot shadow map for a `RetainedViewEntity` identified by the `light_main_entity`.
/// This shadow map is shared across all cameras.
fn create_spot_shadow_map(
    commands: &mut Commands,
    directional_light_depth_attachments: &mut HashMap<u32, DepthStencilViewAttachment>,
    (num_directional_cascades_enabled, light_index): (usize, usize),
    directional_light_depth_texture: &CachedTexture,
    view_light_entity: Entity,
    (light_entity, light_main_entity, light, light_render_layers): (
        &Entity,
        &MainEntity,
        &ExtractedPointLight,
        &RenderLayers,
    ),
    spot_light_frustum: Option<&Frustum>,
    directional_light_shadow_map_size: u32,
    gpu_preprocessing_support_max_supported_mode: GpuPreprocessingMode,
) {
    let spot_world_from_view = spot_light_world_from_view(&light.transform);
    let spot_world_from_view = spot_world_from_view.into();

    let angle = light.spot_light_angles.expect("lights should be sorted so that \
                [point_light_count..point_light_count + spot_light_shadow_maps_count] are spot lights").1;
    let spot_projection = spot_light_clip_from_view(angle, light.shadow_map_near_z);

    let base_array_layer = (num_directional_cascades_enabled + light_index) as u32;

    let depth_attachment = directional_light_depth_attachments
        .entry(base_array_layer)
        .or_insert_with(|| {
            let depth_texture_view =
                directional_light_depth_texture
                    .texture
                    .create_view(&TextureViewDescriptor {
                        label: Some("spot_light_shadow_map_texture_view"),
                        format: None,
                        dimension: Some(TextureViewDimension::D2),
                        usage: None,
                        aspect: TextureAspect::All,
                        base_mip_level: 0,
                        mip_level_count: None,
                        base_array_layer,
                        array_layer_count: Some(1u32),
                        swizzle: Default::default(),
                    });

            DepthStencilViewAttachment::new(
                DepthStencilViews::DepthOnly {
                    depth_view: depth_texture_view,
                },
                Some(0.0),
                None,
            )
        })
        .clone();

    let retained_view_entity = RetainedViewEntity::new(*light_main_entity, None, 0);
    commands.entity(view_light_entity).insert((
        ShadowView {
            depth_attachment,
            pass_name: format!("shadow_spot_light_{light_index}"),
        },
        ExtractedView {
            retained_view_entity,
            viewport: UVec4::new(
                0,
                0,
                directional_light_shadow_map_size,
                directional_light_shadow_map_size,
            ),
            world_from_view: spot_world_from_view,
            clip_from_view: spot_projection,
            clip_from_world: None,
            target_format: CORE_3D_SHADOW_MAP_FORMAT,
            color_grading: Default::default(),
            invert_culling: false,
        },
        *spot_light_frustum.unwrap(),
        LightEntity::Spot {
            light_entity: *light_entity,
        },
        (*light_render_layers).clone(),
        RootNonCameraView(Core3d.intern()),
    ));

    if !matches!(
        gpu_preprocessing_support_max_supported_mode,
        GpuPreprocessingMode::Culling
    ) {
        commands.entity(view_light_entity).insert(NoIndirectDrawing);
    }
}

fn despawn_entities(commands: &mut Commands, entities: Vec<Entity>) {
    if entities.is_empty() {
        return;
    }
    commands.queue(move |world: &mut World| {
        for entity in entities {
            world.despawn(entity);
        }
    });
}

#[derive(Resource, Deref, DerefMut, Default, Debug, Clone)]
pub struct LightKeyCache(HashMap<RetainedViewEntity, MeshPipelineKey>);

#[derive(Resource, Deref, DerefMut, Default)]
pub struct SpecializedShadowMaterialPipelineCache {
    // view light entity -> view pipeline cache
    #[deref]
    map: HashMap<RetainedViewEntity, SpecializedShadowMaterialViewPipelineCache>,
}

#[derive(Deref, DerefMut, Default)]
pub struct SpecializedShadowMaterialViewPipelineCache {
    #[deref]
    map: MainEntityHashMap<(CachedRenderPipelineId, DrawFunctionId, bool)>,
}

pub fn check_views_lights_need_specialization(
    view_light_entities: Query<(&LightEntity, &ExtractedView)>,
    shadow_render_phases: Res<ViewBinnedRenderPhases<Shadow>>,
    mut light_key_cache: ResMut<LightKeyCache>,
    mut dirty_specializations: ResMut<DirtySpecializations>,
) {
    for (light_entity, extracted_view_light) in &view_light_entities {
        if !shadow_render_phases.contains_key(&extracted_view_light.retained_view_entity) {
            continue;
        }

        let is_directional_light = matches!(light_entity, LightEntity::Directional { .. });
        let mut light_key = MeshPipelineKey::DEPTH_PREPASS;
        light_key.set(
            MeshPipelineKey::VIEW_PROJECTION_ORTHOGRAPHIC | MeshPipelineKey::UNCLIPPED_DEPTH_ORTHO,
            is_directional_light,
        );
        light_key.set(
            MeshPipelineKey::VIEW_PROJECTION_PERSPECTIVE,
            !is_directional_light,
        );
        if let Some(current_key) =
            light_key_cache.get_mut(&extracted_view_light.retained_view_entity)
        {
            if *current_key != light_key {
                light_key_cache.insert(extracted_view_light.retained_view_entity, light_key);
                dirty_specializations
                    .views
                    .insert(extracted_view_light.retained_view_entity);
            }
        } else {
            light_key_cache.insert(extracted_view_light.retained_view_entity, light_key);
            dirty_specializations
                .views
                .insert(extracted_view_light.retained_view_entity);
        }
    }
}

pub(crate) struct ShadowSpecializationWorkItem {
    visible_entity: MainEntity,
    retained_view_entity: RetainedViewEntity,
    mesh_key: MeshPipelineKey,
    layout: MeshVertexBufferLayoutRef,
    properties: Arc<MaterialProperties>,
    material_type_id: TypeId,
}

/// Holds all entities with mesh materials for which the shadow pass couldn't be
/// specialized and/or queued because their materials hadn't loaded yet.
///
/// See the [`PendingQueues`] documentation for more information.
#[derive(Default, Deref, DerefMut, Resource)]
pub struct PendingShadowQueues(pub PendingQueues);

#[derive(SystemParam)]
pub(crate) struct SpecializeShadowsSystemParam<'w, 's> {
    render_meshes: Res<'w, RenderAssets<RenderMesh>>,
    render_mesh_instances: Res<'w, RenderMeshInstances>,
    render_materials: Res<'w, ErasedRenderAssets<PreparedMaterial>>,
    render_material_instances: Res<'w, RenderMaterialInstances>,
    shadow_render_phases: Res<'w, ViewBinnedRenderPhases<Shadow>>,
    render_lightmaps: Res<'w, RenderLightmaps>,
    view_light_entities: Query<'w, 's, (&'static LightEntity, &'static ExtractedView)>,
    shadow_map_visible_entities_query: Query<'w, 's, &'static RenderShadowMapVisibleEntities>,
    light_key_cache: Res<'w, LightKeyCache>,
    specialized_shadow_material_pipeline_cache: ResMut<'w, SpecializedShadowMaterialPipelineCache>,
    pending_shadow_queues: ResMut<'w, PendingShadowQueues>,
    dirty_specializations: Res<'w, DirtySpecializations>,
}

pub(crate) fn specialize_shadows(
    world: &mut World,
    state: &mut SystemState<SpecializeShadowsSystemParam>,
    mut work_items: Local<Vec<ShadowSpecializationWorkItem>>,
    mut all_shadow_views: Local<HashSet<RetainedViewEntity, FixedHasher>>,
) {
    work_items.clear();
    all_shadow_views.clear();

    {
        let SpecializeShadowsSystemParam {
            render_meshes,
            render_mesh_instances,
            render_materials,
            render_material_instances,
            shadow_render_phases,
            render_lightmaps,
            view_light_entities,
            shadow_map_visible_entities_query,
            light_key_cache,
            mut specialized_shadow_material_pipeline_cache,
            mut pending_shadow_queues,
            dirty_specializations,
        } = state.get_mut(world).unwrap();

        for (light_entity, extracted_view_light) in &view_light_entities {
            all_shadow_views.insert(extracted_view_light.retained_view_entity);

            if !shadow_render_phases.contains_key(&extracted_view_light.retained_view_entity) {
                continue;
            }
            let Some(light_key) = light_key_cache.get(&extracted_view_light.retained_view_entity)
            else {
                continue;
            };

            let visible_entities = get_shadow_map_visible_entities(
                &shadow_map_visible_entities_query,
                light_entity,
                extracted_view_light,
            );

            let mut maybe_specialized_shadow_material_pipeline_cache =
                specialized_shadow_material_pipeline_cache
                    .get_mut(&extracted_view_light.retained_view_entity);

            // Remove cached pipeline IDs corresponding to entities that
            // either have been removed or need to be respecialized.
            if let Some(ref mut specialized_shadow_material_pipeline_cache) =
                maybe_specialized_shadow_material_pipeline_cache
            {
                if dirty_specializations
                    .must_wipe_specializations_for_view(extracted_view_light.retained_view_entity)
                {
                    specialized_shadow_material_pipeline_cache.clear();
                } else {
                    for &renderable_entity in dirty_specializations.iter_to_despecialize() {
                        specialized_shadow_material_pipeline_cache.remove(&renderable_entity);
                    }
                }
            }

            // Initialize the pending queues.
            let view_pending_shadow_queues = pending_shadow_queues
                .prepare_for_new_frame(extracted_view_light.retained_view_entity);

            // NOTE: Lights with shadow mapping disabled will have no visible entities
            // so no meshes will be queued

            let Some(visible_entities) = visible_entities.get::<Mesh3d>() else {
                continue;
            };

            // Now process all shadow meshes that need to be re-specialized.
            for (render_entity, visible_entity) in dirty_specializations.iter_to_specialize(
                extracted_view_light.retained_view_entity,
                visible_entities,
                &view_pending_shadow_queues.prev_frame,
            ) {
                if maybe_specialized_shadow_material_pipeline_cache
                    .as_ref()
                    .is_some_and(|specialized_shadow_material_pipeline_cache| {
                        specialized_shadow_material_pipeline_cache.contains_key(visible_entity)
                    })
                {
                    continue;
                }

                // Check for material instance, mesh, and material. If any of
                // these fail, it's probably because the relevant asset hasn't
                // loaded yet. In that case, add the entity to the list of
                // pending mesh materials and bail.
                let Some(material_instance) =
                    render_material_instances.instances.get(visible_entity)
                else {
                    view_pending_shadow_queues
                        .current_frame
                        .insert((*render_entity, *visible_entity));
                    continue;
                };
                let Some(mesh_instance) =
                    render_mesh_instances.render_mesh_queue_data(*visible_entity)
                else {
                    view_pending_shadow_queues
                        .current_frame
                        .insert((*render_entity, *visible_entity));
                    continue;
                };
                let Some(material) = render_materials.get(material_instance.asset_id) else {
                    view_pending_shadow_queues
                        .current_frame
                        .insert((*render_entity, *visible_entity));
                    continue;
                };

                if !material.properties.shadows_enabled {
                    // If the material is not a shadow caster, we don't need to specialize it.
                    continue;
                }
                if !mesh_instance
                    .flags()
                    .contains(RenderMeshInstanceFlags::SHADOW_CASTER)
                {
                    continue;
                }
                let Some(mesh) = render_meshes.get(mesh_instance.mesh_asset_id()) else {
                    // Retry specialization once the mesh is ready.
                    view_pending_shadow_queues
                        .current_frame
                        .insert((*render_entity, *visible_entity));
                    continue;
                };

                let mut mesh_key =
                    *light_key | MeshPipelineKey::from_bits_retain(mesh.key_bits.bits());

                // Even though we don't use the lightmap in the shadow map, the
                // `SetMeshBindGroup` render command will bind the data for it. So
                // we need to include the appropriate flag in the mesh pipeline key
                // to ensure that the necessary bind group layout entries are
                // present.
                if render_lightmaps
                    .render_lightmaps
                    .contains_key(visible_entity)
                {
                    mesh_key |= MeshPipelineKey::LIGHTMAPPED;
                }

                mesh_key |= match material.properties.alpha_mode {
                    AlphaMode::Mask(_)
                    | AlphaMode::Blend
                    | AlphaMode::Premultiplied
                    | AlphaMode::Add
                    | AlphaMode::AlphaToCoverage => MeshPipelineKey::MAY_DISCARD,
                    _ => MeshPipelineKey::NONE,
                };

                if material.properties.prepass_reads_material() {
                    mesh_key |= MeshPipelineKey::PREPASS_READS_MATERIAL;
                }

                work_items.push(ShadowSpecializationWorkItem {
                    visible_entity: *visible_entity,
                    retained_view_entity: extracted_view_light.retained_view_entity,
                    mesh_key,
                    layout: mesh.layout.clone(),
                    properties: material.properties.clone(),
                    material_type_id: material_instance.asset_id.type_id(),
                });
            }
        }

        pending_shadow_queues.expire_stale_views(&all_shadow_views);
    }

    let depth_clip_control_supported = world
        .resource::<PrepassPipeline>()
        .depth_clip_control_supported;

    for item in work_items.drain(..) {
        let Some(prepass_specialize) = item.properties.prepass_specialize else {
            continue;
        };

        let key = ErasedMaterialPipelineKey {
            type_id: item.material_type_id,
            mesh_key: ErasedMeshPipelineKey::new(item.mesh_key),
            material_key: item.properties.material_key.clone(),
        };

        let emulate_unclipped_depth = item
            .mesh_key
            .contains(MeshPipelineKey::UNCLIPPED_DEPTH_ORTHO)
            && !depth_clip_control_supported;
        let is_depth_only_opaque = !item
            .mesh_key
            .intersects(MeshPipelineKey::MAY_DISCARD | MeshPipelineKey::PREPASS_READS_MATERIAL)
            && !emulate_unclipped_depth;
        let draw_function = if is_depth_only_opaque {
            item.properties
                .get_draw_function(ShadowsDepthOnlyDrawFunction)
        } else {
            item.properties.get_draw_function(ShadowsDrawFunction)
        };

        let Some(draw_function) = draw_function else {
            continue;
        };

        match prepass_specialize(world, &key, &item.layout, &item.properties) {
            Ok(pipeline_id) => {
                world
                    .resource_mut::<SpecializedShadowMaterialPipelineCache>()
                    .entry(item.retained_view_entity)
                    .or_default()
                    .insert(
                        item.visible_entity,
                        (pipeline_id, draw_function, is_depth_only_opaque),
                    );
            }
            Err(err) => error!("{}", err),
        }
    }

    // Delete specialized pipelines belonging to views that have expired.
    world
        .resource_mut::<SpecializedShadowMaterialPipelineCache>()
        .retain(|view, _| all_shadow_views.contains(view));
}

/// For each shadow cascade, iterates over all the meshes "visible" from it and
/// adds them to [`BinnedRenderPhase`]s or [`SortedRenderPhase`]s as
/// appropriate.
pub fn queue_shadows(
    render_mesh_instances: Res<RenderMeshInstances>,
    render_materials: Res<ErasedRenderAssets<PreparedMaterial>>,
    render_material_instances: Res<RenderMaterialInstances>,
    mut shadow_render_phases: ResMut<ViewBinnedRenderPhases<Shadow>>,
    gpu_preprocessing_support: Res<GpuPreprocessingSupport>,
    mesh_allocator: Res<MeshAllocator>,
    view_light_entities: Query<(&LightEntity, &ExtractedView, &RenderLayers)>,
    shadow_map_visible_entities_query: Query<&RenderShadowMapVisibleEntities>,
    specialized_material_pipeline_cache: Res<SpecializedShadowMaterialPipelineCache>,
    mut pending_shadow_queues: ResMut<PendingShadowQueues>,
    dirty_specializations: Res<DirtySpecializations>,
    mut mesh_instances_queued_this_iteration_scratch_space: Local<MainEntityHashSet>,
) {
    for (light_entity, extracted_view_light, view_light_render_layers) in &view_light_entities {
        let Some(shadow_phase) =
            shadow_render_phases.get_mut(&extracted_view_light.retained_view_entity)
        else {
            continue;
        };

        let Some(view_specialized_material_pipeline_cache) =
            specialized_material_pipeline_cache.get(&extracted_view_light.retained_view_entity)
        else {
            continue;
        };

        // Fetch the pending mesh material queues for this view.
        let view_pending_shadow_queues = pending_shadow_queues
            .get_mut(&extracted_view_light.retained_view_entity)
            .expect("View pending shadow queues should have been created in `specialize_shadows`");

        let visible_entities = get_shadow_map_visible_entities(
            &shadow_map_visible_entities_query,
            light_entity,
            extracted_view_light,
        );

        let Some(visible_entities) = visible_entities.get::<Mesh3d>() else {
            continue;
        };

        // First, remove meshes that need to be respecialized, and those that were removed, from the bins.
        for &main_entity in dirty_specializations
            .iter_to_dequeue(extracted_view_light.retained_view_entity, visible_entities)
        {
            shadow_phase.remove(main_entity);
        }

        // Now iterate through all newly-visible entities and those needing respecialization.
        for (render_entity, main_entity) in dirty_specializations.iter_to_queue(
            extracted_view_light.retained_view_entity,
            visible_entities,
            &view_pending_shadow_queues.prev_frame,
            &mut mesh_instances_queued_this_iteration_scratch_space,
        ) {
            let Some(&(pipeline_id, draw_function, is_depth_only_opaque)) =
                view_specialized_material_pipeline_cache.get(main_entity)
            else {
                continue;
            };

            let Some(mesh_instance) = render_mesh_instances.render_mesh_queue_data(*main_entity)
            else {
                // We couldn't fetch the mesh, probably because it hasn't
                // loaded yet. Add the entity to the list of pending shadows
                // and bail.
                view_pending_shadow_queues
                    .current_frame
                    .insert((*render_entity, *main_entity));
                continue;
            };
            if !mesh_instance
                .flags()
                .contains(RenderMeshInstanceFlags::SHADOW_CASTER)
            {
                continue;
            }

            let mesh_layers = mesh_instance.render_layers.as_ref().unwrap_or_default();
            if !view_light_render_layers.intersects(mesh_layers) {
                continue;
            }

            let material_bind_group_index = if is_depth_only_opaque {
                None
            } else {
                let Some(material_instance) = render_material_instances.instances.get(main_entity)
                else {
                    continue;
                };
                let Some(material) = render_materials.get(material_instance.asset_id) else {
                    // We couldn't fetch the material, probably because the
                    // material hasn't been loaded yet. Add the entity to the
                    // list of pending shadows and bail.
                    view_pending_shadow_queues
                        .current_frame
                        .insert((*render_entity, *main_entity));
                    continue;
                };
                Some(material.binding.group.0)
            };

            let Some(mesh_slabs) = mesh_allocator.mesh_slabs(&mesh_instance.mesh_asset_id()) else {
                continue;
            };

            let batch_set_key = ShadowBatchSetKey {
                pipeline: pipeline_id,
                draw_function,
                material_bind_group_index,
                slabs: mesh_slabs,
            };

            shadow_phase.add(
                batch_set_key,
                ShadowBinKey {
                    asset_id: mesh_instance.mesh_asset_id().into(),
                },
                (*render_entity, *main_entity),
                mesh_instance.current_uniform_index,
                BinnedRenderPhaseType::mesh(
                    mesh_instance.should_batch(),
                    &gpu_preprocessing_support,
                ),
            );
        }
    }
}

pub struct Shadow {
    /// Determines which objects can be placed into a *batch set*.
    ///
    /// Objects in a single batch set can potentially be multi-drawn together,
    /// if it's enabled and the current platform supports it.
    pub batch_set_key: ShadowBatchSetKey,
    /// Information that separates items into bins.
    pub bin_key: ShadowBinKey,
    pub representative_entity: (Entity, MainEntity),
    pub batch_range: Range<u32>,
    pub extra_index: PhaseItemExtraIndex,
}

/// Information that must be identical in order to place opaque meshes in the
/// same *batch set*.
///
/// A batch set is a set of batches that can be multi-drawn together, if
/// multi-draw is in use.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ShadowBatchSetKey {
    /// The identifier of the render pipeline.
    pub pipeline: CachedRenderPipelineId,

    /// The function used to draw.
    pub draw_function: DrawFunctionId,

    /// The ID of a bind group specific to the material.
    ///
    /// In the case of PBR, this is the `MaterialBindGroupIndex`.
    pub material_bind_group_index: Option<u32>,

    /// The IDs of the slabs of GPU memory in the mesh allocator that contain
    /// the mesh data.
    ///
    /// For non-mesh items, you can fill the [`MeshSlabs::vertex_slab_id`] with
    /// 0 if your items can be multi-drawn, or with a unique value if they
    /// can't.
    pub slabs: MeshSlabs,
}

impl PhaseItemBatchSetKey for ShadowBatchSetKey {
    fn indexed(&self) -> bool {
        self.slabs.index_slab_id.is_some()
    }
}

/// Data used to bin each object in the shadow map phase.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ShadowBinKey {
    /// The object.
    pub asset_id: UntypedAssetId,
}

impl PhaseItem for Shadow {
    #[inline]
    fn entity(&self) -> Entity {
        self.representative_entity.0
    }

    fn main_entity(&self) -> MainEntity {
        self.representative_entity.1
    }

    #[inline]
    fn draw_function(&self) -> DrawFunctionId {
        self.batch_set_key.draw_function
    }

    #[inline]
    fn batch_range(&self) -> &Range<u32> {
        &self.batch_range
    }

    #[inline]
    fn batch_range_mut(&mut self) -> &mut Range<u32> {
        &mut self.batch_range
    }

    #[inline]
    fn extra_index(&self) -> PhaseItemExtraIndex {
        self.extra_index.clone()
    }

    #[inline]
    fn batch_range_and_extra_index_mut(&mut self) -> (&mut Range<u32>, &mut PhaseItemExtraIndex) {
        (&mut self.batch_range, &mut self.extra_index)
    }
}

impl BinnedPhaseItem for Shadow {
    type BatchSetKey = ShadowBatchSetKey;
    type BinKey = ShadowBinKey;

    #[inline]
    fn new(
        batch_set_key: Self::BatchSetKey,
        bin_key: Self::BinKey,
        representative_entity: (Entity, MainEntity),
        batch_range: Range<u32>,
        extra_index: PhaseItemExtraIndex,
    ) -> Self {
        Shadow {
            batch_set_key,
            bin_key,
            representative_entity,
            batch_range,
            extra_index,
        }
    }
}

impl CachedRenderPipelinePhaseItem for Shadow {
    #[inline]
    fn cached_pipeline(&self) -> CachedRenderPipelineId {
        self.batch_set_key.pipeline
    }
}

pub const EARLY_SHADOW_PASS: bool = false;
pub const LATE_SHADOW_PASS: bool = true;

/// Renders the shadow maps that aren't associated with a specific view.
///
/// At present, these consist of the point and spot light shadow maps.
pub fn shared_shadow_pass<const IS_LATE: bool>(
    world: &World,
    view_light_query: ViewQuery<(Entity, &ShadowView, &ExtractedView, Has<OcclusionCulling>)>,
    shadow_render_phases: Res<ViewBinnedRenderPhases<Shadow>>,
    mut ctx: RenderContext,
) {
    let (view_light_entity, view_light, extracted_light_view, occlusion_culling) =
        view_light_query.into_inner();
    view_shadow_pass::<IS_LATE>(
        view_light_entity,
        view_light,
        extracted_light_view,
        occlusion_culling,
        world,
        &shadow_render_phases,
        &mut ctx,
    );
}

/// Renders the shadow maps that are associated with a specific view.
///
/// At present, these consist of the directional light shadows.
pub fn per_view_shadow_pass<const IS_LATE: bool>(
    world: &World,
    view: ViewQuery<&ViewLightEntities>,
    view_light_query: Query<(
        &ShadowView,
        &ExtractedView,
        Has<OcclusionCulling>,
        Has<PreprocessBindGroups>,
        Has<SkipGpuPreprocess>,
        Has<NoIndirectDrawing>,
    )>,
    shadow_render_phases: Res<ViewBinnedRenderPhases<Shadow>>,
    preprocess_pipelines: Option<Res<PreprocessPipelines>>,
    build_indirect_params_bind_groups: Option<Res<BuildIndirectParametersBindGroups>>,
    pipeline_cache: Res<PipelineCache>,
    indirect_parameters_buffers: Option<Res<IndirectParametersBuffers>>,
    build_indirect_parameters_metadata: Option<Res<BuildIndirectParametersMetadata>>,
    mut ctx: RenderContext,
) {
    let view_lights = view.into_inner();

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(ctx.command_encoder(), "per_view_shadow_pass");

    for view_light_entity in view_lights.lights.iter().copied() {
        let Ok((
            view_light,
            extracted_light_view,
            occlusion_culling,
            has_preprocess_bind_groups,
            has_skip_gpu_preprocess,
            has_no_indirect_drawing,
        )) = view_light_query.get(view_light_entity)
        else {
            continue;
        };

        // Make sure to build indirect parameters here, as the normal
        // `*_prepass_build_indirect_parameters` functions only run for root
        // views, and this shadow view isn't a root view.
        if has_preprocess_bind_groups
            && !has_skip_gpu_preprocess
            && !has_no_indirect_drawing
            && let (Some(preprocess_pipelines), Some(build_indirect_parameters_metadata)) =
                (&preprocess_pipelines, &build_indirect_parameters_metadata)
        {
            run_build_indirect_parameters(
                &mut ctx,
                extracted_light_view.retained_view_entity,
                build_indirect_params_bind_groups.as_deref(),
                &pipeline_cache,
                indirect_parameters_buffers.as_deref(),
                build_indirect_parameters_metadata,
                if IS_LATE {
                    &preprocess_pipelines.late_phase
                } else {
                    &preprocess_pipelines.early_phase
                },
                if IS_LATE {
                    "late_view_shadow_indirect_parameters_building"
                } else {
                    "early_view_shadow_indirect_parameters_building"
                },
            );
        }

        // Draw the shadow map.
        view_shadow_pass::<IS_LATE>(
            view_light_entity,
            view_light,
            extracted_light_view,
            occlusion_culling,
            world,
            &shadow_render_phases,
            &mut ctx,
        );
    }

    time_span.end(ctx.command_encoder());
}

/// A common helper function to render a shadow map.
fn view_shadow_pass<const IS_LATE: bool>(
    view_light_entity: Entity,
    view_light: &ShadowView,
    extracted_light_view: &ExtractedView,
    occlusion_culling: bool,
    world: &World,
    shadow_render_phases: &ViewBinnedRenderPhases<Shadow>,
    ctx: &mut RenderContext,
) {
    if IS_LATE && !occlusion_culling {
        return;
    }

    let Some(shadow_phase) = shadow_render_phases.get(&extracted_light_view.retained_view_entity)
    else {
        return;
    };

    #[cfg(feature = "trace")]
    let _shadow_pass_span = info_span!("", "{}", view_light.pass_name).entered();

    let depth_stencil_attachment = Some(view_light.depth_attachment.get_attachment(StoreOp::Store));

    let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some(&view_light.pass_name),
        color_attachments: &[],
        depth_stencil_attachment,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    if let Err(err) = shadow_phase.render(&mut render_pass, world, view_light_entity) {
        error!("Error encountered while rendering the shadow phase {err:?}");
    }
}

/// Creates the [`ClusterableObjectType`] data for a point or spot light.
fn point_or_spot_light_to_clusterable(point_light: &ExtractedPointLight) -> ClusterableObjectType {
    match point_light.spot_light_angles {
        Some((_, outer_angle)) => ClusterableObjectType::SpotLight {
            outer_angle,
            shadow_maps_enabled: point_light.shadow_maps_enabled,
            volumetric: point_light.volumetric,
        },
        None => ClusterableObjectType::PointLight {
            shadow_maps_enabled: point_light.shadow_maps_enabled,
            volumetric: point_light.volumetric,
        },
    }
}

/// Returns the [`RenderShadowMapVisibleEntities`] table corresponding to the
/// given [`LightEntity`].
fn get_shadow_map_visible_entities<'w, 's: 'w>(
    shadow_map_visible_entities_query: &'w Query<'w, 's, &'_ RenderShadowMapVisibleEntities>,
    light_entity: &'_ LightEntity,
    extracted_view_light: &'_ ExtractedView,
) -> &'w RenderVisibleEntities {
    match light_entity {
        LightEntity::Directional { light_entity, .. } => {
            let retained_view_entity = extracted_view_light.retained_view_entity;
            &shadow_map_visible_entities_query
                .get(*light_entity)
                .expect("Failed to get directional light visible entities")
                .subviews
                .get(&retained_view_entity)
                .expect("Failed to get directional light visible entities for cascade")
                .1
        }
        LightEntity::Point {
            light_entity,
            face_index,
        } => {
            // We replace the auxiliary entity with `None`
            // because all cubemap views for a single point light
            // currently share the same set of visible entities.
            let retained_view_entity = RetainedViewEntity {
                main_entity: extracted_view_light.retained_view_entity.main_entity,
                auxiliary_entity: None,
                subview_index: *face_index as u32,
            };
            &shadow_map_visible_entities_query
                .get(*light_entity)
                .expect("Failed to get point light visible entities")
                .subviews
                .get(&retained_view_entity)
                .expect("Failed to get point light visible entity for face")
                .1
        }
        LightEntity::Spot { light_entity } => {
            // We replace the auxiliary entity with `None`
            // because all shadow maps for a single spot light
            // currently share the same set of visible entities.
            let retained_view_entity = RetainedViewEntity {
                main_entity: extracted_view_light.retained_view_entity.main_entity,
                auxiliary_entity: None,
                subview_index: 0,
            };
            &shadow_map_visible_entities_query
                .get(*light_entity)
                .expect("Failed to get spot light visible entities")
                .subviews
                .get(&retained_view_entity)
                .expect("Failed to get spot light visible entity for view")
                .1
        }
    }
}

/// An extraction system that determines the origin for LOD computation for
/// point and spot light shadow maps and updates the [`RenderShadowLodOrigin`]
/// with the result.
///
/// See [`ShadowLodOrigin`] for more details on the algorithm that this system
/// uses.
pub fn extract_shadow_lod_origin(
    global_transform_query: Extract<Query<&GlobalTransform>>,
    mut camera_query: Extract<Query<(Entity, &RenderTarget), With<Camera>>>,
    mut shadow_lod_origin_query: Extract<Query<Entity, With<ShadowLodOrigin>>>,
    mut lights_query: Extract<Query<Entity, Or<(With<PointLight>, With<SpotLight>)>>>,
    mut render_shadow_lod_origin: ResMut<RenderShadowLodOrigin>,
) {
    match bevy_light::get_shadow_lod_origin(
        camera_query.transmute_lens_filtered(),
        shadow_lod_origin_query.transmute_lens_filtered(),
        lights_query.transmute_lens_filtered(),
    )
    .and_then(|shadow_lod_origin_entity| global_transform_query.get(shadow_lod_origin_entity).ok())
    {
        Some(global_transform) => {
            render_shadow_lod_origin.0 = global_transform.translation();
        }
        None => render_shadow_lod_origin.0 = Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::system::RunSystemOnce;
    use bevy_render::MainWorld;

    fn hiding_light_despawns_shadow_views(light: impl Bundle) {
        let mut render_world = World::new();
        render_world.add_observer(remove_point_and_spot_light_view_entities);
        let views: Vec<_> = (0..6).map(|_| render_world.spawn_empty().id()).collect();
        let render_entity = render_world
            .spawn(PointAndSpotLightViewEntities(views.clone()))
            .id();

        let mut main_world = MainWorld::default();
        main_world.init_resource::<PointLightShadowMap>();
        main_world.init_resource::<DirectionalLightShadowMap>();
        main_world.spawn((light, RenderEntity::from(render_entity)));
        render_world.insert_resource(main_world);

        render_world.run_system_once(extract_lights).unwrap();

        assert!(views.iter().all(|&e| render_world.get_entity(e).is_err()));
    }

    #[test]
    fn hiding_point_light_despawns_shadow_views() {
        hiding_light_despawns_shadow_views(PointLight::default());
    }

    #[test]
    fn hiding_spot_light_despawns_shadow_views() {
        hiding_light_despawns_shadow_views(SpotLight::default());
    }

    fn create_dummy_render_device() -> (RenderDevice, RenderQueue) {
        use bevy_platform::future::block_on;
        use wgpu::{
            BackendOptions, Backends, DeviceDescriptor, Instance, InstanceDescriptor,
            InstanceFlags, NoopBackendOptions, RequestAdapterOptions,
        };

        let instance = Instance::new(InstanceDescriptor {
            backends: Backends::NOOP,
            flags: InstanceFlags::default(),
            memory_budget_thresholds: Default::default(),
            display: None,
            backend_options: BackendOptions {
                noop: NoopBackendOptions {
                    enable: true,
                    limits: Some(wgpu::Limits::default()),
                    ..Default::default()
                },
                ..Default::default()
            },
        });

        let adapter = block_on(instance.request_adapter(&RequestAdapterOptions::default()))
            .expect("the noop backend should always produce an adapter");
        let (device, queue) = block_on(adapter.request_device(&DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("the noop backend should always produce a device");

        (RenderDevice::from(device), RenderQueue::new(queue))
    }

    struct ShadowArrayTestWorld {
        world: World,
        view_entity: Entity,
        directional_light: Option<Entity>,
        spot_lights: Vec<Entity>,
        point_lights: Vec<Entity>,
        next_main_entity: u32,
    }

    impl ShadowArrayTestWorld {
        fn new() -> Self {
            let (render_device, render_queue) = create_dummy_render_device();

            let mut world = World::new();
            world.insert_resource(TextureCache::default());
            world.insert_resource(render_device);
            world.insert_resource(render_queue);
            world.insert_resource(GlobalClusterableObjectMeta::new(BufferBindingType::Uniform));
            world.insert_resource(LightMeta::default());
            world.insert_resource(ShadowMapArrayCache::default());
            world.insert_resource(GlobalAmbientLight::default());
            world.insert_resource(PointLightShadowMap::default());
            world.insert_resource(DirectionalLightShadowMap { size: 256 });
            world.insert_resource(ViewBinnedRenderPhases::<Shadow>::default());
            world.insert_resource(GpuPreprocessingSupport {
                max_supported_mode: GpuPreprocessingMode::None,
            });
            world.insert_resource(LightKeyCache::default());
            world.insert_resource(SpecializedShadowMaterialPipelineCache::default());

            let main_view_entity = Entity::from_raw_u32(0).unwrap();
            let view_entity = world
                .spawn((
                    Camera3d::default(),
                    MainEntity::from(main_view_entity),
                    ExtractedView {
                        retained_view_entity: RetainedViewEntity::new(
                            MainEntity::from(main_view_entity),
                            None,
                            0,
                        ),
                        clip_from_view: Mat4::IDENTITY,
                        world_from_view: GlobalTransform::IDENTITY,
                        clip_from_world: None,
                        target_format: TextureFormat::Rgba8UnormSrgb,
                        viewport: UVec4::new(0, 0, 64, 64),
                        color_grading: bevy_render::view::ColorGrading::default(),
                        invert_culling: false,
                    },
                    ExtractedClusterConfig {
                        near: 0.1,
                        far: 1000.0,
                        dimensions: bevy_math::UVec3::new(1, 1, 1),
                    },
                ))
                .id();

            world.insert_resource(SortedCameras(vec![bevy_render::camera::SortedCamera {
                entity: view_entity,
                order: 0,
                target: None,
                output_mode: bevy_camera::CameraOutputMode::default(),
            }]));

            let main_directional_entity = Entity::from_raw_u32(1).unwrap();
            let mut cascades = EntityHashMap::default();
            cascades.insert(
                view_entity,
                (0..4).map(|_| Cascade::default()).collect::<Vec<_>>(),
            );
            let mut frusta = EntityHashMap::default();
            frusta.insert(
                view_entity,
                (0..4).map(|_| Frustum::default()).collect::<Vec<_>>(),
            );
            let directional_light = world
                .spawn((
                    MainEntity::from(main_directional_entity),
                    ExtractedDirectionalLight {
                        color: LinearRgba::WHITE,
                        illuminance: 1.0,
                        transform: GlobalTransform::IDENTITY,
                        shadow_maps_enabled: true,
                        contact_shadows_enabled: false,
                        volumetric: false,
                        affects_lightmapped_mesh_diffuse: false,
                        shadow_depth_bias: 0.0,
                        shadow_normal_bias: 0.0,
                        cascade_shadow_config: CascadeShadowConfig {
                            bounds: vec![10.0, 20.0, 30.0, 40.0],
                            overlap_proportion: 0.2,
                            minimum_distance: 0.0,
                        },
                        cascades,
                        frusta,
                        soft_shadow_size: None,
                        occlusion_culling: false,
                        sun_disk_angular_size: 0.0,
                        sun_disk_intensity: 0.0,
                    },
                    RenderLayers::default(),
                ))
                .id();

            let mut test_world = Self {
                world,
                view_entity,
                directional_light: Some(directional_light),
                spot_lights: Vec::new(),
                point_lights: Vec::new(),
                next_main_entity: 2,
            };
            test_world.set_spots_visible(true);
            test_world
        }

        fn set_spots_visible(&mut self, visible: bool) {
            let mut lights = mem::take(&mut self.spot_lights);
            self.set_lights_visible(&mut lights, Some((0.3, 0.5)), visible);
            self.spot_lights = lights;
        }

        fn set_point_lights_visible(&mut self, visible: bool) {
            let mut lights = mem::take(&mut self.point_lights);
            self.set_lights_visible(&mut lights, None, visible);
            self.point_lights = lights;
        }

        fn despawn_directional_light(&mut self) {
            if let Some(entity) = self.directional_light.take() {
                self.world.despawn(entity);
            }
        }

        fn set_lights_visible(
            &mut self,
            lights: &mut Vec<Entity>,
            spot_light_angles: Option<(f32, f32)>,
            visible: bool,
        ) {
            if !visible {
                for entity in lights.drain(..) {
                    self.world.despawn(entity);
                }
                return;
            }
            if !lights.is_empty() {
                return;
            }
            for _ in 0..4 {
                let main_entity = self.next_main_entity;
                self.next_main_entity += 1;
                let entity = self
                    .world
                    .spawn((
                        MainEntity::from(Entity::from_raw_u32(main_entity).unwrap()),
                        ExtractedPointLight {
                            color: LinearRgba::WHITE,
                            intensity: 1.0,
                            range: 50.0,
                            radius: 0.1,
                            transform: GlobalTransform::from_xyz(0.0, 5.0, 0.0),
                            shadow_maps_enabled: true,
                            contact_shadows_enabled: false,
                            shadow_depth_bias: 0.0,
                            shadow_normal_bias: 0.0,
                            shadow_map_near_z: 0.1,
                            spot_light_angles,
                            volumetric: false,
                            soft_shadows_enabled: false,
                            affects_lightmapped_mesh_diffuse: false,
                        },
                        PointAndSpotLightViewEntities::default(),
                        RenderLayers::default(),
                    ))
                    .id();
                if spot_light_angles.is_some() {
                    self.world.entity_mut(entity).insert(Frustum::default());
                } else {
                    self.world
                        .entity_mut(entity)
                        .insert(CubemapFrusta::default());
                }
                lights.push(entity);
            }
        }

        fn shadow_bindings(&self) -> &ViewShadowBindings {
            self.world
                .get::<ViewShadowBindings>(self.view_entity)
                .expect("prepare_lights should insert ViewShadowBindings")
        }

        fn run_frame(&mut self) -> (TextureId, u32) {
            let world = &mut self.world;
            world.run_system_once(prepare_lights).unwrap();
            world.resource_mut::<TextureCache>().update();
            let bindings = world
                .get::<ViewShadowBindings>(self.view_entity)
                .expect("prepare_lights should insert ViewShadowBindings");
            (
                bindings.directional_light_depth_texture.id(),
                bindings
                    .directional_light_depth_texture
                    .depth_or_array_layers(),
            )
        }
    }

    #[test]
    fn directional_shadow_array_is_not_reallocated_when_spot_lights_leave() {
        let mut test_world = ShadowArrayTestWorld::new();

        let (mut previous_id, layers) = test_world.run_frame();
        assert_eq!(layers, 8, "4 directional cascades + 4 spot shadow maps");

        let mut directional_array_allocations = 0;
        for _ in 0..25 {
            test_world.set_spots_visible(false);
            for _ in 0..2 {
                let (id, _) = test_world.run_frame();
                if id != previous_id {
                    directional_array_allocations += 1;
                    previous_id = id;
                }
            }

            test_world.set_spots_visible(true);
            for _ in 0..2 {
                let (id, layers) = test_world.run_frame();
                assert_eq!(layers, 8);
                if id != previous_id {
                    directional_array_allocations += 1;
                    previous_id = id;
                }
            }
        }

        assert_eq!(
            directional_array_allocations, 0,
            "the directional/spot shadow array was reallocated {directional_array_allocations} times \
             in 100 frames while spot lights left and returned"
        );
    }

    #[test]
    fn directional_shadow_array_resets_when_shadow_map_size_changes() {
        let mut test_world = ShadowArrayTestWorld::new();

        let (initial_id, layers) = test_world.run_frame();
        assert_eq!(layers, 8);

        // Hiding the spot lights alone keeps the cached layer count.
        test_world.set_spots_visible(false);
        let (hidden_id, layers) = test_world.run_frame();
        assert_eq!(layers, 8);
        assert_eq!(initial_id, hidden_id);

        // Changing the shadow map size starts the high-water mark over, so the
        // new array only has the four directional cascade layers while the spot
        // lights are hidden.
        test_world
            .world
            .resource_mut::<DirectionalLightShadowMap>()
            .size = 128;
        let (resized_id, layers) = test_world.run_frame();
        assert_eq!(layers, 4);
        assert_ne!(initial_id, resized_id);
        assert_eq!(
            test_world
                .world
                .get::<ViewShadowBindings>(test_world.view_entity)
                .unwrap()
                .directional_light_depth_texture
                .width(),
            128
        );

        // Showing the spot lights grows the new array, and hiding them again
        // keeps it.
        test_world.set_spots_visible(true);
        let (visible_id, layers) = test_world.run_frame();
        assert_eq!(layers, 8);
        assert_ne!(resized_id, visible_id);

        test_world.set_spots_visible(false);
        let (hidden_again_id, layers) = test_world.run_frame();
        assert_eq!(layers, 8);
        assert_eq!(visible_id, hidden_again_id);
    }

    #[test]
    fn point_shadow_array_is_not_reallocated_when_point_lights_leave() {
        let mut test_world = ShadowArrayTestWorld::new();
        test_world.set_spots_visible(false);
        test_world.set_point_lights_visible(true);

        test_world.run_frame();
        let mut previous_id = test_world.shadow_bindings().point_light_depth_texture.id();
        assert_eq!(
            test_world
                .shadow_bindings()
                .point_light_depth_texture
                .depth_or_array_layers(),
            4 * 6,
            "4 point light cube maps"
        );

        let mut point_array_allocations = 0;
        for _ in 0..25 {
            for visible in [false, true] {
                test_world.set_point_lights_visible(visible);
                for _ in 0..2 {
                    test_world.run_frame();
                    let id = test_world.shadow_bindings().point_light_depth_texture.id();
                    if id != previous_id {
                        point_array_allocations += 1;
                        previous_id = id;
                    }
                }
            }
        }

        assert_eq!(
            point_array_allocations, 0,
            "the point light shadow array was reallocated {point_array_allocations} times \
             in 100 frames while point lights left and returned"
        );
    }

    #[test]
    fn shadow_arrays_shrink_to_placeholder_after_lights_are_gone() {
        let mut test_world = ShadowArrayTestWorld::new();
        test_world.set_point_lights_visible(true);
        let (_, layers) = test_world.run_frame();
        assert_eq!(layers, 8);

        test_world.set_spots_visible(false);
        test_world.set_point_lights_visible(false);
        test_world.despawn_directional_light();

        for _ in 1..SHADOW_MAP_ARRAY_SHRINK_DELAY_FRAMES {
            let (_, layers) = test_world.run_frame();
            assert_eq!(layers, 8, "short visibility changes keep the array");
        }

        test_world.run_frame();
        let bindings = test_world.shadow_bindings();
        let directional = &bindings.directional_light_depth_texture;
        assert_eq!(
            (
                directional.width(),
                directional.height(),
                directional.depth_or_array_layers()
            ),
            (1, 1, 1),
            "the directional/spot shadow array should drop to the placeholder"
        );
        let point = &bindings.point_light_depth_texture;
        assert_eq!(
            (point.width(), point.height(), point.depth_or_array_layers()),
            (1, 1, 6),
            "the point light shadow array should drop to the placeholder"
        );
    }

    #[test]
    fn shadow_map_array_layers_grow_immediately() {
        let mut layers = ShadowMapArrayLayers::default();
        assert_eq!(layers.update(1024, 0), 0);
        assert_eq!(layers.update(1024, 3), 3);
        assert_eq!(layers.update(1024, 8), 8);
    }

    #[test]
    fn shadow_map_array_layers_ignore_short_flicker() {
        for low in [0, 4] {
            for run_length in [1, 2] {
                let mut layers = ShadowMapArrayLayers::default();
                assert_eq!(layers.update(1024, 8), 8);
                for frame in 0..SHADOW_MAP_ARRAY_SHRINK_DELAY_FRAMES * 4 {
                    let needed = if (frame / run_length) % 2 == 0 {
                        low
                    } else {
                        8
                    };
                    assert_eq!(
                        layers.update(1024, needed),
                        8,
                        "needing {low} and 8 layers in runs of {run_length} frames \
                         changed the array size at frame {frame}"
                    );
                }
            }
        }
    }

    #[test]
    fn shadow_map_array_layers_shrink_after_delay() {
        let mut layers = ShadowMapArrayLayers::default();
        assert_eq!(layers.update(1024, 8), 8);
        for _ in 1..SHADOW_MAP_ARRAY_SHRINK_DELAY_FRAMES {
            assert_eq!(layers.update(1024, 4), 8);
        }
        assert_eq!(layers.update(1024, 4), 4);
        assert_eq!(layers.update(1024, 4), 4);
    }

    #[test]
    fn shadow_map_array_layers_shrink_to_largest_recent_need() {
        let mut layers = ShadowMapArrayLayers::default();
        assert_eq!(layers.update(1024, 8), 8);
        assert_eq!(layers.update(1024, 6), 8);
        for _ in 2..SHADOW_MAP_ARRAY_SHRINK_DELAY_FRAMES {
            assert_eq!(layers.update(1024, 2), 8);
        }
        assert_eq!(layers.update(1024, 2), 6);
    }

    #[test]
    fn shadow_map_array_layers_drop_to_placeholder_without_lights() {
        let mut layers = ShadowMapArrayLayers::default();
        assert_eq!(layers.update(1024, 8), 8);
        for _ in 1..SHADOW_MAP_ARRAY_SHRINK_DELAY_FRAMES {
            assert_eq!(layers.update(1024, 0), 8);
        }
        assert_eq!(layers.update(1024, 0), 0);
    }

    #[test]
    fn shadow_map_array_layers_restart_when_map_size_changes() {
        let mut layers = ShadowMapArrayLayers::default();
        assert_eq!(layers.update(1024, 8), 8);
        assert_eq!(layers.update(512, 4), 4);
        assert_eq!(layers.update(512, 0), 4);
    }
}
