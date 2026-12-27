//! Components that control the visibility of entities.
//!
//! ## What is the difference between visibility components
//!
//! There are three components that indicate various kinds
//! of visibility modes of an entity:
//! - [`Visibility`]
//! - [`InheritedVisibility`]
//! - [`ViewVisibility`]
//!
//! [`Visibility`] is the user-defined visibility.
//! It is the only component that users should typically add to an entity[^1],
//! the other two are then added automatically.
//!
//! [`InheritedVisibility`] is computed by propagation through the entity hierarchy.
//! Entities with [`Visibility::Inherited`] copy the visibility
//! of their parent entities. If they have no [`ChildOf`] component, they are visible.
//! The propagation is done in `visibility_propagate_system`, which runs
//! in the [`PostUpdate`] schedule.
//!
//! [`ViewVisibility`] indicates whether the entity should be
//! extracted for rendering. This component is recomputed in every frame
//! in the [`PostUpdate`] schedule.
//!
//! [^1]: If at all -- most components that go together with [`Visibility`]
//! already [require](bevy_ecs::component::Component#required-components) it,
//! so users only need to explicitly add it if they wish to override
//! the default value of [`Visibility::Inherited`].

mod range;
mod render_layers;

use core::any::TypeId;

use bevy_ecs::entity::EntityHashMap;
use bevy_ecs::lifecycle::HookContext;
use bevy_ecs::world::DeferredWorld;
use bevy_mesh::skinning::{
    entity_aabb_from_skinned_mesh_bounds, SkinnedMesh, SkinnedMeshInverseBindposes,
};
use derive_more::derive::{Deref, DerefMut};
pub use range::*;
pub use render_layers::*;

use bevy_app::{Plugin, PostUpdate, ValidateParentHasComponentPlugin};
use bevy_asset::prelude::AssetChanged;
use bevy_asset::{AssetEventSystems, Assets};
use bevy_ecs::prelude::*;
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_transform::{components::GlobalTransform, TransformSystems};
use bevy_utils::{Parallel, TypeIdHashMap};
use smallvec::SmallVec;

use crate::{
    camera::Camera,
    primitives::{Aabb, Frustum, MeshAabb, Sphere},
    Projection,
};
use bevy_mesh::{mark_3d_meshes_as_changed_if_their_assets_changed, Mesh, Mesh2d, Mesh3d};

/// Use this component to opt-out of the built-in CPU frustum culling, see
/// [`Frustum`]. This can be attached to a [`Camera`] or to individual entities.
///
/// It can be used for example:
/// - disabling CPU culling completely for a [`Camera`], using only GPU culling.
/// - when overwriting a [`Mesh`]'s transform on the GPU side (e.g. overwriting `MeshInputUniform`'s
///   `world_from_local`), resulting in stale CPU-side positions.
#[derive(Component, Default)]
pub struct NoCpuCulling;

/// User indication of whether an entity is visible. Propagates down the entity hierarchy.
///
/// If an entity is hidden in this way, all [`Children`] (and all of their children and so on) who
/// are set to [`Inherited`](Self::Inherited) will also be hidden.
///
/// Users should set this component if they wish to change the visibility of an entity.
///
/// To read the visibility of an entity, query for its [`InheritedVisibility`] instead.
/// For more information, see [module level documentation](self#what-is-the-difference-between-visibility-components).
#[derive(Component, Clone, Copy, Reflect, Debug, PartialEq, Eq, Default)]
#[reflect(Component, Default, Debug, PartialEq, Clone)]
#[require(InheritedVisibility, ViewVisibility)]
pub enum Visibility {
    /// An entity with `Visibility::Inherited` will inherit the Visibility of its [`ChildOf`] target.
    ///
    /// A root-level entity that is set to `Inherited` will be visible.
    #[default]
    Inherited,
    /// An entity with `Visibility::Hidden` will be unconditionally hidden.
    Hidden,
    /// An entity with `Visibility::Visible` will be unconditionally visible.
    ///
    /// Note that an entity with `Visibility::Visible` will be visible regardless of whether the
    /// [`ChildOf`] target entity is hidden.
    Visible,
}

impl Visibility {
    /// Toggles between `Visibility::Inherited` and `Visibility::Visible`.
    /// If the value is `Visibility::Hidden`, it remains unaffected.
    #[inline]
    pub fn toggle_inherited_visible(&mut self) {
        *self = match *self {
            Visibility::Inherited => Visibility::Visible,
            Visibility::Visible => Visibility::Inherited,
            _ => *self,
        };
    }
    /// Toggles between `Visibility::Inherited` and `Visibility::Hidden`.
    /// If the value is `Visibility::Visible`, it remains unaffected.
    #[inline]
    pub fn toggle_inherited_hidden(&mut self) {
        *self = match *self {
            Visibility::Inherited => Visibility::Hidden,
            Visibility::Hidden => Visibility::Inherited,
            _ => *self,
        };
    }
    /// Toggles between `Visibility::Visible` and `Visibility::Hidden`.
    /// If the value is `Visibility::Inherited`, it remains unaffected.
    #[inline]
    pub fn toggle_visible_hidden(&mut self) {
        *self = match *self {
            Visibility::Visible => Visibility::Hidden,
            Visibility::Hidden => Visibility::Visible,
            _ => *self,
        };
    }
}

// Allows `&Visibility == Visibility`
impl PartialEq<Visibility> for &Visibility {
    #[inline]
    fn eq(&self, other: &Visibility) -> bool {
        // Use the base Visibility == Visibility implementation.
        <Visibility as PartialEq<Visibility>>::eq(*self, other)
    }
}

// Allows `Visibility == &Visibility`
impl PartialEq<&Visibility> for Visibility {
    #[inline]
    fn eq(&self, other: &&Visibility) -> bool {
        // Use the base Visibility == Visibility implementation.
        <Visibility as PartialEq<Visibility>>::eq(self, *other)
    }
}

/// Whether or not an entity is visible in the hierarchy.
///
/// This is a computed component that users should not change manually.
/// To set the visibility of an entity, use [`Visibility`] instead.
/// For more information, see [module level documentation](self#what-is-the-difference-between-visibility-components).
///
/// This property is updated in [`VisibilityPropagate`] in the [`PostUpdate`] schedule.
/// Until then, it is not up to date with [`Visibility`] if it was changed
/// in the same frame.
///
/// If this is false, then [`ViewVisibility`] should also be false.
///
/// [`VisibilityPropagate`]: VisibilitySystems::VisibilityPropagate
#[derive(Component, Deref, Debug, Default, Clone, Copy, Reflect, PartialEq, Eq)]
#[reflect(Component, Default, Debug, PartialEq, Clone)]
pub struct InheritedVisibility(bool);

impl InheritedVisibility {
    /// An entity that is invisible in the hierarchy.
    pub const HIDDEN: Self = Self(false);
    /// An entity that is visible in the hierarchy.
    pub const VISIBLE: Self = Self(true);

    /// Returns `true` if the entity is visible in the hierarchy.
    /// Otherwise, returns `false`.
    #[inline]
    pub fn get(self) -> bool {
        self.0
    }
}

