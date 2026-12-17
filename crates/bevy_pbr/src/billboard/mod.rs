//! Meshes that always face the camera.

use crate::{
    shader_ref, ExtendedMaterial, MaterialExtension, MaterialPlugin, MeshMaterial3d,
    StandardMaterial,
};
use bevy_app::{App, Plugin, PostUpdate};
use bevy_asset::{asset_changed::AssetChanged, embedded_asset, embedded_path, Asset, Assets};
use bevy_camera::{
    primitives::{Aabb, MeshAabb},
    visibility::{calculate_bounds, NoAutoAabb, NoFrustumCulling, VisibilitySystems},
};
use bevy_ecs::prelude::*;
use bevy_math::{Vec2, Vec3, Vec3A};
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
/// [`NoAutoAabb`] to provide your own instead. When `screen_scale` is `Some`,
/// the [`Aabb`] provided is extremely large, as the true bounding box is
/// difficult to calculate.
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
    /// Uses constant screen scale in physical pixels, instead of scaling by distance.
    pub screen_scale: Option<Vec2>,
}

/// The [`BillboardExtensionUniform::flags`] bit for [`BillboardExtension::lock_y`].
const BILLBOARD_FLAGS_LOCK_Y_BIT: u32 = 1 << 0;

/// The [`BillboardExtensionUniform::flags`] bit for [`BillboardExtension::screen_scale`].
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

/// Replaces the [`Aabb`] of billboards, which [`calculate_bounds`] fits to the
/// unrotated mesh, with one that encloses the mesh at every rotation.
/// When `screen_scale` is `Some`, the true AABB is difficult to calculate, so
/// an extremely large AABB is used instead.
fn update_billboard_bounds(
    meshes: Res<Assets<Mesh>>,
    materials: Res<Assets<BillboardMaterial>>,
    mut billboards: Query<
        (
            &Mesh3d,
            &MeshMaterial3d<BillboardMaterial>,
            &GlobalTransform,
            &mut Aabb,
        ),
        (
            Without<NoFrustumCulling>,
            Without<NoAutoAabb>,
            Or<(
                Changed<Aabb>,
                Changed<GlobalTransform>,
                Changed<MeshMaterial3d<BillboardMaterial>>,
                AssetChanged<MeshMaterial3d<BillboardMaterial>>,
            )>,
        ),
    >,
) {
    billboards
        .par_iter_mut()
        .for_each(|(mesh, material, transform, mut aabb)| {
            let matrix = transform.affine().matrix3;
            let scale = Vec3::new(
                matrix.x_axis.length(),
                matrix.y_axis.length(),
                matrix.z_axis.length(),
            );
            let min_scale = scale.min_element();

            if min_scale > 0.0
                && materials
                    .get(material)
                    .is_some_and(|material| material.extension.screen_scale.is_some())
            {
                aabb.set_if_neq(Aabb {
                    center: Vec3A::ZERO,
                    half_extents: Vec3A::splat(1e6 / min_scale),
                });
                return;
            }

            if let Some(mesh_aabb) = meshes.get(mesh).and_then(MeshAabb::get_aabb)
                && let Some(billboard_aabb) = billboard_aabb(&mesh_aabb, scale)
            {
                aabb.set_if_neq(billboard_aabb);
            }
        });
}

/// Returns the local [`Aabb`] of a billboard with the given mesh bounds and
/// world scale, or [`None`] if it's scaled to nothing. The bounds are a cube
/// that still encloses the billboard along the least scaled axis.
fn billboard_aabb(mesh_aabb: &Aabb, scale: Vec3) -> Option<Aabb> {
    let farthest_corner = Vec3::from(mesh_aabb.center.abs() + mesh_aabb.half_extents);
    let min_scale = scale.min_element();
    (min_scale > 0.0).then(|| Aabb {
        center: Vec3A::ZERO,
        half_extents: Vec3A::splat((farthest_corner * scale).length() / min_scale),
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
        let half_extents = |scale| Some(billboard_aabb(&mesh_aabb, scale)?.half_extents);

        assert_eq!(half_extents(Vec3::ONE), Some(Vec3A::splat(0.5_f32.sqrt())));
        assert_eq!(
            half_extents(Vec3::new(2.0, 1.0, 1.0)),
            Some(Vec3A::splat(1.25_f32.sqrt()))
        );
        assert_eq!(half_extents(Vec3::ZERO), None);
    }
}
