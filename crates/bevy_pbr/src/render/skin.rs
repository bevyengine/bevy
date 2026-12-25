use core::mem::{self, size_of};
use core::ops::Range;

use bevy_asset::{prelude::AssetChanged, Assets};
use bevy_camera::visibility::ViewVisibility;
use bevy_ecs::prelude::*;
use bevy_math::Mat4;
use bevy_mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy_render::render_resource::{Buffer, BufferDescriptor};
use bevy_render::settings::WgpuLimits;
use bevy_render::sync_world::{MainEntity, MainEntityHashMap};
use bevy_render::{
    batching::NoAutomaticBatching,
    render_resource::BufferUsages,
    renderer::{RenderDevice, RenderQueue},
    Extract,
};
use bevy_tasks::{ComputeTaskPool, TaskPool};
use bevy_transform::prelude::GlobalTransform;
use offset_allocator::{Allocation, Allocator};
use tracing::error;

/// Maximum number of joints supported for skinned meshes.
///
/// It is used to allocate buffers.
/// The correctness of the value depends on the GPU/platform.
/// The current value is chosen because it is guaranteed to work everywhere.
/// To allow for bigger values, a check must be made for the limits
/// of the GPU at runtime, which would mean not using consts anymore.
pub const MAX_JOINTS: usize = 256;

/// The total number of joints we support.
///
/// This is 256 GiB worth of joint matrices, which we will never hit under any
/// reasonable circumstances.
const MAX_TOTAL_JOINTS: u32 = 1024 * 1024 * 1024;

/// The number of joints that we allocate at a time.
///
/// Some hardware requires that uniforms be allocated on 256-byte boundaries, so
/// we need to allocate 4 64-byte matrices at a time to satisfy alignment
/// requirements.
const JOINTS_PER_ALLOCATION_UNIT: u32 = (256 / size_of::<Mat4>()) as u32;

const JOINTS_PER_EXTRACTION_TASK: usize = 2048;

/// The location of the first joint matrix in the skin uniform buffer.
#[derive(Clone, Copy)]
pub struct SkinByteOffset {
    /// The byte offset of the first joint matrix.
    pub byte_offset: u32,
}

impl SkinByteOffset {
    /// Index to be in address space based on the size of a skin uniform.
    const fn from_index(index: usize) -> Self {
        SkinByteOffset {
            byte_offset: (index * size_of::<Mat4>()) as u32,
        }
    }

    /// Returns this skin index in elements (not bytes).
    ///
    /// Each element is a 4x4 matrix.
    pub fn index(&self) -> u32 {
        self.byte_offset / size_of::<Mat4>() as u32
    }
}

/// The GPU buffers containing joint matrices for all skinned meshes.
///
/// This is double-buffered: we store the joint matrices of each mesh for the
/// previous frame in addition to those of each mesh for the current frame. This
/// is for motion vector calculation. Every frame, we swap buffers and overwrite
/// the joint matrix buffer from two frames ago with the data for the current
/// frame.
///
/// Notes on implementation: see comment on top of the `extract_skins` system.
#[derive(Resource)]
pub struct SkinUniforms {
    /// The CPU-side buffer that stores the joint matrices for skinned meshes in
    /// the current frame.
    pub current_staging_buffer: Vec<Mat4>,
    /// The GPU-side buffer that stores the joint matrices for skinned meshes in
    /// the current frame.
    pub current_buffer: Buffer,
    /// The GPU-side buffer that stores the joint matrices for skinned meshes in
    /// the previous frame.
    pub prev_buffer: Buffer,
    /// The offset allocator that manages the placement of the joints within the
    /// [`Self::current_buffer`].
    allocator: Allocator,
    /// Allocation information that we keep about each skin.
    skin_uniform_info: MainEntityHashMap<SkinUniformInfo>,
    /// The total number of joints in the scene.
    ///
    /// We use this as part of our heuristic to decide whether to use
    /// fine-grained change detection.
    total_joints: usize,
}