/// A bucket into which we group entities for the purposes of visibility.
///
/// Bevy's various rendering subsystems (3D, 2D, etc.) want to be able to
/// quickly winnow the set of entities to only those that the subsystem is
/// tasked with rendering, to avoid spending time examining irrelevant entities.
/// At the same time, Bevy wants the [`check_visibility_cpu_culling`] system to
/// determine all entities' visibilities at the same time, regardless of what
/// rendering subsystem is responsible for drawing them. Additionally, your
/// application may want to add more types of renderable objects that Bevy
/// determines visibility for just as it does for Bevy's built-in objects.
///
/// The solution to this problem is *visibility classes*. A visibility class is
/// a type, typically the type of a component, that represents the subsystem
/// that renders it: for example, `Mesh3d`, `Mesh2d`, and `Sprite`. The
/// [`VisibilityClass`] component stores the visibility class or classes that
/// the entity belongs to. (Generally, an object will belong to only one
/// visibility class, but in rare cases it may belong to multiple.)
///
/// When adding a new renderable component, you'll typically want to write an
/// add-component hook that adds the type ID of that component to the
/// [`VisibilityClass`] array. See `custom_phase_item` for an example.
///
/// `VisibilityClass` is automatically added by a hook on the `Mesh3d` and
/// `Mesh2d` components. To avoid duplicating the `VisibilityClass` and
/// causing issues when cloning, we use `#[component(clone_behavior=Ignore)]`
//
// Note: This can't be a `ComponentId` because the visibility classes are copied
// into the render world, and component IDs are per-world.
#[derive(Clone, Component, Default, Reflect, Deref, DerefMut)]
#[reflect(Component, Default, Clone)]
#[component(clone_behavior=Ignore)]
pub struct VisibilityClass(pub SmallVec<[TypeId; 1]>);

/// Algorithmically computed indication of whether an entity is visible and should be extracted for
/// rendering.
///
/// Not to be confused with [`Visibility`] and [`InheritedVisibility`].
/// For more information, see [module level documentation](self#what-is-the-difference-between-visibility-components).
///
/// If you wish to add a custom visibility system that sets this value, be sure to add it to the
/// [`CheckVisibility`] set.
///
/// [`VisibilityPropagate`]: VisibilitySystems::VisibilityPropagate
/// [`CheckVisibility`]: VisibilitySystems::CheckVisibility
#[derive(Component, Debug, Default, Clone, Copy, Reflect, PartialEq, Eq)]
#[reflect(Component, Default, Debug, PartialEq, Clone)]
pub struct ViewVisibility(
    /// Bit packed booleans to track current and previous view visibility state.
    ///
    /// Previous visibility is used as a scratch space to ensure that [`ViewVisibility`] is only
    /// mutated (triggering change detection) when necessary.
    ///
    /// This is needed because an entity might be seen by many views (cameras, lights that cast
    /// shadows, etc.), so it is easy to know if an entity is visible to something, but hard to know
    /// if it is *globally* non-visible to any view. To solve this, we track the visibility from the
    /// previous frame. Then, during the [`VisibilitySystems::CheckVisibility`] system set, systems
    /// call [`SetViewVisibility::set_visible`] to mark entities as visible.
    ///
    /// Finally, we can look for entities that were previously visible but are no longer visible
    /// and set their current state to hidden, ensuring that we have only triggered change detection
    /// when necessary.
    u8,
);

impl ViewVisibility {
    /// An entity that cannot be seen from any views.
    pub const HIDDEN: Self = Self(0b00);

    /// An entity that is visible and was visible last frame.
    ///
    /// Entities that have opted out of CPU culling, if not hidden due to
    /// inherited visibility, will have their [`ViewVisibility`] set to this
    /// value.
    pub const VISIBLE: Self = Self(0b11);

    /// Returns `true` if the entity is visible in any view.
    /// Otherwise, returns `false`.
    #[inline]
    pub fn get(self) -> bool {
        self.0 & 1 != 0
    }

    /// Returns `true` if this entity was visible in the previous frame but is now hidden.
    #[inline]
    fn was_visible_now_hidden(self) -> bool {
        // The first bit is false (current), and the second bit is true (previous).
        (self.0 & 0b11) == 0b10
    }

    #[inline]
    fn update(&mut self) {
        // Copy the first bit (current) to the second bit position (previous)
        // and clear the first bit (current).
        self.0 = (self.0 & 1) << 1;
    }
}

pub trait SetViewVisibility {
    /// Sets the visibility to `true` if not already visible, triggering change detection only when
    /// needed. This should not be considered reversible for a given frame, as this component tracks
    /// if the entity is visible in _any_ view.
    ///
    /// You should only manually set this if you are defining a custom visibility system,
    /// in which case the system should be placed in the [`CheckVisibility`] set.
    /// For normal user-defined entity visibility, see [`Visibility`].
    ///
    /// [`CheckVisibility`]: VisibilitySystems::CheckVisibility
    fn set_visible(&mut self);
}

impl<'a> SetViewVisibility for Mut<'a, ViewVisibility> {
    #[inline]
    fn set_visible(&mut self) {
        // Only update if it's not already visible.
        // This is important because `set_visible` may be called multiple times per frame.
        if self.0 & 1 == 0 {
            if self.0 & 2 != 0 {
                // If it was already visible last frame, we don't want to trigger change detection
                // because it's still visible this frame.
                self.bypass_change_detection().0 |= 1;
            } else {
                // If it was NOT visible last frame, this is a transition from hidden to visible.
                // We want to trigger change detection here.
                self.0 |= 1;
            }
        }
    }
}

/// Use this component to opt-out of built-in frustum culling for entities, see
/// [`Frustum`].
///
/// It can be used for example:
/// - when a [`Mesh`] is updated but its [`Aabb`] is not, which might happen with animations,
/// - when using some light effects, like wanting a [`Mesh`] out of the [`Frustum`]
///   to appear in the reflection of a [`Mesh`] within.
#[derive(Debug, Component, Default, Reflect, Clone, PartialEq)]
#[reflect(Component, Default, Debug)]
pub struct NoFrustumCulling;

/// Use this component to enable dynamic skinned mesh bounds. The [`Aabb`]
/// component of the skinned mesh will be automatically updated each frame based
/// on the current joint transforms.
///
/// `DynamicSkinnedMeshBounds` depends on data from `Mesh::skinned_mesh_bounds`
/// and `SkinnedMesh`. The resulting `Aabb` will reliably enclose meshes where
/// vertex positions are only affected by skinning. But the `Aabb` may be larger
/// than is optimal, and doesn't account for morph targets, vertex shaders, and
/// anything else that modifies vertex positions.
#[derive(Debug, Component, Default, Reflect)]
#[reflect(Component, Default, Debug)]
pub struct DynamicSkinnedMeshBounds;

/// Collection of entities visible from the current view.
///
/// This component contains all entities which are visible from the currently
/// rendered view. The collection is updated automatically by the [`VisibilitySystems::CheckVisibility`]
/// system set. Renderers can use the equivalent `RenderVisibleEntities` to optimize rendering of
/// a particular view, to prevent drawing items not visible from that view.
///
/// This component is intended to be attached to the same entity as the [`Camera`] and
/// the [`Frustum`] defining the view.
#[derive(Clone, Component, Debug, Reflect)]
#[reflect(Component, Default, Debug, Clone)]
pub struct VisibleEntities {
    #[reflect(ignore, clone)]
    pub entities: TypeIdHashMap<Vec<Entity>>,
}

impl Default for VisibleEntities {
    fn default() -> VisibleEntities {
        // Pre-populate with `Mesh3d`.
        // Otherwise, if all meshes happen to be tagged with `NoCpuCulling`,
        // then they won't appear at all, because the extraction systems won't
        // see any `Mesh3d` entities.
        // We could handle this case in the `DirtySpecializations` methods
        // instead, but that would complicate what are already some very
        // complicated method signatures. So it's simpler to just do this.
        let mut entities = TypeIdHashMap::default();
        entities.insert(TypeId::of::<Mesh3d>(), vec![]);
        VisibleEntities { entities }
    }
}

impl VisibleEntities {
    pub fn get(&self, type_id: TypeId) -> &[Entity] {
        match self.entities.get(&type_id) {
            Some(entities) => &entities[..],
            None => &[],
        }
    }

    pub fn get_mut(&mut self, type_id: TypeId) -> &mut Vec<Entity> {
        self.entities.entry(type_id).or_default()
    }

    pub fn iter(&self, type_id: TypeId) -> impl DoubleEndedIterator<Item = &Entity> {
        self.get(type_id).iter()
    }

