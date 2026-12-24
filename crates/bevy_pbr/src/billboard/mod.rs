//! Meshes that always face the camera.

use crate::{
    shader_ref, ExtendedMaterial, MaterialExtension, MaterialPlugin, MeshMaterial3d,
    StandardMaterial,
};
use bevy_app::{App, Plugin, PostUpdate};
use bevy_asset::{embedded_asset, embedded_path, Asset, Assets};
use bevy_camera::{
    primitives::{Aabb, MeshAabb},
    visibility::{calculate_bounds, NoAutoAabb, NoFrustumCulling, VisibilitySystems},
    Camera,
};
use bevy_ecs::prelude::*;
use bevy_math::{Vec2, Vec3, Vec3A, Vec4};
use bevy_mesh::{Mesh, Mesh3d};
use bevy_reflect::Reflect;
use bevy_render::render_resource::{AsBindGroup, ShaderType};
use bevy_shader::ShaderRef;
use bevy_transform::components::GlobalTransform;

/// Adds support for [`BillboardMaterial`].
pub struct BillboardPlugin;

impl Plugin for BillboardPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "billboard.wesl");
        app.add_plugins(MaterialPlugin::<BillboardMaterial>::default())
            .add_systems(
                PostUpdate,
                update_billboard_bounds
                    .after(calculate_bounds)
                    .in_set(VisibilitySystems::CalculateBounds),
            );
    }
}

/// A [`StandardMaterial`] that rotates its mesh to face the camera.
///
/// Currently, there are few limitations to billboards:
/// - Billboards receive shadows but do not cast them, since a shadow pass sees
///   the light's view, and a billboard would face the light instead of the
///   camera there. Receiving shadows can be disabled with
///   [`NotShadowReceiver`](bevy_light::NotShadowReceiver).
/// - Skinned and morphed meshes are not supported.
///
/// The billboard's local +X axis is turned to the camera's right, +Y to its up,
/// and +Z towards the camera. A flat mesh should therefore be built facing +Z,
/// like [`Rectangle`](bevy_shape::Rectangle).
///
/// The [`Aabb`] of a billboard is replaced with one that encloses its mesh at
/// every rotation, for frustum and occlusion culling to be correct. Add
/// [`NoAutoAabb`] to provide your own instead.
///
/// A negative `Transform` scale does not mirror a billboard. Use
/// [`StandardMaterial::flip`] on the base material instead. This only flips the
/// texture coordinates, so normal maps are not corrected for the mirroring.
///
/// The rotation only happens in the vertex shader, so anything on the CPU sees
/// the unrotated mesh. In particular, `MeshRayCast` and `MeshPickingPlugin` test
/// against the mesh in its local XY plane, and miss a visible billboard once the
/// camera has moved around it.
pub type BillboardMaterial = ExtendedMaterial<StandardMaterial, BillboardExtension>;

/// The [`MaterialExtension`] for [`BillboardMaterial`].
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
#[data(50, BillboardExtensionUniform, binding_array(101))]
#[bindless(index_table(range(50..51), binding(100)))]
pub struct BillboardExtension {
    /// Keeps the billboard upright, rotating it only around the world Y axis.
    pub lock_y: bool,
    /// Uses constant screen scale in physical pixels per world unit, instead of scaling by distance.
    pub screen_scale: Option<Vec2>,
}

/// The [`BillboardExtensionUniform::flags`] bit for [`BillboardExtension::lock_y`].
/// Rightmost bit (1 << 0).
const BILLBOARD_FLAGS_LOCK_Y_BIT: u32 = 1 << 0;

/// The [`BillboardExtensionUniform::flags`] bit for [`BillboardExtension::screen_scale`].
/// Second bit from the right (1 << 1).
const BILLBOARD_FLAGS_SCREEN_SCALE_BIT: u32 = 1 << 1;

/// The GPU representation of a [`BillboardExtension`].
#[derive(Clone, Default, ShaderType)]
pub struct BillboardExtensionUniform {
    pub flags: u32,
    pub screen_scale: Vec2,
}

impl From<&BillboardExtension> for BillboardExtensionUniform {
    fn from(extension: &BillboardExtension) -> Self {
        let mut flags = 0;
        if extension.lock_y {
            flags |= BILLBOARD_FLAGS_LOCK_Y_BIT;
        }
        if extension.screen_scale.is_some() {
            flags |= BILLBOARD_FLAGS_SCREEN_SCALE_BIT;
        }
        let screen_scale = extension.screen_scale.unwrap_or_default();
        Self {
            flags,
            screen_scale,
        }
    }
}

impl MaterialExtension for BillboardExtension {
    fn enable_oit() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn vertex_shader() -> ShaderRef {
        shader_ref(embedded_path!("billboard.wesl"))
    }

    fn prepass_vertex_shader() -> ShaderRef {
        Self::vertex_shader()
    }