pub fn skin_uniforms_from_world(device: Res<RenderDevice>, mut commands: Commands) {
    let buffer_usages = (if skins_use_uniform_buffers(&device.limits()) {
        BufferUsages::UNIFORM
    } else {
        BufferUsages::STORAGE
    }) | BufferUsages::COPY_DST;

    // Create the current and previous buffer with the minimum sizes.
    //
    // These will be swapped every frame.
    let current_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("skin uniform buffer"),
        size: MAX_JOINTS as u64 * size_of::<Mat4>() as u64,
        usage: buffer_usages,
        mapped_at_creation: false,
    });
    let prev_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("skin uniform buffer"),
        size: MAX_JOINTS as u64 * size_of::<Mat4>() as u64,
        usage: buffer_usages,
        mapped_at_creation: false,
    });

    let res = SkinUniforms {
        current_staging_buffer: vec![],
        current_buffer,
        prev_buffer,
        allocator: Allocator::new(MAX_TOTAL_JOINTS),
        skin_uniform_info: MainEntityHashMap::default(),
        total_joints: 0,
    };

    commands.insert_resource(res);
}

impl SkinUniforms {
    /// Returns the current offset in joints of the skin in the buffer.
    pub fn skin_index(&self, skin: MainEntity) -> Option<u32> {
        self.skin_uniform_info
            .get(&skin)
            .map(SkinUniformInfo::offset)
    }

    /// Returns the current offset in bytes of the skin in the buffer.
    pub fn skin_byte_offset(&self, skin: MainEntity) -> Option<SkinByteOffset> {
        self.skin_uniform_info.get(&skin).map(|skin_uniform_info| {
            SkinByteOffset::from_index(skin_uniform_info.offset() as usize)
        })
    }

    /// Returns an iterator over all skins in the scene.
    pub fn all_skins(&self) -> impl Iterator<Item = &MainEntity> {
        self.skin_uniform_info.keys()
    }
}

/// Allocation information about each skin.
struct SkinUniformInfo {
    /// The allocation of the joints within the [`SkinUniforms::current_buffer`].
    allocation: Allocation,
    /// The entities that comprise the joints.
    joints: Vec<MainEntity>,
}

impl SkinUniformInfo {
    /// The offset in joints within the [`SkinUniforms::current_staging_buffer`].
    fn offset(&self) -> u32 {
        self.allocation.offset * JOINTS_PER_ALLOCATION_UNIT
    }
}

/// Returns true if skinning must use uniforms (and dynamic offsets) because
/// storage buffers aren't supported on the current platform.
pub fn skins_use_uniform_buffers(limits: &WgpuLimits) -> bool {
    bevy_render::storage_buffers_are_unsupported(limits)
}

/// Uploads the buffers containing the joints to the GPU.
pub fn prepare_skins(
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    uniform: ResMut<SkinUniforms>,
) {
    let uniform = uniform.into_inner();

    if uniform.current_staging_buffer.is_empty() {
        return;
    }

    // Swap current and previous buffers.
    mem::swap(&mut uniform.current_buffer, &mut uniform.prev_buffer);

    // Resize the buffers if necessary. Include extra space equal to `MAX_JOINTS`
    // because we need to be able to bind a full uniform buffer's worth of data
    // if skins use uniform buffers on this platform.
    let needed_size = (uniform.current_staging_buffer.len() as u64 + MAX_JOINTS as u64)
        * size_of::<Mat4>() as u64;
    if uniform.current_buffer.size() < needed_size {
        let mut new_size = uniform.current_buffer.size();
        while new_size < needed_size {
            // 1.5× growth factor.
            new_size = (new_size + new_size / 2).next_multiple_of(4);
        }

        // Create the new buffers.
        let buffer_usages = if skins_use_uniform_buffers(&render_device.limits()) {
            BufferUsages::UNIFORM
        } else {
            BufferUsages::STORAGE
        } | BufferUsages::COPY_DST;
        uniform.current_buffer = render_device.create_buffer(&BufferDescriptor {
            label: Some("skin uniform buffer"),
            usage: buffer_usages,
            size: new_size,
            mapped_at_creation: false,
        });
        uniform.prev_buffer = render_device.create_buffer(&BufferDescriptor {
            label: Some("skin uniform buffer"),
            usage: buffer_usages,
            size: new_size,
            mapped_at_creation: false,
        });

        // We've created a new `prev_buffer` but we don't have the previous joint
        // data needed to fill it out correctly. Use the current joint data
        // instead.
        //
        // TODO: This is a bug - will cause motion blur to ignore joint movement
        // for one frame.
        render_queue.write_buffer(
            &uniform.prev_buffer,
            0,
            bytemuck::must_cast_slice(&uniform.current_staging_buffer[..]),
        );
    }

    // Write the data from `uniform.current_staging_buffer` into
    // `uniform.current_buffer`.
    render_queue.write_buffer(
        &uniform.current_buffer,
        0,
        bytemuck::must_cast_slice(&uniform.current_staging_buffer[..]),
    );

    // We don't need to write `uniform.prev_buffer` because we already wrote it
    // last frame, and the data should still be on the GPU.
}