    pub fn len(&self, type_id: TypeId) -> usize {
        self.get(type_id).len()
    }

    pub fn is_empty(&self, type_id: TypeId) -> bool {
        self.get(type_id).is_empty()
    }

    pub fn clear(&mut self, type_id: TypeId) {
        self.get_mut(type_id).clear();
    }

    pub fn clear_all(&mut self) {
        // Don't just nuke the hash table; we want to reuse allocations.
        for entities in self.entities.values_mut() {
            entities.clear();
        }
    }

    pub fn push(&mut self, entity: Entity, type_id: TypeId) {
        self.get_mut(type_id).push(entity);
    }
}

/// Collection of mesh entities visible for 3D lighting.
///
/// This component contains all mesh entities visible from the current light view.
/// The collection is updated automatically by `bevy_light::SimulationLightSystems`.
#[derive(Component, Clone, Debug, Default, Reflect)]
#[reflect(Component, Debug, Default, Clone)]
pub struct VisibleMeshEntities {
    #[reflect(ignore, clone)]
    pub entities: Vec<Entity>,
}

impl VisibleMeshEntities {
    /// Resizes the entity vector so that its capacity isn't too much higher
    /// than its size.
    pub fn shrink(&mut self) {
        // Check that visible entities capacity() is no more than two times greater than len()
        let capacity = self.entities.capacity();
        let reserved = capacity
            .checked_div(self.entities.len())
            .map_or(0, |reserve| {
                if reserve > 2 {
                    capacity / (reserve / 2)
                } else {
                    capacity
                }
            });

        self.entities.shrink_to(reserved);
    }
}

#[derive(Component, Clone, Debug, Default, Reflect)]
#[reflect(Component, Debug, Default, Clone)]
pub struct CubemapVisibleEntities {
    #[reflect(ignore, clone)]
    data: [VisibleMeshEntities; 6],
}

impl CubemapVisibleEntities {
    pub fn get(&self, i: usize) -> &VisibleMeshEntities {
        &self.data[i]
    }

    pub fn get_mut(&mut self, i: usize) -> &mut VisibleMeshEntities {
        &mut self.data[i]
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &VisibleMeshEntities> {
        self.data.iter()
    }

    pub fn iter_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut VisibleMeshEntities> {
        self.data.iter_mut()
    }
}

/// A directional light's visible entities for each cascade frustum, keyed by view.
///
/// Only views whose [`RenderLayers`] intersect the light's [`RenderLayers`] are included.
#[derive(Component, Clone, Debug, Default, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct CascadesVisibleEntities {
    /// Map of view entity to the visible entities for each cascade frustum.
    ///
    /// Views that do not share any [`RenderLayers`] with the light are absent, so indexing
    /// this map by an arbitrary camera entity may panic.
    #[reflect(ignore, clone)]
    pub entities: EntityHashMap<Vec<VisibleMeshEntities>>,
}

#[derive(Debug, Hash, PartialEq, Eq, Clone, SystemSet)]
pub enum VisibilitySystems {
    /// Label for the [`calculate_bounds`], `calculate_bounds_2d` and `calculate_bounds_text2d` systems,
    /// calculating and inserting an [`Aabb`] to relevant entities.
    CalculateBounds,
    /// Label for [`update_frusta`] in [`CameraProjectionPlugin`](crate::CameraProjectionPlugin).
    UpdateFrusta,
    /// Label for the system propagating the [`InheritedVisibility`] in a
    /// [`ChildOf`] / [`Children`] hierarchy.
    VisibilityPropagate,
    /// Label for the [`check_visibility_cpu_culling`] and
    /// [`check_visibility_gpu_culling`] systems updating [`ViewVisibility`] of
    /// each entity and the [`VisibleEntities`] of each view.
    ///
    /// System order ambiguities between systems in this set are ignored: the
    /// order of systems within this set is irrelevant, as
    /// [`check_visibility_cpu_culling`] assumes that its operations are
    /// irreversible during the frame.
    CheckVisibility,
    /// Label for the `mark_newly_hidden_entities_invisible` system, which sets
    /// [`ViewVisibility`] to [`ViewVisibility::HIDDEN`] for entities that no
    /// view has marked as visible.
    MarkNewlyHiddenEntitiesInvisible,
}

pub struct VisibilityPlugin;

impl Plugin for VisibilityPlugin {
    fn build(&self, app: &mut bevy_app::App) {
        use VisibilitySystems::*;

        app.add_plugins(ValidateParentHasComponentPlugin::<InheritedVisibility>::default())
            .register_required_components::<Mesh3d, Visibility>()
            .register_required_components::<Mesh3d, VisibilityClass>()
            .register_required_components::<Mesh2d, Visibility>()
            .register_required_components::<Mesh2d, VisibilityClass>()
            .configure_sets(
                PostUpdate,
                (UpdateFrusta, VisibilityPropagate)
                    .before(CheckVisibility)
                    .after(TransformSystems::Propagate),
            )
            .configure_sets(
                PostUpdate,
                MarkNewlyHiddenEntitiesInvisible.after(CheckVisibility),
            )
            .configure_sets(
                PostUpdate,
                (CalculateBounds)
                    .before(CheckVisibility)
                    .after(TransformSystems::Propagate)
                    .after(AssetEventSystems)
                    .ambiguous_with(CalculateBounds)
                    .ambiguous_with(mark_3d_meshes_as_changed_if_their_assets_changed),
            )
            .add_systems(
                PostUpdate,
                (
                    (calculate_bounds, update_skinned_mesh_bounds)
                        .chain()
                        .in_set(CalculateBounds),
                    (visibility_propagate_system, reset_view_visibility)
                        .in_set(VisibilityPropagate),
                    (check_visibility_cpu_culling, check_visibility_gpu_culling)
                        .in_set(CheckVisibility),
                    mark_newly_hidden_entities_invisible.in_set(MarkNewlyHiddenEntitiesInvisible),
                ),
            );
        app.world_mut()
            .register_component_hooks::<Mesh3d>()
            .on_add(add_visibility_class::<Mesh3d>);
        app.world_mut()
            .register_component_hooks::<Mesh2d>()
            .on_add(add_visibility_class::<Mesh2d>);
    }
}

/// Add this component to an entity to prevent its `AABB` from being automatically recomputed.
///
/// This is useful if entities are already spawned with a correct `Aabb` component, or you have
/// many entities and want to avoid the cost of table scans searching for entities that need to have
/// their AABB recomputed.
#[derive(Component, Clone, Debug, Default, Reflect)]
pub struct NoAutoAabb;

/// Computes and adds an [`Aabb`] component to entities with a
/// [`Mesh3d`] component and without a [`NoFrustumCulling`] component.
///
/// This system is used in system set [`VisibilitySystems::CalculateBounds`].
pub fn calculate_bounds(
    mut commands: Commands,
    meshes: Res<Assets<Mesh>>,
    new_aabb: Query<
        (Entity, &Mesh3d),
        (
            Without<Aabb>,
            Without<NoFrustumCulling>,
            Without<NoAutoAabb>,
        ),
    >,
    mut update_aabb: Query<
        (&Mesh3d, &mut Aabb),
        (
            Or<(AssetChanged<Mesh3d>, Changed<Mesh3d>)>,
            Without<NoFrustumCulling>,
            Without<NoAutoAabb>,
        ),
    >,
) {
    for (entity, mesh_handle) in &new_aabb {
        if let Some(mesh) = meshes.get(mesh_handle)
            && let Some(aabb) = mesh.get_aabb()
        {
            commands.entity(entity).try_insert(aabb);
        }
    }

    update_aabb
        .par_iter_mut()
        .for_each(|(mesh_handle, mut old_aabb)| {
            if let Some(aabb) = meshes.get(mesh_handle).and_then(MeshAabb::get_aabb) {
                *old_aabb = aabb;
            }
        });
}

