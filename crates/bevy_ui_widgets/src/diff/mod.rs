//! Diffing and reconciling ECS trees
//!
//! Provides a low-level, unopinionated interface for updating the ECS world with evolving data lists.
//! Mark a child entity for insertion with `DiffSlot` then build a pipeline system to keep it updated.
//! Use sourcing operators to extract lists from ECS data.
//! Use pre-diff operators like `filter` and `sort` to transform the data.
//! Use `run_diff` and `apply_diff` to check the list for changes and then mutate the ECS world with those changes.

/// `algorithms` contains diffing algorithms.
pub mod algorithms;
/// `operators` contains diffing operators.
pub mod operators;

pub use algorithms::*;
pub use operators::*;

use alloc::{boxed::Box, vec, vec::Vec};
use bevy_derive::Deref;
use bevy_ecs::{
    entity::{EntityHashMap, EntityHashSet},
    lifecycle::HookContext,
    prelude::*,
    query::QuerySingleError,
    relationship::{
        OrderedRelationshipSourceCollection, Relationship, RelationshipSourceCollection,
        RelationshipTarget,
    },
    system::{SystemId, SystemState},
    world::{CommandQueue, DeferredWorld},
};
use bevy_log::warn_once;
use bevy_reflect::Reflect;
use bevy_scene::prelude::*;
use core::{hash::Hash, marker::PhantomData};

/// `DiffItem` represents a single logical row in a list. It's used to track item uniqueness
/// and content equality across frames. Implement `DiffItem` directly on your data type to use it in a
/// diffing pipeline.
pub trait DiffItem: Clone + Send + Sync + 'static {
    /// `Id` should be a stable, unique key that is consistent across frames.
    type Id: Eq + Hash + Send + Sync + 'static;
    /// Returns a reference to this value's unique identifier.
    fn id(&self) -> &Self::Id;
    /// Return `true` if this item and the previous item are similar enough to skip an update.
    ///
    /// Unlike implementing `PartialEq` or `Eq`, you can ignore certain fields here instead of
    /// narrowing your data type. Do not compare values with tolerances, or differences under
    /// your tolerance value might accumulate and silently fail to cause an update.
    fn content_eq(&self, other: &Self) -> bool;
}

/// `NonUniqueDiffItem` is a helper trait for list items whose keys may repeat in the same list.
/// Pair it with [`NonUnique::from_vec`] or the [`non_unique`] operator to convert a `Vec<T>` into
/// `Vec<NonUnique<T, T::Key>>`, where each item's [`DiffItem::Id`] is `(key, occurrence)`.
///
/// Note: Users must provide a stable list order: duplicate keys are matched across frames by their
/// 0-based occurrence index (first copy with first copy, second with second).
pub trait NonUniqueDiffItem: Clone + Send + Sync + 'static {
    /// A stable (possibly non-unique) key used to group items before assigning occurrence indices.
    type Key: Eq + Hash + Clone + Send + Sync + 'static;
    /// Returns a reference to this value's key.
    fn key(&self) -> &Self::Key;
    /// Return `true` if this item and `other` are similar enough to skip an update.
    fn content_eq(&self, other: &Self) -> bool;
}

/// Outcome returned by [`DiffHandler::update`] telling `apply_diff*` how to reconcile the slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAction {
    /// Keep the existing row entity in place and update its [`DiffData<T>`].
    Keep,
    /// Replace the row entity in the slot with the newly returned entity.
    ///
    /// `apply_diff*` calls [`DiffHandler::remove`] on the replaced entity (and tracks it in
    /// [`DiffRetained`] if that returns [`RemoveAction::Retain`]).
    Replace(Entity),
}

/// Outcome returned by [`DiffHandler::remove`] telling `apply_diff*` whether the entity is still
/// mounted in the container while animating out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveAction {
    /// The entity is dropped from the slot (despawned or detached into a recycling pool).
    Remove,
    /// The entity remains mounted in the container anchored before its next surviving sibling
    /// (tracked in [`DiffRetained`]) while the handler animates or transitions it out; the handler
    /// is responsible for despawning it later.
    Retain,
}

/// Handles diff operations after an edit script is generated.
/// During a diff, [`apply_diff_with`] transforms each [`DiffOp`] into a mutation supplied by the
/// [`DiffHandler`]. Each method has access to a read-only `&World` and `&mut Commands` for mutations.
pub trait DiffHandler<T: DiffItem>: Send + Sync + 'static {
    /// Spawns and returns a new entity when an item has been inserted into the list.
    /// [`apply_diff`] will add the relationship component and [`DiffData`] afterward.
    fn insert(&mut self, item: &T, world: &World, commands: &mut Commands) -> Entity;

    /// Updates an existing row entity when the data content has changed.
    /// Return [`UpdateAction::Keep`] to keep the entity in place and update [`DiffData<T>`],
    /// or [`UpdateAction::Replace`] to replace it in the slot (in which case `apply_diff*` calls
    /// [`DiffHandler::remove`] on the old entity and attaches the relationship and [`DiffData`]
    /// to the new entity).
    fn update(
        &mut self,
        _entity: Entity,
        _old: &T,
        _new: &T,
        _world: &World,
        _commands: &mut Commands,
    ) -> UpdateAction {
        UpdateAction::Keep
    }

    /// Called when an item no longer appears in the data list.
    /// By default, despawns the row entity and returns [`RemoveAction::Remove`].
    /// To animate a row out in-place, attach an animation component and return
    /// [`RemoveAction::Retain`].
    fn remove(&mut self, entity: Entity, _world: &World, commands: &mut Commands) -> RemoveAction {
        commands.entity(entity).try_despawn();
        RemoveAction::Remove
    }

    /// Called when an item is moved from one index to another.
    /// Child ordering is handled automatically afterward.
    fn moved(
        &mut self,
        _entity: Entity,
        _old_index: usize,
        _new_index: usize,
        _world: &World,
        _commands: &mut Commands,
    ) {
    }
}

struct SceneHandler<F, S> {
    template: F,
    _scene: PhantomData<fn() -> S>,
}

impl<T, S, F> DiffHandler<T> for SceneHandler<F, S>
where
    T: DiffItem,
    S: Scene,
    F: FnMut(&T) -> S + Send + Sync + 'static,
{
    fn insert(&mut self, item: &T, _world: &World, commands: &mut Commands) -> Entity {
        commands.spawn_scene((self.template)(item)).id()
    }
}

/// `DiffData<T>` is a read-only component on each row entity that holds its current data item.
/// If you watch `Changed<DiffData<T>>`, your systems can update rows in place.
///
/// The inner value is exposed via `Deref` (not `DerefMut`) so callers cannot mutate
/// [`DiffItem::id`] out from under the reconciliation pipeline.
#[derive(Component, Debug, Clone, PartialEq, Eq, Deref)]
pub struct DiffData<T>(T);

/// `DiffFeed<T>` stores the last published snapshot for a diff pipeline, an
/// edit script from the previous revision, and a monotonic revision counter.
///
/// Lives on a headless feed entity — either the lazy-spawned `(DiffFeed<T>, DefaultDiffFeed)`
/// entity for [`run_diff`], a `(DiffFeed<T>, P)` entity for [`run_diff_into`], or any dynamically
/// spawned entity passed to [`run_diff_feed`].
#[derive(Component, Debug)]
pub struct DiffFeed<T> {
    items: Vec<T>,
    prev_len: usize,
    plan: DiffPlan,
    revision: u64,
}

impl<T> Default for DiffFeed<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            prev_len: 0,
            plan: DiffPlan::Unchanged,
            revision: 0,
        }
    }
}

impl<T> DiffFeed<T> {
    /// Returns the latest published item slice.
    pub fn items(&self) -> &[T] {
        &self.items
    }

    /// Returns the [`DiffPlan`] from `revision - 1` to `revision`.
    pub fn plan(&self) -> &DiffPlan {
        &self.plan
    }