// Notes on implementation:
// We define the uniform binding as an array<mat4x4<f32>, N> in the shader,
// where N is the maximum number of Mat4s we can fit in the uniform binding,
// which may be as little as 16kB or 64kB. But, we may not need all N.
// We may only need, for example, 10.
//
// If we used uniform buffers ‘normally’ then we would have to write a full
// binding of data for each dynamic offset binding, which is wasteful, makes
// the buffer much larger than it needs to be, and uses more memory bandwidth
// to transfer the data, which then costs frame time So @superdump came up
// with this design: just bind data at the specified offset and interpret
// the data at that offset as an array<T, N> regardless of what is there.
//
// So instead of writing N Mat4s when you only need 10, you write 10, and
// then pad up to the next dynamic offset alignment. Then write the next.
// And for the last dynamic offset binding, make sure there is a full binding
// of data after it so that the buffer is of size
// `last dynamic offset` + `array<mat4x4<f32>>`.
//
// Then when binding the first dynamic offset, the first 10 entries in the array
// are what you expect, but if you read the 11th you’re reading ‘invalid’ data
// which could be padding or could be from the next binding.
//
// In this way, we can pack ‘variable sized arrays’ into uniform buffer bindings
// which normally only support fixed size arrays. You just have to make sure
// in the shader that you only read the values that are valid for that binding.
pub fn extract_skins(
    skin_uniforms: ResMut<SkinUniforms>,
    skinned_meshes: Extract<Query<(Entity, &SkinnedMesh)>>,
    changed_skinned_meshes: Extract<
        Query<
            (Entity, &ViewVisibility, &SkinnedMesh),
            Or<(
                Changed<ViewVisibility>,
                Changed<SkinnedMesh>,
                AssetChanged<SkinnedMesh>,
            )>,
        >,
    >,
    skinned_mesh_inverse_bindposes: Extract<Res<Assets<SkinnedMeshInverseBindposes>>>,
    changed_transforms: Extract<Query<(Entity, &GlobalTransform), Changed<GlobalTransform>>>,
    joints: Extract<Query<&GlobalTransform>>,
    mut removed_skinned_meshes_query: Extract<RemovedComponents<SkinnedMesh>>,
) {
    let skin_uniforms = skin_uniforms.into_inner();

    // Find skins that have become visible or invisible on this frame. Allocate,
    // reallocate, or free space for them as necessary.
    add_or_delete_skins(
        skin_uniforms,
        &changed_skinned_meshes,
        &skinned_mesh_inverse_bindposes,
        &joints,
    );

    let skins = skinned_meshes.iter().filter_map(|(skin_entity, skin)| {
        // If we initialized the skin this frame, we already populated all
        // the joints, so there's no need to populate them again.
        if changed_skinned_meshes.contains(skin_entity) {
            return None;
        }

        // Fetch information about the skin.
        let skin_uniform_info = skin_uniforms
            .skin_uniform_info
            .get(&MainEntity::from(skin_entity))?;
        let skinned_mesh_inverse_bindposes =
            skinned_mesh_inverse_bindposes.get(&skin.inverse_bindposes)?;

        let offset = skin_uniform_info.offset() as usize;
        let joint_range = offset..offset + skin_uniform_info.joints.len();
        Some((joint_range, skin, skinned_mesh_inverse_bindposes))
    });

    // Extract the transforms for all joints from the scene, and write them into
    // the staging buffer at the appropriate spot.
    let task_pool = ComputeTaskPool::get();
    let max_tasks =
        (skin_uniforms.total_joints / JOINTS_PER_EXTRACTION_TASK).min(task_pool.thread_num());
    extract_joints(
        &mut skin_uniforms.current_staging_buffer,
        skins,
        &changed_transforms,
        task_pool,
        max_tasks,
    );

    // Delete skins that became invisible.
    for skinned_mesh_entity in removed_skinned_meshes_query.read() {
        // Only remove a skin if we didn't pick it up in `add_or_delete_skins`.
        // It's possible that a necessary component was removed and re-added in
        // the same frame.
        if !changed_skinned_meshes.contains(skinned_mesh_entity) {
            remove_skin(skin_uniforms, skinned_mesh_entity.into());
        }
    }
}

