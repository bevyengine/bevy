use core::{cell::Cell, mem};

use bevy_app::Plugin;
use bevy_asset::{embedded_asset, load_embedded_asset, AssetId, AssetServer, Handle};
use bevy_camera::{visibility::ViewVisibility, Camera2d, CompositingSpace};
use bevy_core_pipeline::tonemapping::{color_grading_key_flags, TonemappingPipelineKeyFlags};
use bevy_platform::collections::HashMap;
use bevy_render::view::ColorGrading;
use bevy_render::{
    camera::{DirtySortKeys, DirtySpecializations, DirtyWireframeSpecializations, ExtractedCamera},
    erased_render_asset::ErasedRenderAssets,
    material_bind_groups::{
        MaterialBindGroupIndex, MaterialBindGroupSlot, MaterialBindingId, RenderMaterialBindings,
    },
    mesh::{allocator::MeshSlabId, MeshMetadata, MeshMetadataFallbackBuffer},
    render_phase::ViewSortedRenderPhases,
    render_resource::binding_types::{storage_buffer_read_only, uniform_buffer_sized},
    sync_world::MainEntityHashSet,
    RenderStartup,
};
use bevy_shader::{load_shader_library, Shader, ShaderDefVal, ShaderSettings};

use crate::{
    prepare_pending_mesh_material2d_queues, tonemapping_pipeline_key, PendingMeshMaterial2dQueues,
    RenderMaterial2dInstances,
};
use bevy_core_pipeline::{
    core_2d::{AlphaMask2d, Opaque2d, Transparent2d, CORE_2D_DEPTH_FORMAT},
    tonemapping::{
        get_lut_bind_group_layout_entries, get_lut_bindings, DebandDither, Tonemapping,
        TonemappingLuts,
    },
};
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{
    change_detection::Tick,
    prelude::*,
    query::ROQueryItem,
    system::{lifetimeless::*, SystemChangeTick, SystemParamItem},
};
use bevy_math::{Affine3, Affine3Ext, FloatOrd, Vec4};
use bevy_mesh::{
    BaseMeshPipelineKey, Mesh, Mesh2d, MeshAttributeCompressionFlags, MeshTag,
    MeshVertexBufferLayoutRef,
};
use bevy_render::prelude::Msaa;
use bevy_render::{
    batching::{
        gpu_preprocessing::IndirectParametersMetadata,
        no_gpu_preprocessing::{
            self, batch_and_prepare_binned_render_phase, batch_and_prepare_sorted_render_phase,
            write_batched_instance_buffer, BatchedInstanceBuffer,
        },
        GetBatchData, GetFullBatchData, NoAutomaticBatching,
    },
    globals::{GlobalsBuffer, GlobalsUniform},
    mesh::{allocator::MeshAllocator, RenderMesh, RenderMeshBufferInfo},
    render_asset::RenderAssets,
    render_phase::{
        sort_phase_system, PhaseItem, PhaseItemExtraIndex, RenderCommand, RenderCommandResult,
        TrackedRenderPass,
    },
    render_resource::{binding_types::uniform_buffer, *},
    renderer::RenderDevice,
    sync_world::{MainEntity, MainEntityHashMap},
    texture::{FallbackImage, GpuImage},
    view::{
        texture_format_from_code, texture_format_to_code, ExtractedView, ResolveCompositingSpaces,
        ResolvedCompositingSpace, ViewUniform, ViewUniformOffset, ViewUniforms,
    },
    Extract, ExtractSchedule, GpuResourceAppExt, Render, RenderApp, RenderSystems,
};
use bevy_transform::components::GlobalTransform;
use bevy_utils::default;
use nonmax::NonMaxU32;
use static_assertions::const_assert_eq;
use tracing::error;

use super::PreparedMaterial2d;

#[derive(Default)]
pub struct Mesh2dRenderPlugin;

impl Plugin for Mesh2dRenderPlugin {
    fn build(&self, app: &mut bevy_app::App) {
        load_shader_library!(app, "vertex_output.wesl");
        load_shader_library!(app, "vertex_input.wesl");
        load_shader_library!(app, "view_bindings.wesl");
        load_shader_library!(app, "types.wesl");
        load_shader_library!(app, "functions.wesl");

        embedded_asset!(app, "mesh2d.wesl");

        // These bindings should be loaded as a shader library, but it depends on runtime
        // information, so we will load it in a system.
        embedded_asset!(app, "bindings.wesl");

        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .init_resource::<Mesh2dBindGroup>()
                .init_resource::<ViewKeyCache>()
                .init_resource::<RenderMesh2dInstances>()
                .allow_ambiguous_resource::<RenderMesh2dInstances>()
                .init_gpu_resource::<SpecializedMeshPipelines<Mesh2dPipeline>>()
                .add_systems(
                    RenderStartup,
                    (
                        init_mesh_2d_pipeline,
                        init_batched_instance_buffer,
                        load_mesh2d_bindings,
                    ),
                )
                .allow_ambiguous_resource::<BatchedInstanceBuffer<Mesh2dUniform>>()
                .add_systems(ExtractSchedule, extract_2d_meshes)
                .init_resource::<PendingMeshMaterial2dQueues>()
                .add_systems(
                    Render,
                    (
                        prepare_pending_mesh_material2d_queues.in_set(RenderSystems::Specialize),
                        refresh_mesh2d_sort_keys
                            .in_set(RenderSystems::PhaseSort)
                            .before(sort_phase_system::<Transparent2d>),
                        check_views_need_specialization
                            .in_set(RenderSystems::CreateViews)
                            .after(ResolveCompositingSpaces),
                        batch_and_prepare_binned_render_phase::<Opaque2d, Mesh2dPipeline>
                            .in_set(RenderSystems::PrepareResources),
                        batch_and_prepare_binned_render_phase::<AlphaMask2d, Mesh2dPipeline>
                            .in_set(RenderSystems::PrepareResources),
                        batch_and_prepare_sorted_render_phase::<Transparent2d, Mesh2dPipeline>
                            .in_set(RenderSystems::PrepareResources),
                        write_batched_instance_buffer::<Mesh2dPipeline>
                            .in_set(RenderSystems::PrepareResourcesFlush),
                        prepare_mesh2d_bind_group.in_set(RenderSystems::PrepareBindGroups),
                        prepare_mesh2d_view_bind_groups.in_set(RenderSystems::PrepareBindGroups),
                        no_gpu_preprocessing::clear_batched_cpu_instance_buffers::<Mesh2dPipeline>
                            .in_set(RenderSystems::Cleanup)
                            .after(RenderSystems::Render),
                    ),
                );
        }
    }
}

