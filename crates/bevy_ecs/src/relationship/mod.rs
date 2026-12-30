//! This module provides functionality to link entities to each other using specialized components called "relationships". See the [`Relationship`] trait for more info.

mod related_methods;
mod relationship_query;
mod relationship_source_collection;

use alloc::boxed::Box;
use bevy_platform::sync::Arc;
use bevy_ptr::Ptr;
use core::{any::TypeId, marker::PhantomData};

use alloc::format;

use bevy_utils::prelude::DebugName;
pub use related_methods::*;
pub use relationship_query::*;
pub use relationship_source_collection::*;

use crate::{
    component::{Component, ComponentCloneBehavior, ComponentId, Components, Mutable},
    entity::{ComponentCloneCtx, Entity},
    lifecycle::HookContext,
    system::EntityCommand,
    world::{DeferredWorld, EntityWorldMut},
};
use log::warn;

/// A [`Component`] on a "source" [`Entity`] that references another target [`Entity`], creating a "relationship" between them. Every [`Relationship`]
/// has a corresponding [`RelationshipTarget`] type (and vice-versa), which exists on the "target" entity of a relationship and contains the list of all
/// "source" entities that relate to the given "target".
///
/// A [`Relationship`] may only be one-to-many (or one-to-one): an [`Entity`] may point to at most one [`Entity`] through the [`Relationship`] component.
///
/// The [`Relationship`] component is the "source of truth" and the [`RelationshipTarget`] component reflects that source of truth. When a [`Relationship`]
/// component is inserted on an [`Entity`], the corresponding [`RelationshipTarget`] component is immediately inserted on the target component if it does
/// not already exist, and the "source" entity is automatically added to the [`RelationshipTarget`] collection (this is done via "component hooks").
///
/// A common example of a [`Relationship`] is the parent / child relationship. Bevy ECS includes a canonical form of this via the [`ChildOf`](crate::hierarchy::ChildOf)
/// [`Relationship`] and the [`Children`](crate::hierarchy::Children) [`RelationshipTarget`].
///
/// [`Relationship`] and [`RelationshipTarget`] should always be derived via the [`Component`] trait to ensure the hooks are set up properly.
///
/// ## Derive
///
/// [`Relationship`] and [`RelationshipTarget`] can only be derived for structs with a single unnamed field, single named field
/// or for named structs where one field is annotated with `#[relationship]`.
/// If there are additional fields, they must all implement [`Default`].
///
/// [`RelationshipTarget`] also requires that the relationship field is private to prevent direct mutation,
/// ensuring the correctness of relationships.
/// ```
/// # use bevy_ecs::component::Component;
/// # use bevy_ecs::entity::Entity;
/// #[derive(Component)]
/// #[relationship(relationship_target = Children)]
/// pub struct ChildOf {
///     #[relationship]
///     pub parent: Entity,
///     internal: u8,
/// };
///
/// #[derive(Component)]
/// #[relationship_target(relationship = ChildOf)]
/// pub struct Children(Vec<Entity>);
/// ```
///
/// A one-to-one relationship can be created by putting a single [`Entity`] in the [`RelationshipTarget`]'s field.
/// In that case, if another entity is added to the relationship, the original entity is removed.
///
/// ```
/// # use bevy_ecs::component::Component;
/// # use bevy_ecs::entity::Entity;
/// #[derive(Component)]
/// #[relationship(relationship_target = View)]
/// pub struct ViewOf(pub Entity);
///
/// #[derive(Component)]
/// #[relationship_target(relationship = ViewOf)]
/// pub struct View(Entity);
/// ```
///
/// When deriving [`RelationshipTarget`] you can specify the `#[relationship_target(linked_spawn)]` attribute to
/// automatically despawn entities stored in an entity's [`RelationshipTarget`] when that entity is despawned:
///
/// ```
/// # use bevy_ecs::component::Component;
/// # use bevy_ecs::entity::Entity;
/// #[derive(Component)]
/// #[relationship(relationship_target = Children)]
/// pub struct ChildOf(pub Entity);
///
/// #[derive(Component)]
/// #[relationship_target(relationship = ChildOf, linked_spawn)]
/// pub struct Children(Vec<Entity>);
/// ```
///
/// By default, relationships cannot point to their own entity. If you want to allow self-referential
/// relationships, you can use the `allow_self_referential` attribute:
///
/// ```
/// # use bevy_ecs::component::Component;
/// # use bevy_ecs::entity::Entity;
/// #[derive(Component)]
/// #[relationship(relationship_target = PeopleILike, allow_self_referential)]
/// pub struct LikedBy(pub Entity);
///
/// #[derive(Component)]
/// #[relationship_target(relationship = LikedBy)]
/// pub struct PeopleILike(Vec<Entity>);
/// ```
pub trait Relationship: Component + Sized {
    /// The [`Component`] added to the "target" entities of this [`Relationship`], which contains the list of all "source"
    /// entities that relate to the "target".
    type RelationshipTarget: RelationshipTarget<Relationship = Self>;

    /// If `true`, a relationship is allowed to point to its own entity.
    ///
    /// Set this to `true` when self-relationships are semantically valid for your use case,
    /// such as `Likes(self)`, `EmployedBy(self)`, or a `ColliderOf` relationship where
    /// a collider can be attached to its own entity.
    ///
    /// # Warning
    ///
    /// When `ALLOW_SELF` is `true`, be careful when using recursive traversal methods
    /// like `iter_ancestors` or `root_ancestor`, as they will loop infinitely if an entity
    /// points to itself.
    const ALLOW_SELF_REFERENTIAL: bool = false;

    /// Gets the [`Entity`] ID of the related entity.
    fn get(&self) -> Entity;

    /// Creates this [`Relationship`] from the given `entity`.
    fn from(entity: Entity) -> Self;

    /// Changes the current [`Entity`] ID of the entity containing the [`RelationshipTarget`] to another one.
    ///
    /// This is useful for updating the relationship without overwriting other fields stored in `Self`.
    ///
    /// # Warning
    ///
    /// This should generally not be called by user code, as modifying the related entity could invalidate the
    /// relationship. If this method is used, then the hooks [`on_discard`](Relationship::on_discard) have to
    /// run before and [`on_insert`](Relationship::on_insert) after it.
    /// This happens automatically when this method is called with [`EntityWorldMut::modify_component`].
    ///
    /// Prefer to use regular means of insertions when possible.
    fn set_risky(&mut self, entity: Entity);