    /// Returns the monotonic revision number incremented whenever `items` changes.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

/// Marker on a lazy-spawned default [`DiffFeed<T>`] entity used by [`run_diff`].
#[derive(Component, Default, Debug, Clone, Copy, Reflect)]
#[reflect(Component)]
pub struct DefaultDiffFeed;

/// Optional relationship on a [`DiffSlot`] entity subscribing it to a specific [`DiffFeed<T>`]
/// entity. When absent, [`apply_diff`] subscribes to the default `(DiffFeed<T>, DefaultDiffFeed)`
/// entity (or `(DiffFeed<T>, P)` for [`apply_diff_from`]).
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Reflect)]
#[reflect(Component)]
#[relationship(relationship_target = DiffSubscribers)]
pub struct DiffSource(#[entities] pub Entity);

/// Relationship target on a [`DiffFeed<T>`] entity listing all [`DiffSlot`] entities subscribed
/// to it via [`DiffSource`].
#[derive(Component, Debug, Default, Deref, Reflect)]
#[reflect(Component)]
#[relationship_target(relationship = DiffSource)]
pub struct DiffSubscribers(Vec<Entity>);

/// Lifecycle helper that owns a registered one-shot [`SystemId`] and automatically unregisters
/// it when this component is removed, replaced, or its entity is despawned.
#[derive(Component, Debug, PartialEq, Eq)]
#[component(on_discard = unregister_diff_pipeline)]
pub struct DiffPipeline(pub SystemId);

fn unregister_diff_pipeline(mut world: DeferredWorld, context: HookContext) {
    if let Some(pipeline) = world.get::<DiffPipeline>(context.entity) {
        let id = pipeline.0;
        world.commands().unregister_system(id);
    }
}

/// Tracks removed row entities kept alive by [`RemoveAction::Retain`] alongside the surviving
/// row entity they sit before (`None` for the end of the slot) so splicing preserves their
/// visual position across subsequent diffs until despawned.
///
/// Lazily inserted on a [`DiffSlot`] entity only when a handler returns [`RemoveAction::Retain`].
/// When discarded, any still-alive retained rows are despawned.
#[derive(Component, Debug, Default, Reflect)]
#[reflect(Component)]
#[component(on_discard = cleanup_diff_retained)]
pub struct DiffRetained {
    rows: Vec<(Entity, Option<Entity>)>,
}

impl DiffRetained {
    /// Returns the currently retained `(entity, before_row)` pairs, where `before_row` is the
    /// active row entity this retained row sits immediately before (or `None` for end-of-slot).
    pub fn rows(&self) -> &[(Entity, Option<Entity>)] {
        &self.rows
    }
}

fn cleanup_diff_retained(mut world: DeferredWorld, context: HookContext) {
    let rows: Vec<Entity> = world
        .get::<DiffRetained>(context.entity)
        .map(|retained| retained.rows.iter().map(|&(e, _)| e).collect())
        .unwrap_or_default();
    let mut commands = world.commands();
    for row in rows {
        commands.entity(row).try_despawn();
    }
}

/// `DiffSlot<R>` is an anchor component for an entity in a relationship with a parent entity.
/// Managed rows are spliced immediately after the anchor, so static headers and footers are kept
/// in place. When `DiffSlot<R>` gets discarded, all managed rows are despawned.
#[derive(Component, Debug)]
#[component(on_discard = cleanup_diff_slot::<R>)]
pub struct DiffSlot<R: Relationship = ChildOf> {
    initialized: bool,
    rows: Vec<Entity>,
    // Feed and revision used for current state — can differ from DiffSource when switching feeds
    feed_cursor: Option<(Entity, u64)>,
    // Last relationship target entity this slot reconciled into, for reliable reparent detection
    last_target: Option<Entity>,
    _rel: PhantomData<fn() -> R>,
}

impl<R: Relationship> Default for DiffSlot<R> {
    fn default() -> Self {
        Self {
            initialized: false,
            rows: Vec::new(),
            feed_cursor: None,
            last_target: None,
            _rel: PhantomData,
        }
    }
}

impl<R: Relationship> Clone for DiffSlot<R> {
    /// Returns an empty, uninitialized [`DiffSlot`] so cloning a slot entity does not alias
    /// ownership of the original slot's managed rows.
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl<R: Relationship> DiffSlot<R> {
    /// Returns an ordered slice of managed row entities.
    /// The slice is valid until the next call to the `apply_diff_*` systems.
    pub fn rows(&self) -> &[Entity] {
        &self.rows
    }

    /// Returns whether the slot has been initialized by a diff pipeline.
    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Resets initialization state and forgets tracked rows without despawning them.
    pub fn clear(&mut self) {
        self.initialized = false;
        self.rows.clear();
        self.feed_cursor = None;
        self.last_target = None;
    }

    /// Marks this slot for a full respawn from its subscribed [`DiffFeed`] on the next apply.
    pub fn reset(&mut self) {
        self.initialized = false;
        self.feed_cursor = None;
        self.last_target = None;
    }
}

fn cleanup_diff_slot<R: Relationship>(mut world: DeferredWorld, context: HookContext) {
    let rows: Vec<Entity> = world
        .get::<DiffSlot<R>>(context.entity)
        .map(|slot| slot.rows.clone())
        .unwrap_or_default();
    let mut commands = world.commands();
    for row in rows {
        commands.entity(row).try_despawn();
    }
}

/// `DiffOp` represents an entry in the edit script produced by [`calculate_diff`].
/// Every `old_index` refers to the old slice of entities before the edit.
/// Every `new_index` refers to the new slice of entities after the edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffOp {
    /// Requests a removal for the entity at `old_index`.
    Remove {
        /// The entity's index in the previous item slice.
        old_index: usize,
    },
    /// Requests an insertion of an entity at `new_index`.
    Insert {
        /// The entity's planned index in the new item slice.
        new_index: usize,
    },
    /// Declares a move of an entity from `old_index` to `new_index`.
    Move {
        /// The entity's index in the previous item slice.
        old_index: usize,
        /// The entity's planned index in the new item slice.
        new_index: usize,
    },
    /// Requests an update of an entity at `new_index`, determined by `content_eq`.
    Update {
        /// The entity's planned index in the new item slice.
        new_index: usize,
    },
}

/// `DiffPlan` describes an edit plan generated by [`calculate_diff`].
/// and stored on a [`DiffFeed`]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DiffPlan {
    /// The item list has not changed since the last diff.
    #[default]
    Unchanged,
    /// Apply an incremental edit script.
    Edit(Vec<DiffOp>),
}

fn publish_into_feed<T: DiffItem>(feed: &mut Mut<DiffFeed<T>>, new_items: Vec<T>) {
    let ops = calculate_diff(&feed.items, &new_items);
    if !ops.is_empty() {
        feed.prev_len = feed.items.len();
        feed.items = new_items;
        feed.plan = DiffPlan::Edit(ops);
        feed.revision += 1;
    }
}

/// `run_diff` is a pipeable system that diffs incoming `Vec<T>` snapshots and publishes them to
/// the lazy-spawned `(DiffFeed<T>, DefaultDiffFeed)` entity.
pub fn run_diff<T>() -> impl System<In = In<Vec<T>>, Out = ()>
where
    T: DiffItem,
{
    run_diff_into::<T, DefaultDiffFeed>()
}

/// `run_diff_into` is a pipeable system that diffs incoming `Vec<T>` snapshots and publishes them
/// to the lazy-spawned `(DiffFeed<T>, P)` entity for static `(T, P)` feeds.
///
/// Only one producer should publish into a given `(T, P)` feed; if multiple `(DiffFeed<T>, P)`
/// entities exist, a warning is logged and the update is skipped.
pub fn run_diff_into<T, P>() -> impl System<In = In<Vec<T>>, Out = ()>
where
    T: DiffItem,
    P: Component + Default,
{
    IntoSystem::into_system(
        move |In(new_items): In<Vec<T>>,
              mut feeds: Query<&mut DiffFeed<T>, With<P>>,
              mut commands: Commands| {
            match feeds.single_mut() {
                Ok(mut feed) => publish_into_feed(&mut feed, new_items),
                Err(QuerySingleError::NoEntities(_)) => {
                    let ops = calculate_diff(&[], &new_items);
                    let (plan, revision) = if ops.is_empty() {
                        (DiffPlan::Unchanged, 0)
                    } else {
                        (DiffPlan::Edit(ops), 1)
                    };
                    commands.spawn((
                        DiffFeed {
                            items: new_items,
                            prev_len: 0,
                            plan,
                            revision,
                        },
                        P::default(),
                    ));
                }
                Err(QuerySingleError::MultipleEntities(_)) => {
                    warn_once!(
                        "run_diff_into found multiple `(DiffFeed, P)` entities; \
                         only one feed entity per `(T, P)` marker is supported"
                    );
                }
            }
        },
    )
}

/// `run_diff_feed` is a pipeable system that diffs incoming `Vec<T>` snapshots and publishes them
/// to a specific `feed` entity carrying [`DiffFeed<T>`].
pub fn run_diff_feed<T>(feed_entity: Entity) -> impl System<In = In<Vec<T>>, Out = ()>
where
    T: DiffItem,
{
    IntoSystem::into_system(
        move |In(new_items): In<Vec<T>>, mut feeds: Query<&mut DiffFeed<T>>| {
            if let Ok(mut feed) = feeds.get_mut(feed_entity) {
                publish_into_feed(&mut feed, new_items);
            }
        },
    )
}

/// `apply_diff` watches [`DiffFeed<T>`] and reconciles [`DiffSlot<ChildOf>`] entities marked with
/// `M` using a scene template. Slots with a [`DiffSource`] read that feed; otherwise they read
/// `(DiffFeed<T>, DefaultDiffFeed)`.
pub fn apply_diff<M, T, S, F>(template: F) -> impl System<In = (), Out = ()>
where
    M: Component,
    T: DiffItem,
    S: Scene,
    F: FnMut(&T) -> S + Send + Sync + 'static,
{
    apply_diff_related::<M, ChildOf, T, S, F>(template)
}

/// `apply_diff_related` watches [`DiffFeed<T>`] and reconciles [`DiffSlot<R>`] entities marked
/// with `M` using a scene template.
pub fn apply_diff_related<M, R, T, S, F>(template: F) -> impl System<In = (), Out = ()>
where
    M: Component,
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
    T: DiffItem,
    S: Scene,
    F: FnMut(&T) -> S + Send + Sync + 'static,
{
    apply_diff_related_from_with::<M, DefaultDiffFeed, R, T, _>(SceneHandler {
        template,
        _scene: PhantomData,
    })
}