// Update the `Aabb` component of all skinned mesh entities with a `DynamicSkinnedMeshBounds`
// component.
fn update_skinned_mesh_bounds(
    inverse_bindposes_assets: Res<Assets<SkinnedMeshInverseBindposes>>,
    mesh_assets: Res<Assets<Mesh>>,
    mut mesh_entities: Query<
        (&mut Aabb, &Mesh3d, &SkinnedMesh, Option<&GlobalTransform>),
        With<DynamicSkinnedMeshBounds>,
    >,
    joint_entities: Query<&GlobalTransform>,
) {
    mesh_entities
        .par_iter_mut()
        .for_each(|(mut aabb, mesh, skinned_mesh, world_from_entity)| {
            if let Some(inverse_bindposes_asset) =
                inverse_bindposes_assets.get(&skinned_mesh.inverse_bindposes)
                && let Some(mesh_asset) = mesh_assets.get(mesh)
                && let Ok(skinned_aabb) = entity_aabb_from_skinned_mesh_bounds(
                    &joint_entities,
                    mesh_asset,
                    skinned_mesh,
                    inverse_bindposes_asset,
                    world_from_entity,
                )
            {
                *aabb = skinned_aabb.into();
            }
        });
}

/// Updates [`Frustum`].
///
/// This system is used in [`CameraProjectionPlugin`](crate::CameraProjectionPlugin).
pub fn update_frusta(
    mut views: Query<
        (&GlobalTransform, &Projection, &mut Frustum),
        Or<(Changed<GlobalTransform>, Changed<Projection>)>,
    >,
) {
    for (transform, projection, mut frustum) in &mut views {
        *frustum = projection.compute_frustum(transform);
    }
}

fn visibility_propagate_system(
    changed: Query<
        (Entity, &Visibility, Option<&ChildOf>, Option<&Children>),
        (
            With<InheritedVisibility>,
            Or<(Changed<Visibility>, Changed<ChildOf>)>,
        ),
    >,
    mut visibility_query: Query<(&Visibility, &mut InheritedVisibility)>,
    children_query: Query<&Children, (With<Visibility>, With<InheritedVisibility>)>,
    mut removed_child_of: RemovedComponents<ChildOf>,
) {
    for (entity, visibility, child_of, children) in &changed {
        let is_visible = match visibility {
            Visibility::Visible => true,
            Visibility::Hidden => false,
            // fall back to true if no parent is found or parent lacks components
            Visibility::Inherited => child_of
                .and_then(|c| visibility_query.get(c.parent()).ok())
                .is_none_or(|(_, x)| x.get()),
        };
        let (_, mut inherited_visibility) = visibility_query
            .get_mut(entity)
            .expect("With<InheritedVisibility> ensures this query will return a value");

        // Only update the visibility if it has changed.
        // This will also prevent the visibility from propagating multiple times in the same frame
        // if this entity's visibility has been updated recursively by its parent.
        if inherited_visibility.get() != is_visible {
            inherited_visibility.0 = is_visible;

            // Recursively update the visibility of each child.
            for &child in children.into_iter().flatten() {
                let _ =
                    propagate_recursive(is_visible, child, &mut visibility_query, &children_query);
            }
        }
    }

    // Previous loop did not consider entities who just had their ChildOf component removed.
    for entity in removed_child_of.read() {
        let Ok((visibility, mut inherited_visibility)) = visibility_query.get_mut(entity) else {
            continue;
        };

        let is_visible = match visibility {
            // If an entity has no parent, fall back to true
            Visibility::Visible | Visibility::Inherited => true,
            Visibility::Hidden => false,
        };

        if inherited_visibility.get() != is_visible {
            inherited_visibility.0 = is_visible;

            for &child in children_query.get(entity).ok().into_iter().flatten() {
                let _ =
                    propagate_recursive(is_visible, child, &mut visibility_query, &children_query);
            }
        }
    }
}

fn propagate_recursive(
    parent_is_visible: bool,
    entity: Entity,
    visibility_query: &mut Query<(&Visibility, &mut InheritedVisibility)>,
    children_query: &Query<&Children, (With<Visibility>, With<InheritedVisibility>)>,
    // BLOCKED: https://github.com/rust-lang/rust/issues/31436
    // We use a result here to use the `?` operator. Ideally we'd use a try block instead
) -> Result<(), ()> {
    // Get the visibility components for the current entity.
    // If the entity does not have the required components, just return early.
    let (visibility, mut inherited_visibility) = visibility_query.get_mut(entity).map_err(drop)?;

    let is_visible = match visibility {
        Visibility::Visible => true,
        Visibility::Hidden => false,
        Visibility::Inherited => parent_is_visible,
    };

    // Only update the visibility if it has changed.
    if inherited_visibility.get() != is_visible {
        inherited_visibility.0 = is_visible;

        // Recursively update the visibility of each child.
        for &child in children_query.get(entity).ok().into_iter().flatten() {
            let _ = propagate_recursive(is_visible, child, visibility_query, children_query);
        }
    }

    Ok(())
}

/// Track entities that were visible last frame, used to granularly update
/// [`ViewVisibility`] this frame without spurious `Change` detecation.
fn reset_view_visibility(mut reset_query: Query<&mut ViewVisibility, Without<NoCpuCulling>>) {
    reset_query.par_iter_mut().for_each(|mut view_visibility| {
        view_visibility.bypass_change_detection().update();
    });
}

/// Tests one entity against each of `views` and queues it for the views that see it;
/// `queues` holds one map per view.
fn check_entity_against_views(
    queues: &mut [TypeIdHashMap<Vec<Entity>>],
    query_item: (
        Entity,
        &InheritedVisibility,
        Mut<ViewVisibility>,
        Option<&VisibilityClass>,
        Option<&RenderLayers>,
        Option<&Aabb>,
        Option<&Sphere>,
        &GlobalTransform,
        bool,
        bool,
    ),
    views: &[(Entity, &Frustum, &RenderLayers, bool)],
    visible_entity_ranges: Option<&VisibleEntityRanges>,
) {
    let (
        entity,
        inherited_visibility,
        mut view_visibility,
        visibility_class,
        maybe_entity_mask,
        maybe_model_aabb,
        maybe_model_sphere,
        transform,
        no_frustum_culling,
        has_visibility_range,
    ) = query_item;

    // Skip computing visibility for entities that are configured to be hidden.
    // ViewVisibility has already been reset in `reset_view_visibility`.
    if !inherited_visibility.get() {
        return;
    }

    let entity_mask = maybe_entity_mask.unwrap_or_default();
    // The entity's bounds in world space, the same for every view.
    let world_bounds = if no_frustum_culling {
        None
    } else {
        maybe_model_aabb.map(|model_aabb| {
            let world_from_local = transform.affine();
            let model_sphere = Sphere {
                center: world_from_local.transform_point3a(model_aabb.center),
                radius: transform.radius_vec3a(model_aabb.half_extents),
            };
            (model_aabb, world_from_local, model_sphere)
        })
    };

    for (index, &(view, frustum, view_mask, no_cpu_culling)) in views.iter().enumerate() {
        if !view_mask.intersects(entity_mask) {
            continue;
        }

        // If outside of the visibility range, cull.
        if has_visibility_range
            && visible_entity_ranges.is_some_and(|visible_entity_ranges| {
                !visible_entity_ranges.entity_is_in_range_of_view(entity, view)
            })
        {
            continue;
        }

        // If we have an aabb or a bounding sphere, do frustum culling
        if !no_frustum_culling && !no_cpu_culling {
            if let Some((model_aabb, world_from_local, model_sphere)) = &world_bounds {
                // Do quick sphere-based frustum culling
                if !frustum.intersects_sphere(model_sphere, false) {
                    continue;
                }
                // Do aabb-based frustum culling
                if !frustum.intersects_obb(model_aabb, world_from_local, true, false) {
                    continue;
                }
            } else if let Some(model_sphere) = maybe_model_sphere
                && !frustum.intersects_sphere(model_sphere, false)
            {
                // Do sphere-based frustum culling in this case
                continue;
            }
        }

        view_visibility.set_visible();

        // The visibility class may be None here because AABB gizmos can be enabled via
        // config without a renderable component being added to the entity. This workaround
        // allows view visibility to be set for entities without a renderable component, but
        // still need to render gizmos.
        if let Some(visibility_class) = visibility_class {
            // Add the entity to the queue for all visibility classes the entity is in.
            for visibility_class_id in visibility_class.iter() {
                queues[index]
                    .entry(*visibility_class_id)
                    .or_default()
                    .push(entity);
            }
        }
    }
}