    fn deferred_vertex_shader() -> ShaderRef {
        Self::vertex_shader()
    }
}

struct CameraProjectionData {
    pub pixels_per_unit: Vec2,
    pub depth_row: Vec4,
}

/// Replaces the [`Aabb`] of billboards, which [`calculate_bounds`] fits to the
/// unrotated mesh, with one that encloses the mesh at every rotation.
fn update_billboard_bounds(
    meshes: Res<Assets<Mesh>>,
    materials: Res<Assets<BillboardMaterial>>,
    cameras: Query<(Ref<Camera>, Ref<GlobalTransform>)>,
    mut camera_projections_local: Local<Option<Vec<CameraProjectionData>>>,
    mut billboards: Populated<
        (
            &Mesh3d,
            Ref<MeshMaterial3d<BillboardMaterial>>,
            Ref<GlobalTransform>,
            Mut<Aabb>,
        ),
        (Without<NoFrustumCulling>, Without<NoAutoAabb>),
    >,
) {
    let cameras_changed = cameras
        .iter()
        .any(|(c, t)| c.is_changed() || t.is_changed());
    let camera_projections: Vec<CameraProjectionData> = camera_projections_local
        .take()
        .filter(|_| !cameras_changed)
        .unwrap_or_else(|| {
            cameras
                .iter()
                .filter(|(camera, _)| camera.is_active)
                .filter_map(|(camera, camera_transform)| {
                    let viewport = camera.physical_viewport_size()?.as_vec2();
                    let clip_from_view = camera.clip_from_view();
                    let projection_scale =
                        Vec2::new(clip_from_view.x_axis.x, clip_from_view.y_axis.y);
                    let pixels_per_unit = viewport * projection_scale / 2.0;
                    let clip_from_world = clip_from_view * camera_transform.affine().inverse();
                    let depth_row = clip_from_world.row(3);
                    Some(CameraProjectionData {
                        pixels_per_unit,
                        depth_row,
                    })
                })
                .collect()
        });

    billboards
        .par_iter_mut()
        .for_each(|(mesh, material, transform, mut aabb)| {
            let screen_scale = materials
                .get(material.into_inner())
                .and_then(|material| material.extension.screen_scale);
            let billboard_changed =
                material.is_changed() || transform.is_changed() || aabb.is_changed();
            if !(billboard_changed
                || materials.is_changed()
                || (screen_scale.is_some() && cameras_changed))
            {
                return;
            }

            let matrix = transform.affine().matrix3;
            let scale = Vec3::new(
                matrix.x_axis.length(),
                matrix.y_axis.length(),
                matrix.z_axis.length(),
            );

            let visual_scale = screen_scale
                .and_then(|screen_scale| {
                    camera_projections
                        .iter()
                        .filter_map(
                            |CameraProjectionData {
                                 pixels_per_unit,
                                 depth_row,
                             }| {
                                let w = depth_row.dot(transform.translation().extend(1.0));
                                (w > 0.0).then(|| (screen_scale / pixels_per_unit) * w)
                            },
                        )
                        .reduce(Vec2::max)
                })
                .map(|world_scale| scale * world_scale.extend(1.0));

            if let Some(mesh_aabb) = meshes.get(mesh).and_then(MeshAabb::get_aabb)
                && let Some(billboard_aabb) = billboard_aabb(&mesh_aabb, scale, visual_scale)
            {
                aabb.set_if_neq(billboard_aabb);
            }
        });
    *camera_projections_local = Some(camera_projections);
}

/// Returns the local [`Aabb`] of a billboard with the given mesh bounds, world
/// scale and visual scale, or [`None`] if it's scaled to nothing. The bounds
/// are a cube that still encloses the billboard along the least scaled axis.
fn billboard_aabb(mesh_aabb: &Aabb, scale: Vec3, visual_scale: Option<Vec3>) -> Option<Aabb> {
    let farthest_corner = Vec3::from(mesh_aabb.center.abs() + mesh_aabb.half_extents);
    let min_scale = scale.min_element();
    let visual_scale = visual_scale.unwrap_or(scale);
    (min_scale > 0.0).then(|| Aabb {
        center: Vec3A::ZERO,
        half_extents: Vec3A::splat((farthest_corner * visual_scale).length() / min_scale),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn billboard_aabb_encloses_every_rotation() {
        let mesh_aabb = Aabb {
            center: Vec3A::ZERO,
            half_extents: Vec3A::new(0.5, 0.5, 0.0),
        };
        let half_extents = |scale| Some(billboard_aabb(&mesh_aabb, scale, None)?.half_extents);

        assert_eq!(half_extents(Vec3::ONE), Some(Vec3A::splat(0.5_f32.sqrt())));
        assert_eq!(
            half_extents(Vec3::new(2.0, 1.0, 1.0)),
            Some(Vec3A::splat(1.25_f32.sqrt()))
        );
        assert_eq!(half_extents(Vec3::ZERO), None);
    }
}