#[derive(Resource, Deref, DerefMut, Default, Debug, Clone)]
pub struct ViewKeyCache(MainEntityHashMap<Mesh2dPipelineKey>);

pub fn check_views_need_specialization(
    mut view_key_cache: ResMut<ViewKeyCache>,
    mut dirty_specializations: ResMut<DirtySpecializations>,
    mut dirty_wireframe_specializations: ResMut<DirtyWireframeSpecializations>,
    cameras: Query<(
        &MainEntity,
        &ExtractedView,
        &ExtractedCamera,
        &Msaa,
        Option<&Tonemapping>,
        Option<&DebandDither>,
        Option<&ResolvedCompositingSpace>,
    )>,
) {
    for (view_entity, view, camera, msaa, tonemapping, dither, resolved_space) in &cameras {
        let mut view_key = Mesh2dPipelineKey::from_msaa_samples(msaa.samples())
            | Mesh2dPipelineKey::from_target_format(view.target_format)
            | Mesh2dPipelineKey::from_compositing_space(ResolvedCompositingSpace::space(
                resolved_space,
            ));

        if camera.tonemap_in_shader
            && let Some(tonemapping) = tonemapping
        {
            view_key |= Mesh2dPipelineKey::TONEMAP_IN_SHADER;
            view_key |= tonemapping_pipeline_key(*tonemapping);
            view_key |= Mesh2dPipelineKey::from_color_grading(&view.color_grading);
            if let Some(DebandDither::Enabled) = dither {
                view_key |= Mesh2dPipelineKey::DEBAND_DITHER;
            }
        }

        if !view_key_cache
            .get_mut(view_entity)
            .is_some_and(|current_key| *current_key == view_key)
        {
            view_key_cache.insert(*view_entity, view_key);
            dirty_specializations
                .views
                .insert(view.retained_view_entity);
            dirty_wireframe_specializations
                .views
                .insert(view.retained_view_entity);
        }
    }
}

pub fn init_batched_instance_buffer(mut commands: Commands, render_device: Res<RenderDevice>) {
    commands.insert_resource(BatchedInstanceBuffer::<Mesh2dUniform>::new(
        &render_device.limits(),
    ));
}

pub(crate) fn load_mesh2d_bindings(
    render_device: Res<RenderDevice>,
    asset_server: Res<AssetServer>,
) {
    let mut mesh_bindings_shader_defs = Vec::with_capacity(1);

    if let Some(per_object_buffer_batch_size) =
        GpuArrayBuffer::<Mesh2dUniform>::batch_size(&render_device.limits())
    {
        mesh_bindings_shader_defs.push(ShaderDefVal::UInt(
            "PER_OBJECT_BUFFER_BATCH_SIZE".into(),
            per_object_buffer_batch_size,
        ));
    }

    if bevy_render::storage_buffers_are_unsupported(&render_device.limits()) {
        mesh_bindings_shader_defs.push("METADATA_USE_UNIFORM_BUFFERS".into());
    }

    // Load the mesh_bindings shader module here as it depends on runtime information about
    // whether storage buffers are supported, or the maximum uniform buffer binding size.
    let handle: Handle<Shader> =
        load_embedded_asset!(asset_server.as_ref(), "bindings.wesl", move |settings| {
            *settings = ShaderSettings {
                shader_defs: mesh_bindings_shader_defs.clone(),
            };
        });
    // Forget the handle so we don't have to store it anywhere, and we keep the embedded asset
    // loaded. Note: This is what happens in `load_shader_library` internally.
    mem::forget(handle);
}

#[derive(Component)]
pub struct Mesh2dTransforms {
    pub world_from_local: Affine3,
    pub flags: u32,
}

#[derive(ShaderType, Clone, Copy)]
pub struct Mesh2dUniform {
    // Affine 4x3 matrix transposed to 3x4
    pub world_from_local: [Vec4; 3],
    // 3x3 matrix packed in mat2x4 and f32 as:
    //   [0].xyz, [1].x,
    //   [1].yz, [2].xy
    //   [2].z
    pub local_from_world_transpose_a: [Vec4; 2],
    pub local_from_world_transpose_b: f32,
    pub flags: u32,
    pub material_bind_group_slot: u32,
    pub tag: u32,
    pub metadata_index: u32,
}

impl Mesh2dUniform {
    /// Creates a new [`Mesh2dUniform`] from the given transform, bind group
    /// slot, tag, and optional metadata index.
    pub fn from_components(
        mesh_transforms: &Mesh2dTransforms,
        material_bind_group_slot: MaterialBindGroupSlot,
        tag: u32,
        metadata_index: Option<u32>,
    ) -> Self {
        let (local_from_world_transpose_a, local_from_world_transpose_b) =
            mesh_transforms.world_from_local.inverse_transpose_3x3();
        Self {
            world_from_local: mesh_transforms.world_from_local.to_transpose(),
            local_from_world_transpose_a,
            local_from_world_transpose_b,
            material_bind_group_slot: material_bind_group_slot.0,
            flags: mesh_transforms.flags,
            tag,
            metadata_index: metadata_index.unwrap_or(0),
        }
    }
}

// NOTE: These must match the bit flags in bevy_sprite_render/src/mesh2d/mesh2d.wesl!
bitflags::bitflags! {
    #[repr(transparent)]
    pub struct MeshFlags: u32 {
        const NONE                       = 0;
        const UNINITIALIZED              = 0xFFFF;
    }
}

pub struct RenderMesh2dInstance {
    pub transforms: Mesh2dTransforms,
    pub material_bindings_index: MaterialBindingId,
    pub mesh_asset_id: AssetId<Mesh>,
    pub automatic_batching: bool,
    pub tag: u32,
}

#[derive(Default, Resource, Deref, DerefMut)]
pub struct RenderMesh2dInstances(MainEntityHashMap<RenderMesh2dInstance>);

#[derive(Component, Default)]
pub struct Mesh2dMarker;