/// `apply_diff_with` watches [`DiffFeed<T>`] and reconciles [`DiffSlot<ChildOf>`] entities marked
/// with `M` using [`DiffHandler`] `H`.
pub fn apply_diff_with<M, T, H>(handler: H) -> impl System<In = (), Out = ()>
where
    M: Component,
    T: DiffItem,
    H: DiffHandler<T>,
{
    apply_diff_related_from_with::<M, DefaultDiffFeed, ChildOf, T, H>(handler)
}

/// `apply_diff_related_with` watches [`DiffFeed<T>`] and reconciles [`DiffSlot<R>`] entities
/// marked with `M` using [`DiffHandler`] `H`.
pub fn apply_diff_related_with<M, R, T, H>(handler: H) -> impl System<In = (), Out = ()>
where
    M: Component,
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
    T: DiffItem,
    H: DiffHandler<T>,
{
    apply_diff_related_from_with::<M, DefaultDiffFeed, R, T, H>(handler)
}

/// `apply_diff_from` watches `(DiffFeed<T>, P)` (or [`DiffSource`]) and reconciles
/// [`DiffSlot<ChildOf>`] entities marked with `M` using a scene template.
pub fn apply_diff_from<M, P, T, S, F>(template: F) -> impl System<In = (), Out = ()>
where
    M: Component,
    P: Component,
    T: DiffItem,
    S: Scene,
    F: FnMut(&T) -> S + Send + Sync + 'static,
{
    apply_diff_related_from_with::<M, P, ChildOf, T, _>(SceneHandler {
        template,
        _scene: PhantomData,
    })
}

/// `apply_diff_from_with` watches `(DiffFeed<T>, P)` (or [`DiffSource`]) and reconciles
/// [`DiffSlot<ChildOf>`] entities marked with `M` using [`DiffHandler`] `H`.
pub fn apply_diff_from_with<M, P, T, H>(handler: H) -> impl System<In = (), Out = ()>
where
    M: Component,
    P: Component,
    T: DiffItem,
    H: DiffHandler<T>,
{
    apply_diff_related_from_with::<M, P, ChildOf, T, H>(handler)
}