/// Searches for all skins that have become visible or invisible this frame and
/// allocations for them as necessary.
fn add_or_delete_skins(
    skin_uniforms: &mut SkinUniforms,
    changed_skinned_meshes: &Query<
        (Entity, &ViewVisibility, &SkinnedMesh),
        Or<(
            Changed<ViewVisibility>,
            Changed<SkinnedMesh>,
            AssetChanged<SkinnedMesh>,
        )>,
    >,
    skinned_mesh_inverse_bindposes: &Assets<SkinnedMeshInverseBindposes>,
    joints: &Query<&GlobalTransform>,
) {
    // Find every skinned mesh that changed one of (1) visibility; (2) joint
    // entities (part of `SkinnedMesh`); (3) the associated
    // `SkinnedMeshInverseBindposes` asset.
    for (skinned_mesh_entity, skinned_mesh_view_visibility, skinned_mesh) in changed_skinned_meshes
    {
        // Remove the skin if it existed last frame.
        let skinned_mesh_entity = MainEntity::from(skinned_mesh_entity);
        remove_skin(skin_uniforms, skinned_mesh_entity);

        // If the skin is invisible, we're done.
        if !(*skinned_mesh_view_visibility).get() {
            continue;
        }

        // Initialize the skin.
        add_skin(
            skinned_mesh_entity,
            skinned_mesh,
            skin_uniforms,
            skinned_mesh_inverse_bindposes,
            joints,
        );
    }
}

fn extract_joints<'a>(
    mut staging_buffer: &mut [Mat4],
    skins: impl Iterator<
        Item = (
            Range<usize>,
            &'a SkinnedMesh,
            &'a SkinnedMeshInverseBindposes,
        ),
    >,
    changed_transforms: &Query<(Entity, &GlobalTransform), Changed<GlobalTransform>>,
    task_pool: &TaskPool,
    max_tasks: usize,
) {
    let skins = skins.filter(|(joint_range, ..)| !joint_range.is_empty());

    if max_tasks < 2 {
        for (joint_range, skin, skinned_mesh_inverse_bindposes) in skins {
            extract_joints_for_skin(
                &mut staging_buffer[joint_range],
                skin,
                skinned_mesh_inverse_bindposes,
                changed_transforms,
            );
        }
        return;
    }

    let mut skins: Vec<_> = skins.collect();
    skins.sort_unstable_by_key(|(joint_range, ..)| joint_range.start);

    let mut staging_buffer_offset = 0;
    let mut skins: Vec<_> = skins
        .into_iter()
        .map(|(joint_range, skin, skinned_mesh_inverse_bindposes)| {
            let (joint_matrices, rest) = mem::take(&mut staging_buffer)
                [joint_range.start - staging_buffer_offset..]
                .split_at_mut(joint_range.len());
            staging_buffer = rest;
            staging_buffer_offset = joint_range.end;
            (joint_matrices, skin, skinned_mesh_inverse_bindposes)
        })
        .collect();

    let joint_count: usize = skins
        .iter()
        .map(|(joint_matrices, ..)| joint_matrices.len())
        .sum();
    let joints_per_task = joint_count.div_ceil(max_tasks);
    let mut task_joints = 0;
    let tasks = skins.split_inclusive_mut(|(joint_matrices, ..)| {
        task_joints += joint_matrices.len();
        if task_joints < joints_per_task {
            return false;
        }
        task_joints = 0;
        true
    });

    task_pool.scope(|scope| {
        for task_skins in tasks {
            scope.spawn(async move {
                for (joint_matrices, skin, skinned_mesh_inverse_bindposes) in task_skins {
                    extract_joints_for_skin(
                        joint_matrices,
                        skin,
                        skinned_mesh_inverse_bindposes,
                        changed_transforms,
                    );
                }
            });
        }
    });
}