type Mesh2dExtractionQuery = (
    Entity,
    Read<ViewVisibility>,
    Read<GlobalTransform>,
    Read<Mesh2d>,
    Option<Read<MeshTag>>,
    Has<NoAutomaticBatching>,
);

/// A render-world system that finds all 2D meshes in the main world that have
/// been added, changed, or removed since the last frame and updates
/// [`RenderMesh2dInstances`] accordingly.
pub fn extract_2d_meshes(
    mut render_mesh_instances: ResMut<RenderMesh2dInstances>,
    render_material_instances: Res<RenderMaterial2dInstances>,
    render_material_bindings: Res<RenderMaterialBindings>,
    changed_meshes_query: Extract<
        Query<
            Mesh2dExtractionQuery,
            Or<(
                Changed<ViewVisibility>,
                Changed<GlobalTransform>,
                Changed<Mesh2d>,
                Changed<MeshTag>,
                Changed<NoAutomaticBatching>,
            )>,
        >,
    >,
    all_meshes_query: Extract<Query<Mesh2dExtractionQuery>>,
    (
        mut removed_mesh2d_components,
        mut removed_no_automatic_batching_components,
        mut removed_mesh_tag_components,
    ): (
        Extract<RemovedComponents<Mesh2d>>,
        Extract<RemovedComponents<NoAutomaticBatching>>,
        Extract<RemovedComponents<MeshTag>>,
    ),
    mut reextract_entities: Local<MainEntityHashSet>,
    mut reextract_entities_temp: Local<MainEntityHashSet>,
    mut dirty_sort_keys: ResMut<DirtySortKeys>,
) {
    mem::swap(&mut *reextract_entities, &mut *reextract_entities_temp);

    // First, process meshes that we recorded as potentially needing to be
    // reextracted on the previous frame.

    for reextract_entity in reextract_entities_temp.drain().chain(
        removed_no_automatic_batching_components
            .read()
            .chain(removed_mesh_tag_components.read())
            .map(MainEntity::from),
    ) {
        let Ok((_, view_visibility, transform, handle, tag, no_automatic_batching)) =
            all_meshes_query.get(reextract_entity.entity())
        else {
            continue;
        };

        extract_2d_mesh(
            reextract_entity,
            view_visibility,
            transform,
            handle,
            tag,
            no_automatic_batching,
            &mut render_mesh_instances,
            &render_material_instances,
            &render_material_bindings,
            &mut reextract_entities,
            &mut dirty_sort_keys,
        );
    }

    // Next, process meshes that changed.
    for (entity, view_visibility, transform, handle, tag, no_automatic_batching) in
        &changed_meshes_query
    {
        extract_2d_mesh(
            entity.into(),
            view_visibility,
            transform,
            handle,
            tag,
            no_automatic_batching,
            &mut render_mesh_instances,
            &render_material_instances,
            &render_material_bindings,
            &mut reextract_entities,
            &mut dirty_sort_keys,
        );
    }

    // Now remove meshes corresponding to entities that lost their `Mesh2d`
    // components.
    // Only queue a mesh for removal if we didn't pick it up above.
    // It's possible that the `Mesh2d` component was removed and re-added in the
    // same frame.
    for entity in removed_mesh2d_components.read() {
        let main_entity = MainEntity::from(entity);
        if !changed_meshes_query.contains(*main_entity)
            && !reextract_entities.contains(&main_entity)
        {
            render_mesh_instances.remove(&main_entity);
        }
    }
}

/// Extracts a single 2D mesh instance from the main world to
/// `RenderMesh2dInstances` in the render world if it's ready.
///
/// If the mesh isn't ready, this method instead adds the instance to
/// `reextract_entities` and returns.
fn extract_2d_mesh(
    main_entity: MainEntity,
    view_visibility: &ViewVisibility,
    transform: &GlobalTransform,
    handle: &Mesh2d,
    tag: Option<&MeshTag>,
    no_automatic_batching: bool,
    render_mesh_instances: &mut RenderMesh2dInstances,
    render_material_instances: &RenderMaterial2dInstances,
    render_material_bindings: &RenderMaterialBindings,
    reextract_entities: &mut MainEntityHashSet,
    dirty_sort_keys: &mut DirtySortKeys,
) {
    // If the mesh is invisible, we don't extract it. Remove it from the render
    // world too, if it's there.
    if !view_visibility.get() {
        render_mesh_instances.remove(&main_entity);
        return;
    }

    // Look up the material index. If we couldn't fetch the material index,
    // then the material hasn't been prepared yet, perhaps because it hasn't
    // yet loaded.
    let Some(mesh_material) = render_material_instances.get(&main_entity) else {
        reextract_entities.insert(main_entity);
        return;
    };
    // The material may not be prepared yet (it was created this frame). Extract
    // the instance anyway with a placeholder binding; `specialize_material2d_meshes`
    // writes the real binding once the material is prepared, which happens
    // before batching reads it.
    let mesh_material_binding_id = render_material_bindings
        .get(mesh_material)
        .copied()
        .unwrap_or_default();

    // Go ahead and extract the mesh instance.
    let z = transform.translation().z;
    let old = render_mesh_instances.insert(
        main_entity,
        RenderMesh2dInstance {
            transforms: Mesh2dTransforms {
                world_from_local: transform.affine().into(),
                flags: MeshFlags::empty().bits(),
            },
            material_bindings_index: mesh_material_binding_id,
            mesh_asset_id: handle.0.id(),
            automatic_batching: !no_automatic_batching,
            tag: tag.map_or(0, |i| **i),
        },
    );
    // A 2D sort key depends only on z, so moves in x/y don't need a refresh.
    if old.is_some_and(|old| old.transforms.world_from_local.translation.z != z) {
        dirty_sort_keys.insert(main_entity);
    }
}

#[derive(Resource, Clone)]
pub struct Mesh2dPipeline {
    pub view_layout: BindGroupLayoutDescriptor,
    pub mesh_layout: BindGroupLayoutDescriptor,
    pub shader: Handle<Shader>,
    pub per_object_buffer_batch_size: Option<u32>,
}