/// System updating the visibility of entities, other than those that have opted
/// out of CPU culling, each frame.
///
/// The system is part of the [`VisibilitySystems::CheckVisibility`] set. Each
/// frame, it updates the [`ViewVisibility`] of all entities, and for each view
/// also compute the [`VisibleEntities`] for that view.
///
/// All active views are checked in one pass over the entities.
///
/// To ensure that an entity is checked for visibility, make sure that it has a
/// [`VisibilityClass`] component and that that component is nonempty.
pub fn check_visibility_cpu_culling(
    mut thread_queues: Local<Parallel<Vec<TypeIdHashMap<Vec<Entity>>>>>,
    mut view_query: Query<(
        Entity,
        &mut VisibleEntities,
        &Frustum,
        Option<&RenderLayers>,
        &Camera,
        Has<NoCpuCulling>,
    )>,
    mut visible_aabb_query: Query<
        (
            Entity,
            &InheritedVisibility,
            &mut ViewVisibility,
            Option<&VisibilityClass>,
            Option<&RenderLayers>,
            Option<&Aabb>,
            Option<&Sphere>,
            &GlobalTransform,
            Has<NoFrustumCulling>,
            Has<VisibilityRange>,
        ),
        Without<NoCpuCulling>,
    >,
    visible_entity_ranges: Option<Res<VisibleEntityRanges>>,
) {
    let visible_entity_ranges = visible_entity_ranges.as_deref();

    // The active views. Every entity is tested against all of them in one pass, so a second
    // camera does not cost a second pass over the world.
    let mut view_entities: SmallVec<[Entity; 8]> = SmallVec::new();
    {
        let views: SmallVec<[(Entity, &Frustum, &RenderLayers, bool); 8]> = view_query
            .iter()
            .filter(|(_, _, _, _, camera, _)| camera.is_active)
            .map(|(entity, _, frustum, maybe_view_mask, _, no_cpu_culling)| {
                (
                    entity,
                    frustum,
                    maybe_view_mask.unwrap_or_default(),
                    no_cpu_culling,
                )
            })
            .collect();
        if views.is_empty() {
            return;
        }
        view_entities.extend(views.iter().map(|(entity, ..)| *entity));
        let view_count = views.len();

        let local_queues = || {
            let mut queues = thread_queues.borrow_local_mut();
            if queues.len() < view_count {
                queues.resize_with(view_count, Default::default);
            }
            queues
        };
        if let &[(view, frustum, view_mask, no_cpu_culling)] = views.as_slice() {
            // The common case of one view keeps the straight test: sending it through
            // `check_entity_against_views` costs about 15 % more per entity.
            visible_aabb_query
                .par_iter_mut()
                .for_each_init(local_queues, |queues, query_item| {
                    let (
                        entity,
                        inherited_visibility,
                        mut view_visibility,
                        visibility_class,
                        maybe_entity_mask,
                        maybe_model_aabb,
                        maybe_model_sphere,
                        transform,
                        no_frustum_culling,
                        has_visibility_range,
                    ) = query_item;

                    // Skip computing visibility for entities that are configured to be hidden.
                    // ViewVisibility has already been reset in `reset_view_visibility`.
                    if !inherited_visibility.get() {
                        return;
                    }

                    let entity_mask = maybe_entity_mask.unwrap_or_default();
                    if !view_mask.intersects(entity_mask) {
                        return;
                    }

                    // If outside of the visibility range, cull.
                    if has_visibility_range
                        && visible_entity_ranges.is_some_and(|visible_entity_ranges| {
                            !visible_entity_ranges.entity_is_in_range_of_view(entity, view)
                        })
                    {
                        return;
                    }

                    // If we have an aabb or a bounding sphere, do frustum culling
                    if !no_frustum_culling && !no_cpu_culling {
                        if let Some(model_aabb) = maybe_model_aabb {
                            let world_from_local = transform.affine();
                            let model_sphere = Sphere {
                                center: world_from_local.transform_point3a(model_aabb.center),
                                radius: transform.radius_vec3a(model_aabb.half_extents),
                            };
                            // Do quick sphere-based frustum culling
                            if !frustum.intersects_sphere(&model_sphere, false) {
                                return;
                            }
                            // Do aabb-based frustum culling
                            if !frustum.intersects_obb(model_aabb, &world_from_local, true, false) {
                                return;
                            }
                        } else if let Some(model_sphere) = maybe_model_sphere
                            && !frustum.intersects_sphere(model_sphere, false)
                        {
                            // Do sphere-based frustum culling in this case
                            return;
                        }
                    }

                    view_visibility.set_visible();

                    // The visibility class may be None here because AABB gizmos can be enabled via
                    // config without a renderable component being added to the entity. This workaround
                    // allows view visibility to be set for entities without a renderable component, but
                    // still need to render gizmos.
                    if let Some(visibility_class) = visibility_class {
                        // Add the entity to the queue for all visibility classes the entity is in.
                        for visibility_class_id in visibility_class.iter() {
                            queues[0]
                                .entry(*visibility_class_id)
                                .or_default()
                                .push(entity);
                        }
                    }
                });
        } else {
            visible_aabb_query
                .par_iter_mut()
                .for_each_init(local_queues, |queues, query_item| {
                    check_entity_against_views(queues, query_item, &views, visible_entity_ranges);
                });
        }
    }

    for (index, view) in view_entities.iter().enumerate() {
        let Ok((_, mut visible_entities, ..)) = view_query.get_mut(*view) else {
            continue;
        };
        visible_entities.clear_all();

        // Drain all the thread queues into the `visible_entities` list.
        for queues in thread_queues.iter_mut() {
            let Some(class_queues) = queues.get_mut(index) else {
                continue;
            };
            for (class, entities) in class_queues {
                visible_entities.get_mut(*class).append(entities);
            }
        }

        // The list must be sorted in order for the O(n) diffing algorithm that
        // visibility determination uses to work, so do that now.
        for visible_entities in visible_entities.entities.values_mut() {
            visible_entities.sort_unstable();
        }
    }
}

/// Updates the visibility of entities marked with [`NoCpuCulling`].
///
/// In this case, the [`ViewVisibility`] of each such mesh simply becomes equal
/// to its [`InheritedVisibility`], as the CPU has been instructed to perform no
/// other checks. For performance, we avoid examining any entity that hasn't
/// changed its inherited visibility.
pub fn check_visibility_gpu_culling(
    mut query: Query<
        (&mut ViewVisibility, &InheritedVisibility),
        (
            With<NoCpuCulling>,
            Or<(Changed<InheritedVisibility>, Added<NoCpuCulling>)>,
        ),
    >,
) {
    query
        .par_iter_mut()
        .for_each(|(mut view_visibility, inherited_visibility)| {
            let new_view_visibility = if inherited_visibility.0 {
                ViewVisibility::VISIBLE
            } else {
                ViewVisibility::HIDDEN
            };
            view_visibility.set_if_neq(new_view_visibility);
        });
}