    /// The `on_insert` component hook that maintains the [`Relationship`] / [`RelationshipTarget`] connection.
    fn on_insert(
        mut world: DeferredWorld,
        HookContext {
            entity,
            caller,
            relationship_hook_mode,
            ..
        }: HookContext,
    ) {
        match relationship_hook_mode {
            RelationshipHookMode::Run => {}
            RelationshipHookMode::Skip => return,
            RelationshipHookMode::RunIfNotLinked => {
                if <Self::RelationshipTarget as RelationshipTarget>::LINKED_SPAWN {
                    return;
                }
            }
        }
        let target_entity = world.entity(entity).get::<Self>().unwrap().get();
        if !Self::ALLOW_SELF_REFERENTIAL && target_entity == entity {
            warn!(
                "{}The {}({target_entity:?}) relationship on entity {entity:?} points to itself. The invalid {} relationship has been removed.\nIf this is intended behavior self-referential relations can be enabled with the allow_self_referential attribute: #[relationship(allow_self_referential)]",
                caller.map(|location|format!("{location}: ")).unwrap_or_default(),
                DebugName::type_name::<Self>(),
                DebugName::type_name::<Self>()
            );
            world.commands().entity(entity).remove::<Self>();
            return;
        }
        // For one-to-one relationships, remove existing relationship before adding new one
        let current_source_to_remove = world
            .get_entity(target_entity)
            .ok()
            .and_then(|target_entity_ref| target_entity_ref.get::<Self::RelationshipTarget>())
            .and_then(|relationship_target| {
                relationship_target
                    .collection()
                    .source_to_remove_before_add()
            });

        if let Some(current_source) = current_source_to_remove {
            world.commands().entity(current_source).try_remove::<Self>();
        }

        if let Ok(mut entity_commands) = world.commands().get_entity(target_entity) {
            // Deferring is necessary for batch mode
            entity_commands
                .entry::<Self::RelationshipTarget>()
                .and_modify(move |mut relationship_target| {
                    relationship_target.collection_mut_risky().add(entity);
                })
                .or_insert_with(move || {
                    let mut target = Self::RelationshipTarget::with_capacity(1);
                    target.collection_mut_risky().add(entity);
                    target
                });
        } else {
            warn!(
                "{}The {}({target_entity:?}) relationship on entity {entity:?} relates to an entity that does not exist. The invalid {} relationship has been removed.",
                caller.map(|location|format!("{location}: ")).unwrap_or_default(),
                DebugName::type_name::<Self>(),
                DebugName::type_name::<Self>()
            );
            world.commands().entity(entity).remove::<Self>();
        }
    }

    /// The `on_discard` component hook that maintains the [`Relationship`] / [`RelationshipTarget`] connection.
    // note: think of this as "on_drop"
    fn on_discard(
        mut world: DeferredWorld,
        HookContext {
            entity,
            relationship_hook_mode,
            ..
        }: HookContext,
    ) {
        match relationship_hook_mode {
            RelationshipHookMode::Run => {}
            RelationshipHookMode::Skip => return,
            RelationshipHookMode::RunIfNotLinked => {
                if <Self::RelationshipTarget as RelationshipTarget>::LINKED_SPAWN {
                    return;
                }
            }
        }
        let target_entity = world.entity(entity).get::<Self>().unwrap().get();
        if let Ok(mut target_entity_mut) = world.get_entity_mut(target_entity)
            && let Some(mut relationship_target) =
                target_entity_mut.get_mut::<Self::RelationshipTarget>()
        {
            relationship_target.collection_mut_risky().remove(entity);
            if relationship_target.len() == 0 {
                let command = |mut entity: EntityWorldMut| {
                    // this "remove" operation must check emptiness because in the event that an identical
                    // relationship is inserted on top, this despawn would result in the removal of that identical
                    // relationship ... not what we want!
                    if entity
                        .get::<Self::RelationshipTarget>()
                        .is_some_and(RelationshipTarget::is_empty)
                    {
                        entity.remove::<Self::RelationshipTarget>();
                    }
                };

                world
                    .commands()
                    .queue_silenced(command.with_entity(target_entity));
            }
        }
    }
}

/// The iterator type for the source entities in a [`RelationshipTarget`] collection,
/// as defined in the [`RelationshipSourceCollection`] trait.
pub type SourceIter<'w, R> =
    <<R as RelationshipTarget>::Collection as RelationshipSourceCollection>::SourceIter<'w>;

/// A [`Component`] containing the collection of entities that relate to this [`Entity`] via the associated `Relationship` type.
/// See the [`Relationship`] documentation for more information.
pub trait RelationshipTarget: Component<Mutability = Mutable> + Sized {
    /// If this is true, when despawning or cloning (when [linked cloning is enabled](crate::entity::EntityClonerBuilder::linked_cloning)), the related entities targeting this entity will also be despawned or cloned.
    ///
    /// For example, this is set to `true` for Bevy's built-in parent-child relation, defined by [`ChildOf`](crate::prelude::ChildOf) and [`Children`](crate::prelude::Children).
    /// This means that when a parent is despawned, any children targeting that parent are also despawned (and the same applies to cloning).
    ///
    /// To get around this behavior, you can first break the relationship between entities, and *then* despawn or clone.
    /// This defaults to false when derived.
    const LINKED_SPAWN: bool;
    /// The [`Relationship`] that populates this [`RelationshipTarget`] collection.
    type Relationship: Relationship<RelationshipTarget = Self>;
    /// The collection type that stores the "source" entities for this [`RelationshipTarget`] component.
    ///
    /// Check the list of types which implement [`RelationshipSourceCollection`] for the data structures that can be used inside of your component.
    /// If you need a new collection type, you can implement the [`RelationshipSourceCollection`] trait
    /// for a type you own which wraps the collection you want to use (to avoid the orphan rule),
    /// or open an issue on the Bevy repository to request first-party support for your collection type.
    type Collection: RelationshipSourceCollection;

    /// Returns a reference to the stored [`RelationshipTarget::Collection`].
    fn collection(&self) -> &Self::Collection;
    /// Returns a mutable reference to the stored [`RelationshipTarget::Collection`].
    ///
    /// # Warning
    /// This should generally not be called by user code, as modifying the internal collection could invalidate the relationship.
    /// The collection should not contain duplicates.
    fn collection_mut_risky(&mut self) -> &mut Self::Collection;

    /// Creates a new [`RelationshipTarget`] from the given [`RelationshipTarget::Collection`].
    ///
    /// # Warning
    /// This should generally not be called by user code, as constructing the internal collection could invalidate the relationship.
    /// The collection should not contain duplicates.
    fn from_collection_risky(collection: Self::Collection) -> Self;

    /// The `on_discard` component hook that maintains the [`Relationship`] / [`RelationshipTarget`] connection.
    // note: think of this as "on_drop"
    fn on_discard(
        mut world: DeferredWorld,
        HookContext {
            entity,
            relationship_hook_mode,
            ..
        }: HookContext,
    ) {
        match relationship_hook_mode {
            RelationshipHookMode::Run => {}
            // For RelationshipTarget we don't want to run this hook even if it isn't linked, but for Relationship we do.
            RelationshipHookMode::Skip | RelationshipHookMode::RunIfNotLinked => return,
        }
        let (entities, mut commands) = world.entities_and_commands();
        let relationship_target = entities.get(entity).unwrap().get::<Self>().unwrap();
        for source_entity in relationship_target.iter() {
            commands
                .entity(source_entity)
                .try_remove::<Self::Relationship>();
        }
    }

    /// The `on_despawn` component hook that despawns entities stored in an entity's [`RelationshipTarget`] when
    /// that entity is despawned.
    // note: think of this as "on_drop"
    fn on_despawn(mut world: DeferredWorld, HookContext { entity, .. }: HookContext) {
        let (entities, mut commands) = world.entities_and_commands();
        let relationship_target = entities.get(entity).unwrap().get::<Self>().unwrap();
        for source_entity in relationship_target.iter() {
            commands.entity(source_entity).try_despawn();
        }
    }

    /// Creates this [`RelationshipTarget`] with the given pre-allocated entity capacity.
    fn with_capacity(capacity: usize) -> Self {
        let collection =
            <Self::Collection as RelationshipSourceCollection>::with_capacity(capacity);
        Self::from_collection_risky(collection)
    }

    /// Iterates the entities stored in this collection.
    #[inline]
    fn iter(&self) -> SourceIter<'_, Self> {
        self.collection().iter()
    }

    /// Returns the number of entities in this collection.
    #[inline]
    fn len(&self) -> usize {
        self.collection().len()
    }

    /// Returns true if this entity collection is empty.
    #[inline]
    fn is_empty(&self) -> bool {
        self.collection().is_empty()
    }
}

