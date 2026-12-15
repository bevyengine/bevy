//! Diffing and reconciling ECS lists
//!
//! Provides a low-level interface for updating the ECS world with evolving data lists.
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

use alloc::{vec, vec::Vec};
use bevy_derive::Deref;
use bevy_ecs::{
    entity::EntityHashSet,
    lifecycle::HookContext,
    prelude::*,
    query::QuerySingleError,
    relationship::{OrderedRelationshipSourceCollection, Relationship, RelationshipTarget},
    system::SystemState,
    world::DeferredWorld,
};
use bevy_log::{error, warn_once};
use bevy_reflect::Reflect;
use bevy_scene::prelude::*;
use core::{hash::Hash, marker::PhantomData};

/// `DiffItem` represents a single logical row in a list. It's used to track item uniqueness
/// and content equality across frames. Implement `DiffItem` directly on your data type to use it in a
/// diffing pipeline. If you have non-unique items, use [`NonUniqueDiffItem`]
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

/// `NonUniqueDiffItem` is a helper trait for list items whose keys can repeat in the same list.
/// Use [`NonUnique::from_vec`] or the [`non_unique`] operator to convert a `Vec<T>` into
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

/// Reconciliation inputs passed to [`DiffHandler::apply`].
pub struct DiffContext<'a, T> {
    /// The [`DiffSlot`] anchor entity.
    pub anchor: Entity,
    /// The container entity (target of relationship `R`).
    pub target: Entity,
    /// The latest item snapshot from the subscribed [`DiffFeed<T>`].
    pub items: &'a [T],
    /// Incremental edit script from the previous revision, or `None` when a full reset is required
    /// (first sync, [`DiffSlot::reset`], switched feed, skipped revision, or externally despawned
    /// row).
    pub ops: Option<&'a [DiffOp]>,
    /// Current managed row entities; the handler updates this `Vec` in place to match `items`.
    pub rows: &'a mut Vec<Entity>,
}

/// Applies a diff (or full reset) for a [`DiffSlot<R>`] directly against `&mut World`.
pub trait DiffHandler<T: DiffItem, R: Relationship = ChildOf>: Send + Sync + 'static {
    /// Reconciles `ctx.rows` with `ctx.items` using `ctx.ops` (or full reset when `None`).
    fn apply(&mut self, world: &mut World, ctx: &mut DiffContext<'_, T>);

    /// Called when `anchor` loses its relationship `R` (detached from its container).
    /// Defaults to batch-removing and despawning all `rows`.
    fn detach(&mut self, world: &mut World, target: Option<Entity>, rows: &mut Vec<Entity>) {
        batch_despawn_related::<R>(world, target, rows);
    }
}

/// Default [`DiffHandler`] that spawns rows from a [`Scene`] template on insert and updates
/// [`DiffData<T>`] in place when item content changes.
///
/// The template closure is **only invoked on insert** (or full reset). Content updates modify
/// [`DiffData<T>`] in place so `Changed<DiffData<T>>` systems can update rows without clobbering
/// local state.
pub struct SceneDiffHandler<F, S> {
    template: F,
    _scene: PhantomData<fn() -> S>,
}

impl<F, S> SceneDiffHandler<F, S> {
    /// Creates a [`SceneDiffHandler`] from a scene template closure.
    pub fn new(template: F) -> Self {
        Self {
            template,
            _scene: PhantomData,
        }
    }
}

fn spawn_scene_row<R, T, S>(world: &mut World, target: Entity, item: &T, scene: S) -> Entity
where
    R: Relationship,
    T: DiffItem,
    S: Scene,
{
    let mut ent = world.spawn_empty();
    let id = ent.id();
    if let Err(err) = ent.apply_scene(scene) {
        error!("{err}");
    }
    if let Ok(mut ent) = world.get_entity_mut(id) {
        ent.insert((R::from(target), DiffData(item.clone())));
    }
    id
}

fn update_diff_data<T: DiffItem>(world: &mut World, entity: Entity, item: &T) {
    if let Some(mut data) = world.get_mut::<DiffData<T>>(entity) {
        data.0 = item.clone();
    } else if let Ok(mut ent) = world.get_entity_mut(entity) {
        ent.insert(DiffData(item.clone()));
    }
}