/// Extracts all joints for a single skin and writes their transforms into the
/// CPU staging buffer.
fn extract_joints_for_skin(
    joint_matrices: &mut [Mat4],
    skin: &SkinnedMesh,
    skinned_mesh_inverse_bindposes: &SkinnedMeshInverseBindposes,
    changed_transforms: &Query<(Entity, &GlobalTransform), Changed<GlobalTransform>>,
) {
    // Calculate and write in the new joint matrices, if they changed this frame.
    for ((joint_matrix, &joint), skinned_mesh_inverse_bindpose) in joint_matrices
        .iter_mut()
        .zip(&skin.joints)
        .zip(skinned_mesh_inverse_bindposes.iter())
    {
        // Skip if the global transform for this joint didn't change.
        let Ok((_, joint_transform)) = changed_transforms.get(joint) else {
            continue;
        };

        *joint_matrix = joint_transform.affine() * *skinned_mesh_inverse_bindpose;
    }
}

/// Allocates space for a new skin in the buffers, and populates its joints.
fn add_skin(
    skinned_mesh_entity: MainEntity,
    skinned_mesh: &SkinnedMesh,
    skin_uniforms: &mut SkinUniforms,
    skinned_mesh_inverse_bindposes: &Assets<SkinnedMeshInverseBindposes>,
    joints: &Query<&GlobalTransform>,
) {
    // Allocate space for the joints.
    let Some(allocation) = skin_uniforms.allocator.allocate(
        skinned_mesh
            .joints
            .len()
            .div_ceil(JOINTS_PER_ALLOCATION_UNIT as usize) as u32,
    ) else {
        error!(
            "Out of space for skin: {:?}. Tried to allocate space for {:?} joints.",
            skinned_mesh_entity,
            skinned_mesh.joints.len()
        );
        return;
    };

    // Store that allocation.
    let skin_uniform_info = SkinUniformInfo {
        allocation,
        joints: skinned_mesh
            .joints
            .iter()
            .map(|entity| MainEntity::from(*entity))
            .collect(),
    };

    let skinned_mesh_inverse_bindposes =
        skinned_mesh_inverse_bindposes.get(&skinned_mesh.inverse_bindposes);

    for (joint_index, &joint) in skinned_mesh.joints.iter().enumerate() {
        // Calculate the initial joint matrix.
        let skinned_mesh_inverse_bindpose =
            skinned_mesh_inverse_bindposes.and_then(|skinned_mesh_inverse_bindposes| {
                skinned_mesh_inverse_bindposes.get(joint_index)
            });
        let joint_matrix = match (skinned_mesh_inverse_bindpose, joints.get(joint)) {
            (Some(skinned_mesh_inverse_bindpose), Ok(transform)) => {
                transform.affine() * *skinned_mesh_inverse_bindpose
            }
            _ => Mat4::IDENTITY,
        };

        // Write in the new joint matrix, growing the staging buffer if
        // necessary.
        let buffer_index = skin_uniform_info.offset() as usize + joint_index;
        if skin_uniforms.current_staging_buffer.len() < buffer_index + 1 {
            skin_uniforms
                .current_staging_buffer
                .resize(buffer_index + 1, Mat4::IDENTITY);
        }
        skin_uniforms.current_staging_buffer[buffer_index] = joint_matrix;
    }

    // Record the number of joints.
    skin_uniforms.total_joints += skinned_mesh.joints.len();

    skin_uniforms
        .skin_uniform_info
        .insert(skinned_mesh_entity, skin_uniform_info);
}

/// Deallocates a skin and removes it from the [`SkinUniforms`].
fn remove_skin(skin_uniforms: &mut SkinUniforms, skinned_mesh_entity: MainEntity) {
    let Some(old_skin_uniform_info) = skin_uniforms.skin_uniform_info.remove(&skinned_mesh_entity)
    else {
        return;
    };

    // Free the allocation.
    skin_uniforms
        .allocator
        .free(old_skin_uniform_info.allocation);

    // Update the total number of joints.
    skin_uniforms.total_joints -= old_skin_uniform_info.joints.len();
}

