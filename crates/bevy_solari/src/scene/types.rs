use bevy_asset::Handle;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{component::Component, prelude::ReflectComponent, template::FromTemplate};
use bevy_mesh::Mesh;
use bevy_pbr::{MeshMaterial3d, StandardMaterial};
use bevy_reflect::{prelude::ReflectDefault, Reflect};
use bevy_render::sync_world::SyncToRenderWorld;
use bevy_transform::components::Transform;
use derive_more::derive::From;

/// A mesh component used for raytracing.
///
/// This component has two uses:
/// 1. If using [`Mesh3d`](bevy_mesh::Mesh3d), this component usually points at the same mesh, so that the
///    raytraced geometry matches the rasterized geometry.
/// 2. Alternatively, this component can point at a second, different mesh to be used in the raytracing scene.
///
///    This can be used to specify a cheaper proxy mesh (e.g. fewer triangles) to reduce raytracing memory usage
///    and acceleration structure build time, or a mesh with vertex shader displacement already applied when
///    using a custom material (see [`RaytracingMaterial3d`]).
///
///    With [`SolariLighting`](crate::realtime::SolariLighting), the camera sees the rasterized mesh,
///    but all rays are traced against the proxy mesh:
///    * Direct lighting (shadows): shadows take the silhouette of the proxy mesh, not the visible mesh.
///      Details missing from the proxy, like thin railings or small bumps, won't cast shadows, and where the
///      proxy is smaller than the visible mesh, light can leak through gaps or under objects that touch the ground.
///    * Indirect lighting (reflections): reflections show the proxy mesh instead of the visible mesh, so a
///      low-poly proxy will look blocky in mirror-like reflections. Avoid using mirrors when the proxy mesh differs
///      noticeably from the visible mesh.
///
///    Keep the proxy mesh close to the rasterized surface. Rays start from the rasterized surface, so a proxy
///    mesh that sits above it can block those rays and cause self-intersection artifacts.
///
/// The mesh used in this component must declare the BLAS its material needs in
/// [`Mesh::raytracing`],
/// use the following set of vertex attributes: `{POSITION, NORMAL, UV_0, TANGENT}`, use [`bevy_mesh::PrimitiveTopology::TriangleList`],
/// and be indexed.
#[derive(
    Component, FromTemplate, Clone, Debug, Default, Deref, DerefMut, Reflect, PartialEq, Eq, From,
)]
#[reflect(Component, Default, Clone, PartialEq)]
#[require(Transform, SyncToRenderWorld)]
pub struct RaytracingMesh3d(pub Handle<Mesh>);

/// A material component used for raytracing, overriding [`MeshMaterial3d`].
///
/// This component has two uses:
/// 1. If using [`MeshMaterial3d<StandardMaterial>`], this component lets you specify a second material
///    to be used in the raytracing scene. This can be used to specify a cheaper proxy material (e.g. no textures)
///    to improve raytracing performance.
/// 2. If not using [`MeshMaterial3d<StandardMaterial>`], e.g. using a custom material with procedural mesh
///    (vertex shader) or texture data (fragment shader), this component lets you specify a [`StandardMaterial`]
///    that approximates your custom material, since Solari can only raytrace [`StandardMaterial`]-like data.
///
///    Often a flat [`StandardMaterial::base_color`] matching the average color of the surface is enough.
///    Without this component, the entity is raytraced with the default [`StandardMaterial`] (magenta)
///    instead of something resembling your custom material.
///
///    If your custom material also displaces vertices, point [`RaytracingMesh3d`] at a mesh with the
///    displacement already applied, so that the raytraced geometry matches the rasterized geometry.
///
/// If an entity has neither this component nor [`MeshMaterial3d<StandardMaterial>`], the default
/// [`StandardMaterial`] is used for raytracing.
///
/// With [`SolariLighting`](crate::realtime::SolariLighting), surfaces seen directly by the camera are still shaded
/// using the rasterized material. This material is used for raytraced indirect lighting,
/// so a rough approximation is usually fine unless the entity is seen in a mirror-like reflection.
#[derive(
    Component, FromTemplate, Clone, Debug, Default, Deref, DerefMut, Reflect, PartialEq, Eq, From,
)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct RaytracingMaterial3d(pub Handle<StandardMaterial>);

impl RaytracingMaterial3d {
    /// The material Solari uses for an entity: its [`RaytracingMaterial3d`] if it has one,
    /// otherwise its [`MeshMaterial3d<StandardMaterial>`], otherwise the default material.
    pub fn resolve(
        raytracing_material: Option<&RaytracingMaterial3d>,
        mesh_material: Option<&MeshMaterial3d<StandardMaterial>>,
    ) -> Self {
        match (raytracing_material, mesh_material) {
            (Some(raytracing_material), _) => raytracing_material.clone(),
            (None, Some(mesh_material)) => Self(mesh_material.0.clone()),
            (None, None) => Self::default(),
        }
    }
}