impl<T, R, S, F> DiffHandler<T, R> for SceneDiffHandler<F, S>
where
    T: DiffItem,
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
    S: Scene,
    F: FnMut(&T) -> S + Send + Sync + 'static,
{
    fn apply(&mut self, world: &mut World, ctx: &mut DiffContext<'_, T>) {
        let Some(ops) = ctx.ops else {
            // Full reset: batch-despawn previous rows, spawn fresh rows, and splice after anchor.
            let old_target = ctx
                .rows
                .iter()
                .find_map(|&row| world.get::<R>(row).map(Relationship::get))
                .or(Some(ctx.target));
            batch_despawn_related::<R>(world, old_target, ctx.rows);
            ctx.rows.reserve(ctx.items.len());
            for item in ctx.items {
                let entity =
                    spawn_scene_row::<R, T, S>(world, ctx.target, item, (self.template)(item));
                ctx.rows.push(entity);
            }
            splice_after_anchor::<R>(world, ctx.target, ctx.anchor, ctx.rows);
            return;
        };

        if ops.is_empty() {
            return;
        }

        let has_structural_ops = ops.iter().any(|op| !matches!(op, DiffOp::Update { .. }));
        if !has_structural_ops {
            // Update-only fast path: update `DiffData<T>` directly in place with zero allocations.
            for &op in ops {
                if let DiffOp::Update { new_index } = op {
                    update_diff_data(world, ctx.rows[new_index], &ctx.items[new_index]);
                }
            }
            return;
        }

        // Structural pass: batch-remove, place moves & inserts, fill LIS survivors, update, splice.
        let old_rows = core::mem::take(ctx.rows);
        let mut old: Vec<Option<Entity>> = old_rows.into_iter().map(Some).collect();
        let mut next: Vec<Option<Entity>> = vec![None; ctx.items.len()];
        let mut to_remove: Vec<Entity> = Vec::new();

        for &op in ops {
            if let DiffOp::Remove { old_index } = op
                && let Some(entity) = old[old_index].take()
            {
                to_remove.push(entity);
            }
        }
        let remove_target = to_remove
            .iter()
            .find_map(|&row| world.get::<R>(row).map(Relationship::get))
            .or(Some(ctx.target));
        batch_despawn_related::<R>(world, remove_target, &mut to_remove);

        for &op in ops {
            match op {
                DiffOp::Move {
                    old_index,
                    new_index,
                } => {
                    next[new_index] = old[old_index].take();
                }
                DiffOp::Insert { new_index } => {
                    let item = &ctx.items[new_index];
                    let entity =
                        spawn_scene_row::<R, T, S>(world, ctx.target, item, (self.template)(item));
                    next[new_index] = Some(entity);
                }
                DiffOp::Remove { .. } | DiffOp::Update { .. } => {}
            }
        }

        let mut unmoved = old.into_iter().flatten();
        for entry in &mut next {
            if entry.is_none() {
                *entry = unmoved.next();
            }
        }
        *ctx.rows = next.into_iter().flatten().collect();

        for &op in ops {
            if let DiffOp::Update { new_index } = op {
                update_diff_data(world, ctx.rows[new_index], &ctx.items[new_index]);
            }
        }

        splice_after_anchor::<R>(world, ctx.target, ctx.anchor, ctx.rows);
    }
}

/// `DiffData<T>` is a read-only component on each row entity that holds its current data item.
/// If you watch `Changed<DiffData<T>>`, your systems can update rows in place.
#[derive(Component, Debug, Clone, PartialEq, Eq, Deref)]
pub struct DiffData<T>(T);

impl<T> DiffData<T> {
    /// Creates a new [`DiffData`] wrapping `value`.
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// Replaces the stored item value.
    pub fn set(&mut self, value: T) {
        self.0 = value;
    }
}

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
/// entity. When absent, [`apply_diff`] subscribes the slot to the default
/// `(DiffFeed<T>, DefaultDiffFeed)` entity (or `(DiffFeed<T>, P)` for [`apply_diff_from`]).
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
    /// Returns an empty, uninitialized [`DiffSlot`], so cloning a slot entity does not alias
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
    }
}