pub fn init_mesh_2d_pipeline(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    asset_server: Res<AssetServer>,
) {
    let tonemapping_lut_entries = get_lut_bind_group_layout_entries();
    let view_layout = BindGroupLayoutDescriptor::new(
        "mesh2d_view_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::VERTEX_FRAGMENT,
            (
                uniform_buffer::<ViewUniform>(true),
                uniform_buffer::<GlobalsUniform>(false),
                tonemapping_lut_entries[0].visibility(ShaderStages::FRAGMENT),
                tonemapping_lut_entries[1].visibility(ShaderStages::FRAGMENT),
            ),
        ),
    );

    let limits = render_device.limits();
    let mesh_layout = BindGroupLayoutDescriptor::new(
        "mesh2d_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::VERTEX_FRAGMENT,
            (
                GpuArrayBuffer::<Mesh2dUniform>::binding_layout(&limits),
                if bevy_render::storage_buffers_are_unsupported(&limits) {
                    uniform_buffer_sized(false, BufferSize::new(size_of::<MeshMetadata>() as u64))
                } else {
                    storage_buffer_read_only::<MeshMetadata>(false)
                },
            ),
        ),
    );

    commands.insert_resource(Mesh2dPipeline {
        view_layout,
        mesh_layout,
        per_object_buffer_batch_size: GpuArrayBuffer::<Mesh2dUniform>::batch_size(
            &render_device.limits(),
        ),
        shader: load_embedded_asset!(asset_server.as_ref(), "mesh2d.wesl"),
    });
}

/// Caches the last mesh's metadata index while batching, since consecutive items usually share a mesh.
#[derive(Default)]
pub struct LastMeshMetadata(Cell<Option<((Tick, u64), u32)>>);

impl LastMeshMetadata {
    fn metadata_index(
        &self,
        allocator: &MeshAllocator,
        run: Tick,
        mesh: &AssetId<Mesh>,
    ) -> Option<u32> {
        let lookup = || {
            allocator
                .mesh_metadata_slice(mesh)
                .map(|slice| slice.range.start)
        };
        // `Uuid` ids are rare for 2D meshes and have no cheap key.
        let AssetId::Index { index, .. } = mesh else {
            return lookup();
        };
        let key = (run, index.to_bits());
        if let Some((cached, metadata_index)) = self.0.get()
            && cached == key
        {
            return Some(metadata_index);
        }
        let metadata_index = lookup()?;
        self.0.set(Some((key, metadata_index)));
        Some(metadata_index)
    }
}

impl GetBatchData for Mesh2dPipeline {
    type Param = (
        SRes<RenderMesh2dInstances>,
        SRes<MeshAllocator>,
        SystemChangeTick,
        Local<'static, LastMeshMetadata>,
    );
    type BatchSetCompareData = AssetId<Mesh>;
    type BatchCompareData = MaterialBindGroupIndex;
    type BufferData = Mesh2dUniform;

    fn get_batch_data(
        (mesh_instances, mesh_allocator, tick, last): &SystemParamItem<Self::Param>,
        (_entity, main_entity): (Entity, MainEntity),
    ) -> Option<(
        Self::BufferData,
        Option<(Self::BatchSetCompareData, Self::BatchCompareData)>,
    )> {
        let mesh_instance = mesh_instances.get(&main_entity)?;
        let metadata_index = last.metadata_index(
            mesh_allocator,
            tick.this_run(),
            &mesh_instance.mesh_asset_id,
        );
        let material_bind_group_index = mesh_instance.material_bindings_index;

        Some((
            Mesh2dUniform::from_components(
                &mesh_instance.transforms,
                material_bind_group_index.slot,
                mesh_instance.tag,
                metadata_index,
            ),
            mesh_instance
                .automatic_batching
                .then_some((mesh_instance.mesh_asset_id, material_bind_group_index.group)),
        ))
    }
}

impl GetFullBatchData for Mesh2dPipeline {
    type BufferInputData = ();

    fn get_binned_batch_data(
        (mesh_instances, mesh_allocator, tick, last): &SystemParamItem<Self::Param>,
        main_entity: MainEntity,
    ) -> Option<Self::BufferData> {
        let mesh_instance = mesh_instances.get(&main_entity)?;
        let metadata_index = last.metadata_index(
            mesh_allocator,
            tick.this_run(),
            &mesh_instance.mesh_asset_id,
        );
        let material_bind_group_index = mesh_instance.material_bindings_index;

        Some(Mesh2dUniform::from_components(
            &mesh_instance.transforms,
            material_bind_group_index.slot,
            mesh_instance.tag,
            metadata_index,
        ))
    }

    fn get_index_and_compare_data(
        _: &SystemParamItem<Self::Param>,
        _query_item: MainEntity,
    ) -> Option<(
        NonMaxU32,
        Option<(Self::BatchSetCompareData, Self::BatchCompareData)>,
    )> {
        error!(
            "`get_index_and_compare_data` is only intended for GPU mesh uniform building, \
            but this is not yet implemented for 2d meshes"
        );
        None
    }

    fn get_binned_index(
        _: &SystemParamItem<Self::Param>,
        _query_item: MainEntity,
    ) -> Option<NonMaxU32> {
        error!(
            "`get_binned_index` is only intended for GPU mesh uniform building, \
            but this is not yet implemented for 2d meshes"
        );
        None
    }