/// The "clone behavior" for [`RelationshipTarget`]. The [`RelationshipTarget`] will be populated with the proper components
/// when the corresponding [`Relationship`] sources of truth are inserted. Cloning the actual entities
/// in the original [`RelationshipTarget`] would result in duplicates, so we don't do that!
///
/// This will also queue up clones of the relationship sources if the [`EntityCloner`](crate::entity::EntityCloner) is configured
/// to spawn recursively.
pub fn clone_relationship_target<T: RelationshipTarget>(
    component: &T,
    cloned: &mut T,
    context: &mut ComponentCloneCtx,
) {
    if context.linked_cloning() && T::LINKED_SPAWN {
        let collection = cloned.collection_mut_risky();
        for entity in component.iter() {
            collection.add(entity);
            context.queue_entity_clone(entity);
        }
    } else if context.moving() {
        let target = context.target();
        let collection = cloned.collection_mut_risky();
        for entity in component.iter() {
            collection.add(entity);
            context.queue_deferred(move |world, _mapper| {
                // We don't want relationships hooks to run because we are manually constructing the collection here
                _ = DeferredWorld::from(world)
                    .modify_component_with_relationship_hook_mode::<T::Relationship, ()>(
                        entity,
                        RelationshipHookMode::Skip,
                        |r| r.set_risky(target),
                    );
            });
        }
    }
}

/// Configures the conditions under which the Relationship insert/discard hooks will be run.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RelationshipHookMode {
    /// Relationship insert/discard hooks will always run
    Run,
    /// Relationship insert/discard hooks will run if [`RelationshipTarget::LINKED_SPAWN`] is false
    RunIfNotLinked,
    /// Relationship insert/discard hooks will always be skipped
    Skip,
}

/// Wrapper for components clone specialization using autoderef.
#[doc(hidden)]
pub struct RelationshipCloneBehaviorSpecialization<T>(PhantomData<T>);

impl<T> Default for RelationshipCloneBehaviorSpecialization<T> {
    fn default() -> Self {
        Self(PhantomData)
    }
}

/// Base trait for relationship clone specialization using autoderef.
#[doc(hidden)]
pub trait RelationshipCloneBehaviorBase {
    fn default_clone_behavior(&self) -> ComponentCloneBehavior;
}

impl<C> RelationshipCloneBehaviorBase for RelationshipCloneBehaviorSpecialization<C> {
    fn default_clone_behavior(&self) -> ComponentCloneBehavior {
        // Relationships currently must have `Clone`/`Reflect`-based handler for cloning/moving logic to properly work.
        ComponentCloneBehavior::Ignore
    }
}

/// Specialized trait for relationship clone specialization using autoderef.
#[doc(hidden)]
pub trait RelationshipCloneBehaviorViaReflect {
    fn default_clone_behavior(&self) -> ComponentCloneBehavior;
}

#[cfg(feature = "bevy_reflect")]
impl<C: Relationship + bevy_reflect::Reflect> RelationshipCloneBehaviorViaReflect
    for &RelationshipCloneBehaviorSpecialization<C>
{
    fn default_clone_behavior(&self) -> ComponentCloneBehavior {
        ComponentCloneBehavior::reflect()
    }
}

/// Specialized trait for relationship clone specialization using autoderef.
#[doc(hidden)]
pub trait RelationshipCloneBehaviorViaClone {
    fn default_clone_behavior(&self) -> ComponentCloneBehavior;
}

impl<C: Relationship + Clone> RelationshipCloneBehaviorViaClone
    for &&RelationshipCloneBehaviorSpecialization<C>
{
    fn default_clone_behavior(&self) -> ComponentCloneBehavior {
        ComponentCloneBehavior::clone::<C>()
    }
}

/// Specialized trait for relationship target clone specialization using autoderef.
#[doc(hidden)]
pub trait RelationshipTargetCloneBehaviorViaReflect {
    fn default_clone_behavior(&self) -> ComponentCloneBehavior;
}

#[cfg(feature = "bevy_reflect")]
impl<C: RelationshipTarget + bevy_reflect::Reflect + bevy_reflect::TypePath>
    RelationshipTargetCloneBehaviorViaReflect for &&&RelationshipCloneBehaviorSpecialization<C>
{
    fn default_clone_behavior(&self) -> ComponentCloneBehavior {
        ComponentCloneBehavior::Custom(|source, context| {
            if let Some(component) = source.read::<C>()
                && let Ok(mut cloned) = component.reflect_clone_and_take::<C>()
            {
                cloned.collection_mut_risky().clear();
                clone_relationship_target(component, &mut cloned, context);
                context.write_target_component(cloned);
            }
        })
    }
}

/// Specialized trait for relationship target clone specialization using autoderef.
#[doc(hidden)]
pub trait RelationshipTargetCloneBehaviorViaClone {
    fn default_clone_behavior(&self) -> ComponentCloneBehavior;
}

impl<C: RelationshipTarget + Clone> RelationshipTargetCloneBehaviorViaClone
    for &&&&RelationshipCloneBehaviorSpecialization<C>
{
    fn default_clone_behavior(&self) -> ComponentCloneBehavior {
        ComponentCloneBehavior::Custom(|source, context| {
            if let Some(component) = source.read::<C>() {
                let mut cloned = component.clone();
                cloned.collection_mut_risky().clear();
                clone_relationship_target(component, &mut cloned, context);
                context.write_target_component(cloned);
            }
        })
    }
}

/// We know there's no additional data on Children, so this handler is an optimization to avoid cloning the entire Collection.
#[doc(hidden)]
pub trait RelationshipTargetCloneBehaviorHierarchy {
    fn default_clone_behavior(&self) -> ComponentCloneBehavior;
}

impl RelationshipTargetCloneBehaviorHierarchy
    for &&&&&RelationshipCloneBehaviorSpecialization<crate::hierarchy::Children>
{
    fn default_clone_behavior(&self) -> ComponentCloneBehavior {
        ComponentCloneBehavior::Custom(|source, context| {
            if let Some(component) = source.read::<crate::hierarchy::Children>() {
                let mut cloned = crate::hierarchy::Children::with_capacity(component.len());
                clone_relationship_target(component, &mut cloned, context);
                context.write_target_component(cloned);
            }
        })
    }
}

/// Initializer enum for [`RelationshipAccessor`] that allows to configure relationship for dynamic components.
#[derive(Clone)]
pub enum RelationshipAccessorInitializer {
    /// Describes a [`Relationship`] component.
    Relationship {
        /// Offset of the field containing [`Entity`] from the base of the component.
        /// The field lies within the component's layout, is aligned for [`Entity`] and holds a valid
        /// [`Entity`] in every value of the component.
        ///
        /// Dynamic equivalent of [`Relationship::get`].
        entity_field_offset: usize,
        /// Value of [`RelationshipTarget::LINKED_SPAWN`] for the [`Relationship::RelationshipTarget`] of this [`Relationship`].
        linked_spawn: bool,
        /// Value of [`Relationship::ALLOW_SELF_REFERENTIAL`] of this [`Relationship`].
        allow_self_referential: bool,
        /// Getter for [`ComponentId`] of the [`RelationshipTarget`] counterpart.
        /// Should return `None` if [`RelationshipTarget`] isn't registered yet.
        relationship_target_getter: Arc<dyn Fn(&Components) -> Option<ComponentId>>,
    },
    /// Describes a [`RelationshipTarget`] component.
    RelationshipTarget {
        /// Function that returns an iterator over all [`Entity`]s of this [`RelationshipTarget`]'s collection.
        ///
        /// Dynamic equivalent of [`RelationshipTarget::iter`].
        /// # Safety
        /// Passed pointer must point to the value of the same component as the one that this accessor was registered to.
        iter: for<'a> unsafe fn(Ptr<'a>) -> Box<dyn Iterator<Item = Entity> + 'a>,
        /// Value of [`RelationshipTarget::LINKED_SPAWN`] of this [`RelationshipTarget`].
        linked_spawn: bool,
        /// Value of [`Relationship::ALLOW_SELF_REFERENTIAL`] for the [`Relationship`] of this [`RelationshipTarget`].
        allow_self_referential: bool,
        /// Getter for [`ComponentId`] of the [`Relationship`] counterpart.
        /// Should return `None` if [`Relationship`] isn't registered yet.
        relationship_getter: Arc<dyn Fn(&Components) -> Option<ComponentId>>,
    },
}