/// `apply_diff_related_from_with` watches `(DiffFeed<T>, P)` (or [`DiffSource`]) and reconciles
/// [`DiffSlot<R>`] entities marked with `M` using [`DiffHandler`] `H`.
pub fn apply_diff_related_from_with<M, P, R, T, H>(mut handler: H) -> impl System<In = (), Out = ()>
where
    M: Component,
    P: Component,
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
    T: DiffItem,
    H: DiffHandler<T>,
{
    IntoSystem::into_system(
        move |world: &mut World,
              state: &mut SystemState<(
            Query<(Entity, Option<&DiffSubscribers>), Changed<DiffFeed<T>>>,
            Query<Entity, (With<DiffFeed<T>>, With<P>)>,
            Query<
                (Entity, Option<&R>, Option<&DiffSource>),
                (
                    With<M>,
                    With<DiffSlot<R>>,
                    Or<(Changed<DiffSlot<R>>, Changed<DiffSource>, Changed<R>)>,
                ),
            >,
            Query<(Entity, Option<&R>, Option<&DiffSource>), (With<M>, With<DiffSlot<R>>)>,
            RemovedComponents<DiffSource>,
            RemovedComponents<R>,
        )>| {
            let Ok((
                changed_feeds_q,
                default_feed_q,
                dirty_slots_q,
                all_slots_q,
                mut removed_sources,
                mut removed_rels,
            )) = state.get_mut(world)
            else {
                return;
            };

            let has_changed_feeds = !changed_feeds_q.is_empty();
            let has_removals = !removed_sources.is_empty() || !removed_rels.is_empty();
            if !has_changed_feeds && dirty_slots_q.is_empty() && !has_removals {
                return;
            }

            let default_feed = match default_feed_q.single() {
                Ok(e) => Some(e),
                Err(QuerySingleError::NoEntities(_)) => None,
                Err(QuerySingleError::MultipleEntities(_)) => {
                    warn_once!(
                        "apply_diff found multiple `(DiffFeed, P)` entities; \
                         only one default feed entity per `(T, P)` marker is supported"
                    );
                    default_feed_q.iter().next()
                }
            };

            let default_feed_changed = default_feed.is_some_and(|e| changed_feeds_q.contains(e));
            let anchors: Vec<(Entity, Option<Entity>, Option<Entity>)> = if default_feed_changed {
                removed_sources.clear();
                removed_rels.clear();
                all_slots_q
                    .iter()
                    .map(|(anchor, rel, src)| {
                        (anchor, rel.map(Relationship::get), src.map(|s| s.0))
                    })
                    .collect()
            } else {
                let mut list: Vec<(Entity, Option<Entity>, Option<Entity>)> = dirty_slots_q
                    .iter()
                    .map(|(anchor, rel, src)| {
                        (anchor, rel.map(Relationship::get), src.map(|s| s.0))
                    })
                    .collect();
                if has_changed_feeds || has_removals {
                    let mut seen: EntityHashSet = list.iter().map(|&(e, _, _)| e).collect();
                    for (_, subs) in &changed_feeds_q {
                        if let Some(subs) = subs {
                            for sub in subs.iter() {
                                if seen.insert(sub)
                                    && let Ok((anchor, rel, src)) = all_slots_q.get(sub)
                                {
                                    list.push((
                                        anchor,
                                        rel.map(Relationship::get),
                                        src.map(|s| s.0),
                                    ));
                                }
                            }
                        }
                    }
                    for entity in removed_sources.read().chain(removed_rels.read()) {
                        if seen.insert(entity)
                            && let Ok((anchor, rel, src)) = all_slots_q.get(entity)
                        {
                            list.push((anchor, rel.map(Relationship::get), src.map(|s| s.0)));
                        }
                    }
                }
                list
            };

            for (anchor, target_opt, source_opt) in anchors {
                let Some(slot_ref) = world.get::<DiffSlot<R>>(anchor) else {
                    continue;
                };
                let mut initialized = slot_ref.initialized;
                let feed_cursor = slot_ref.feed_cursor;
                let last_target = slot_ref.last_target;
                let all_rows_alive = slot_ref.rows.iter().all(|e| world.get_entity(e).is_ok());

                let Some(target) = target_opt else {
                    if initialized {
                        let mut rows = world
                            .get_mut::<DiffSlot<R>>(anchor)
                            .map(|mut s| core::mem::take(&mut s.rows))
                            .unwrap_or_default();
                        let mut retained = world
                            .get_mut::<DiffRetained>(anchor)
                            .map(|mut r| core::mem::take(&mut r.rows))
                            .unwrap_or_default();
                        let mut queue = CommandQueue::default();
                        {
                            let mut commands = Commands::new(&mut queue, world);
                            for e in rows.drain(..) {
                                if handler.remove(e, world, &mut commands) == RemoveAction::Retain {
                                    retained.push((e, None));
                                }
                            }
                        }
                        if let Some(mut slot_comp) = world.get_mut::<DiffSlot<R>>(anchor) {
                            slot_comp.initialized = false;
                            slot_comp.rows = rows;
                            slot_comp.feed_cursor = None;
                            slot_comp.last_target = None;
                        }
                        if retained.is_empty() {
                            if world.get::<DiffRetained>(anchor).is_some()
                                && let Ok(mut ent) = world.get_entity_mut(anchor)
                            {
                                ent.remove::<DiffRetained>();
                            }
                        } else if let Some(mut ret_comp) = world.get_mut::<DiffRetained>(anchor) {
                            ret_comp.rows = retained;
                        } else if let Ok(mut ent) = world.get_entity_mut(anchor) {
                            ent.insert(DiffRetained { rows: retained });
                        }
                        queue.apply(world);
                    } else {
                        warn_once!(
                            "DiffSlot entity {anchor} has no relationship target; \
                             relate DiffSlot to the target container."
                        );
                    }
                    continue;
                };

                let Some(feed_entity) = source_opt.or(default_feed) else {
                    continue;
                };

                let Some((feed_revision, feed_prev_len)) = world
                    .get::<DiffFeed<T>>(feed_entity)
                    .map(|f| (f.revision, f.prev_len))
                else {
                    warn_once!(
                        "DiffSource entity {feed_entity} on DiffSlot {anchor} does not have a matching DiffFeed."
                    );
                    continue;
                };

                let reparented = initialized && last_target.is_some_and(|prev| prev != target);
                let feed_unchanged = feed_cursor == Some((feed_entity, feed_revision));

                if initialized && all_rows_alive && !reparented && feed_unchanged {
                    continue;
                }

                let mut rows = world
                    .get_mut::<DiffSlot<R>>(anchor)
                    .map(|mut s| core::mem::take(&mut s.rows))
                    .unwrap_or_default();
                if !all_rows_alive {
                    rows.retain(|&e| world.get_entity(e).is_ok());
                }
                let mut retained = world
                    .get_mut::<DiffRetained>(anchor)
                    .map(|mut r| core::mem::take(&mut r.rows))
                    .unwrap_or_default();
                if !retained.is_empty() {
                    retained.retain(|&(e, _)| {
                        world
                            .get::<R>(e)
                            .is_some_and(|r| r.get() == target || Some(r.get()) == last_target)
                    });
                }

                let use_feed_ops = initialized
                    && all_rows_alive
                    && !feed_unchanged
                    && rows.len() == feed_prev_len
                    && feed_cursor.is_some_and(|(e, r)| {
                        e == feed_entity && r.checked_add(1) == Some(feed_revision)
                    });

                let fallback_ops: Option<Vec<DiffOp>> = if !use_feed_ops
                    && initialized
                    && !(all_rows_alive && feed_unchanged)
                    && !rows.is_empty()
                {
                    let old_items: Vec<T> = rows
                        .iter()
                        .filter_map(|e| world.get::<DiffData<T>>(e).map(|d| d.0.clone()))
                        .collect();
                    if old_items.len() == rows.len() {
                        let feed_items = &world.get::<DiffFeed<T>>(feed_entity).unwrap().items;
                        Some(calculate_diff(&old_items, feed_items))
                    } else {
                        None
                    }
                } else {
                    None
                };

                let mut queue = CommandQueue::default();
                let mut in_place_updates: Vec<(Entity, T)> = Vec::new();
                let mut newly_inserted: Vec<Entity> = Vec::new();
                {
                    let feed = world.get::<DiffFeed<T>>(feed_entity).unwrap();
                    let ops_opt: Option<&[DiffOp]> =
                        if initialized && all_rows_alive && feed_unchanged {
                            Some(&[])
                        } else if use_feed_ops {
                            match &feed.plan {
                                DiffPlan::Edit(ops) => Some(ops.as_slice()),
                                DiffPlan::Unchanged => Some(&[]),
                            }
                        } else {
                            fallback_ops.as_deref()
                        };

                    let mut commands = Commands::new(&mut queue, world);
                    if let Some(ops) = ops_opt {
                        let old_rows = core::mem::take(&mut rows);
                        let mut old: Vec<Option<Entity>> = old_rows.iter().map(Some).collect();
                        let mut removed_flags = vec![false; old_rows.len()];
                        let mut newly_retained = vec![false; old_rows.len()];
                        let mut replacements: Vec<(Entity, Entity, bool)> = Vec::new();
                        let mut next: Vec<Option<Entity>> = vec![None; feed.items.len()];
                        let mut order_changed = false;
                        for &op in ops {
                            match op {
                                DiffOp::Remove { old_index } => {
                                    if let Some(e) = old[old_index].take() {
                                        removed_flags[old_index] = true;
                                        if handler.remove(e, world, &mut commands)
                                            == RemoveAction::Retain
                                        {
                                            newly_retained[old_index] = true;
                                        }
                                    }
                                }
                                DiffOp::Move {
                                    old_index,
                                    new_index,
                                } => {
                                    if let Some(e) = old[old_index].take() {
                                        handler.moved(
                                            e,
                                            old_index,
                                            new_index,
                                            world,
                                            &mut commands,
                                        );
                                        next[new_index] = Some(e);
                                    }
                                    order_changed = true;
                                }
                                DiffOp::Insert { new_index } => {
                                    let item = &feed.items[new_index];
                                    let e = handler.insert(item, world, &mut commands);
                                    commands
                                        .entity(e)
                                        .try_insert((R::from(target), DiffData(item.clone())));
                                    newly_inserted.push(e);
                                    next[new_index] = Some(e);
                                    order_changed = true;
                                }
                                DiffOp::Update { .. } => {}
                            }
                        }

                        // Place LIS survivors in order
                        let mut unmoved = old.into_iter().flatten();
                        for entry in &mut next {
                            if entry.is_none() {
                                *entry = unmoved.next();
                            }
                        }

                        rows = next.into_iter().flatten().collect();

                        for &op in ops {
                            if let DiffOp::Update { new_index } = op {
                                let entity = rows[new_index];
                                let new_item = &feed.items[new_index];
                                let action = if let Some(data) = world.get::<DiffData<T>>(entity) {
                                    handler.update(entity, &data.0, new_item, world, &mut commands)
                                } else {
                                    UpdateAction::Keep
                                };
                                match action {
                                    UpdateAction::Replace(new_entity) if new_entity != entity => {
                                        let retain_old =
                                            handler.remove(entity, world, &mut commands)
                                                == RemoveAction::Retain;
                                        commands.entity(new_entity).try_insert((
                                            R::from(target),
                                            DiffData(new_item.clone()),
                                        ));
                                        newly_inserted.push(new_entity);
                                        replacements.push((entity, new_entity, retain_old));
                                        rows[new_index] = new_entity;
                                        order_changed = true;
                                    }
                                    UpdateAction::Replace(_) | UpdateAction::Keep => {
                                        in_place_updates.push((entity, new_item.clone()));
                                    }
                                }
                            }
                        }

                        retained = remap_retained_rows(
                            &old_rows,
                            &removed_flags,
                            &newly_retained,
                            &replacements,
                            retained,
                        );

                        if reparented {
                            for e in rows.iter() {
                                if world.get::<R>(e).is_none_or(|r| r.get() != target) {
                                    commands.entity(e).try_insert(R::from(target));
                                }
                            }
                            for &(e, _) in &retained {
                                if world.get::<R>(e).is_none_or(|r| r.get() != target) {
                                    commands.entity(e).try_insert(R::from(target));
                                }
                            }
                            order_changed = true;
                        }

                        if order_changed {
                            splice_after_anchor::<R>(
                                &mut commands,
                                target,
                                anchor,
                                &rows,
                                &retained,
                            );
                        }
                    } else {
                        initialized = true;
                        let old_rows = core::mem::take(&mut rows);
                        let removed_flags = vec![true; old_rows.len()];
                        let mut newly_retained = vec![false; old_rows.len()];
                        for (old_index, e) in old_rows.iter().enumerate() {
                            if handler.remove(e, world, &mut commands) == RemoveAction::Retain {
                                newly_retained[old_index] = true;
                            }
                        }
                        retained = remap_retained_rows(
                            &old_rows,
                            &removed_flags,
                            &newly_retained,
                            &[],
                            retained,
                        );
                        for item in &feed.items {
                            let e = handler.insert(item, world, &mut commands);
                            commands
                                .entity(e)
                                .try_insert((R::from(target), DiffData(item.clone())));
                            newly_inserted.push(e);
                            rows.push(e);
                        }
                        splice_after_anchor::<R>(&mut commands, target, anchor, &rows, &retained);
                    }
                }

                for (entity, new_item) in in_place_updates {
                    if let Some(mut data) = world.get_mut::<DiffData<T>>(entity) {
                        data.0 = new_item;
                    } else if let Ok(mut ent) = world.get_entity_mut(entity) {
                        ent.insert(DiffData(new_item));
                    }
                }

                // Write back DiffSlot and DiffRetained before applying queued commands so that:
                // 1. If a command/observer despawns `anchor` or removes `DiffSlot`, `on_discard`
                //    hooks see the full row lists and clean everything up without leaking.
                // 2. If an observer increments `world.change_tick()`, `DiffSlot` was already
                //    written at this system's tick and won't trigger a spurious dirty pass next frame.
                if let Some(mut slot_comp) = world.get_mut::<DiffSlot<R>>(anchor) {
                    slot_comp.initialized = initialized;
                    slot_comp.rows = rows;
                    slot_comp.feed_cursor = Some((feed_entity, feed_revision));
                    slot_comp.last_target = Some(target);
                }
                if retained.is_empty() {
                    if world.get::<DiffRetained>(anchor).is_some()
                        && let Ok(mut ent) = world.get_entity_mut(anchor)
                    {
                        ent.remove::<DiffRetained>();
                    }
                } else if let Some(mut ret_comp) = world.get_mut::<DiffRetained>(anchor) {
                    ret_comp.rows = retained;
                } else if let Ok(mut ent) = world.get_entity_mut(anchor) {
                    ent.insert(DiffRetained { rows: retained });
                }

                queue.apply(world);

                // If `anchor` was despawned or `DiffSlot<R>` was removed during `queue.apply`,
                // despawn any rows that were materialized by later commands in the same queue.
                if world.get::<DiffSlot<R>>(anchor).is_none() {
                    for e in newly_inserted {
                        if let Ok(ent) = world.get_entity_mut(e) {
                            ent.despawn();
                        }
                    }
                    continue;
                }

                // Prune any retained rows that were despawned or detached during `queue.apply`,
                // reading immutably first to avoid unnecessary change ticks.
                let needs_prune = world.get::<DiffRetained>(anchor).is_some_and(|r| {
                    r.rows
                        .iter()
                        .any(|&(e, _)| !world.get::<R>(e).is_some_and(|rel| rel.get() == target))
                });
                if needs_prune {
                    let mut pruned = world
                        .get_mut::<DiffRetained>(anchor)
                        .map(|mut r| core::mem::take(&mut r.rows))
                        .unwrap_or_default();
                    pruned
                        .retain(|&(e, _)| world.get::<R>(e).is_some_and(|rel| rel.get() == target));
                    if pruned.is_empty() {
                        if let Ok(mut ent) = world.get_entity_mut(anchor) {
                            ent.remove::<DiffRetained>();
                        }
                    } else if let Some(mut ret_comp) = world.get_mut::<DiffRetained>(anchor) {
                        ret_comp.rows = pruned;
                    }
                }
            }
        },
    )
}