// NOTE: The skinned joints uniform buffer has to be bound at a dynamic offset per
// entity and so cannot currently be batched on WebGL 2.
pub fn no_automatic_skin_batching(
    mut commands: Commands,
    query: Query<Entity, (With<SkinnedMesh>, Without<NoAutomaticBatching>)>,
    render_device: Res<RenderDevice>,
) {
    if !skins_use_uniform_buffers(&render_device.limits()) {
        return;
    }

    for entity in &query {
        commands.entity(entity).try_insert(NoAutomaticBatching);
    }
}

#[cfg(test)]
mod tests {
    use bevy_ecs::system::SystemState;
    use bevy_math::Vec3;
    use bevy_tasks::TaskPoolBuilder;

    use super::*;

    #[test]
    fn extract_joints_writes_the_same_matrices_on_any_number_of_tasks() {
        const DESPAWNED_JOINT: usize = 1;
        let moved = |joint: usize| !joint.is_multiple_of(3);
        let moved_transform = |joint: usize| GlobalTransform::from_xyz(joint as f32, 2.0, 3.0);
        let inverse_bindpose = |index: usize| Mat4::from_scale(Vec3::splat(index as f32 + 2.0));

        let layout: [(Range<usize>, Range<usize>, usize); 7] = [
            (12..16, 8..12, 4),
            (0..5, 0..5, 5),
            (8..11, 5..11, 6),
            (8..8, 0..0, 0),
            (16..20, 12..14, 4),
            (20..24, 14..18, 2),
            (40..40, 0..0, 0),
        ];

        let mut world = World::new();
        let joints: Vec<Entity> = (0..18)
            .map(|_| world.spawn(GlobalTransform::IDENTITY).id())
            .collect();
        let mut state =
            SystemState::<Query<(Entity, &GlobalTransform), Changed<GlobalTransform>>>::new(
                &mut world,
            );
        state.get(&world).unwrap();
        for (index, &joint) in joints.iter().enumerate() {
            if moved(index) {
                world.entity_mut(joint).insert(moved_transform(index));
            }
        }
        assert!(world.despawn(joints[DESPAWNED_JOINT]));
        let changed_transforms = state.get(&world).unwrap();

        let skins: Vec<_> = layout
            .iter()
            .map(|(joint_range, skin_joints, inverse_bindposes)| {
                (
                    joint_range.clone(),
                    SkinnedMesh {
                        joints: joints[skin_joints.clone()].to_vec(),
                        ..Default::default()
                    },
                    SkinnedMeshInverseBindposes::from(
                        (0..*inverse_bindposes)
                            .map(inverse_bindpose)
                            .collect::<Vec<_>>(),
                    ),
                )
            })
            .collect();

        let untouched: Vec<Mat4> = (0..24)
            .map(|cell| Mat4::from_translation(Vec3::splat(cell as f32)))
            .collect();

        let mut expected = untouched.clone();
        for (joint_range, skin_joints, inverse_bindposes) in &layout {
            let written = joint_range.len().min(*inverse_bindposes);
            for (index, joint) in skin_joints.clone().enumerate().take(written) {
                if moved(joint) && joint != DESPAWNED_JOINT {
                    expected[joint_range.start + index] =
                        moved_transform(joint).affine() * inverse_bindpose(index);
                }
            }
        }

        let task_pool = TaskPoolBuilder::new().num_threads(4).build();
        for max_tasks in [0, 1, 2, 3, 16] {
            let mut staging_buffer = untouched.clone();
            extract_joints(
                &mut staging_buffer,
                skins.iter().map(|(joint_range, skin, inverse_bindposes)| {
                    (joint_range.clone(), skin, inverse_bindposes)
                }),
                &changed_transforms,
                &task_pool,
                max_tasks,
            );
            assert_eq!(
                bits(&staging_buffer),
                bits(&expected),
                "max_tasks = {max_tasks}"
            );
        }

        extract_joints(
            &mut [],
            core::iter::empty(),
            &changed_transforms,
            &task_pool,
            4,
        );
    }

    fn bits(matrices: &[Mat4]) -> Vec<[u32; 16]> {
        matrices
            .iter()
            .map(|matrix| matrix.to_cols_array().map(f32::to_bits))
            .collect()
    }
}