impl core::fmt::Debug for RelationshipAccessorInitializer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Relationship {
                entity_field_offset,
                linked_spawn,
                allow_self_referential,
                relationship_target_getter: _,
            } => f
                .debug_struct("Relationship")
                .field("entity_field_offset", entity_field_offset)
                .field("linked_spawn", linked_spawn)
                .field("allow_self_referential", allow_self_referential)
                .finish(),
            Self::RelationshipTarget {
                iter,
                linked_spawn,
                allow_self_referential,
                relationship_getter: _,
            } => f
                .debug_struct("RelationshipTarget")
                .field("iter", iter)
                .field("linked_spawn", linked_spawn)
                .field("allow_self_referential", allow_self_referential)
                .finish(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) enum MaybeRelationshipAccessor {
    /// Not a relationship
    #[default]
    NoAccessor,
    /// Uninitialized relationship, which will be initialized when the second component of the relationship is registered.
    /// Boxed to reduce size overhead.
    Initializer(Box<RelationshipAccessorInitializer>),
    /// Relationship
    Accessor(RelationshipAccessor),
}

impl MaybeRelationshipAccessor {
    /// Returns [`RelationshipAccessor`] if this component is a part of relationship and the accessor is initialized.
    pub fn accessor(&self) -> Option<&RelationshipAccessor> {
        match self {
            MaybeRelationshipAccessor::Accessor(relationship_accessor) => {
                Some(relationship_accessor)
            }
            _ => None,
        }
    }

    /// Returns the offset of the [`Entity`] field of a [`Relationship`] component, whether or not
    /// the accessor is initialized.
    pub(crate) fn entity_field_offset(&self) -> Option<usize> {
        match self {
            MaybeRelationshipAccessor::Accessor(RelationshipAccessor::Relationship {
                entity_field_offset,
                ..
            }) => Some(*entity_field_offset),
            MaybeRelationshipAccessor::Initializer(initializer) => match **initializer {
                RelationshipAccessorInitializer::Relationship {
                    entity_field_offset,
                    ..
                } => Some(entity_field_offset),
                RelationshipAccessorInitializer::RelationshipTarget { .. } => None,
            },
            _ => None,
        }
    }

    /// Returns the source iterator function of a [`RelationshipTarget`] component, whether or not
    /// the accessor is initialized.
    ///
    /// The returned function has the safety contract of the `iter` field of
    /// [`RelationshipAccessor::RelationshipTarget`].
    pub(crate) fn sources_iter(
        &self,
    ) -> Option<for<'a> unsafe fn(Ptr<'a>) -> Box<dyn Iterator<Item = Entity> + 'a>> {
        match self {
            MaybeRelationshipAccessor::Accessor(RelationshipAccessor::RelationshipTarget {
                iter,
                ..
            }) => Some(*iter),
            MaybeRelationshipAccessor::Initializer(initializer) => match **initializer {
                RelationshipAccessorInitializer::RelationshipTarget { iter, .. } => Some(iter),
                RelationshipAccessorInitializer::Relationship { .. } => None,
            },
            _ => None,
        }
    }

    /// Initializes the relationship accessor if it isn't initialized already and the counterpart is registered.
    pub fn initialize(&mut self, id: ComponentId, components: &mut Components) {
        _ = (|| {
            let accessor = self.initializer_to_accessor(|getter| getter(components))?;
            let counterpart_id = accessor.counterpart_id();
            let counterpart_slot = components.get_relationship_accessor_mut(counterpart_id)?;
            let counterpart_accessor = counterpart_slot.initializer_to_accessor(|_| Some(id))?;
            *counterpart_slot = MaybeRelationshipAccessor::Accessor(counterpart_accessor);
            *self = MaybeRelationshipAccessor::Accessor(accessor);
            Some(())
        })();
    }

    fn initializer_to_accessor(
        &self,
        mapper: impl FnOnce(&dyn Fn(&Components) -> Option<ComponentId>) -> Option<ComponentId>,
    ) -> Option<RelationshipAccessor> {
        let MaybeRelationshipAccessor::Initializer(initializer) = self else {
            return None;
        };
        Some(match *initializer.as_ref() {
            RelationshipAccessorInitializer::Relationship {
                entity_field_offset,
                linked_spawn,
                allow_self_referential,
                ref relationship_target_getter,
            } => {
                let relationship_target = mapper(relationship_target_getter.as_ref())?;
                RelationshipAccessor::Relationship {
                    entity_field_offset,
                    linked_spawn,
                    allow_self_referential,
                    relationship_target,
                }
            }
            RelationshipAccessorInitializer::RelationshipTarget {
                iter,
                linked_spawn,
                allow_self_referential,
                ref relationship_getter,
            } => {
                let relationship = mapper(relationship_getter.as_ref())?;
                RelationshipAccessor::RelationshipTarget {
                    iter,
                    linked_spawn,
                    allow_self_referential,
                    relationship,
                }
            }
        })
    }
}

impl From<Option<RelationshipAccessorInitializer>> for MaybeRelationshipAccessor {
    fn from(value: Option<RelationshipAccessorInitializer>) -> Self {
        value
            .map(|v| MaybeRelationshipAccessor::Initializer(Box::new(v)))
            .unwrap_or(MaybeRelationshipAccessor::NoAccessor)
    }
}

/// This enum describes a way to access the entities of [`Relationship`] and [`RelationshipTarget`] components
/// in a type-erased context.
#[derive(Debug, Clone, Copy)]
pub enum RelationshipAccessor {
    /// This component is a [`Relationship`].
    Relationship {
        /// Offset of the field containing [`Entity`] from the base of the component.
        /// The field lies within the component's layout, is aligned for [`Entity`] and holds a valid
        /// [`Entity`] in every value of the component.
        ///
        /// Dynamic equivalent of [`Relationship::get`].
        entity_field_offset: usize,
        /// Value of [`RelationshipTarget::LINKED_SPAWN`] for the [`Relationship::RelationshipTarget`] of this [`Relationship`].
        linked_spawn: bool,
        /// Value of [`Relationship::ALLOW_SELF_REFERENTIAL`] of this [`Relationship`].
        allow_self_referential: bool,
        /// [`ComponentId`] of the [`RelationshipTarget`] counterpart.
        relationship_target: ComponentId,
    },
    /// This component is a [`RelationshipTarget`].
    RelationshipTarget {
        /// Function that returns an iterator over all [`Entity`]s of this [`RelationshipTarget`]'s collection.
        ///
        /// Dynamic equivalent of [`RelationshipTarget::iter`].
        /// # Safety
        /// Passed pointer must point to the value of the same component as the one that this accessor was registered to.
        iter: for<'a> unsafe fn(Ptr<'a>) -> Box<dyn Iterator<Item = Entity> + 'a>,
        /// Value of [`RelationshipTarget::LINKED_SPAWN`] of this [`RelationshipTarget`].
        linked_spawn: bool,
        /// Value of [`Relationship::ALLOW_SELF_REFERENTIAL`] for the [`Relationship`] of this [`RelationshipTarget`].
        allow_self_referential: bool,
        /// [`ComponentId`] of the [`Relationship`] counterpart.
        relationship: ComponentId,
    },
}