fn cleanup_diff_slot<R: Relationship>(mut world: DeferredWorld, context: HookContext) {
    let Some(slot) = world.get::<DiffSlot<R>>(context.entity) else {
        return;
    };
    if slot.rows.is_empty() {
        return;
    }
    let mut rows = slot.rows.clone();
    let target = world
        .get::<R>(context.entity)
        .map(Relationship::get)
        .or(slot.last_target);
    world.commands().queue(move |world: &mut World| {
        batch_despawn_related::<R>(world, target, &mut rows);
    });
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

/// `DiffPlan` describes an edit plan generated by [`calculate_diff`] and stored on a [`DiffFeed`].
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
///
/// Requires `ScenePlugin` and `AssetPlugin` (included in `DefaultPlugins`); use
/// [`apply_diff_with`] for custom or scene-less spawning.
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
///
/// Requires `ScenePlugin` and `AssetPlugin` (included in `DefaultPlugins`); use
/// [`apply_diff_related_with`] for custom or scene-less spawning.
pub fn apply_diff_related<M, R, T, S, F>(template: F) -> impl System<In = (), Out = ()>
where
    M: Component,
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
    T: DiffItem,
    S: Scene,
    F: FnMut(&T) -> S + Send + Sync + 'static,
{
    apply_diff_related_from_with::<M, DefaultDiffFeed, R, T, _>(SceneDiffHandler::new(template))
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
    H: DiffHandler<T, R>,
{
    apply_diff_related_from_with::<M, DefaultDiffFeed, R, T, H>(handler)
}

/// `apply_diff_from` watches `(DiffFeed<T>, P)` (or [`DiffSource`]) and reconciles
/// [`DiffSlot<ChildOf>`] entities marked with `M` using a scene template.
///
/// Requires `ScenePlugin` and `AssetPlugin` (included in `DefaultPlugins`); use
/// [`apply_diff_from_with`] for custom or scene-less spawning.
pub fn apply_diff_from<M, P, T, S, F>(template: F) -> impl System<In = (), Out = ()>
where
    M: Component,
    P: Component,
    T: DiffItem,
    S: Scene,
    F: FnMut(&T) -> S + Send + Sync + 'static,
{
    apply_diff_related_from_with::<M, P, ChildOf, T, _>(SceneDiffHandler::new(template))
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
    H: DiffHandler<T, R>,
{
    IntoSystem::into_system(
        move |world: &mut World,
              state: &mut SystemState<(
            Query<(Entity, Option<&DiffSubscribers>), Changed<DiffFeed<T>>>,
            Query<Entity, (With<DiffFeed<T>>, With<P>)>,
            Query<
                (Entity, Option<Ref<R>>),
                (
                    With<M>,
                    With<DiffSlot<R>>,
                    Or<(Changed<DiffSlot<R>>, Changed<DiffSource>, Changed<R>)>,
                ),
            >,
            Query<(Entity, Option<Ref<R>>), (With<M>, With<DiffSlot<R>>)>,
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
            let anchors: Vec<(Entity, bool)> = if default_feed_changed {
                removed_sources.clear();
                removed_rels.clear();
                all_slots_q
                    .iter()
                    .map(|(e, rel)| (e, rel.is_some_and(|r| r.is_changed())))
                    .collect()
            } else {
                let mut list: Vec<(Entity, bool)> = dirty_slots_q
                    .iter()
                    .map(|(e, rel)| (e, rel.is_some_and(|r| r.is_changed())))
                    .collect();
                if has_changed_feeds || has_removals {
                    let mut seen: EntityHashSet = list.iter().map(|&(e, _)| e).collect();
                    for (_, subs) in &changed_feeds_q {
                        if let Some(subs) = subs {
                            for sub in subs.iter() {
                                if seen.insert(sub)
                                    && let Ok((e, rel)) = all_slots_q.get(sub)
                                {
                                    list.push((e, rel.is_some_and(|r| r.is_changed())));
                                }
                            }
                        }
                    }
                    for entity in removed_sources.read().chain(removed_rels.read()) {
                        if seen.insert(entity)
                            && let Ok((e, rel)) = all_slots_q.get(entity)
                        {
                            list.push((e, rel.is_some_and(|r| r.is_changed())));
                        }
                    }
                }
                list
            };

            if !anchors.is_empty() {
                // Advance the world change tick past `state`'s `last_run` so any nested slots,
                // feeds, or relationships spawned/mutated by handlers or observers during
                // reconciliation are detected on the next frame.
                world.increment_change_tick();
                reconcile_anchors::<R, T>(world, &anchors, default_feed, &mut handler);
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{format, string::String, vec};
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
    fn custom_handler_updates_and_tracks_moves() {
        #[derive(Clone, Debug, PartialEq, Eq)]
        struct Card {
            id: u32,
            value: u32,
        }

        impl DiffItem for Card {
            type Id = u32;
            fn id(&self) -> &u32 {
                &self.id
            }
            fn content_eq(&self, other: &Self) -> bool {
                self.value == other.value
            }
        }

        #[derive(Component)]
        struct MovedMarker;

        struct CardHandler;

        impl DiffHandler<Card> for CardHandler {
            fn apply(&mut self, world: &mut World, ctx: &mut DiffContext<'_, Card>) {
                let Some(ops) = ctx.ops else {
                    batch_despawn_related::<ChildOf>(world, Some(ctx.target), ctx.rows);
                    for card in ctx.items {
                        let name = format!("card-{}-{}", card.id, card.value);
                        let e = world
                            .spawn((
                                Name::new(name),
                                ChildOf(ctx.target),
                                DiffData::new(card.clone()),
                            ))
                            .id();
                        ctx.rows.push(e);
                    }
                    splice_after_anchor::<ChildOf>(world, ctx.target, ctx.anchor, ctx.rows);
                    return;
                };

                let old_rows = core::mem::take(ctx.rows);
                let mut old: Vec<Option<Entity>> = old_rows.into_iter().map(Some).collect();
                let mut next: Vec<Option<Entity>> = vec![None; ctx.items.len()];
                let mut to_remove = Vec::new();
                for &op in ops {
                    match op {
                        DiffOp::Remove { old_index } => {
                            if let Some(e) = old[old_index].take() {
                                to_remove.push(e);
                            }
                        }
                        DiffOp::Move {
                            old_index,
                            new_index,
                        } => {
                            if let Some(e) = old[old_index].take() {
                                world.entity_mut(e).insert(MovedMarker);
                                next[new_index] = Some(e);
                            }
                        }
                        DiffOp::Insert { new_index } => {
                            let card = &ctx.items[new_index];
                            let name = format!("card-{}-{}", card.id, card.value);
                            let e = world
                                .spawn((
                                    Name::new(name),
                                    ChildOf(ctx.target),
                                    DiffData::new(card.clone()),
                                ))
                                .id();
                            next[new_index] = Some(e);
                        }
                        DiffOp::Update { .. } => {}
                    }
                }
                batch_despawn_related::<ChildOf>(world, Some(ctx.target), &mut to_remove);

                let mut unmoved = old.into_iter().flatten();
                for entry in &mut next {
                    if entry.is_none() {
                        *entry = unmoved.next();
                    }
                }
                *ctx.rows = next.into_iter().flatten().collect();

                for &op in ops {
                    if let DiffOp::Update { new_index } = op {
                        let entity = ctx.rows[new_index];
                        let card = &ctx.items[new_index];
                        let prev_name = world.get::<Name>(entity).map(Name::as_str).unwrap_or("");
                        let next_name = format!("{prev_name}->{}", card.value);
                        world.entity_mut(entity).insert(Name::new(next_name));
                        if let Some(mut data) = world.get_mut::<DiffData<Card>>(entity) {
                            data.set(card.clone());
                        }
                    }
                }
                splice_after_anchor::<ChildOf>(world, ctx.target, ctx.anchor, ctx.rows);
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
            Card { id: 1, value: 10 },
            Card { id: 2, value: 20 },
            Card { id: 3, value: 30 },
        ];
        app.update();
        let initial_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();

        // Update id=1 value in-place, move id=3 to front
        app.world_mut().resource_mut::<Cards>().0 = vec![
            Card { id: 3, value: 30 },
            Card { id: 1, value: 11 },
            Card { id: 2, value: 20 },
        ];
        app.update();
        let next_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();

        assert_eq!(next_rows[0], initial_rows[2]);
        assert!(app.world().entity(next_rows[0]).contains::<MovedMarker>());
        assert_eq!(next_rows[1], initial_rows[0]);
        assert_eq!(next_rows[2], initial_rows[1]);
        assert_eq!(
            app.world()
                .get::<DiffData<Card>>(next_rows[1])
                .unwrap()
                .value,
            11
        );
        assert_eq!(
            app.world().get::<Name>(next_rows[1]).unwrap().as_str(),
            "card-1-10->11"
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
    fn dynamic_feed_subscription_and_switch() {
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

        let feed_b = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
        let sys_b = app.world_mut().register_system(
            from_resource(|items: &ItemsB| items.0.clone()).pipe(run_diff_feed::<Item>(feed_b)),
        );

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
    fn despawning_anchor_during_handler_apply_does_not_leak_rows() {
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

        struct DespawningInsertHandler<H> {
            inner: H,
            slot: Entity,
            armed: bool,
        }

        impl<H: DiffHandler<Item>> DiffHandler<Item> for DespawningInsertHandler<H> {
            fn apply(&mut self, world: &mut World, ctx: &mut DiffContext<'_, Item>) {
                self.inner.apply(world, ctx);
                if self.armed {
                    for &row in ctx.rows.iter() {
                        if let Ok(mut ent) = world.get_entity_mut(row) {
                            ent.insert(TriggerAnchorDespawn(self.slot));
                        }
                    }
                }
            }
        }

        app.add_systems(
            Update,
            (
                from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<Item>()),
                apply_diff_with::<SlotA, Item, _>(DespawningInsertHandler {
                    inner: SceneDiffHandler::new(item_scene),
                    slot,
                    armed: true,
                }),
            )
                .chain(),
        );

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
        app.update();

        // Anchor was despawned during `handler.apply`, so `reconcile_slot` detaches any tracked
        // rows and nothing leaks into `container`.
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

    #[test]
    fn reconcile_does_not_mark_diff_slot_changed_next_frame() {
        #[derive(Resource, Default)]
        struct SlotChangedCount(usize);

        let mut app = test_app();
        app.init_resource::<SlotChangedCount>().add_systems(
            PostUpdate,
            |q: Query<(), Changed<DiffSlot>>, mut count: ResMut<SlotChangedCount>| {
                count.0 += q.iter().count();
            },
        );

        let container = app.world_mut().spawn_empty().id();
        app.world_mut().spawn((SlotA, ChildOf(container)));
        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a")];

        // Frame 1: slot was just Added, so Changed<DiffSlot> fires once.
        app.update();
        assert_eq!(app.world().resource::<SlotChangedCount>().0, 1);

        // Frame 2: feed changes and slot reconciles; bypass_change_detection keeps Changed false.
        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
        app.update();
        assert_eq!(app.world().resource::<SlotChangedCount>().0, 1);

        // Frame 3: idle frame must still not trigger Changed<DiffSlot>.
        app.update();
        assert_eq!(app.world().resource::<SlotChangedCount>().0, 1);
    }

    #[test]
    fn reset_then_detach_cleans_up_existing_rows() {
        let mut app = test_app();
        let container = app.world_mut().spawn_empty().id();
        let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["slot", "1:a", "2:b"]
        );

        // Call reset() (sets initialized = false while keeping rows) then detach before apply_diff
        app.world_mut().get_mut::<DiffSlot>(slot).unwrap().reset();
        app.world_mut().entity_mut(slot).remove::<ChildOf>();
        app.update();

        assert!(describe_children(app.world(), container).is_empty());
        assert!(app.world().get::<DiffSlot>(slot).unwrap().rows().is_empty());
    }

    #[test]
    fn reparent_without_active_feed_moves_rows_to_new_container() {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>()
        .add_systems(Update, apply_diff::<SlotA, Item, _, _>(item_scene));

        let custom_feed = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
        let sys = app.world_mut().register_system(
            from_resource(|items: &ItemsA| items.0.clone())
                .pipe(run_diff_feed::<Item>(custom_feed)),
        );

        let c1 = app.world_mut().spawn_empty().id();
        let c2 = app.world_mut().spawn_empty().id();
        let slot = app
            .world_mut()
            .spawn((SlotA, ChildOf(c1), DiffSource(custom_feed)))
            .id();

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
        app.world_mut().run_system(sys).unwrap();
        app.update();
        let rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
        assert_eq!(
            describe_children(app.world(), c1),
            vec!["slot", "1:a", "2:b"]
        );

        // Despawn the only feed (no DefaultDiffFeed exists), then reparent slot to c2
        app.world_mut().despawn(custom_feed);
        app.world_mut().entity_mut(slot).insert(ChildOf(c2));
        app.update();

        assert!(describe_children(app.world(), c1).is_empty());
        assert_eq!(
            describe_children(app.world(), c2),
            vec!["slot", "1:a", "2:b"]
        );
        assert_eq!(
            app.world().get::<DiffSlot>(slot).unwrap().rows(),
            rows.as_slice()
        );
    }

    #[test]
    fn static_named_feeds_and_update_only_fast_path() {
        #[derive(Component, Default)]
        struct FeedAlpha;

        #[derive(Component, Default)]
        struct FeedBeta;

        #[derive(Resource, Default)]
        struct ChangedRows(usize);

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>()
        .init_resource::<ItemsB>()
        .init_resource::<ChangedRows>()
        .add_systems(
            Update,
            (
                from_resource(|items: &ItemsA| items.0.clone())
                    .pipe(run_diff_into::<Item, FeedAlpha>()),
                from_resource(|items: &ItemsB| items.0.clone())
                    .pipe(run_diff_into::<Item, FeedBeta>()),
                apply_diff_from::<SlotA, FeedAlpha, Item, _, _>(item_scene),
                apply_diff_from::<SlotB, FeedBeta, Item, _, _>(item_scene),
            )
                .chain(),
        )
        .add_systems(
            PostUpdate,
            |q: Query<(), Changed<DiffData<Item>>>, mut count: ResMut<ChangedRows>| {
                count.0 = q.iter().count();
            },
        );

        let c1 = app.world_mut().spawn_empty().id();
        let c2 = app.world_mut().spawn_empty().id();
        let slot_a = app.world_mut().spawn((SlotA, ChildOf(c1))).id();
        app.world_mut().spawn((SlotB, ChildOf(c2)));

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a1"), Item::new(2, "a2")];
        app.world_mut().resource_mut::<ItemsB>().0 = vec![Item::new(10, "b1")];
        app.update();
        assert_eq!(
            describe_children(app.world(), c1),
            vec!["slot", "1:a1", "2:a2"]
        );
        assert_eq!(describe_children(app.world(), c2), vec!["slot", "10:b1"]);
        let rows_before = app.world().get::<DiffSlot>(slot_a).unwrap().rows().to_vec();

        // Update-only change on FeedAlpha: only 1 DiffData changes, rows stay identical, FeedBeta untouched
        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a1"), Item::new(2, "A2")];
        app.update();
        assert_eq!(
            app.world().get::<DiffSlot>(slot_a).unwrap().rows(),
            rows_before.as_slice()
        );
        assert_eq!(
            app.world()
                .get::<DiffData<Item>>(rows_before[1])
                .unwrap()
                .label,
            "A2"
        );
        assert_eq!(app.world().resource::<ChangedRows>().0, 1);
        assert_eq!(describe_children(app.world(), c2), vec!["slot", "10:b1"]);
    }

    #[test]
    fn observer_spawned_nested_slot_is_reconciled_next_frame() {
        #[derive(Component)]
        struct SpawnNestedSlot(Entity);

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ))
        .init_resource::<ItemsA>();

        let outer_container = app.world_mut().spawn_empty().id();
        let nested_container = app.world_mut().spawn_empty().id();
        app.world_mut().spawn((SlotA, ChildOf(outer_container)));

        app.add_observer(
            |trigger: On<Add<SpawnNestedSlot>>,
             q: Query<&SpawnNestedSlot>,
             mut commands: Commands| {
                if let Ok(target) = q.get(trigger.entity) {
                    commands.spawn((SlotA, ChildOf(target.0)));
                }
            },
        );

        struct SpawningNestedHandler<H> {
            inner: H,
            nested_container: Entity,
            spawned: bool,
        }

        impl<H: DiffHandler<Item>> DiffHandler<Item> for SpawningNestedHandler<H> {
            fn apply(&mut self, world: &mut World, ctx: &mut DiffContext<'_, Item>) {
                self.inner.apply(world, ctx);
                if !self.spawned
                    && let Some(&first) = ctx.rows.first()
                {
                    self.spawned = true;
                    world
                        .entity_mut(first)
                        .insert(SpawnNestedSlot(self.nested_container));
                }
            }
        }

        app.add_systems(
            Update,
            (
                from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<Item>()),
                apply_diff_with::<SlotA, Item, _>(SpawningNestedHandler {
                    inner: SceneDiffHandler::new(item_scene),
                    nested_container,
                    spawned: false,
                }),
            )
                .chain(),
        );

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a")];
        // Frame 1: outer slot reconciles and its observer spawns the nested SlotA
        app.update();
        assert_eq!(
            describe_children(app.world(), outer_container),
            vec!["slot", "1:a"]
        );

        // Frame 2: feed does NOT change, yet the nested SlotA must still be detected & populated
        app.update();
        assert_eq!(
            describe_children(app.world(), nested_container),
            vec!["slot", "1:a"]
        );
    }

    #[test]
    fn reinserting_same_parent_resplices_rows_after_slot() {
        let mut app = test_app();
        let container = app.world_mut().spawn_empty().id();
        app.world_mut().spawn((Tag("header"), ChildOf(container)));
        let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();
        app.world_mut().spawn((Tag("footer"), ChildOf(container)));

        app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "slot", "1:a", "2:b", "footer"]
        );

        // Re-inserting ChildOf(container) moves `slot` to the end of `container`'s Children
        app.world_mut().entity_mut(slot).insert(ChildOf(container));
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "footer", "slot", "1:a", "2:b"]
        );
    }

    #[test]
    fn bulk_removal_preserves_static_siblings_and_cleans_children() {
        let mut app = test_app();
        let container = app.world_mut().spawn_empty().id();
        let header = app
            .world_mut()
            .spawn((Tag("header"), ChildOf(container)))
            .id();
        let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();
        let footer = app
            .world_mut()
            .spawn((Tag("footer"), ChildOf(container)))
            .id();

        app.world_mut().resource_mut::<ItemsA>().0 =
            (0..200).map(|i| Item::new(i, &format!("v{i}"))).collect();
        app.update();
        let rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
        assert_eq!(rows.len(), 200);
        assert_eq!(app.world().get::<Children>(container).unwrap().len(), 203);

        // Remove all 200 rows at once via incremental batch removal
        app.world_mut().resource_mut::<ItemsA>().0.clear();
        app.update();
        assert!(app.world().get::<DiffSlot>(slot).unwrap().rows().is_empty());
        assert_eq!(
            app.world()
                .get::<Children>(container)
                .unwrap()
                .iter()
                .collect::<Vec<_>>(),
            vec![header, slot, footer]
        );
        for row in rows {
            assert!(app.world().get_entity(row).is_err());
        }

        // Repopulate a container with no static siblings, then despawn slot -> Children removed cleanly
        let bare = app.world_mut().spawn_empty().id();
        let bare_slot = app.world_mut().spawn((SlotA, ChildOf(bare))).id();
        app.world_mut().resource_mut::<ItemsA>().0 =
            (0..50).map(|i| Item::new(i, &format!("b{i}"))).collect();
        app.update();
        assert_eq!(app.world().get::<Children>(bare).unwrap().len(), 51);

        app.world_mut().despawn(bare_slot);
        app.world_mut().flush();
        assert!(app.world().get::<Children>(bare).is_none());
    }
}
