use alloc::vec::Vec;

#[cfg(feature = "bevy_reflect")]
use bevy_ecs::reflect::{ReflectComponent, ReflectFromWorld};
use bevy_ecs::{
    change_detection::DetectChanges,
    component::Component,
    entity::Entity,
    hierarchy::ChildOf,
    lifecycle::RemovedComponents,
    query::{Changed, Without},
    system::{Commands, Query},
    template::FromTemplate,
    world::{FromWorld, Ref, World},
};
#[cfg(feature = "bevy_reflect")]
use bevy_reflect::std_traits::ReflectDefault;
#[cfg(all(feature = "serialize", feature = "bevy_reflect"))]
use bevy_reflect::{ReflectDeserialize, ReflectSerialize};

use derive_more::{Deref, DerefMut};

/// Override the entity which the [`Transform`][`crate::components::Transform`] of this entity is relative to.
/// If this component is not added to an entity the [`ChildOf`] relationship is used.
/// To read the entity which the Entity is relative to, see [`TransformChildOf`].
#[derive(Component, FromTemplate, Default, Clone, PartialEq, Eq, Debug, Deref, DerefMut)]
#[cfg_attr(feature = "bevy_reflect", derive(bevy_reflect::Reflect))]
#[cfg_attr(
    feature = "bevy_reflect",
    reflect(Component, PartialEq, Debug, FromWorld, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
#[component(summary_tick)]
pub struct Anchor(#[entities] Option<Entity>);

impl From<Entity> for Anchor {
    fn from(value: Entity) -> Self {
        Self(Some(value))
    }
}
impl Anchor {
    /// The world-space anchor.
    /// This will make the entity parentless in the transform hierarchy.
    pub const WORLD: Anchor = Anchor(None);
}

/// Stores the entity which the [`Transform`][`crate::components::Transform`] of the current Entity is relative to
/// This is updated from [`Anchor`] and [`ChildOf`] when [`update_transform_hierarchy_system`] runs,
/// usually when [`GlobalTransform`][`crate::components::GlobalTransform`] is updated.
/// If you are looking to get the Entity which will be used for the next frame,
/// consider reading [`Anchor`], defaulting to [`ChildOf`] if absent.
/// This is a relationship component, entities with this component will
/// be listed in the [`TransformChildren`] component of the targeted entity.
#[derive(Component, FromTemplate, Clone, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "bevy_reflect", derive(bevy_reflect::Reflect))]
#[cfg_attr(
    feature = "bevy_reflect",
    reflect(Component, PartialEq, Debug, FromWorld, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
#[relationship(relationship_target = TransformChildren)]
#[component(summary_tick)]
pub struct TransformChildOf(#[entities] Entity);

// TODO: We need to impl either FromWorld or Default so TransformChildOf can be registered as Reflect.
// This is because Reflect deserialize by creating an instance and apply a patch on top.
// However TransformChildOf should only ever be set with a real user-defined entity.  Its worth looking into
// better ways to handle cases like this.
impl FromWorld for TransformChildOf {
    #[inline(always)]
    fn from_world(_world: &mut World) -> Self {
        TransformChildOf(Entity::PLACEHOLDER)
    }
}

/// Stores all entities whose [`Transform`][`crate::components::Transform`] is relative to this entity.
/// This is a relationship component, and a corresponding
/// [`TransformChildOf`] component will be present on each related entity.
#[derive(Component, Default, Debug, PartialEq, Eq)]
#[relationship_target(relationship = TransformChildOf, linked_spawn)]
#[cfg_attr(feature = "bevy_reflect", derive(bevy_reflect::Reflect))]
#[cfg_attr(feature = "bevy_reflect", reflect(Component, FromWorld, Default))]
pub struct TransformChildren(Vec<Entity>);

/// Updates [`TransformChildOf`] from [`Anchor`] and [`ChildOf`].
pub fn update_transform_hierarchy_system(
    mut commands: Commands,
    parents: Query<Ref<ChildOf>>,
    anchors: Query<&Anchor>,
    changed_parent: Query<(Entity, &ChildOf), (Changed<ChildOf>, Without<Anchor>)>,
    changed_anchor: Query<(Entity, &Anchor), Changed<Anchor>>,
    mut removed_parent: RemovedComponents<ChildOf>,
    mut removed_anchors: RemovedComponents<Anchor>,
) {
    for entity in removed_parent.read() {
        if anchors.get(entity).is_err() {
            commands.entity(entity).remove::<TransformChildOf>();
        }
    }
    for entity in removed_anchors.read() {
        if let Ok(parent) = parents.get(entity) {
            // If parent has changed this entity will already have been updated in the changed_parent pass.
            if parent.is_changed() {
                continue;
            }
            commands
                .entity(entity)
                .insert(TransformChildOf(parent.parent()));
        } else {
            commands.entity(entity).remove::<TransformChildOf>();
        }
    }
    for (entity, parent) in changed_parent {
        commands
            .entity(entity)
            .insert(TransformChildOf(parent.parent()));
    }
    for (entity, anchor) in changed_anchor {
        if let Some(anchor) = **anchor {
            commands.entity(entity).insert(TransformChildOf(anchor));
        } else {
            commands.entity(entity).remove::<TransformChildOf>();
        }
    }
}