/// The last step in the visibility pipeline. Looks at entities that were visible last frame but not
/// marked as visible this frame and marks them as hidden by setting the [`ViewVisibility`]. This
/// process is needed to ensure we only trigger change detection on [`ViewVisibility`] when needed.
fn mark_newly_hidden_entities_invisible(
    mut view_visibilities: Query<&mut ViewVisibility, Without<NoCpuCulling>>,
) {
    view_visibilities
        .par_iter_mut()
        .for_each(|mut view_visibility| {
            if view_visibility.as_ref().was_visible_now_hidden() {
                *view_visibility = ViewVisibility::HIDDEN;
            }
        });
}

/// A generic component add hook that automatically adds the appropriate
/// [`VisibilityClass`] to an entity.
///
/// This can be handy when creating custom renderable components. To use this
/// hook, add it to your renderable component like this:
///
/// ```ignore
/// #[derive(Component)]
/// #[component(on_add = add_visibility_class::<MyComponent>)]
/// struct MyComponent {
///     ...
/// }
/// ```
pub fn add_visibility_class<C>(
    mut world: DeferredWorld<'_>,
    HookContext { entity, .. }: HookContext,
) where
    C: 'static,
{
    if let Some(mut visibility_class) = world.get_mut::<VisibilityClass>(entity) {
        let ty = TypeId::of::<C>();

        if !visibility_class.contains(&ty) {
            visibility_class.push(ty);
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use bevy_app::prelude::*;

    #[test]
    fn visibility_propagation() {
        let mut app = App::new();
        app.add_systems(Update, visibility_propagate_system);

        let root1 = app.world_mut().spawn(Visibility::Hidden).id();
        let root1_child1 = app.world_mut().spawn(Visibility::default()).id();
        let root1_child2 = app.world_mut().spawn(Visibility::Hidden).id();
        let root1_child1_grandchild1 = app.world_mut().spawn(Visibility::default()).id();
        let root1_child2_grandchild1 = app.world_mut().spawn(Visibility::default()).id();

        app.world_mut()
            .entity_mut(root1)
            .add_children(&[root1_child1, root1_child2]);
        app.world_mut()
            .entity_mut(root1_child1)
            .add_children(&[root1_child1_grandchild1]);
        app.world_mut()
            .entity_mut(root1_child2)
            .add_children(&[root1_child2_grandchild1]);

        let root2 = app.world_mut().spawn(Visibility::default()).id();
        let root2_child1 = app.world_mut().spawn(Visibility::default()).id();
        let root2_child2 = app.world_mut().spawn(Visibility::Hidden).id();
        let root2_child1_grandchild1 = app.world_mut().spawn(Visibility::default()).id();
        let root2_child2_grandchild1 = app.world_mut().spawn(Visibility::default()).id();

        app.world_mut()
            .entity_mut(root2)
            .add_children(&[root2_child1, root2_child2]);
        app.world_mut()
            .entity_mut(root2_child1)
            .add_children(&[root2_child1_grandchild1]);
        app.world_mut()
            .entity_mut(root2_child2)
            .add_children(&[root2_child2_grandchild1]);

        app.update();

        let is_visible = |e: Entity| {
            app.world()
                .entity(e)
                .get::<InheritedVisibility>()
                .unwrap()
                .get()
        };
        assert!(
            !is_visible(root1),
            "invisibility propagates down tree from root"
        );
        assert!(
            !is_visible(root1_child1),
            "invisibility propagates down tree from root"
        );
        assert!(
            !is_visible(root1_child2),
            "invisibility propagates down tree from root"
        );
        assert!(
            !is_visible(root1_child1_grandchild1),
            "invisibility propagates down tree from root"
        );
        assert!(
            !is_visible(root1_child2_grandchild1),
            "invisibility propagates down tree from root"
        );

        assert!(
            is_visible(root2),
            "visibility propagates down tree from root"
        );
        assert!(
            is_visible(root2_child1),
            "visibility propagates down tree from root"
        );
        assert!(
            !is_visible(root2_child2),
            "visibility propagates down tree from root, but local invisibility is preserved"
        );
        assert!(
            is_visible(root2_child1_grandchild1),
            "visibility propagates down tree from root"
        );
        assert!(
            !is_visible(root2_child2_grandchild1),
            "child's invisibility propagates down to grandchild"
        );
    }

    #[test]
    fn test_visibility_propagation_on_parent_change() {
        // Setup the world and schedule
        let mut app = App::new();

        app.add_systems(Update, visibility_propagate_system);

        // Create entities with visibility and hierarchy
        let parent1 = app.world_mut().spawn((Visibility::Hidden,)).id();
        let parent2 = app.world_mut().spawn((Visibility::Visible,)).id();
        let child1 = app.world_mut().spawn((Visibility::Inherited,)).id();
        let child2 = app.world_mut().spawn((Visibility::Inherited,)).id();

        // Build hierarchy
        app.world_mut()
            .entity_mut(parent1)
            .add_children(&[child1, child2]);

        // Run the system initially to set up visibility
        app.update();

        // Change parent visibility to Hidden
        app.world_mut()
            .entity_mut(parent2)
            .insert(Visibility::Visible);
        // Simulate a change in the parent component
        app.world_mut().entity_mut(child2).insert(ChildOf(parent2)); // example of changing parent

        // Run the system again to propagate changes
        app.update();

        let is_visible = |e: Entity| {
            app.world()
                .entity(e)
                .get::<InheritedVisibility>()
                .unwrap()
                .get()
        };

        // Retrieve and assert visibility

        assert!(
            !is_visible(child1),
            "Child1 should inherit visibility from parent"
        );

        assert!(
            is_visible(child2),
            "Child2 should inherit visibility from parent"
        );
    }

    #[test]
    fn test_visibility_propagation_on_parent_removed() {
        // Setup the world and schedule
        let mut app = App::new();

        app.add_systems(Update, visibility_propagate_system);

        // Create entities with visibility and hierarchy
        let parent = app.world_mut().spawn((Visibility::Hidden,)).id();
        let child = app.world_mut().spawn((Visibility::Inherited,)).id();

        // Build hierarchy
        app.world_mut().entity_mut(parent).add_children(&[child]);

        // Run the system initially to set up visibility
        app.update();

        let is_visible = |app: &App, e: Entity| {
            app.world()
                .entity(e)
                .get::<InheritedVisibility>()
                .unwrap()
                .get()
        };

        assert!(
            !is_visible(&app, child),
            "Child should inherit visibility from parent"
        );

        // Detach a child from the invisible parent
        app.world_mut().entity_mut(child).remove::<ChildOf>(); // example of changing parent

        // Run the system again to propagate changes
        app.update();

        // The child should now be visible as there is not parent to inherit
        // invisibility from.
        assert!(is_visible(&app, child), "Child should have become visible");
    }

    #[test]
    fn visibility_propagation_unconditional_visible() {
        use Visibility::{Hidden, Inherited, Visible};

        let mut app = App::new();
        app.add_systems(Update, visibility_propagate_system);

        let root1 = app.world_mut().spawn(Visible).id();
        let root1_child1 = app.world_mut().spawn(Inherited).id();
        let root1_child2 = app.world_mut().spawn(Hidden).id();
        let root1_child1_grandchild1 = app.world_mut().spawn(Visible).id();
        let root1_child2_grandchild1 = app.world_mut().spawn(Visible).id();

        let root2 = app.world_mut().spawn(Inherited).id();
        let root3 = app.world_mut().spawn(Hidden).id();

        app.world_mut()
            .entity_mut(root1)
            .add_children(&[root1_child1, root1_child2]);
        app.world_mut()
            .entity_mut(root1_child1)
            .add_children(&[root1_child1_grandchild1]);
        app.world_mut()
            .entity_mut(root1_child2)
            .add_children(&[root1_child2_grandchild1]);

        app.update();

        let is_visible = |e: Entity| {
            app.world()
                .entity(e)
                .get::<InheritedVisibility>()
                .unwrap()
                .get()
        };
        assert!(
            is_visible(root1),
            "an unconditionally visible root is visible"
        );
        assert!(
            is_visible(root1_child1),
            "an inheriting child of an unconditionally visible parent is visible"
        );
        assert!(
            !is_visible(root1_child2),
            "a hidden child on an unconditionally visible parent is hidden"
        );
        assert!(
            is_visible(root1_child1_grandchild1),
            "an unconditionally visible child of an inheriting parent is visible"
        );
        assert!(
            is_visible(root1_child2_grandchild1),
            "an unconditionally visible child of a hidden parent is visible"
        );
        assert!(is_visible(root2), "an inheriting root is visible");
        assert!(!is_visible(root3), "a hidden root is hidden");
    }

    #[test]
    fn visibility_propagation_change_detection() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.add_systems(visibility_propagate_system);

        // Set up an entity hierarchy.

        let id1 = world.spawn(Visibility::default()).id();

        let id2 = world.spawn(Visibility::default()).id();
        world.entity_mut(id1).add_children(&[id2]);

        let id3 = world.spawn(Visibility::Hidden).id();
        world.entity_mut(id2).add_children(&[id3]);

        let id4 = world.spawn(Visibility::default()).id();
        world.entity_mut(id3).add_children(&[id4]);

        // Test the hierarchy.

        // Make sure the hierarchy is up-to-date.
        schedule.run(&mut world);
        world.clear_trackers();

        let mut q = world.query::<Ref<InheritedVisibility>>();

        assert!(!q.get(&world, id1).unwrap().is_changed());
        assert!(!q.get(&world, id2).unwrap().is_changed());
        assert!(!q.get(&world, id3).unwrap().is_changed());
        assert!(!q.get(&world, id4).unwrap().is_changed());

        world.clear_trackers();
        world.entity_mut(id1).insert(Visibility::Hidden);
        schedule.run(&mut world);

        assert!(q.get(&world, id1).unwrap().is_changed());
        assert!(q.get(&world, id2).unwrap().is_changed());
        assert!(!q.get(&world, id3).unwrap().is_changed());
        assert!(!q.get(&world, id4).unwrap().is_changed());

        world.clear_trackers();
        schedule.run(&mut world);

        assert!(!q.get(&world, id1).unwrap().is_changed());
        assert!(!q.get(&world, id2).unwrap().is_changed());
        assert!(!q.get(&world, id3).unwrap().is_changed());
        assert!(!q.get(&world, id4).unwrap().is_changed());

        world.clear_trackers();
        world.entity_mut(id3).insert(Visibility::Inherited);
        schedule.run(&mut world);

        assert!(!q.get(&world, id1).unwrap().is_changed());
        assert!(!q.get(&world, id2).unwrap().is_changed());
        assert!(!q.get(&world, id3).unwrap().is_changed());
        assert!(!q.get(&world, id4).unwrap().is_changed());

        world.clear_trackers();
        world.entity_mut(id2).insert(Visibility::Visible);
        schedule.run(&mut world);

        assert!(!q.get(&world, id1).unwrap().is_changed());
        assert!(q.get(&world, id2).unwrap().is_changed());
        assert!(q.get(&world, id3).unwrap().is_changed());
        assert!(q.get(&world, id4).unwrap().is_changed());

        world.clear_trackers();
        schedule.run(&mut world);

        assert!(!q.get(&world, id1).unwrap().is_changed());
        assert!(!q.get(&world, id2).unwrap().is_changed());
        assert!(!q.get(&world, id3).unwrap().is_changed());
        assert!(!q.get(&world, id4).unwrap().is_changed());
    }

    #[test]
    fn visibility_propagation_with_invalid_parent() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.add_systems(visibility_propagate_system);

        let parent = world.spawn(()).id();
        let child = world.spawn(Visibility::default()).id();
        world.entity_mut(parent).add_children(&[child]);

        schedule.run(&mut world);
        world.clear_trackers();

        let child_visible = world.entity(child).get::<InheritedVisibility>().unwrap().0;
        // defaults to same behavior of parent not found: visible = true
        assert!(child_visible);
    }

    #[test]
    fn ensure_visibility_enum_size() {
        assert_eq!(1, size_of::<Visibility>());
        assert_eq!(1, size_of::<Option<Visibility>>());
    }

    #[derive(Component, Default, Clone, Reflect)]
    #[require(VisibilityClass)]
    #[reflect(Component, Default, Clone)]
    #[component(on_add = add_visibility_class::<Self>)]
    struct TestVisibilityClassHook;

    #[test]
    fn test_add_visibility_class_hook() {
        let mut world = World::new();
        let entity = world.spawn(TestVisibilityClassHook).id();
        let entity_clone = world.spawn_empty().id();
        world
            .entity_mut(entity)
            .clone_with_opt_out(entity_clone, |_| {});

        let entity_visibility_class = world.entity(entity).get::<VisibilityClass>().unwrap();
        assert_eq!(entity_visibility_class.len(), 1);

        let entity_clone_visibility_class =
            world.entity(entity_clone).get::<VisibilityClass>().unwrap();
        assert_eq!(entity_clone_visibility_class.len(), 1);
    }

    #[test]
    fn test_add_visibility_class_hook_unique_multi_insert() {
        let mut world = World::new();
        let entity = world.spawn(TestVisibilityClassHook).id();

        world
            .entity_mut(entity)
            .insert(TestVisibilityClassHook)
            .insert(TestVisibilityClassHook)
            .insert(TestVisibilityClassHook)
            .insert(TestVisibilityClassHook);

        let visibility_class = world.entity(entity).get::<VisibilityClass>().unwrap();

        assert_eq!(visibility_class.len(), 1);
        assert!(visibility_class.contains(&TypeId::of::<TestVisibilityClassHook>()));
    }

    #[test]
    fn test_add_visibility_class_hook_unique_insert_remove() {
        let mut world = World::new();
        let entity = world.spawn(TestVisibilityClassHook).id();

        for _ in 0..10 {
            world
                .entity_mut(entity)
                .remove::<TestVisibilityClassHook>()
                .insert(TestVisibilityClassHook);

            let visibility_class = world.entity(entity).get::<VisibilityClass>().unwrap();

            assert_eq!(visibility_class.len(), 1);
            assert!(visibility_class.contains(&TypeId::of::<TestVisibilityClassHook>()));
        }
    }

    #[test]
    fn each_view_gets_its_own_entities() {
        use crate::{CameraProjection, OrthographicProjection};
        use bevy_ecs::system::RunSystemOnce;
        use bevy_math::{Rect, Vec3};
        use bevy_tasks::{ComputeTaskPool, TaskPool};

        ComputeTaskPool::get_or_init(TaskPool::default);
        let mut world = World::new();

        // Frusta looking down -Z, 10 deep: a 2 x 2 window and a 200 x 200 one.
        let frustum = |half: f32| {
            OrthographicProjection {
                area: Rect::new(-half, -half, half, half),
                near: 0.0,
                far: 10.0,
                ..OrthographicProjection::default_3d()
            }
            .compute_frustum(&GlobalTransform::IDENTITY)
        };
        let narrow = frustum(1.0);
        let view = |world: &mut World, layer: usize, frustum: Frustum, is_active: bool| {
            world
                .spawn((
                    VisibleEntities::default(),
                    frustum,
                    RenderLayers::layer(layer),
                    Camera {
                        is_active,
                        ..Default::default()
                    },
                ))
                .id()
        };
        let first = view(&mut world, 0, narrow, true);
        let second = view(&mut world, 1, narrow, true);
        // Sees both layers, and far to the sides.
        let wide = world
            .spawn((
                VisibleEntities::default(),
                frustum(100.0),
                RenderLayers::from_layers(&[0, 1]),
                Camera::default(),
            ))
            .id();
        let inactive = view(&mut world, 0, narrow, false);

        let thing = |world: &mut World, layer: usize, at: Vec3| {
            world
                .spawn((
                    InheritedVisibility::VISIBLE,
                    ViewVisibility::HIDDEN,
                    VisibilityClass(smallvec::smallvec![TypeId::of::<Mesh3d>()]),
                    RenderLayers::layer(layer),
                    Aabb::from_min_max(Vec3::splat(-0.25), Vec3::splat(0.25)),
                    GlobalTransform::from_translation(at),
                ))
                .id()
        };
        let inside = Vec3::new(0.0, 0.0, -5.0);
        let outside = Vec3::new(50.0, 0.0, -5.0);
        let on_first = thing(&mut world, 0, inside);
        let on_second = thing(&mut world, 1, inside);
        let off_first = thing(&mut world, 0, outside);
        let hidden = thing(&mut world, 0, inside);
        world.entity_mut(hidden).insert(InheritedVisibility::HIDDEN);

        world.run_system_once(check_visibility_cpu_culling).unwrap();

        let seen = |world: &World, view: Entity| {
            world
                .entity(view)
                .get::<VisibleEntities>()
                .unwrap()
                .get(TypeId::of::<Mesh3d>())
                .to_vec()
        };
        assert_eq!(seen(&world, first), vec![on_first]);
        assert_eq!(seen(&world, second), vec![on_second]);
        let mut all = vec![on_first, on_second, off_first];
        all.sort_unstable();
        assert_eq!(seen(&world, wide), all);
        assert!(seen(&world, inactive).is_empty());

        let visible = |world: &World, entity: Entity| {
            world.entity(entity).get::<ViewVisibility>().unwrap().get()
        };
        assert!(visible(&world, on_first));
        assert!(visible(&world, on_second));
        // Only the wide view sees it.
        assert!(visible(&world, off_first));
        assert!(!visible(&world, hidden));
    }

    #[test]
    fn a_single_view_gets_its_entities() {
        use crate::{CameraProjection, OrthographicProjection};
        use bevy_ecs::system::RunSystemOnce;
        use bevy_math::{Rect, Vec3};
        use bevy_tasks::{ComputeTaskPool, TaskPool};

        ComputeTaskPool::get_or_init(TaskPool::default);
        let mut world = World::new();

        // A frustum looking down -Z over a 2 x 2 window, 10 deep.
        let frustum = OrthographicProjection {
            area: Rect::new(-1.0, -1.0, 1.0, 1.0),
            near: 0.0,
            far: 10.0,
            ..OrthographicProjection::default_3d()
        }
        .compute_frustum(&GlobalTransform::IDENTITY);
        let view = world
            .spawn((VisibleEntities::default(), frustum, Camera::default()))
            .id();

        let thing = |world: &mut World, layer: usize, at: Vec3| {
            world
                .spawn((
                    InheritedVisibility::VISIBLE,
                    ViewVisibility::HIDDEN,
                    VisibilityClass(smallvec::smallvec![TypeId::of::<Mesh3d>()]),
                    RenderLayers::layer(layer),
                    Aabb::from_min_max(Vec3::splat(-0.25), Vec3::splat(0.25)),
                    GlobalTransform::from_translation(at),
                ))
                .id()
        };
        let inside = thing(&mut world, 0, Vec3::new(0.0, 0.0, -5.0));
        let outside = thing(&mut world, 0, Vec3::new(50.0, 0.0, -5.0));
        let other_layer = thing(&mut world, 1, Vec3::new(0.0, 0.0, -5.0));
        let hidden = thing(&mut world, 0, Vec3::new(0.0, 0.0, -5.0));
        world.entity_mut(hidden).insert(InheritedVisibility::HIDDEN);

        world.run_system_once(check_visibility_cpu_culling).unwrap();

        assert_eq!(
            world
                .entity(view)
                .get::<VisibleEntities>()
                .unwrap()
                .get(TypeId::of::<Mesh3d>()),
            &[inside]
        );
        for (entity, seen) in [
            (inside, true),
            (outside, false),
            (other_layer, false),
            (hidden, false),
        ] {
            assert_eq!(
                world.entity(entity).get::<ViewVisibility>().unwrap().get(),
                seen
            );
        }
    }

    #[test]
    fn view_visibility_lifecycle() {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy_asset::AssetPlugin::default(),
            bevy_mesh::MeshPlugin,
            bevy_transform::TransformPlugin,
            VisibilityPlugin,
        ));

        #[derive(Resource, Default)]
        struct ManualMark(bool);
        #[derive(Resource, Default)]
        struct ObservedChanged(bool);
        app.init_resource::<ManualMark>();
        app.init_resource::<ObservedChanged>();

        app.add_systems(
            PostUpdate,
            (
                (|mut q: Query<&mut ViewVisibility>, mark: Res<ManualMark>| {
                    if mark.0 {
                        for mut v in &mut q {
                            v.set_visible();
                        }
                    }
                })
                .in_set(VisibilitySystems::CheckVisibility),
                (|q: Query<(), Changed<ViewVisibility>>, mut observed: ResMut<ObservedChanged>| {
                    if !q.is_empty() {
                        observed.0 = true;
                    }
                })
                .after(VisibilitySystems::MarkNewlyHiddenEntitiesInvisible),
            ),
        );

        let entity = app.world_mut().spawn(ViewVisibility::HIDDEN).id();

        // Advance system ticks and clear spawn change
        app.update();
        app.world_mut().resource_mut::<ObservedChanged>().0 = false;

        // Frame 1: do nothing
        app.update();
        {
            assert!(
                !app.world()
                    .entity(entity)
                    .get::<ViewVisibility>()
                    .unwrap()
                    .get(),
                "Frame 1: should be hidden"
            );
            assert!(
                !app.world().resource::<ObservedChanged>().0,
                "Frame 1: should not be changed"
            );
        }

        // Frame 2: set entity as visible
        app.world_mut().resource_mut::<ManualMark>().0 = true;
        app.update();
        {
            assert!(
                app.world()
                    .entity(entity)
                    .get::<ViewVisibility>()
                    .unwrap()
                    .get(),
                "Frame 2: should be visible"
            );
            assert!(
                app.world().resource::<ObservedChanged>().0,
                "Frame 2: should be changed"
            );
        }

        // Frame 3: still visible
        app.world_mut().resource_mut::<ManualMark>().0 = true;
        app.world_mut().resource_mut::<ObservedChanged>().0 = false;
        app.update();
        {
            assert!(
                app.world()
                    .entity(entity)
                    .get::<ViewVisibility>()
                    .unwrap()
                    .get(),
                "Frame 3: should be visible"
            );
            assert!(
                !app.world().resource::<ObservedChanged>().0,
                "Frame 3: should NOT be changed"
            );
        }

        // Frame 4: do nothing (becomes hidden)
        app.world_mut().resource_mut::<ManualMark>().0 = false;
        app.world_mut().resource_mut::<ObservedChanged>().0 = false;
        app.update();
        {
            assert!(
                !app.world()
                    .entity(entity)
                    .get::<ViewVisibility>()
                    .unwrap()
                    .get(),
                "Frame 4: should be hidden"
            );
            assert!(
                app.world().resource::<ObservedChanged>().0,
                "Frame 4: should be changed"
            );
        }

        // Frame 5: do nothing
        app.world_mut().resource_mut::<ManualMark>().0 = false;
        app.world_mut().resource_mut::<ObservedChanged>().0 = false;
        app.update();
        {
            assert!(
                !app.world()
                    .entity(entity)
                    .get::<ViewVisibility>()
                    .unwrap()
                    .get(),
                "Frame 5: should be hidden"
            );
            assert!(
                !app.world().resource::<ObservedChanged>().0,
                "Frame 5: should NOT be changed"
            );
        }
    }
}