    fn write_batch_indirect_parameters_metadata(
        indexed: bool,
        base_output_index: u32,
        batch_set_index: Option<NonMaxU32>,
        indirect_parameters_buffer: &mut bevy_render::batching::gpu_preprocessing::UntypedPhaseIndirectParametersBuffers,
        indirect_parameters_offset: u32,
    ) {
        // Note that `IndirectParameters` covers both of these structures, even
        // though they actually have distinct layouts. See the comment above that
        // type for more information.
        let indirect_parameters = IndirectParametersMetadata {
            base_output_index,
            batch_set_index: match batch_set_index {
                None => !0,
                Some(batch_set_index) => u32::from(batch_set_index),
            },
            // These fields are unused in the 2D pipeline.
            mesh_index: 0,
            early_instance_count: 0,
            late_instance_count: 0,
        };

        if indexed {
            indirect_parameters_buffer
                .indexed
                .set(indirect_parameters_offset, indirect_parameters);
        } else {
            indirect_parameters_buffer
                .non_indexed
                .set(indirect_parameters_offset, indirect_parameters);
        }
    }
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    #[repr(transparent)]
    // NOTE: Apparently quadro drivers support up to 64x MSAA.
    // MSAA uses the highest 3 bits for the MSAA log2(sample count) to support up to 128x MSAA.
    // FIXME: make normals optional?
    // NB: This must be compatible with [`BaseMeshPipelineKey`].
    pub struct Mesh2dPipelineKey: u64 {
        const NONE                              = 0;
        const TONEMAP_IN_SHADER                 = 1 << 0;
        const DEBAND_DITHER                     = 1 << 1;
        const BLEND_ALPHA                       = 1 << 2;
        const MAY_DISCARD                       = 1 << 3;
        const SRGB_COMPOSITING                  = 1 << 4;
        const OKLAB_COMPOSITING                 = 1 << 5;
        const HUE_ROTATE                        = 1 << 11;
        const WHITE_BALANCE                     = 1 << 12;
        const SECTIONAL_COLOR_GRADING           = 1 << 13;
        const TONEMAP_METHOD_RESERVED_BITS      = Self::TONEMAP_METHOD_MASK_BITS << Self::TONEMAP_METHOD_SHIFT_BITS;
        const TONEMAP_METHOD_LINEAR             = 0 << Self::TONEMAP_METHOD_SHIFT_BITS;
        const TONEMAP_METHOD_REINHARD           = 1 << Self::TONEMAP_METHOD_SHIFT_BITS;
        const TONEMAP_METHOD_REINHARD_LUMINANCE = 2 << Self::TONEMAP_METHOD_SHIFT_BITS;
        const TONEMAP_METHOD_ACES_FITTED        = 3 << Self::TONEMAP_METHOD_SHIFT_BITS;
        const TONEMAP_METHOD_AGX                = 4 << Self::TONEMAP_METHOD_SHIFT_BITS;
        const TONEMAP_METHOD_SOMEWHAT_BORING_DISPLAY_TRANSFORM = 5 << Self::TONEMAP_METHOD_SHIFT_BITS;
        const TONEMAP_METHOD_TONY_MC_MAPFACE    = 6 << Self::TONEMAP_METHOD_SHIFT_BITS;
        const TONEMAP_METHOD_BLENDER_FILMIC     = 7 << Self::TONEMAP_METHOD_SHIFT_BITS;
        const TONEMAP_METHOD_PBR_NEUTRAL        = 8 << Self::TONEMAP_METHOD_SHIFT_BITS;
    }
}

// Ensure that the bits of `BaseMeshPipelineKey` don't overlap with the bits of `MeshPipelineKey`
// except the inherited bits.
const_assert_eq!(
    BaseMeshPipelineKey::all().bits() & Mesh2dPipelineKey::all().bits(),
    0
);

impl Mesh2dPipelineKey {
    pub(crate) fn from_color_grading(color_grading: &ColorGrading) -> Self {
        let flags = color_grading_key_flags(color_grading);
        let mut key = Self::empty();
        key.set(
            Self::HUE_ROTATE,
            flags.contains(TonemappingPipelineKeyFlags::HUE_ROTATE),
        );
        key.set(
            Self::WHITE_BALANCE,
            flags.contains(TonemappingPipelineKeyFlags::WHITE_BALANCE),
        );
        key.set(
            Self::SECTIONAL_COLOR_GRADING,
            flags.contains(TonemappingPipelineKeyFlags::SECTIONAL_COLOR_GRADING),
        );
        key
    }

    const COLOR_TARGET_FORMAT_MASK_BITS: u64 =
        bevy_render::view::COLOR_TARGET_FORMAT_MASK_BITS as u64;
    const COLOR_TARGET_FORMAT_SHIFT_BITS: u32 = 6;
    const MSAA_MASK_BITS: u64 = 0b111;
    const MSAA_SHIFT_BITS: u64 = BaseMeshPipelineKey::STRIP_INDEX_FORMAT_SHIFT_BITS
        - Self::MSAA_MASK_BITS.count_ones() as u64;
    const TONEMAP_METHOD_MASK_BITS: u64 = 0b1111;
    const TONEMAP_METHOD_SHIFT_BITS: u64 =
        Self::MSAA_SHIFT_BITS - Self::TONEMAP_METHOD_MASK_BITS.count_ones() as u64;
    pub const INDEX_FORMAT_MASK_BITS: u64 = 0b11;
    pub const INDEX_FORMAT_SHIFT_BITS: u64 =
        Self::TONEMAP_METHOD_SHIFT_BITS - Self::TONEMAP_METHOD_MASK_BITS.count_ones() as u64;

    pub fn from_msaa_samples(msaa_samples: u32) -> Self {
        let msaa_bits = ((msaa_samples.trailing_zeros() as u64) & Self::MSAA_MASK_BITS)
            << Self::MSAA_SHIFT_BITS;
        Self::from_bits_retain(msaa_bits)
    }

    /// Create a pipeline key from the view's color target format.
    #[inline]
    pub fn from_target_format(format: TextureFormat) -> Self {
        let code = texture_format_to_code(format)
            .expect("Texture format is not supported by the pipeline") as u64;
        Self::from_bits_retain(
            (code & Self::COLOR_TARGET_FORMAT_MASK_BITS) << Self::COLOR_TARGET_FORMAT_SHIFT_BITS,
        )
    }

    /// Color target format of the main pass for this pipeline key.
    #[inline]
    pub fn target_format(&self) -> TextureFormat {
        let code = ((self.bits() >> Self::COLOR_TARGET_FORMAT_SHIFT_BITS)
            & Self::COLOR_TARGET_FORMAT_MASK_BITS) as u8;
        texture_format_from_code(code)
            .expect("Unknown bits in `COLOR_TARGET_FORMAT_MASK_BITS` of the pipeline key")
    }

    /// Key bits for a view's resolved [`CompositingSpace`].
    #[inline]
    pub fn from_compositing_space(space: Option<CompositingSpace>) -> Self {
        match space {
            Some(CompositingSpace::Srgb) => Self::SRGB_COMPOSITING,
            Some(CompositingSpace::Oklab) => Self::OKLAB_COMPOSITING,
            Some(CompositingSpace::Linear) | None => Self::NONE,
        }
    }