fn remap_retained_rows(
    old_rows: &[Entity],
    removed: &[bool],
    newly_retained: &[bool],
    replacements: &[(Entity, Entity, bool)],
    prev_retained: Vec<(Entity, Option<Entity>)>,
) -> Vec<(Entity, Option<Entity>)> {
    if prev_retained.is_empty()
        && !newly_retained.iter().any(|&b| b)
        && !replacements.iter().any(|&(_, _, retain)| retain)
    {
        return prev_retained;
    }

    let survived_as: Vec<Option<Entity>> = old_rows
        .iter()
        .enumerate()
        .map(|(i, &e)| {
            if removed[i] {
                None
            } else if let Some(&(_, new_e, _)) =
                replacements.iter().find(|&&(old_e, _, _)| old_e == e)
            {
                Some(new_e)
            } else {
                Some(e)
            }
        })
        .collect();

    // For each pre-edit index `i`, record the first surviving entity after `i` (or `None` for end).
    let mut next_survivor: Vec<Option<Entity>> = vec![None; old_rows.len()];
    let mut next: Option<Entity> = None;
    for i in (0..old_rows.len()).rev() {
        next_survivor[i] = next;
        if let Some(s) = survived_as[i] {
            next = Some(s);
        }
    }

    let mut prev_by_anchor: EntityHashMap<Vec<Entity>> = EntityHashMap::default();
    let mut prev_trailing: Vec<Entity> = Vec::new();
    for (ret_e, before_row) in prev_retained {
        match before_row {
            Some(anchor_row) => prev_by_anchor.entry(anchor_row).or_default().push(ret_e),
            None => prev_trailing.push(ret_e),
        }
    }

    // Walk pre-edit visual order so pre-existing and newly retained rows keep their relative order.
    let mut out = Vec::new();
    for (i, &old_e) in old_rows.iter().enumerate() {
        if let Some(before_old) = prev_by_anchor.remove(&old_e) {
            let new_anchor = survived_as[i].or(next_survivor[i]);
            for ret_e in before_old {
                out.push((ret_e, new_anchor));
            }
        }
        if newly_retained[i] {
            out.push((old_e, next_survivor[i]));
        } else if let Some(&(_, new_e, true)) = replacements
            .iter()
            .find(|&&(replaced_e, _, _)| replaced_e == old_e)
        {
            out.push((old_e, Some(new_e)));
        }
    }
    for (_, orphaned) in prev_by_anchor {
        for ret_e in orphaned {
            out.push((ret_e, None));
        }
    }
    for ret_e in prev_trailing {
        out.push((ret_e, None));
    }
    out
}