impl RelationshipAccessor {
    /// Returns [`ComponentId`] of [`RelationshipTarget`] for this [`Relationship`] and vice-versa.
    pub fn counterpart_id(&self) -> ComponentId {
        match self {
            RelationshipAccessor::Relationship {
                relationship_target,
                ..
            } => *relationship_target,
            RelationshipAccessor::RelationshipTarget { relationship, .. } => *relationship,
        }
    }

    /// Returns the value of [`RelationshipTarget::LINKED_SPAWN`].
    pub fn linked_spawn(&self) -> bool {
        match self {
            RelationshipAccessor::Relationship { linked_spawn, .. }
            | RelationshipAccessor::RelationshipTarget { linked_spawn, .. } => *linked_spawn,
        }
    }

    /// Returns the value of [`Relationship::ALLOW_SELF_REFERENTIAL`].
    pub fn allow_self_referential(&self) -> bool {
        match self {
            RelationshipAccessor::Relationship {
                allow_self_referential,
                ..
            }
            | RelationshipAccessor::RelationshipTarget {
                allow_self_referential,
                ..
            } => *allow_self_referential,
        }
    }
}

/// A type-safe convenience wrapper over [`RelationshipAccessor`].
pub struct ComponentRelationshipAccessor<C: ?Sized> {
    pub(crate) initializer: RelationshipAccessorInitializer,
    phantom: PhantomData<C>,
}

impl<C> ComponentRelationshipAccessor<C> {
    /// Create a new [`ComponentRelationshipAccessor`] for a [`Relationship`] component.
    /// # Safety
    /// `entity_field_offset` must be the offset from the base of this component of a field of type
    /// [`Entity`]. The field must lie within the component's layout, be aligned for [`Entity`] and
    /// hold a valid [`Entity`] in every value of the component.
    /// This value can be obtained using the [`core::mem::offset_of`] macro.
    pub unsafe fn relationship(entity_field_offset: usize) -> Self
    where
        C: Relationship,
    {
        // Due to https://github.com/taiki-e/portable-atomic/issues/143 we have to box this first, and then get the Arc from the box
        let getter: Box<dyn Fn(&Components) -> Option<ComponentId>> =
            Box::new(|components| components.get_id(TypeId::of::<C::RelationshipTarget>()));
        Self {
            initializer: RelationshipAccessorInitializer::Relationship {
                entity_field_offset,
                linked_spawn: C::RelationshipTarget::LINKED_SPAWN,
                allow_self_referential: C::ALLOW_SELF_REFERENTIAL,
                relationship_target_getter: Arc::from(getter),
            },
            phantom: Default::default(),
        }
    }