    pub fn msaa_samples(&self) -> u32 {
        1 << ((self.bits() >> Self::MSAA_SHIFT_BITS) & Self::MSAA_MASK_BITS)
    }

    pub fn as_base_mesh_pipeline_key(&self) -> BaseMeshPipelineKey {
        BaseMeshPipelineKey::from_bits_retain(self.bits())
    }
}

impl From<u64> for Mesh2dPipelineKey {
    fn from(value: u64) -> Self {
        Mesh2dPipelineKey::from_bits_retain(value)
    }
}

impl From<Mesh2dPipelineKey> for u64 {
    fn from(value: Mesh2dPipelineKey) -> Self {
        value.bits()
    }
}

impl SpecializedMeshPipeline for Mesh2dPipeline {
    type Key = Mesh2dPipelineKey;

    fn specialize(
        &self,
        key: Self::Key,
        layout: &MeshVertexBufferLayoutRef,
    ) -> Result<RenderPipelineDescriptor, SpecializedMeshPipelineError> {
        let mut shader_defs = Vec::new();
        let mut vertex_attributes = Vec::new();

        if layout.0.contains(Mesh::ATTRIBUTE_POSITION) {
            shader_defs.push("VERTEX_POSITIONS".into());
            if layout
                .0
                .get_attribute_compression()
                .contains(MeshAttributeCompressionFlags::COMPRESS_POSITION)
            {
                shader_defs.push("VERTEX_POSITIONS_COMPRESSED".into());
            }
            vertex_attributes.push(Mesh::ATTRIBUTE_POSITION.at_shader_location(0));
        }

        if layout.0.contains(Mesh::ATTRIBUTE_NORMAL) {
            shader_defs.push("VERTEX_NORMALS".into());
            if layout
                .0
                .get_attribute_compression()
                .contains(MeshAttributeCompressionFlags::COMPRESS_NORMAL)
            {
                shader_defs.push("VERTEX_NORMALS_COMPRESSED".into());
            }
            vertex_attributes.push(Mesh::ATTRIBUTE_NORMAL.at_shader_location(1));
        }

        if layout.0.contains(Mesh::ATTRIBUTE_UV_0) {
            shader_defs.push("VERTEX_UVS".into());
            if layout
                .0
                .get_attribute_compression()
                .contains(MeshAttributeCompressionFlags::COMPRESS_UV0)
            {
                shader_defs.push("VERTEX_UVS_COMPRESSED".into());
            }
            vertex_attributes.push(Mesh::ATTRIBUTE_UV_0.at_shader_location(2));
        }

        if layout.0.contains(Mesh::ATTRIBUTE_TANGENT) {
            shader_defs.push("VERTEX_TANGENTS".into());
            if layout
                .0
                .get_attribute_compression()
                .contains(MeshAttributeCompressionFlags::COMPRESS_TANGENT)
            {
                shader_defs.push("VERTEX_TANGENTS_COMPRESSED".into());
            }
            vertex_attributes.push(Mesh::ATTRIBUTE_TANGENT.at_shader_location(3));
        }

        if layout.0.contains(Mesh::ATTRIBUTE_COLOR) {
            shader_defs.push("VERTEX_COLORS".into());
            vertex_attributes.push(Mesh::ATTRIBUTE_COLOR.at_shader_location(4));
        }

        if key.contains(Mesh2dPipelineKey::TONEMAP_IN_SHADER) {
            shader_defs.push("TONEMAP_IN_SHADER".into());
            if key.contains(Mesh2dPipelineKey::HUE_ROTATE) {
                shader_defs.push("HUE_ROTATE".into());
            }
            if key.contains(Mesh2dPipelineKey::WHITE_BALANCE) {
                shader_defs.push("WHITE_BALANCE".into());
            }
            if key.contains(Mesh2dPipelineKey::SECTIONAL_COLOR_GRADING) {
                shader_defs.push("SECTIONAL_COLOR_GRADING".into());
            }
            shader_defs.push(ShaderDefVal::UInt(
                "TONEMAPPING_LUT_TEXTURE_BINDING_INDEX".into(),
                2,
            ));
            shader_defs.push(ShaderDefVal::UInt(
                "TONEMAPPING_LUT_SAMPLER_BINDING_INDEX".into(),
                3,
            ));

            let method = key.intersection(Mesh2dPipelineKey::TONEMAP_METHOD_RESERVED_BITS);

            match method {
                Mesh2dPipelineKey::TONEMAP_METHOD_LINEAR => {
                    shader_defs.push("TONEMAP_METHOD_LINEAR".into());
                }
                Mesh2dPipelineKey::TONEMAP_METHOD_REINHARD => {
                    shader_defs.push("TONEMAP_METHOD_REINHARD".into());
                }
                Mesh2dPipelineKey::TONEMAP_METHOD_REINHARD_LUMINANCE => {
                    shader_defs.push("TONEMAP_METHOD_REINHARD_LUMINANCE".into());
                }
                Mesh2dPipelineKey::TONEMAP_METHOD_ACES_FITTED => {
                    shader_defs.push("TONEMAP_METHOD_ACES_FITTED".into());
                }
                Mesh2dPipelineKey::TONEMAP_METHOD_AGX => {
                    shader_defs.push("TONEMAP_METHOD_AGX".into());
                }
                Mesh2dPipelineKey::TONEMAP_METHOD_SOMEWHAT_BORING_DISPLAY_TRANSFORM => {
                    shader_defs.push("TONEMAP_METHOD_SOMEWHAT_BORING_DISPLAY_TRANSFORM".into());
                }
                Mesh2dPipelineKey::TONEMAP_METHOD_BLENDER_FILMIC => {
                    shader_defs.push("TONEMAP_METHOD_BLENDER_FILMIC".into());
                }
                Mesh2dPipelineKey::TONEMAP_METHOD_TONY_MC_MAPFACE => {
                    shader_defs.push("TONEMAP_METHOD_TONY_MC_MAPFACE".into());
                }
                Mesh2dPipelineKey::TONEMAP_METHOD_PBR_NEUTRAL => {
                    shader_defs.push("TONEMAP_METHOD_PBR_NEUTRAL".into());
                }
                _ => {}
            }
            // Debanding is tied to tonemapping in the shader, cannot run without it.
            if key.contains(Mesh2dPipelineKey::DEBAND_DITHER) {
                shader_defs.push("DEBAND_DITHER".into());
            }
        }

        if key.contains(Mesh2dPipelineKey::MAY_DISCARD) {
            shader_defs.push("MAY_DISCARD".into());
        }
        if key.contains(Mesh2dPipelineKey::SRGB_COMPOSITING) {
            shader_defs.push("SRGB_OUTPUT".into());
        }
        if key.contains(Mesh2dPipelineKey::OKLAB_COMPOSITING) {
            shader_defs.push("OKLAB_OUTPUT".into());
        }

        let vertex_buffer_layout = layout.0.get_layout(&vertex_attributes)?;

        let format = key.target_format();

        let (depth_write_enabled, label, blend);
        if key.contains(Mesh2dPipelineKey::BLEND_ALPHA) {
            label = "transparent_mesh2d_pipeline";
            blend = Some(BlendState::ALPHA_BLENDING);
            depth_write_enabled = false;
        } else {
            label = "opaque_mesh2d_pipeline";
            blend = None;
            depth_write_enabled = true;
        }

        Ok(RenderPipelineDescriptor {
            vertex: VertexState {
                shader: self.shader.clone(),
                shader_defs: shader_defs.clone(),
                buffers: vec![vertex_buffer_layout],
                ..default()
            },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs,
                targets: vec![Some(ColorTargetState {
                    format,
                    blend,
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            layout: vec![self.view_layout.clone(), self.mesh_layout.clone()],
            primitive: PrimitiveState {
                front_face: FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: PolygonMode::Fill,
                conservative: false,
                topology: key.as_base_mesh_pipeline_key().primitive_topology(),
                strip_index_format: key.as_base_mesh_pipeline_key().strip_index_format(),
            },
            depth_stencil: Some(DepthStencilState {
                format: CORE_2D_DEPTH_FORMAT,
                depth_write_enabled: Some(depth_write_enabled),
                depth_compare: Some(CompareFunction::GreaterEqual),
                stencil: StencilState {
                    front: StencilFaceState::IGNORE,
                    back: StencilFaceState::IGNORE,
                    read_mask: 0,
                    write_mask: 0,
                },
                bias: DepthBiasState {
                    constant: 0,
                    slope_scale: 0.0,
                    clamp: 0.0,
                },
            }),
            multisample: MultisampleState {
                count: key.msaa_samples(),
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            label: Some(label.into()),
            ..default()
        })
    }
}

#[derive(Resource, Default)]
pub struct Mesh2dBindGroup {
    /// Maps metadata slab ID to bind group.
    pub value: HashMap<MeshSlabId, BindGroup>,
}

pub fn prepare_mesh2d_bind_group(
    mesh2d_pipeline: Res<Mesh2dPipeline>,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    mesh2d_uniforms: Res<BatchedInstanceBuffer<Mesh2dUniform>>,
    mesh_allocator: Res<MeshAllocator>,
    mut mesh2d_bind_group: ResMut<Mesh2dBindGroup>,
    metadata_fallback_buffer: Res<MeshMetadataFallbackBuffer>,
) {
    let Some(binding) = mesh2d_uniforms.instance_data_binding() else {
        return;
    };
    for metadata_slab_id in mesh_allocator.metadata_slabs() {
        let metadata_buffer = mesh_allocator
            .buffer_for_slab(metadata_slab_id)
            .unwrap_or(&metadata_fallback_buffer.buffer);
        mesh2d_bind_group.value.insert(
            metadata_slab_id,
            render_device.create_bind_group(
                "mesh2d_bind_group",
                &pipeline_cache.get_bind_group_layout(&mesh2d_pipeline.mesh_layout),
                &BindGroupEntries::with_indices((
                    (0, binding.clone()),
                    (
                        1,
                        BindingResource::Buffer(BufferBinding {
                            buffer: metadata_buffer,
                            offset: 0,
                            size: None,
                        }),
                    ),
                )),
            ),
        );
    }
}

#[derive(Component)]
pub struct Mesh2dViewBindGroup {
    pub value: BindGroup,
}

pub fn prepare_mesh2d_view_bind_groups(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    mesh2d_pipeline: Res<Mesh2dPipeline>,
    view_uniforms: Res<ViewUniforms>,
    views: Query<(Entity, &Tonemapping), (With<ExtractedView>, With<Camera2d>)>,
    globals_buffer: Res<GlobalsBuffer>,
    tonemapping_luts: Res<TonemappingLuts>,
    images: Res<RenderAssets<GpuImage>>,
    fallback_image: Res<FallbackImage>,
) {
    let (Some(view_binding), Some(globals)) = (
        view_uniforms.uniforms.binding(),
        globals_buffer.buffer.binding(),
    ) else {
        return;
    };

    for (entity, tonemapping) in &views {
        let lut_bindings =
            get_lut_bindings(&images, &tonemapping_luts, tonemapping, &fallback_image);
        let view_bind_group = render_device.create_bind_group(
            "mesh2d_view_bind_group",
            &pipeline_cache.get_bind_group_layout(&mesh2d_pipeline.view_layout),
            &BindGroupEntries::sequential((
                view_binding.clone(),
                globals.clone(),
                lut_bindings.0,
                lut_bindings.1,
            )),
        );

        commands.entity(entity).insert(Mesh2dViewBindGroup {
            value: view_bind_group,
        });
    }
}

pub struct SetMesh2dViewBindGroup<const I: usize>;
impl<P: PhaseItem, const I: usize> RenderCommand<P> for SetMesh2dViewBindGroup<I> {
    type Param = ();
    type ViewQuery = (Read<ViewUniformOffset>, Read<Mesh2dViewBindGroup>);
    type ItemQuery = ();

    #[inline]
    fn render<'w>(
        _item: &P,
        (view_uniform, mesh2d_view_bind_group): ROQueryItem<'w, '_, Self::ViewQuery>,
        _view: Option<()>,
        _param: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        pass.set_bind_group(I, &mesh2d_view_bind_group.value, &[view_uniform.offset]);

        RenderCommandResult::Success
    }
}

pub struct SetMesh2dBindGroup<const I: usize>;
impl<P: PhaseItem, const I: usize> RenderCommand<P> for SetMesh2dBindGroup<I> {
    type Param = (
        SRes<Mesh2dBindGroup>,
        SRes<RenderMesh2dInstances>,
        SRes<MeshAllocator>,
        SRes<MeshMetadataFallbackBuffer>,
    );
    type ViewQuery = ();
    type ItemQuery = ();

    #[inline]
    fn render<'w>(
        item: &P,
        _view: (),
        _item_query: Option<()>,
        (mesh2d_bind_group, render_mesh2d_instances, mesh_allocator,metadata_fallback_buffer): SystemParamItem<
            'w,
            '_,
            Self::Param,
        >,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let render_mesh2d_instances = render_mesh2d_instances.into_inner();
        let mesh_allocator = mesh_allocator.into_inner();
        let mesh2d_bind_group = mesh2d_bind_group.into_inner();

        let Some(RenderMesh2dInstance { mesh_asset_id, .. }) =
            render_mesh2d_instances.get(&item.main_entity())
        else {
            return RenderCommandResult::Skip;
        };
        let metadata_slab_id = mesh_allocator
            .key_to_slab
            .get(&bevy_render::mesh::allocator::MeshAllocationKey::new(
                *mesh_asset_id,
                bevy_render::mesh::allocator::ElementClass::Metadata,
            ))
            .cloned()
            .unwrap_or(metadata_fallback_buffer.slab_id);
        let Some(bind_group) = &mesh2d_bind_group.value.get(&metadata_slab_id) else {
            return RenderCommandResult::Failure(
                "The mesh2d bind group wasn't set in the render phase. \
            It should be set by the `prepare_mesh2d_bind_group` system.\n\
            This is a bevy bug! Please open an issue.",
            );
        };

        let mut dynamic_offsets: [u32; 1] = Default::default();
        let mut offset_count = 0;
        if let PhaseItemExtraIndex::DynamicOffset(dynamic_offset) = item.extra_index() {
            dynamic_offsets[offset_count] = dynamic_offset;
            offset_count += 1;
        }
        pass.set_bind_group(I, bind_group, &dynamic_offsets[..offset_count]);
        RenderCommandResult::Success
    }
}

pub struct DrawMesh2d;
impl<P: PhaseItem> RenderCommand<P> for DrawMesh2d {
    type Param = (
        SRes<RenderAssets<RenderMesh>>,
        SRes<RenderMesh2dInstances>,
        SRes<MeshAllocator>,
    );
    type ViewQuery = ();
    type ItemQuery = ();

    #[inline]
    fn render<'w>(
        item: &P,
        _view: (),
        _item_query: Option<()>,
        (meshes, render_mesh2d_instances, mesh_allocator): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let meshes = meshes.into_inner();
        let render_mesh2d_instances = render_mesh2d_instances.into_inner();
        let mesh_allocator = mesh_allocator.into_inner();

        let Some(RenderMesh2dInstance { mesh_asset_id, .. }) =
            render_mesh2d_instances.get(&item.main_entity())
        else {
            return RenderCommandResult::Skip;
        };
        let Some(gpu_mesh) = meshes.get(*mesh_asset_id) else {
            return RenderCommandResult::Skip;
        };
        let Some(vertex_buffer_slice) = mesh_allocator.mesh_vertex_slice(mesh_asset_id) else {
            return RenderCommandResult::Skip;
        };

        pass.set_vertex_buffer(0, vertex_buffer_slice.buffer.slice(..));

        let batch_range = item.batch_range();
        match &gpu_mesh.buffer_info {
            RenderMeshBufferInfo::Indexed {
                index_format,
                count,
            } => {
                let Some(index_buffer_slice) = mesh_allocator.mesh_index_slice(mesh_asset_id)
                else {
                    return RenderCommandResult::Skip;
                };

                pass.set_index_buffer(index_buffer_slice.buffer.slice(..), *index_format);

                pass.draw_indexed(
                    index_buffer_slice.range.start..(index_buffer_slice.range.start + count),
                    vertex_buffer_slice.range.start as i32,
                    batch_range.clone(),
                );
            }
            RenderMeshBufferInfo::NonIndexed => {
                pass.draw(vertex_buffer_slice.range, batch_range.clone());
            }
        }
        RenderCommandResult::Success
    }
}

/// Sets the sort key of the retained `Transparent2d` item of every mesh in
/// [`DirtySortKeys`] from the mesh's current `z`.
pub fn refresh_mesh2d_sort_keys(
    dirty_sort_keys: Res<DirtySortKeys>,
    render_mesh_instances: Res<RenderMesh2dInstances>,
    render_material_instances: Res<RenderMaterial2dInstances>,
    render_materials: Res<ErasedRenderAssets<PreparedMaterial2d>>,
    mut transparent_phases: ResMut<ViewSortedRenderPhases<Transparent2d>>,
) {
    for main_entity in dirty_sort_keys.iter() {
        let mut items = transparent_phases
            .values_mut()
            .filter_map(|phase| phase.get_main_mut(*main_entity))
            .peekable();
        if items.peek().is_none() {
            continue;
        }

        let Some(mesh_instance) = render_mesh_instances.get(main_entity) else {
            continue;
        };
        let Some(material) = render_material_instances
            .get(main_entity)
            .and_then(|asset_id| render_materials.get(*asset_id))
        else {
            continue;
        };
        let mesh_z = mesh_instance.transforms.world_from_local.translation.z;
        for item in items {
            item.sort_key = FloatOrd(mesh_z + material.properties.depth_bias);
        }
    }
}

#[cfg(test)]
mod color_grading_key_tests {
    use super::*;

    #[test]
    fn color_grading_bits_do_not_overlap_the_target_format_or_msaa() {
        let mut color_grading = ColorGrading::default();
        color_grading.global.hue = 1.0;
        color_grading.global.tint = 1.0;
        color_grading.shadows.saturation = 0.0;

        let key = Mesh2dPipelineKey::from_color_grading(&color_grading);
        assert_eq!(key.iter().count(), 3);

        let format = Mesh2dPipelineKey::from_target_format(TextureFormat::Rgba16Float);
        let msaa = Mesh2dPipelineKey::from_msaa_samples(8);
        assert!((key.bits() & (format.bits() | msaa.bits())) == 0);
        assert_eq!((key | format).target_format(), TextureFormat::Rgba16Float);
        assert_eq!((key | msaa).msaa_samples(), 8);
    }
}