fn splice_after_anchor<R>(
    commands: &mut Commands,
    target: Entity,
    anchor: Entity,
    rows: &[Entity],
    retained: &[(Entity, Option<Entity>)],
) where
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
{
    if rows.is_empty() && retained.is_empty() {
        return;
    }
    let desired: Box<[Entity]> = if retained.is_empty() {
        rows.into()
    } else {
        let mut before_map: EntityHashMap<Vec<Entity>> = EntityHashMap::default();
        let mut trailing: Vec<Entity> = Vec::new();
        for &(ret_e, before_row) in retained {
            match before_row {
                Some(anchor_row) => before_map.entry(anchor_row).or_default().push(ret_e),
                None => trailing.push(ret_e),
            }
        }

        let mut combined = Vec::with_capacity(rows.len() + retained.len());
        for &row in rows {
            if let Some(before) = before_map.remove(&row) {
                combined.extend(before);
            }
            combined.push(row);
        }
        for (_, leftover) in before_map {
            combined.extend(leftover);
        }
        combined.extend(trailing);
        combined.into_boxed_slice()
    };
    commands.queue(move |world: &mut World| {
        let Ok(mut target_ent) = world.get_entity_mut(target) else {
            return;
        };
        let Some(rel_target) = target_ent.get::<R::RelationshipTarget>() else {
            return;
        };
        let collection = rel_target.collection();
        let Some(anchor_pos) = collection.iter().position(|e| e == anchor) else {
            return;
        };

        let start = anchor_pos + 1;
        if collection.len() >= start + desired.len()
            && collection
                .iter()
                .skip(start)
                .take(desired.len())
                .eq(desired.iter().copied())
        {
            return;
        }

        let mut managed = EntityHashSet::with_capacity(desired.len());
        managed.extend(desired.iter().copied());

        let mut present_managed = EntityHashSet::with_capacity(desired.len());
        for child in collection.iter() {
            if managed.contains(&child) {
                present_managed.insert(child);
            }
        }

        let mut reordered = Vec::with_capacity(collection.len());
        for child in collection.iter().take(start) {
            if !managed.contains(&child) {
                reordered.push(child);
            }
        }
        for &row in desired.iter() {
            if present_managed.remove(row) {
                reordered.push(row);
            }
        }
        for child in collection.iter().skip(start) {
            if !managed.contains(&child) {
                reordered.push(child);
            }
        }

        if let Some(mut rel_target) = target_ent.get_mut::<R::RelationshipTarget>() {
            let collection = rel_target.collection_mut_risky();
            collection.clear();
            collection.extend_from_iter(reordered);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{format, string::String};
    use bevy_app::{App, PostUpdate, TaskPoolPlugin, Update};
    use bevy_asset::AssetPlugin;
    use bevy_ecs::system::RunSystemOnce;
    use bevy_platform::collections::HashMap;
    use bevy_scene::ScenePlugin;

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Item {
        id: u32,
        label: String,
    }

    impl Item {
        fn new(id: u32, label: &str) -> Self {
            Self {
                id,
                label: label.into(),
            }
        }
    }

    impl DiffItem for Item {
        type Id = u32;

        fn id(&self) -> &Self::Id {
            &self.id
        }

        fn content_eq(&self, other: &Self) -> bool {
            self.label == other.label
        }
    }

    #[derive(Resource, Default)]
    struct ItemsA(Vec<Item>);

    #[derive(Resource, Default)]
    struct ItemsB(Vec<Item>);

    #[derive(Component, Default, Clone)]
    #[require(DiffSlot)]
    struct SlotA;

    #[derive(Component, Default, Clone)]
    #[require(DiffSlot)]
    struct SlotB;

    #[derive(Component, Default)]
    struct FeedB;

    #[derive(Component, Debug, PartialEq, Eq)]
    struct Tag(&'static str);

    #[derive(Component)]
    struct Pinned;

    fn item_scene(item: &Item) -> impl Scene + use<> {
        let name = format!("item-{}", item.id);
        bsn! {
            Name(name)
        }
    }

    fn test_app() -> App {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>()
        .init_resource::<ItemsB>()
        .add_systems(
            Update,
            (
                (
                    (|items: Res<ItemsA>| items.0.clone()).pipe(run_diff::<Item>()),
                    apply_diff::<SlotA, Item, _, _>(item_scene),
                )
                    .chain(),
                (
                    (|items: Res<ItemsB>| items.0.clone()).pipe(run_diff_into::<Item, FeedB>()),
                    apply_diff_from::<SlotB, FeedB, Item, _, _>(item_scene),
                )
                    .chain(),
            ),
        );
        app
    }

    fn describe_children(world: &World, parent: Entity) -> Vec<String> {
        world
            .get::<Children>(parent)
            .map(|children| {
                children
                    .iter()
                    .map(|e| {
                        if let Some(tag) = world.get::<Tag>(e) {
                            tag.0.into()
                        } else if let Some(data) = world.get::<DiffData<Item>>(e) {
                            format!("{}:{}", data.id, data.label)
                        } else if world.get::<DiffSlot>(e).is_some() {
                            "slot".into()
                        } else {
                            "other".into()
                        }
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn preserves_static_header_and_footer_across_all_diff_ops() {
        let mut app = test_app();
        let container = app.world_mut().spawn_empty().id();
        app.world_mut().spawn((Tag("header"), ChildOf(container)));
        let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();
        app.world_mut().spawn((Tag("footer"), ChildOf(container)));

        app.world_mut().resource_mut::<ItemsA>().0 =
            vec![Item::new(1, "a"), Item::new(2, "b"), Item::new(3, "c")];
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "slot", "1:a", "2:b", "3:c", "footer"]
        );

        let row2 = app.world().get::<DiffSlot>(slot).unwrap().rows()[1];
        app.world_mut().entity_mut(row2).insert(Pinned);

        app.world_mut().resource_mut::<ItemsA>().0 =
            vec![Item::new(3, "c"), Item::new(4, "d"), Item::new(2, "B")];
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "slot", "3:c", "4:d", "2:B", "footer"]
        );
        let new_row2 = app.world().get::<DiffSlot>(slot).unwrap().rows()[2];
        assert_eq!(new_row2, row2);
        assert!(app.world().entity(row2).contains::<Pinned>());

        app.world_mut().resource_mut::<ItemsA>().0.clear();
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "slot", "footer"]
        );

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(9, "z")];
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "slot", "9:z", "footer"]
        );
    }

    #[test]
    fn multiple_slots_in_one_container_stay_isolated() {
        let mut app = test_app();
        let container = app.world_mut().spawn_empty().id();
        app.world_mut().spawn((Tag("header"), ChildOf(container)));
        app.world_mut().spawn((SlotA, ChildOf(container)));
        app.world_mut().spawn((Tag("divider"), ChildOf(container)));
        app.world_mut().spawn((SlotB, ChildOf(container)));
        app.world_mut().spawn((Tag("footer"), ChildOf(container)));

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a1"), Item::new(2, "a2")];
        app.world_mut().resource_mut::<ItemsB>().0 = vec![Item::new(10, "b1")];
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "slot", "1:a1", "2:a2", "divider", "slot", "10:b1", "footer"]
        );

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(2, "a2"), Item::new(1, "a1")];
        app.world_mut().resource_mut::<ItemsB>().0 = vec![Item::new(11, "b2"), Item::new(10, "b1")];
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "slot", "2:a2", "1:a1", "divider", "slot", "11:b2", "10:b1", "footer"]
        );
    }

    #[test]
    fn despawning_slot_cleans_up_its_rows_only() {
        let mut app = test_app();
        let container = app.world_mut().spawn_empty().id();
        app.world_mut().spawn((Tag("header"), ChildOf(container)));
        let slot_a = app.world_mut().spawn((SlotA, ChildOf(container))).id();
        app.world_mut().spawn((Tag("footer"), ChildOf(container)));

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "slot", "1:a", "2:b", "footer"]
        );

        app.world_mut().despawn(slot_a);
        app.world_mut().flush();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "footer"]
        );
    }

    #[test]
    fn late_spawned_second_slot_populates_even_when_unchanged() {
        let mut app = test_app();
        let c1 = app.world_mut().spawn_empty().id();
        app.world_mut().spawn((SlotA, ChildOf(c1)));

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
        app.update();
        assert_eq!(
            describe_children(app.world(), c1),
            vec!["slot", "1:a", "2:b"]
        );

        let c2 = app.world_mut().spawn_empty().id();
        app.world_mut().spawn((Tag("h"), ChildOf(c2)));
        app.world_mut().spawn((SlotA, ChildOf(c2)));
        app.world_mut().spawn((Tag("f"), ChildOf(c2)));
        app.update();

        assert_eq!(
            describe_children(app.world(), c2),
            vec!["h", "slot", "1:a", "2:b", "f"]
        );
    }

    #[test]
    fn reparenting_slot_moves_rows_to_new_container() {
        let mut app = test_app();
        let c1 = app.world_mut().spawn_empty().id();
        let c2 = app.world_mut().spawn_empty().id();
        let slot = app.world_mut().spawn((SlotA, ChildOf(c1))).id();
        app.world_mut().spawn((Tag("f"), ChildOf(c2)));

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
        app.update();
        assert_eq!(
            describe_children(app.world(), c1),
            vec!["slot", "1:a", "2:b"]
        );
        let before_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
        app.world_mut().entity_mut(before_rows[0]).insert(Pinned);

        app.world_mut().entity_mut(slot).insert(ChildOf(c2));
        app.update();
        assert!(describe_children(app.world(), c1).is_empty());
        assert_eq!(
            describe_children(app.world(), c2),
            vec!["f", "slot", "1:a", "2:b"]
        );
        // Surviving rows are re-attached in place, preserving entity identity and local state
        let after_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
        assert_eq!(after_rows, before_rows);
        assert!(app.world().entity(before_rows[0]).contains::<Pinned>());
    }

    #[test]
    fn randomized_transitions_match_expected_order_and_data() {
        let mut app = test_app();
        let container = app.world_mut().spawn_empty().id();
        app.world_mut().spawn((Tag("header"), ChildOf(container)));
        let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();
        app.world_mut().spawn((Tag("footer"), ChildOf(container)));

        let mut seed: u64 = 0x1234_5678_9abc_def0;
        let mut next_rand = || -> u64 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            seed >> 33
        };

        let mut prev_entities_by_id: HashMap<u32, Entity> = HashMap::new();

        for step in 0..80 {
            let len = (next_rand() % 16) as usize;
            let mut ids: Vec<u32> = (0..20).collect();
            for i in (1..ids.len()).rev() {
                let j = (next_rand() as usize) % (i + 1);
                ids.swap(i, j);
            }
            ids.truncate(len);

            let items: Vec<Item> = ids
                .into_iter()
                .map(|id| Item::new(id, &format!("v{}", (next_rand() % 4) + (step % 2))))
                .collect();

            app.world_mut().resource_mut::<ItemsA>().0 = items.clone();
            app.update();

            let mut expected = vec![String::from("header"), String::from("slot")];
            for item in &items {
                expected.push(format!("{}:{}", item.id, item.label));
            }
            expected.push(String::from("footer"));
            assert_eq!(describe_children(app.world(), container), expected);

            let rows = app.world().get::<DiffSlot>(slot).unwrap().rows();
            assert_eq!(rows.len(), items.len());
            let mut cur_entities_by_id = HashMap::new();
            for (item, &entity) in items.iter().zip(rows.iter()) {
                if let Some(&prev_entity) = prev_entities_by_id.get(&item.id) {
                    assert_eq!(entity, prev_entity, "survivor entity should be preserved");
                }
                cur_entities_by_id.insert(item.id, entity);
            }
            prev_entities_by_id = cur_entities_by_id;
        }
    }

    #[derive(Component)]
    #[relationship(relationship_target = Members)]
    struct MemberOf(Entity);

    #[derive(Component)]
    #[relationship_target(relationship = MemberOf)]
    struct Members(Vec<Entity>);

    #[derive(Component, Default, Clone)]
    #[require(DiffSlot<MemberOf>)]
    struct CustomSlot;

    #[test]
    fn custom_relationship_slot_splices_and_cleans_up() {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>()
        .add_systems(
            Update,
            (
                (|items: Res<ItemsA>| items.0.clone()).pipe(run_diff::<Item>()),
                apply_diff_related::<CustomSlot, MemberOf, Item, _, _>(item_scene),
            )
                .chain(),
        );

        let group = app.world_mut().spawn_empty().id();
        let header = app.world_mut().spawn((Tag("h"), MemberOf(group))).id();
        let slot = app.world_mut().spawn((CustomSlot, MemberOf(group))).id();
        let footer = app.world_mut().spawn((Tag("f"), MemberOf(group))).id();

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
        app.update();

        let members = app.world().get::<Members>(group).unwrap();
        let rows = app.world().get::<DiffSlot<MemberOf>>(slot).unwrap().rows();
        assert_eq!(
            members.collection(),
            &[header, slot, rows[0], rows[1], footer]
        );

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(2, "b"), Item::new(1, "a")];
        app.update();
        let members = app.world().get::<Members>(group).unwrap();
        let rows = app.world().get::<DiffSlot<MemberOf>>(slot).unwrap().rows();
        assert_eq!(
            members.collection(),
            &[header, slot, rows[0], rows[1], footer]
        );

        app.world_mut().despawn(slot);
        app.world_mut().flush();
        let members = app.world().get::<Members>(group).unwrap();
        assert_eq!(members.collection(), &[header, footer]);
    }

    #[test]
    fn custom_handler_replaces_updates_and_tracks_moves() {
        #[derive(Clone, Debug, PartialEq, Eq)]
        struct Card {
            id: u32,
            version: u32,
            value: u32,
        }

        impl DiffItem for Card {
            type Id = u32;
            fn id(&self) -> &u32 {
                &self.id
            }
            fn content_eq(&self, other: &Self) -> bool {
                self.version == other.version && self.value == other.value
            }
        }

        #[derive(Component)]
        struct MovedMarker;

        struct CardHandler;

        impl DiffHandler<Card> for CardHandler {
            fn insert(&mut self, card: &Card, _world: &World, commands: &mut Commands) -> Entity {
                let name = format!("card-{}-v{}-{}", card.id, card.version, card.value);
                commands.spawn_scene(bsn! { Name(name) }).id()
            }

            fn update(
                &mut self,
                entity: Entity,
                old: &Card,
                new: &Card,
                world: &World,
                commands: &mut Commands,
            ) -> UpdateAction {
                if old.version != new.version {
                    UpdateAction::Replace(self.insert(new, world, commands))
                } else {
                    let prev_name = world.get::<Name>(entity).map(Name::as_str).unwrap_or("");
                    let next_name = format!("{prev_name}->{}", new.value);
                    commands.entity(entity).insert(Name::new(next_name));
                    UpdateAction::Keep
                }
            }

            fn moved(
                &mut self,
                entity: Entity,
                _old_index: usize,
                _new_index: usize,
                _world: &World,
                commands: &mut Commands,
            ) {
                commands.entity(entity).insert(MovedMarker);
            }
        }

        #[derive(Resource, Default)]
        struct Cards(Vec<Card>);

        #[derive(Component, Default, Clone)]
        #[require(DiffSlot)]
        struct CardSlot;

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<Cards>()
        .add_systems(
            Update,
            (
                from_resource(|c: &Cards| c.0.clone()).pipe(run_diff::<Card>()),
                apply_diff_with::<CardSlot, Card, _>(CardHandler),
            )
                .chain(),
        );

        let container = app.world_mut().spawn_empty().id();
        let slot = app.world_mut().spawn((CardSlot, ChildOf(container))).id();

        app.world_mut().resource_mut::<Cards>().0 = vec![
            Card {
                id: 1,
                version: 1,
                value: 10,
            },
            Card {
                id: 2,
                version: 1,
                value: 20,
            },
            Card {
                id: 3,
                version: 1,
                value: 30,
            },
        ];
        app.update();
        let initial_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();

        // Update id=1 value in-place, replace id=2 (version bump), move id=3 to front
        app.world_mut().resource_mut::<Cards>().0 = vec![
            Card {
                id: 3,
                version: 1,
                value: 30,
            },
            Card {
                id: 1,
                version: 1,
                value: 11,
            },
            Card {
                id: 2,
                version: 2,
                value: 20,
            },
        ];
        app.update();
        let next_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();

        assert_eq!(next_rows[0], initial_rows[2]);
        assert!(app.world().entity(next_rows[0]).contains::<MovedMarker>());
        assert_eq!(next_rows[1], initial_rows[0]);
        assert_ne!(next_rows[2], initial_rows[1]);
        assert!(app.world().get_entity(initial_rows[1]).is_err());
        assert_eq!(
            app.world()
                .get::<DiffData<Card>>(next_rows[1])
                .unwrap()
                .value,
            11
        );
        assert_eq!(
            app.world().get::<Name>(next_rows[1]).unwrap().as_str(),
            "card-1-v1-10->11"
        );
        assert_eq!(
            app.world().get::<Name>(next_rows[2]).unwrap().as_str(),
            "card-2-v2-20"
        );
        assert_eq!(
            app.world()
                .get::<Children>(container)
                .unwrap()
                .iter()
                .collect::<Vec<_>>(),
            vec![slot, next_rows[0], next_rows[1], next_rows[2]]
        );
    }

    #[test]
    fn decoupled_post_update_and_one_shot_coalescing() {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>()
        .add_systems(PostUpdate, apply_diff::<SlotA, Item, _, _>(item_scene));

        let container = app.world_mut().spawn_empty().id();
        let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();

        // First one-shot diff
        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
        app.world_mut()
            .run_system_once(
                from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<Item>()),
            )
            .unwrap();
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "1:a", "2:b"]
        );
        let row2 = app.world().get::<DiffSlot>(slot).unwrap().rows()[1];

        // Two consecutive one-shot diffs before apply_diff runs in PostUpdate:
        // revision jumps by 2, fallback diffs against DiffData and preserves surviving row2.
        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(3, "c")];
        app.world_mut()
            .run_system_once(
                from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<Item>()),
            )
            .unwrap();
        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(2, "B"), Item::new(4, "d")];
        app.world_mut()
            .run_system_once(
                from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<Item>()),
            )
            .unwrap();
        app.update();

        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "2:B", "4:d"]
        );
        assert_eq!(app.world().get::<DiffSlot>(slot).unwrap().rows()[0], row2);

        // Explicit reset respawns rows cleanly on the same frame without re-running run_diff
        app.world_mut().get_mut::<DiffSlot>(slot).unwrap().reset();
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "2:B", "4:d"]
        );
        assert_ne!(app.world().get::<DiffSlot>(slot).unwrap().rows()[0], row2);
    }

    #[test]
    fn late_parented_slot_populates_from_saved_feed() {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>()
        .add_systems(PostUpdate, apply_diff::<SlotA, Item, _, _>(item_scene));

        let container = app.world_mut().spawn_empty().id();
        let slot = app.world_mut().spawn(SlotA).id();
        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
        app.world_mut()
            .run_system_once(
                from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<Item>()),
            )
            .unwrap();
        app.update();
        assert!(app.world().get::<DiffSlot>(slot).unwrap().rows().is_empty());

        // Parent slot on the next frame without re-running run_diff
        app.world_mut().entity_mut(slot).insert(ChildOf(container));
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "1:a", "2:b"]
        );
    }

    #[test]
    fn shared_default_feed_drives_multiple_templates() {
        fn alt_scene(item: &Item) -> impl Scene + use<> {
            let name = format!("alt-{}", item.id);
            bsn! {
                Name(name)
            }
        }

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>()
        .add_systems(
            Update,
            from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<Item>()),
        )
        .add_systems(
            PostUpdate,
            (
                apply_diff::<SlotA, Item, _, _>(item_scene),
                apply_diff::<SlotB, Item, _, _>(alt_scene),
            ),
        );

        let c_a = app.world_mut().spawn_empty().id();
        let slot_a = app.world_mut().spawn((SlotA, ChildOf(c_a))).id();
        let c_b = app.world_mut().spawn_empty().id();
        let slot_b = app.world_mut().spawn((SlotB, ChildOf(c_b))).id();

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
        app.update();

        let rows_a = app.world().get::<DiffSlot>(slot_a).unwrap().rows();
        let rows_b = app.world().get::<DiffSlot>(slot_b).unwrap().rows();
        assert_eq!(rows_a.len(), 2);
        assert_eq!(rows_b.len(), 2);
        assert_eq!(
            app.world().get::<Name>(rows_a[0]).unwrap().as_str(),
            "item-1"
        );
        assert_eq!(
            app.world().get::<Name>(rows_b[0]).unwrap().as_str(),
            "alt-1"
        );
    }

    #[test]
    fn dynamic_feed_subscription_switch_and_pipeline_cleanup() {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>()
        .init_resource::<ItemsB>()
        .add_systems(PostUpdate, apply_diff::<DiffSlot, Item, _, _>(item_scene));

        // Dynamically spawn two feeds mid-execution with zero marker types
        let feed_a = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
        let sys_a = app.world_mut().register_system(
            from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff_feed::<Item>(feed_a)),
        );
        app.world_mut()
            .entity_mut(feed_a)
            .insert(DiffPipeline(sys_a));

        let feed_b = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
        let sys_b = app.world_mut().register_system(
            from_resource(|items: &ItemsB| items.0.clone()).pipe(run_diff_feed::<Item>(feed_b)),
        );
        app.world_mut()
            .entity_mut(feed_b)
            .insert(DiffPipeline(sys_b));

        // Publish to both feeds BEFORE the slot even exists (tests late subscriber!)
        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a1"), Item::new(2, "a2")];
        app.world_mut().run_system(sys_a).unwrap();
        app.world_mut().resource_mut::<ItemsB>().0 = vec![Item::new(2, "b2"), Item::new(3, "b3")];
        app.world_mut().run_system(sys_b).unwrap();

        // Spawn slot subscribed to feed_a — populates immediately without re-running sys_a
        let container = app.world_mut().spawn_empty().id();
        let slot = app
            .world_mut()
            .spawn((
                DiffSlot::<ChildOf>::default(),
                DiffSource(feed_a),
                ChildOf(container),
            ))
            .id();
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "1:a1", "2:a2"]
        );
        let row2 = app.world().get::<DiffSlot>(slot).unwrap().rows()[1];

        // Switch subscription to feed_b at runtime — preserves shared item #2!
        app.world_mut().entity_mut(slot).insert(DiffSource(feed_b));
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "2:b2", "3:b3"]
        );
        assert_eq!(app.world().get::<DiffSlot>(slot).unwrap().rows()[0], row2);

        // Despawning feed_a automatically unregisters sys_a via DiffPipeline on_discard
        app.world_mut().despawn(feed_a);
        app.world_mut().flush();
        assert!(app.world_mut().run_system(sys_a).is_err());
    }

    #[test]
    fn retained_rows_stay_in_place_during_inserts_and_moves() {
        #[derive(Component)]
        struct FadingOut;

        struct FadeHandler;

        impl DiffHandler<Item> for FadeHandler {
            fn insert(&mut self, item: &Item, _world: &World, commands: &mut Commands) -> Entity {
                commands.spawn_scene(item_scene(item)).id()
            }

            fn remove(
                &mut self,
                entity: Entity,
                _world: &World,
                commands: &mut Commands,
            ) -> RemoveAction {
                commands.entity(entity).insert(FadingOut);
                RemoveAction::Retain
            }
        }

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>()
        .add_systems(
            Update,
            (
                from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<Item>()),
                apply_diff_with::<SlotA, Item, _>(FadeHandler),
            )
                .chain(),
        );

        let container = app.world_mut().spawn_empty().id();
        app.world_mut().spawn((Tag("header"), ChildOf(container)));
        let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();
        app.world_mut().spawn((Tag("footer"), ChildOf(container)));

        app.world_mut().resource_mut::<ItemsA>().0 =
            vec![Item::new(1, "a"), Item::new(2, "b"), Item::new(3, "c")];
        app.update();
        let fading_row = app.world().get::<DiffSlot>(slot).unwrap().rows()[1];

        // Remove item #2 (marked FadingOut, not despawned) AND insert item #4 on the same frame
        app.world_mut().resource_mut::<ItemsA>().0 =
            vec![Item::new(1, "a"), Item::new(3, "c"), Item::new(4, "d")];
        app.update();

        assert!(app.world().entity(fading_row).contains::<FadingOut>());
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "slot", "1:a", "2:b", "3:c", "4:d", "footer"]
        );

        // Once the animation system despawns fading_row, future diffs stay clean
        app.world_mut().despawn(fading_row);
        app.world_mut().resource_mut::<ItemsA>().0 =
            vec![Item::new(4, "d"), Item::new(1, "a"), Item::new(3, "c")];
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "slot", "4:d", "1:a", "3:c", "footer"]
        );
    }

    #[test]
    fn retained_rows_preserve_order_across_adjacent_and_multi_frame_edits() {
        #[derive(Component)]
        struct RetainOnRemove;

        struct SelectiveRetainHandler;

        impl DiffHandler<Item> for SelectiveRetainHandler {
            fn insert(&mut self, item: &Item, _world: &World, commands: &mut Commands) -> Entity {
                commands.spawn_scene(item_scene(item)).id()
            }

            fn remove(
                &mut self,
                entity: Entity,
                world: &World,
                commands: &mut Commands,
            ) -> RemoveAction {
                if world.entity(entity).contains::<RetainOnRemove>() {
                    RemoveAction::Retain
                } else {
                    commands.entity(entity).despawn();
                    RemoveAction::Remove
                }
            }
        }

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>()
        .add_systems(
            Update,
            (
                from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<Item>()),
                apply_diff_with::<SlotA, Item, _>(SelectiveRetainHandler),
            )
                .chain(),
        );

        let container = app.world_mut().spawn_empty().id();
        let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();

        // Case 1: Adjacent removals + insert on the same frame: [A, B, C, D] -> retain A, B + insert E
        app.world_mut().resource_mut::<ItemsA>().0 = vec![
            Item::new(1, "A"),
            Item::new(2, "B"),
            Item::new(3, "C"),
            Item::new(4, "D"),
        ];
        app.update();
        let initial_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
        app.world_mut()
            .entity_mut(initial_rows[0])
            .insert(RetainOnRemove);
        app.world_mut()
            .entity_mut(initial_rows[1])
            .insert(RetainOnRemove);

        app.world_mut().resource_mut::<ItemsA>().0 =
            vec![Item::new(3, "C"), Item::new(4, "D"), Item::new(5, "E")];
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "1:A", "2:B", "3:C", "4:D", "5:E"]
        );

        // Despawn A and B, then test Case 2: multi-frame drift of a trailing retained row
        app.world_mut().despawn(initial_rows[0]);
        app.world_mut().despawn(initial_rows[1]);
        app.world_mut().resource_mut::<ItemsA>().0 = vec![
            Item::new(1, "A"),
            Item::new(2, "B"),
            Item::new(3, "C"),
            Item::new(4, "D"),
        ];
        app.update();
        let rows2 = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
        let row_d = rows2[3];
        app.world_mut().entity_mut(row_d).insert(RetainOnRemove);

        // Frame 1: retain D at the end
        app.world_mut().resource_mut::<ItemsA>().0 =
            vec![Item::new(1, "A"), Item::new(2, "B"), Item::new(3, "C")];
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "1:A", "2:B", "3:C", "4:D"]
        );

        // Frame 2: remove A, B and insert E, F, G, H -> D must stay at the end, not drift into middle
        app.world_mut().resource_mut::<ItemsA>().0 = vec![
            Item::new(3, "C"),
            Item::new(5, "E"),
            Item::new(6, "F"),
            Item::new(7, "G"),
            Item::new(8, "H"),
        ];
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "3:C", "5:E", "6:F", "7:G", "8:H", "4:D"]
        );

        // Case 3: Multi-frame adjacent removals in reverse order (retain F, then retain E + insert I)
        app.world_mut().despawn(row_d);
        let rows3 = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
        let row_e = rows3[1];
        let row_f = rows3[2];
        app.world_mut().entity_mut(row_e).insert(RetainOnRemove);
        app.world_mut().entity_mut(row_f).insert(RetainOnRemove);

        app.world_mut().resource_mut::<ItemsA>().0 = vec![
            Item::new(3, "C"),
            Item::new(5, "E"),
            Item::new(7, "G"),
            Item::new(8, "H"),
        ];
        app.update();
        app.world_mut().resource_mut::<ItemsA>().0 = vec![
            Item::new(3, "C"),
            Item::new(7, "G"),
            Item::new(8, "H"),
            Item::new(9, "I"),
        ];
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "3:C", "5:E", "6:F", "7:G", "8:H", "9:I"]
        );
    }

    #[test]
    fn removing_diff_source_or_relationship_reconciles_without_feed_changes() {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>()
        .init_resource::<ItemsB>()
        .add_systems(
            Update,
            (
                from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<Item>()),
                apply_diff::<SlotA, Item, _, _>(item_scene),
            )
                .chain(),
        );

        let custom_feed = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
        let custom_sys = app.world_mut().register_system(
            from_resource(|items: &ItemsB| items.0.clone())
                .pipe(run_diff_feed::<Item>(custom_feed)),
        );
        app.world_mut()
            .entity_mut(custom_feed)
            .insert(DiffPipeline(custom_sys));

        let container = app.world_mut().spawn_empty().id();
        let slot = app
            .world_mut()
            .spawn((SlotA, ChildOf(container), DiffSource(custom_feed)))
            .id();

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "default")];
        app.world_mut().resource_mut::<ItemsB>().0 = vec![Item::new(2, "custom")];
        app.world_mut().run_system(custom_sys).unwrap();
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "2:custom"]
        );

        // 1. Removing DiffSource without any feed changing falls back to DefaultDiffFeed immediately
        app.world_mut().entity_mut(slot).remove::<DiffSource>();
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "1:default"]
        );

        // 2. Re-attach DiffSource, then despawn the subscribed feed without any feed changing
        app.world_mut()
            .entity_mut(slot)
            .insert(DiffSource(custom_feed));
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "2:custom"]
        );

        app.world_mut().despawn(custom_feed);
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "1:default"]
        );

        // 3. Removing ChildOf from the slot cleans up its managed rows without any feed changing
        app.world_mut().entity_mut(slot).remove::<ChildOf>();
        app.update();
        assert!(describe_children(app.world(), container).is_empty());
        assert!(!app.world().get::<DiffSlot>(slot).unwrap().is_initialized());
        assert!(app.world().get::<DiffSlot>(slot).unwrap().rows().is_empty());
    }

    #[test]
    fn update_replace_invokes_remove_and_supports_retain() {
        struct RetainReplaceHandler;

        impl DiffHandler<Item> for RetainReplaceHandler {
            fn insert(&mut self, item: &Item, _world: &World, commands: &mut Commands) -> Entity {
                commands.spawn_scene(item_scene(item)).id()
            }

            fn update(
                &mut self,
                _entity: Entity,
                _old: &Item,
                new: &Item,
                world: &World,
                commands: &mut Commands,
            ) -> UpdateAction {
                UpdateAction::Replace(self.insert(new, world, commands))
            }

            fn remove(
                &mut self,
                _entity: Entity,
                _world: &World,
                _commands: &mut Commands,
            ) -> RemoveAction {
                RemoveAction::Retain
            }
        }

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>()
        .add_systems(
            Update,
            (
                from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<Item>()),
                apply_diff_with::<SlotA, Item, _>(RetainReplaceHandler),
            )
                .chain(),
        );

        let container = app.world_mut().spawn_empty().id();
        let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "v1"), Item::new(2, "keep")];
        app.update();
        let old_row = app.world().get::<DiffSlot>(slot).unwrap().rows()[0];

        // Replace item 1; handler.remove returns Retain, so old_row stays anchored before v2
        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "v2"), Item::new(2, "keep")];
        app.update();
        let new_row = app.world().get::<DiffSlot>(slot).unwrap().rows()[0];
        assert_ne!(old_row, new_row);
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "1:v1", "1:v2", "2:keep"]
        );
        assert_eq!(
            app.world().get::<DiffRetained>(slot).unwrap().rows(),
            &[(old_row, Some(new_row))]
        );
    }

    #[test]
    fn despawning_anchor_inside_queue_apply_does_not_leak_rows() {
        #[derive(Component)]
        struct TriggerAnchorDespawn(Entity);

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>();

        let container = app.world_mut().spawn_empty().id();
        let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();

        app.add_observer(
            move |trigger: On<Add<TriggerAnchorDespawn>>,
                  q: Query<&TriggerAnchorDespawn>,
                  mut commands: Commands| {
                if let Ok(t) = q.get(trigger.entity) {
                    commands.entity(t.0).try_despawn();
                }
            },
        );

        struct DespawningInsertHandler {
            slot: Entity,
            armed: bool,
        }

        impl DiffHandler<Item> for DespawningInsertHandler {
            fn insert(&mut self, item: &Item, _world: &World, commands: &mut Commands) -> Entity {
                let e = commands.spawn_scene(item_scene(item)).id();
                if self.armed {
                    commands
                        .entity(e)
                        .try_insert(TriggerAnchorDespawn(self.slot));
                }
                e
            }
        }

        app.add_systems(
            Update,
            (
                from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<Item>()),
                apply_diff_with::<SlotA, Item, _>(DespawningInsertHandler { slot, armed: true }),
            )
                .chain(),
        );

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
        app.update();

        // Anchor was despawned during `queue.apply`, and `on_discard` saw the full rows list so
        // no row entities leaked into `container`.
        assert!(app.world().get_entity(slot).is_err());
        assert!(describe_children(app.world(), container).is_empty());
    }

    #[test]
    fn external_row_despawn_respawns_only_missing_row() {
        let mut app = test_app();
        let container = app.world_mut().spawn_empty().id();
        let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();

        app.world_mut().resource_mut::<ItemsA>().0 =
            vec![Item::new(1, "a"), Item::new(2, "b"), Item::new(3, "c")];
        app.update();
        let initial_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
        app.world_mut().entity_mut(initial_rows[0]).insert(Pinned);
        app.world_mut().entity_mut(initial_rows[2]).insert(Pinned);

        // Externally despawn the middle row, then trigger a feed update
        app.world_mut().despawn(initial_rows[1]);
        app.world_mut().resource_mut::<ItemsA>().0 =
            vec![Item::new(1, "a"), Item::new(2, "B"), Item::new(3, "c")];
        app.update();

        let after_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
        assert_eq!(after_rows[0], initial_rows[0]);
        assert_ne!(after_rows[1], initial_rows[1]);
        assert_eq!(after_rows[2], initial_rows[2]);
        assert!(app.world().entity(after_rows[0]).contains::<Pinned>());
        assert!(app.world().entity(after_rows[2]).contains::<Pinned>());
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "1:a", "2:B", "3:c"]
        );
    }
}