    /// Create a new [`ComponentRelationshipAccessor`] for a [`RelationshipTarget`] component.
    pub fn relationship_target() -> Self
    where
        C: RelationshipTarget,
    {
        // Due to https://github.com/taiki-e/portable-atomic/issues/143 we have to box this first, and then get the Arc from the box
        let getter: Box<dyn Fn(&Components) -> Option<ComponentId>> =
            Box::new(|components| components.get_id(TypeId::of::<C::Relationship>()));
        Self {
            initializer: RelationshipAccessorInitializer::RelationshipTarget {
                // Safety: caller ensures that `ptr` is of type `C`.
                iter: |ptr| unsafe { Box::new(RelationshipTarget::iter(ptr.deref::<C>())) },
                linked_spawn: C::LINKED_SPAWN,
                allow_self_referential: C::Relationship::ALLOW_SELF_REFERENTIAL,
                relationship_getter: Arc::from(getter),
            },
            phantom: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use core::marker::PhantomData;
    use core::sync::atomic::AtomicBool;

    use crate::component::ComponentId;
    use crate::lifecycle::HookContext;
    use crate::lifecycle::Insert;
    use crate::observer::On;
    use crate::prelude::{ChildOf, Children};
    use crate::query::QueryBuilder;
    use crate::relationship::{
        Relationship, RelationshipAccessor, RelationshipHookMode, RelationshipTarget,
    };
    use crate::world::{
        DeferredWorld, EntityMutExcept, EntityRefExcept, FilteredEntityMut, FilteredEntityRef,
        World,
    };
    use crate::{component::Component, entity::Entity};
    use alloc::vec::Vec;

    #[test]
    fn custom_relationship() {
        #[derive(Component)]
        #[relationship(relationship_target = LikedBy)]
        struct Likes(pub Entity);

        #[derive(Component)]
        #[relationship_target(relationship = Likes)]
        struct LikedBy(Vec<Entity>);

        let mut world = World::new();
        let a = world.spawn_empty().id();
        let b = world.spawn(Likes(a)).id();
        let c = world.spawn(Likes(a)).id();
        assert_eq!(world.entity(a).get::<LikedBy>().unwrap().0, &[b, c]);
    }

    #[test]
    fn self_relationship_fails_by_default() {
        #[derive(Component)]
        #[relationship(relationship_target = RelTarget)]
        struct Rel(Entity);

        #[derive(Component)]
        #[relationship_target(relationship = Rel)]
        struct RelTarget(Vec<Entity>);

        let mut world = World::new();
        let a = world.spawn_empty().id();
        world.entity_mut(a).insert(Rel(a));
        assert!(!world.entity(a).contains::<Rel>());
        assert!(!world.entity(a).contains::<RelTarget>());
    }

    #[test]
    fn self_relationship_succeeds_with_allow_self_referential() {
        #[derive(Component)]
        #[relationship(relationship_target = RelTarget, allow_self_referential)]
        struct Rel(Entity);

        #[derive(Component)]
        #[relationship_target(relationship = Rel)]
        struct RelTarget(Vec<Entity>);

        let mut world = World::new();
        let a = world.spawn_empty().id();
        world.entity_mut(a).insert(Rel(a));
        assert!(world.entity(a).contains::<Rel>());
        assert!(world.entity(a).contains::<RelTarget>());
        assert_eq!(world.entity(a).get::<Rel>().unwrap().get(), a);
        assert_eq!(&*world.entity(a).get::<RelTarget>().unwrap().0, &[a]);
    }

    #[test]
    fn self_relationship_removal_with_allow_self_referential() {
        #[derive(Component)]
        #[relationship(relationship_target = RelTarget, allow_self_referential)]
        struct Rel(Entity);

        #[derive(Component)]
        #[relationship_target(relationship = Rel)]
        struct RelTarget(Vec<Entity>);

        let mut world = World::new();
        let a = world.spawn_empty().id();
        world.entity_mut(a).insert(Rel(a));
        assert!(world.entity(a).contains::<Rel>());
        assert!(world.entity(a).contains::<RelTarget>());

        // Remove the relationship and verify cleanup
        world.entity_mut(a).remove::<Rel>();
        assert!(!world.entity(a).contains::<Rel>());
        assert!(!world.entity(a).contains::<RelTarget>());
    }

    #[test]
    fn relationship_with_missing_target_fails() {
        #[derive(Component)]
        #[relationship(relationship_target = RelTarget)]
        struct Rel(Entity);

        #[derive(Component)]
        #[relationship_target(relationship = Rel)]
        struct RelTarget(Vec<Entity>);

        let mut world = World::new();
        let a = world.spawn_empty().id();
        world.despawn(a);
        let b = world.spawn(Rel(a)).id();
        assert!(!world.entity(b).contains::<Rel>());
        assert!(!world.entity(b).contains::<RelTarget>());
    }

    #[test]
    fn relationship_with_multiple_non_target_fields_compiles() {
        #[expect(
            dead_code,
            reason = "This struct is used as a compilation test to test the derive macros, and as such is intentionally never constructed."
        )]
        #[derive(Component)]
        #[relationship(relationship_target=Target)]
        struct Source {
            #[relationship]
            target: Entity,
            foo: u8,
            bar: u8,
        }

        #[expect(
            dead_code,
            reason = "This struct is used as a compilation test to test the derive macros, and as such is intentionally never constructed."
        )]
        #[derive(Component)]
        #[relationship_target(relationship=Source)]
        struct Target(Vec<Entity>);

        // No assert necessary, looking to make sure compilation works with the macros
    }
    #[test]
    fn relationship_target_with_multiple_non_target_fields_compiles() {
        #[expect(
            dead_code,
            reason = "This struct is used as a compilation test to test the derive macros, and as such is intentionally never constructed."
        )]
        #[derive(Component)]
        #[relationship(relationship_target=Target)]
        struct Source(Entity);

        #[expect(
            dead_code,
            reason = "This struct is used as a compilation test to test the derive macros, and as such is intentionally never constructed."
        )]
        #[derive(Component)]
        #[relationship_target(relationship=Source)]
        struct Target {
            #[relationship]
            target: Vec<Entity>,
            foo: u8,
            bar: u8,
        }

        // No assert necessary, looking to make sure compilation works with the macros
    }

    #[test]
    fn relationship_with_multiple_unnamed_non_target_fields_compiles() {
        #[expect(
            dead_code,
            reason = "This struct is used as a compilation test to test the derive macros, and as such is intentionally never constructed."
        )]
        #[derive(Component)]
        #[relationship(relationship_target=Target<T>)]
        struct Source<T: Send + Sync + 'static>(#[relationship] Entity, PhantomData<T>);

        #[expect(
            dead_code,
            reason = "This struct is used as a compilation test to test the derive macros, and as such is intentionally never constructed."
        )]
        #[derive(Component)]
        #[relationship_target(relationship=Source<T>)]
        struct Target<T: Send + Sync + 'static>(#[relationship] Vec<Entity>, PhantomData<T>);

        // No assert necessary, looking to make sure compilation works with the macros
    }

    #[test]
    fn parent_child_relationship_with_custom_relationship() {
        #[derive(Component)]
        #[relationship(relationship_target = RelTarget)]
        struct Rel(Entity);

        #[derive(Component)]
        #[relationship_target(relationship = Rel)]
        struct RelTarget(Entity);

        let mut world = World::new();

        // Rel on Parent
        // Despawn Parent
        let mut commands = world.commands();
        let child = commands.spawn_empty().id();
        let parent = commands.spawn(Rel(child)).add_child(child).id();
        commands.entity(parent).despawn();
        world.flush();

        assert!(world.get_entity(child).is_err());
        assert!(world.get_entity(parent).is_err());

        // Rel on Parent
        // Despawn Child
        let mut commands = world.commands();
        let child = commands.spawn_empty().id();
        let parent = commands.spawn(Rel(child)).add_child(child).id();
        commands.entity(child).despawn();
        world.flush();

        assert!(world.get_entity(child).is_err());
        assert!(!world.entity(parent).contains::<Rel>());

        // Rel on Child
        // Despawn Parent
        let mut commands = world.commands();
        let parent = commands.spawn_empty().id();
        let child = commands.spawn((ChildOf(parent), Rel(parent))).id();
        commands.entity(parent).despawn();
        world.flush();

        assert!(world.get_entity(child).is_err());
        assert!(world.get_entity(parent).is_err());

        // Rel on Child
        // Despawn Child
        let mut commands = world.commands();
        let parent = commands.spawn_empty().id();
        let child = commands.spawn((ChildOf(parent), Rel(parent))).id();
        commands.entity(child).despawn();
        world.flush();

        assert!(world.get_entity(child).is_err());
        assert!(!world.entity(parent).contains::<RelTarget>());
    }

    #[test]
    fn spawn_batch_with_relationship() {
        let mut world = World::new();
        let parent = world.spawn_empty().id();
        let children = world
            .spawn_batch((0..10).map(|_| ChildOf(parent)))
            .collect::<Vec<_>>();

        for &child in &children {
            assert!(world
                .get::<ChildOf>(child)
                .is_some_and(|child_of| child_of.parent() == parent));
        }
        assert!(world
            .get::<Children>(parent)
            .is_some_and(|children| children.len() == 10));
    }

    #[test]
    fn insert_batch_with_relationship() {
        let mut world = World::new();
        let parent = world.spawn_empty().id();
        let child = world.spawn_empty().id();
        world.insert_batch([(child, ChildOf(parent))]);

        assert!(world.get::<ChildOf>(child).is_some());
        assert!(world.get::<Children>(parent).is_some());

        let other = world.spawn_empty().id();
        world.try_insert_batch([(other, ChildOf(parent))]).unwrap();

        assert_eq!(world.get::<Children>(parent).unwrap().len(), 2);
    }

    #[test]
    fn dynamically_traverse_hierarchy() {
        let mut world = World::new();
        let child_of_id = world.register_component::<ChildOf>();
        let children_id = world.register_component::<Children>();

        let parent = world.spawn_empty().id();
        let child = world.spawn_empty().id();
        world.entity_mut(child).insert(ChildOf(parent));
        world.flush();

        let children_ptr = world.get_by_id(parent, children_id).unwrap();
        let RelationshipAccessor::RelationshipTarget { iter, .. } = world
            .components()
            .get_info(children_id)
            .unwrap()
            .relationship_accessor()
            .unwrap()
        else {
            unreachable!()
        };
        // Safety: `children_ptr` contains value of the same type as the one this accessor was registered for.
        let children: Vec<_> = unsafe { iter(children_ptr).collect() };
        assert_eq!(children, alloc::vec![child]);

        let child_of_ptr = world.get_by_id(child, child_of_id).unwrap();
        let RelationshipAccessor::Relationship {
            entity_field_offset,
            ..
        } = world
            .components()
            .get_info(child_of_id)
            .unwrap()
            .relationship_accessor()
            .unwrap()
        else {
            unreachable!()
        };
        // Safety:
        // - offset is in bounds, aligned and has the same lifetime as the original pointer.
        // - value at offset is guaranteed to be a valid Entity
        let child_of_entity: Entity =
            unsafe { *child_of_ptr.byte_add(*entity_field_offset).deref() };
        assert_eq!(child_of_entity, parent);
    }

    #[test]
    fn relationship_accessor() {
        #[derive(Component)]
        #[relationship(relationship_target = LikedBy)]
        struct Likes {
            _a: u16,
            #[relationship]
            e: Entity,
            _b: (i8, u8),
        }

        #[derive(Component)]
        #[relationship_target(relationship = Likes)]
        struct LikedBy(Vec<Entity>);

        let mut world = World::new();
        let likes_id = world.register_component::<Likes>();
        let liked_by_id = world.register_component::<LikedBy>();

        let likes_accessor = world
            .components()
            .get_info(likes_id)
            .unwrap()
            .relationship_accessor()
            .unwrap();
        match *likes_accessor {
            RelationshipAccessor::Relationship {
                entity_field_offset,
                linked_spawn,
                allow_self_referential,
                relationship_target,
            } => {
                assert_eq!(entity_field_offset, core::mem::offset_of!(Likes, e));
                assert!(!linked_spawn);
                assert!(!allow_self_referential);
                assert_eq!(relationship_target, liked_by_id);
            }
            _ => {
                panic!("Not a Relationship")
            }
        }

        let liked_by_accessor = world
            .components()
            .get_info(liked_by_id)
            .unwrap()
            .relationship_accessor()
            .unwrap();
        match *liked_by_accessor {
            RelationshipAccessor::RelationshipTarget {
                iter,
                linked_spawn,
                allow_self_referential,
                relationship,
            } => {
                let liked_by = LikedBy(alloc::vec![
                    world.spawn_empty().id(),
                    world.spawn_empty().id(),
                    world.spawn_empty().id()
                ]);
                // SAFETY: liked_by is of type LikedBy
                unsafe {
                    assert_eq!(iter((&liked_by).into()).collect::<Vec<_>>(), liked_by.0);
                }
                assert!(!linked_spawn);
                assert!(!allow_self_referential);
                assert_eq!(relationship, likes_id);
            }
            _ => {
                panic!("Not a RelationshipTarget")
            }
        }

        #[derive(Component)]
        #[relationship(relationship_target = RelTarget, allow_self_referential)]
        struct Rel(Entity);

        #[derive(Component)]
        #[relationship_target(relationship = Rel, linked_spawn)]
        struct RelTarget(Vec<Entity>);

        let rel_id = world.register_component::<Rel>();
        let rel_target_id = world.register_component::<RelTarget>();

        let rel_accessor = world
            .components()
            .get_info(rel_id)
            .unwrap()
            .relationship_accessor()
            .unwrap();
        assert!(rel_accessor.linked_spawn());
        assert!(rel_accessor.allow_self_referential());
        let rel_target_accessor = world
            .components()
            .get_info(rel_target_id)
            .unwrap()
            .relationship_accessor()
            .unwrap();
        assert!(rel_target_accessor.linked_spawn());
        assert!(rel_target_accessor.allow_self_referential());
    }

    #[test]
    fn related_entities_by_id() {
        #[derive(Component)]
        struct Marker;

        let mut world = World::new();
        let child_of_id = world.register_component::<ChildOf>();
        let children_id = world.register_component::<Children>();
        let marker_id = world.register_component::<Marker>();
        let unknown_id = ComponentId::new(usize::MAX);

        let parent = world.spawn(Marker).id();
        let a = world.spawn(ChildOf(parent)).id();
        let b = world.spawn(ChildOf(parent)).id();

        let parent_ref = world.entity(parent);
        let sources: Vec<_> = parent_ref
            .relationship_sources_by_id(children_id)
            .unwrap()
            .collect();
        assert_eq!(sources, alloc::vec![a, b]);
        assert_eq!(parent_ref.related_by_id(child_of_id), None);
        assert_eq!(parent_ref.related_by_id(children_id), None);
        assert_eq!(parent_ref.related_by_id(marker_id), None);
        assert_eq!(parent_ref.related_by_id(unknown_id), None);
        assert!(parent_ref.relationship_sources_by_id(marker_id).is_none());
        assert!(parent_ref.relationship_sources_by_id(unknown_id).is_none());

        let child_ref = world.entity(a);
        assert_eq!(child_ref.related_by_id(child_of_id), Some(parent));
        assert!(child_ref.relationship_sources_by_id(child_of_id).is_none());
        assert!(child_ref.relationship_sources_by_id(children_id).is_none());

        let child_mut = world.entity_mut(b);
        assert_eq!(child_mut.related_by_id(child_of_id), Some(parent));
        assert_eq!(
            child_mut.into_mutable().related_by_id(child_of_id),
            Some(parent)
        );
        let parent_mut = world.entity_mut(parent);
        assert_eq!(
            parent_mut
                .relationship_sources_by_id(children_id)
                .unwrap()
                .count(),
            2
        );
        assert_eq!(
            parent_mut
                .into_mutable()
                .relationship_sources_by_id(children_id)
                .unwrap()
                .count(),
            2
        );
    }

    #[test]
    fn related_entities_by_id_custom_relationship() {
        #[derive(Component)]
        #[component(storage = "SparseSet")]
        #[relationship(relationship_target = LikedBy)]
        #[repr(C)]
        struct Likes {
            _weight: u64,
            #[relationship]
            e: Entity,
            _b: (i8, u8),
        }

        #[derive(Component)]
        #[relationship_target(relationship = Likes)]
        struct LikedBy(Vec<Entity>);

        assert_ne!(core::mem::offset_of!(Likes, e), 0);

        let mut world = World::new();
        let likes_id = world.register_component::<Likes>();
        let liked_by_id = world.register_component::<LikedBy>();

        let target = world.spawn_empty().id();
        let source = world
            .spawn(Likes {
                _weight: 7,
                e: target,
                _b: (-1, 1),
            })
            .id();

        assert_eq!(world.entity(source).related_by_id(likes_id), Some(target));
        let sources: Vec<_> = world
            .entity(target)
            .relationship_sources_by_id(liked_by_id)
            .unwrap()
            .collect();
        assert_eq!(sources, alloc::vec![source]);
    }

    #[test]
    fn related_entities_by_id_respects_filtered_access() {
        let mut world = World::new();
        let child_of_id = world.register_component::<ChildOf>();
        let children_id = world.register_component::<Children>();

        let root = world.spawn_empty().id();
        let middle = world.spawn(ChildOf(root)).id();
        let leaf = world.spawn(ChildOf(middle)).id();

        let mut query = QueryBuilder::<FilteredEntityRef>::new(&mut world)
            .data::<&ChildOf>()
            .build();
        let entity = query.get(&world, middle).unwrap();
        assert_eq!(entity.related_by_id(child_of_id), Some(root));
        assert!(entity.relationship_sources_by_id(children_id).is_none());

        let mut query = QueryBuilder::<FilteredEntityMut>::new(&mut world)
            .data::<&Children>()
            .build();
        let entity = query.get_mut(&mut world, middle).unwrap();
        assert_eq!(entity.related_by_id(child_of_id), None);
        let sources: Vec<_> = entity
            .relationship_sources_by_id(children_id)
            .unwrap()
            .collect();
        assert_eq!(sources, alloc::vec![leaf]);
    }

    #[test]
    fn related_entities_by_id_respects_excluded_components() {
        let mut world = World::new();
        let child_of_id = world.register_component::<ChildOf>();
        let children_id = world.register_component::<Children>();

        let root = world.spawn_empty().id();
        let middle = world.spawn(ChildOf(root)).id();
        let leaf = world.spawn(ChildOf(middle)).id();

        let mut query = world.query::<EntityRefExcept<ChildOf>>();
        let entity = query.get(&world, middle).unwrap();
        assert_eq!(entity.related_by_id(child_of_id), None);
        let sources: Vec<_> = entity
            .relationship_sources_by_id(children_id)
            .unwrap()
            .collect();
        assert_eq!(sources, alloc::vec![leaf]);

        let mut query = world.query::<EntityMutExcept<Children>>();
        let entity = query.get_mut(&mut world, middle).unwrap();
        assert_eq!(entity.related_by_id(child_of_id), Some(root));
        assert!(entity.relationship_sources_by_id(children_id).is_none());
    }

    #[test]
    fn related_entities_by_id_before_counterpart_is_registered() {
        #[derive(Component)]
        #[relationship(relationship_target = LikedBy)]
        struct Likes(Entity);

        #[derive(Component)]
        #[relationship_target(relationship = Likes)]
        struct LikedBy(Vec<Entity>);

        let mut world = World::new();
        let likes_id = world.register_component::<Likes>();
        let target = world.spawn_empty().id();
        let mut source = world.spawn_empty();
        source.insert_with_relationship_hook_mode(Likes(target), RelationshipHookMode::Skip);
        let source = source.id();
        let likes_info = world.components().get_info(likes_id).unwrap();
        assert!(likes_info.relationship_accessor().is_none());
        assert_eq!(world.entity(source).related_by_id(likes_id), Some(target));

        let mut world = World::new();
        let liked_by_id = world.register_component::<LikedBy>();
        let source = world.spawn_empty().id();
        let mut target = world.spawn_empty();
        target.insert_with_relationship_hook_mode(
            LikedBy(alloc::vec![source]),
            RelationshipHookMode::Skip,
        );
        let target = target.id();
        let liked_by_info = world.components().get_info(liked_by_id).unwrap();
        assert!(liked_by_info.relationship_accessor().is_none());
        let sources: Vec<_> = world
            .entity(target)
            .relationship_sources_by_id(liked_by_id)
            .unwrap()
            .collect();
        assert_eq!(sources, alloc::vec![source]);
    }

    #[test]
    fn related_entities_by_id_in_first_insert_observer() {
        static OBSERVED: AtomicBool = AtomicBool::new(false);

        #[derive(Component)]
        #[relationship(relationship_target = LikedBy)]
        struct Likes(Entity);

        #[derive(Component)]
        #[relationship_target(relationship = Likes)]
        struct LikedBy(Vec<Entity>);

        let mut world = World::new();
        let likes_id = world.register_component::<Likes>();
        let target = world.spawn_empty().id();
        world.add_observer(move |event: On<Insert<Likes>>, world: DeferredWorld| {
            let entity = world.entity(event.entity);
            assert_eq!(entity.get::<Likes>().map(Relationship::get), Some(target));
            assert_eq!(entity.related_by_id(likes_id), Some(target));
            OBSERVED.store(true, core::sync::atomic::Ordering::Relaxed);
        });
        world.spawn(Likes(target));
        assert!(OBSERVED.load(core::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn related_entities_by_id_without_accessor() {
        #[derive(Component)]
        struct Follows(Entity);

        #[derive(Component)]
        struct FollowedBy(Vec<Entity>);

        impl Relationship for Follows {
            type RelationshipTarget = FollowedBy;

            fn get(&self) -> Entity {
                self.0
            }

            fn from(entity: Entity) -> Self {
                Self(entity)
            }

            fn set_risky(&mut self, entity: Entity) {
                self.0 = entity;
            }
        }

        impl RelationshipTarget for FollowedBy {
            const LINKED_SPAWN: bool = false;
            type Relationship = Follows;
            type Collection = Vec<Entity>;

            fn collection(&self) -> &Vec<Entity> {
                &self.0
            }

            fn collection_mut_risky(&mut self) -> &mut Vec<Entity> {
                &mut self.0
            }

            fn from_collection_risky(collection: Vec<Entity>) -> Self {
                Self(collection)
            }
        }

        let mut world = World::new();
        let follows_id = world.register_component::<Follows>();
        let followed_by_id = world.register_component::<FollowedBy>();
        let target = world.spawn_empty().id();
        let source = world.spawn(Follows(target)).id();
        world
            .entity_mut(target)
            .insert(FollowedBy(alloc::vec![source]));

        assert_eq!(world.entity(source).related_by_id(follows_id), None);
        assert!(world
            .entity(target)
            .relationship_sources_by_id(followed_by_id)
            .is_none());
    }

    #[test]
    #[should_panic]
    fn related_by_id_on_despawned_entity_world_mut_panics() {
        let mut world = World::new();
        let child_of_id = world.register_component::<ChildOf>();
        let parent = world.spawn_empty().id();
        let mut child = world.spawn(ChildOf(parent));
        let id = child.id();
        child.world_scope(|world| {
            world.despawn(id);
        });
        child.related_by_id(child_of_id);
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "aligned for `Entity`")]
    fn descriptor_with_unaligned_relationship_field_panics() {
        use crate::component::{ComponentCloneBehavior, ComponentDescriptor, StorageType};
        use crate::relationship::ComponentRelationshipAccessor;
        use core::alloc::Layout;

        // SAFETY: The descriptor is never registered, so no value of it is ever accessed.
        let accessor = unsafe { ComponentRelationshipAccessor::<ChildOf>::relationship(4) };
        // SAFETY: The descriptor is never registered, so no value of it is ever accessed.
        let _ = unsafe {
            ComponentDescriptor::new_with_layout(
                "Unaligned",
                StorageType::Table,
                Layout::from_size_align(16, 8).unwrap(),
                None,
                true,
                false,
                ComponentCloneBehavior::Default,
                Some(accessor.initializer),
            )
        };
    }

    #[test]
    pub fn component_hooks_compatibility() {
        static ADD_CALLED: AtomicBool = AtomicBool::new(false);
        static INSERT_CALLED: AtomicBool = AtomicBool::new(false);
        static DISCARD_CALLED: AtomicBool = AtomicBool::new(false);
        static REMOVE_CALLED: AtomicBool = AtomicBool::new(false);
        static DESPAWN_CALLED: AtomicBool = AtomicBool::new(false);

        #[derive(Component)]
        #[relationship(relationship_target = RelTarget)]
        #[component(on_add, on_insert, on_discard, on_remove, on_despawn)]
        struct Rel(Entity);

        #[derive(Component)]
        #[relationship_target(relationship = Rel)]
        struct RelTarget(Entity);

        impl Rel {
            fn on_add(world: DeferredWorld, context: HookContext) {
                let &Rel(target) = world.get(context.entity).unwrap();
                assert!(!world.entity(target).contains::<RelTarget>());
                ADD_CALLED.store(true, core::sync::atomic::Ordering::Relaxed);
            }

            fn on_insert(world: DeferredWorld, context: HookContext) {
                let &Rel(target) = world.get(context.entity).unwrap();
                assert!(!world.entity(target).contains::<RelTarget>());
                INSERT_CALLED.store(true, core::sync::atomic::Ordering::Relaxed);
            }

            fn on_discard(world: DeferredWorld, context: HookContext) {
                let &Rel(target) = world.get(context.entity).unwrap();
                assert!(world.entity(target).contains::<RelTarget>());
                DISCARD_CALLED.store(true, core::sync::atomic::Ordering::Relaxed);
            }

            fn on_remove(world: DeferredWorld, context: HookContext) {
                let &Rel(target) = world.get(context.entity).unwrap();
                assert!(world.entity(target).contains::<RelTarget>());
                REMOVE_CALLED.store(true, core::sync::atomic::Ordering::Relaxed);
            }

            fn on_despawn(world: DeferredWorld, context: HookContext) {
                let &Rel(target) = world.get(context.entity).unwrap();
                assert!(world.entity(target).contains::<RelTarget>());
                DESPAWN_CALLED.store(true, core::sync::atomic::Ordering::Relaxed);
            }
        }

        let mut world = World::new();
        let target = world.spawn_empty().id();
        let source = world.spawn(Rel(target)).id();
        assert!(world.entity(target).contains::<RelTarget>());
        assert!(ADD_CALLED.load(core::sync::atomic::Ordering::Relaxed));
        assert!(INSERT_CALLED.load(core::sync::atomic::Ordering::Relaxed));
        world.despawn(source);
        assert!(DISCARD_CALLED.load(core::sync::atomic::Ordering::Relaxed));
        assert!(REMOVE_CALLED.load(core::sync::atomic::Ordering::Relaxed));
        assert!(DESPAWN_CALLED.load(core::sync::atomic::Ordering::Relaxed));
    }
}
