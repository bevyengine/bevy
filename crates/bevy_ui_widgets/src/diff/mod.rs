//! Diffing and reconciling ECS lists.
//!
//! Provides a low-level interface for keeping ECS child lists in sync with evolving data:
//!
//! 1. Place a [`DiffSlot`] anchor component inside a container entity (static headers and footers
//!    before and after the anchor are preserved).
//! 2. Build a producer pipeline using sourcing helpers ([`from_resource`], [`from_query`],
//!    [`from_query_filtered`]) and ordinary Bevy systems composed with [`IntoSystem::pipe`],
//!    ending in [`run_diff`] (or [`run_diff_feed`]).
//! 3. Reconcile slots with [`apply_diff`]:
//!    - `.with_scene(template)` spawns rows from a [`Scene`] template on insert, and despawns and
//!      respawns a row from the template when its item's content changes.
//!    - `.with_scene(template).with_update(update)` updates existing rows in place on content
//!      changes, preserving entity identity and local state.
//!    - `.with_handler(handler)` supplies a custom [`DiffHandler`].
//!    - `.with_related::<R>()` targets a custom [`Relationship`] instead of [`ChildOf`].

/// Diffing and anchor-splicing algorithms.
pub mod algorithms;
/// Sourcing operators for building diff pipelines.
pub mod operators;

pub use algorithms::*;
pub use operators::*;

use alloc::{vec, vec::Vec};
use bevy_derive::Deref;
use bevy_ecs::{
    lifecycle::HookContext,
    prelude::*,
    relationship::{OrderedRelationshipSourceCollection, Relationship, RelationshipTarget},
    system::{SystemParamFunction, SystemParamItem, SystemState},
    world::DeferredWorld,
};
use bevy_log::error;
use bevy_platform::sync::Arc;
use bevy_reflect::Reflect;
use bevy_scene::prelude::*;
use core::{hash::Hash, marker::PhantomData};

/// `DiffItem` represents a single logical row in a list. It's used to track item uniqueness
/// and content equality across frames. Implement `DiffItem` directly on your data type to use it
/// in a diffing pipeline.
///
/// IDs should be unique within each snapshot. Rows with duplicate IDs retain output order and content, but
/// lose per-row entity state.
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

/// Reconciliation inputs passed to [`DiffHandler::apply`].
pub struct DiffContext<'a, T> {
    /// The [`DiffSlot`] anchor entity.
    pub anchor: Entity,
    /// The container entity (target of relationship `R`).
    pub target: Entity,
    /// The latest item snapshot from the subscribed [`DiffFeed<T>`].
    pub items: &'a [T],
    /// Incremental edit script from the slot's last applied snapshot, or `None` when a full reset
    /// is required (first sync, [`DiffSlot::reset`], [`DiffSlot::clear`], reparented slot, or
    /// mismatched slot state).
    pub ops: Option<&'a [DiffOp]>,
    /// Current managed row entities; the handler updates this `Vec` in place to match `items`.
    pub rows: &'a mut Vec<Entity>,
}

/// Applies a diff (or full reset) for a [`DiffSlot<R>`] directly against `&mut World`.
pub trait DiffHandler<T: DiffItem, R: Relationship = ChildOf>: Send + Sync + 'static {
    /// Reconciles `ctx.rows` with `ctx.items` using `ctx.ops` (or full reset when `None`).
    fn apply(&mut self, world: &mut World, ctx: &mut DiffContext<'_, T>);

    /// Called when `anchor` loses its relationship `R` (detached from its container) or its
    /// subscribed [`DiffFeed<T>`]. Defaults to batch-despawning all `rows`.
    fn detach(&mut self, world: &mut World, target: Option<Entity>, rows: &mut Vec<Entity>) {
        despawn_slot_rows::<R>(world, target, rows);
    }
}

fn despawn_slot_rows<R: Relationship>(
    world: &mut World,
    target: Option<Entity>,
    rows: &mut Vec<Entity>,
) {
    if rows.len() > 1
        && let Some(target) = target
        && let Ok(mut target_ent) = world.get_entity_mut(target)
    {
        target_ent.despawn_related_entities::<R::RelationshipTarget>(rows);
    }
    for entity in rows.drain(..) {
        if let Ok(ent) = world.get_entity_mut(entity) {
            ent.despawn();
        }
    }
}

/// Default update mode for [`SceneDiffHandler`]: despawns and respawns updated rows from the
/// scene template.
#[doc(hidden)]
pub struct RespawnOnUpdate;

/// In-place update wrapper for [`SceneDiffHandler`], created by [`SceneDiffHandler::with_update`]
/// or [`ApplyDiff::with_update`].
#[doc(hidden)]
pub struct UpdateRow<U>(U);

/// Default [`DiffHandler`] that spawns rows from a [`Scene`] template.
///
/// By default, the template closure runs for inserted rows, on a full reset, and for rows whose
/// item content changed: an updated row is despawned, then respawned from the template, so rows
/// always match what the template produces for the current item. Per-row state (focus, hover,
/// animations, components added after spawn) is lost for updated rows. Moved and unchanged rows
/// keep their entity and state.
///
/// Chain [`with_update`](Self::with_update) to update existing rows in place when their item's
/// content changes, or implement a custom [`DiffHandler`] if you need custom move or removal logic.
pub struct SceneDiffHandler<F, S, U = RespawnOnUpdate> {
    template: F,
    update: U,
    _scene: PhantomData<fn() -> S>,
}

impl<F, S> SceneDiffHandler<F, S> {
    /// Creates a [`SceneDiffHandler`] from a scene template closure.
    pub fn new(template: F) -> Self {
        Self {
            template,
            update: RespawnOnUpdate,
            _scene: PhantomData,
        }
    }

    /// Updates existing rows in place when their item's content changes, instead of despawning and
    /// respawning them from the template.
    ///
    /// [`DiffData<T>`] on the row entity is updated automatically before `update` runs.
    pub fn with_update<U>(self, update: U) -> SceneDiffHandler<F, S, UpdateRow<U>> {
        SceneDiffHandler {
            template: self.template,
            update: UpdateRow(update),
            _scene: PhantomData,
        }
    }
}

fn spawn_scene_row<R, T, S>(world: &mut World, target: Entity, item: &T, scene: S) -> Option<Entity>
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
    if world.get_entity(target).is_err() {
        if let Ok(ent) = world.get_entity_mut(id) {
            ent.despawn();
        }
        return None;
    }
    let Ok(mut ent) = world.get_entity_mut(id) else {
        return None;
    };
    ent.insert((R::from(target), DiffData(item.clone())));
    Some(id)
}

fn apply_scene_diff<T, R, S, F>(
    world: &mut World,
    ctx: &mut DiffContext<'_, T>,
    template: &mut F,
    update: Option<&mut dyn FnMut(&mut EntityWorldMut, &T)>,
) where
    T: DiffItem,
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
    S: Scene,
    F: FnMut(&T) -> S,
{
    let Some(ops) = ctx.ops else {
        // Full reset: batch-despawn previous rows, spawn fresh rows, and splice after anchor.
        let old_target = ctx
            .rows
            .iter()
            .find_map(|&row| world.get::<R>(row).map(Relationship::get))
            .or(Some(ctx.target));
        despawn_slot_rows::<R>(world, old_target, ctx.rows);
        ctx.rows.reserve(ctx.items.len());
        for item in ctx.items {
            if world.get_entity(ctx.target).is_err() {
                break;
            }
            if let Some(entity) =
                spawn_scene_row::<R, T, S>(world, ctx.target, item, template(item))
            {
                ctx.rows.push(entity);
            }
        }
        splice_after_anchor::<R>(world, ctx.target, ctx.anchor, ctx.rows);
        return;
    };

    if ops.is_empty() {
        return;
    }

    // Structural pass:
    // 1. Collect removed rows, place moved rows, and mark inserted slots for spawning.
    let old_rows = core::mem::take(ctx.rows);
    let mut old: Vec<Option<Entity>> = old_rows.into_iter().map(Some).collect();
    let mut next: Vec<Option<Entity>> = vec![None; ctx.items.len()];
    let mut needs_spawn = vec![false; ctx.items.len()];
    let mut to_despawn: Vec<Entity> = Vec::new();

    for &op in ops {
        match op {
            DiffOp::Remove { old_index } => to_despawn.extend(old[old_index].take()),
            DiffOp::Move {
                old_index,
                new_index,
            } => next[new_index] = old[old_index].take(),
            DiffOp::Insert { new_index } => needs_spawn[new_index] = true,
            DiffOp::Update { .. } => {}
        }
    }

    // 2. Rows that neither moved nor were removed (the LIS survivors) keep their relative
    //    order and fill the remaining slots.
    let mut unmoved = old.into_iter().flatten();
    for (entry, &spawn) in next.iter_mut().zip(&needs_spawn) {
        if entry.is_none() && !spawn {
            *entry = unmoved.next();
        }
    }

    // 3. When no in-place updater is configured, updated rows are respawned: queue the row now
    //    sitting at its new index for despawn and mark the slot for spawning.
    if update.is_none() {
        for &op in ops {
            if let DiffOp::Update { new_index } = op {
                to_despawn.extend(next[new_index].take());
                needs_spawn[new_index] = true;
            }
        }
    }

    // 4. Despawn removed (and, without an updater, updated) rows before spawning replacements,
    //    so observers never see two rows for the same item at once.
    let despawn_target = to_despawn
        .iter()
        .find_map(|&row| world.get::<R>(row).map(Relationship::get))
        .or(Some(ctx.target));
    despawn_slot_rows::<R>(world, despawn_target, &mut to_despawn);

    // 5. Spawn inserted (and, without an updater, updated) rows from the template.
    for (index, entry) in next.iter_mut().enumerate() {
        if needs_spawn[index] {
            if world.get_entity(ctx.target).is_err() {
                break;
            }
            let item = &ctx.items[index];
            *entry = spawn_scene_row::<R, T, S>(world, ctx.target, item, template(item));
        }
    }

    // 6. Run the in-place updater before flattening `next`, so `new_index` aligns with `ctx.items`.
    if let Some(update_fn) = update {
        for &op in ops {
            if let DiffOp::Update { new_index } = op
                && let Some(entity) = next[new_index]
                && let Ok(mut ent) = world.get_entity_mut(entity)
            {
                let item = &ctx.items[new_index];
                if let Some(mut data) = ent.get_mut::<DiffData<T>>() {
                    data.set(item.clone());
                } else {
                    ent.insert(DiffData::new(item.clone()));
                }
                update_fn(&mut ent, item);
            }
        }
    }

    // 7. Splice rows into place after the anchor.
    *ctx.rows = next.into_iter().flatten().collect();
    splice_after_anchor::<R>(world, ctx.target, ctx.anchor, ctx.rows);
}

impl<T, R, S, F> DiffHandler<T, R> for SceneDiffHandler<F, S, RespawnOnUpdate>
where
    T: DiffItem,
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
    S: Scene,
    F: FnMut(&T) -> S + Send + Sync + 'static,
{
    fn apply(&mut self, world: &mut World, ctx: &mut DiffContext<'_, T>) {
        apply_scene_diff::<T, R, S, F>(world, ctx, &mut self.template, None);
    }
}

impl<T, R, S, F, U> DiffHandler<T, R> for SceneDiffHandler<F, S, UpdateRow<U>>
where
    T: DiffItem,
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
    S: Scene,
    F: FnMut(&T) -> S + Send + Sync + 'static,
    U: FnMut(&mut EntityWorldMut, &T) + Send + Sync + 'static,
{
    fn apply(&mut self, world: &mut World, ctx: &mut DiffContext<'_, T>) {
        apply_scene_diff::<T, R, S, F>(world, ctx, &mut self.template, Some(&mut self.update.0));
    }
}

/// Stores the current data item on each row entity managed by [`SceneDiffHandler`] (or a custom
/// [`DiffHandler`]).
///
/// Custom [`DiffHandler`]s can update it in place with [`DiffData::set`] so systems watching
/// `Changed<DiffData<T>>` can update row visuals without losing local state.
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

/// `DiffFeed<T>` stores the last published snapshot for a diff pipeline and a monotonic revision
/// counter. Each [`DiffSlot`] tracks its own last-applied snapshot and computes its diff against
/// the feed, so skipped revisions, feed switches, and external row despawns stay incremental.
///
/// Lives on a headless feed entity — either the entity owned by [`DefaultDiffFeed<M, T>`] for
/// [`run_diff`], or any dynamically spawned entity passed to [`run_diff_feed`].
#[derive(Component, Debug)]
pub struct DiffFeed<T> {
    items: Arc<Vec<T>>,
    revision: u64,
}

impl<T> Default for DiffFeed<T> {
    fn default() -> Self {
        Self {
            items: Arc::new(Vec::new()),
            revision: 0,
        }
    }
}

impl<T> DiffFeed<T> {
    /// Returns the latest published item slice.
    pub fn items(&self) -> &[T] {
        &self.items
    }

    /// Returns the monotonic revision number incremented whenever `items` changes.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

impl<T: DiffItem> DiffFeed<T> {
    /// Compares `items` against the current snapshot and, if anything changed, stores them as the
    /// next revision. Returns `true` if a new revision was published.
    ///
    /// [`run_diff`] and [`run_diff_feed`] call this for you. Call it directly to publish from code
    /// that is not a pipeline, such as an exclusive system that only recomputes its items now and
    /// then. Calling it through [`Mut`] marks the feed changed even when nothing was published;
    /// that only costs [`apply_diff`] a revision check, but [`Mut::bypass_change_detection`]
    /// followed by [`Mut::set_changed`] on `true` avoids it.
    pub fn publish(&mut self, items: Vec<T>) -> bool {
        if self.items.len() == items.len()
            && self
                .items
                .iter()
                .zip(&items)
                .all(|(old, new)| old.id() == new.id() && old.content_eq(new))
        {
            return false;
        }
        self.items = Arc::new(items);
        self.revision += 1;
        true
    }
}

/// Resource holding the entity of the default [`DiffFeed<T>`] used by [`run_diff`] and
/// [`apply_diff`] (for slots marked with `M` that do not have an explicit [`DiffSource`]).
///
/// Initialized automatically via [`FromWorld`] when [`run_diff`] is initialized, guaranteeing at
/// most one default feed entity per `(M, T)` pair so unrelated lists of the same item type `T`
/// stay isolated.
#[derive(Resource, Debug, Clone, Copy)]
pub struct DefaultDiffFeed<M: Component, T: DiffItem>(Entity, PhantomData<fn() -> (M, T)>);

impl<M: Component, T: DiffItem> DefaultDiffFeed<M, T> {
    /// Returns the entity carrying the default [`DiffFeed<T>`].
    pub fn entity(&self) -> Entity {
        self.0
    }
}

impl<M: Component, T: DiffItem> FromWorld for DefaultDiffFeed<M, T> {
    fn from_world(world: &mut World) -> Self {
        let entity = world.spawn(DiffFeed::<T>::default()).id();
        Self(entity, PhantomData)
    }
}

// ZST we use to lazy-initialize a DefaultDiffFeed<M, T> inside a query.
struct InitDefaultDiffFeed<M: Component, T: DiffItem>(PhantomData<fn() -> (M, T)>);

impl<M: Component, T: DiffItem> FromWorld for InitDefaultDiffFeed<M, T> {
    fn from_world(world: &mut World) -> Self {
        world.init_resource::<DefaultDiffFeed<M, T>>();
        Self(PhantomData)
    }
}

/// Optional relationship on a [`DiffSlot`] entity subscribing it to a specific [`DiffFeed<T>`]
/// entity. When absent, [`apply_diff`] subscribes the slot to [`DefaultDiffFeed<M, T>`].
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
    /// The slice is valid until the next call to an [`apply_diff`] system.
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

/// Component on a [`DiffSlot`] anchor storing the last item snapshot reconciled for that
/// slot. Kept separate from [`DiffSlot<R>`] so [`DiffSlot`] remains untyped over `T`.
#[derive(Component)]
pub(super) struct SlotSnapshot<T>(pub(super) Arc<Vec<T>>);

fn cleanup_diff_slot<R: Relationship>(mut world: DeferredWorld, context: HookContext) {
    let target = world.get::<R>(context.entity).map(Relationship::get);
    let Some(mut slot) = world.get_mut::<DiffSlot<R>>(context.entity) else {
        return;
    };
    let slot = slot.bypass_change_detection();
    if slot.rows.is_empty() {
        return;
    }
    let mut rows = core::mem::take(&mut slot.rows);
    let target = target.or(slot.last_target);
    world.commands().queue(move |world: &mut World| {
        despawn_slot_rows::<R>(world, target, &mut rows);
    });
}

/// `DiffOp` represents an entry in the edit script produced by [`calculate_diff`].
/// Every `old_index` refers to the old slice of entities before the edit.
/// Every `new_index` refers to the new slice of entities after the edit.
///
/// To apply an edit script in a custom [`DiffHandler`]:
///
/// 1. [`Remove`](Self::Remove) removes the old row at `old_index`.
/// 2. [`Move`](Self::Move) relocates the old row at `old_index` to `new_index`.
/// 3. [`Insert`](Self::Insert) marks `new_index` to spawn a new row from `items[new_index]`.
/// 4. Any old row with neither a `Remove` nor a `Move` (the longest increasing subsequence
///    survivors) keeps its relative order and fills the remaining unclaimed slots in the new list
///    from left to right.
/// 5. [`Update`](Self::Update) targets the surviving row occupying `new_index` after structural
///    placement (so a moved item whose content also changed receives both `Move` and `Update`).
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

fn publish_into_feed<T: DiffItem>(feed: &mut Mut<DiffFeed<T>>, new_items: Vec<T>) {
    if feed.bypass_change_detection().publish(new_items) {
        feed.set_changed();
    }
}

/// `run_diff` is a pipeable system that diffs incoming `Vec<T>` snapshots and publishes them to
/// the [`DefaultDiffFeed<M, T>`] entity.
pub fn run_diff<M, T>() -> impl System<In = In<Vec<T>>, Out = ()>
where
    M: Component,
    T: DiffItem,
{
    IntoSystem::into_system(
        move |In(new_items): In<Vec<T>>,
              _init: Local<InitDefaultDiffFeed<M, T>>,
              default_feed: Res<DefaultDiffFeed<M, T>>,
              mut feeds: Query<&mut DiffFeed<T>>| {
            if let Ok(mut feed) = feeds.get_mut(default_feed.entity()) {
                publish_into_feed(&mut feed, new_items);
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

/// Marker type used by [`ApplyDiff`] before a scene template or handler is configured.
#[doc(hidden)]
pub struct NoDiffHandler;

/// Marker type for [`ApplyDiff`]'s [`SystemParamFunction`] implementation.
#[doc(hidden)]
pub struct ApplyDiffMarker;

/// Builder and [`System`] producer returned by [`apply_diff`].
///
/// Configure with [`with_scene`](Self::with_scene) or [`with_handler`](Self::with_handler), and
/// optionally [`with_related`](Self::with_related) to reconcile a [`Relationship`] other than
/// [`ChildOf`], then pass directly to `App::add_systems`, `World::register_system`, `.run_if(...)`,
/// `.chain()`, etc.
pub struct ApplyDiff<M, T = (), H = NoDiffHandler, R = ChildOf> {
    handler: H,
    _marker: PhantomData<fn() -> (M, T, R)>,
}

/// Starts an [`ApplyDiff`] builder that watches [`DiffFeed<T>`] and reconciles [`DiffSlot`]
/// entities marked with `M`.
///
/// Slots with a [`DiffSource`] read that feed; otherwise they read [`DefaultDiffFeed<M, T>`].
///
/// Chain [`ApplyDiff::with_scene`] (optionally followed by [`ApplyDiff::with_update`]) or
/// [`ApplyDiff::with_handler`], and [`ApplyDiff::with_related`] for relationships other than
/// [`ChildOf`]:
///
/// ```ignore
/// app.add_systems(PostUpdate, apply_diff::<MySlot>().with_scene(my_row));
/// app.add_systems(PostUpdate, apply_diff::<MySlot>().with_scene(my_row).with_update(update_row));
/// app.add_systems(PostUpdate, apply_diff::<MySlot>().with_related::<MemberOf>().with_scene(my_row));
/// app.add_systems(PostUpdate, apply_diff::<MySlot>().with_handler(MyHandler));
/// ```
pub fn apply_diff<M: Component>() -> ApplyDiff<M> {
    ApplyDiff {
        handler: NoDiffHandler,
        _marker: PhantomData,
    }
}

impl<M: Component, T, H, R: Relationship> ApplyDiff<M, T, H, R> {
    /// Targets [`DiffSlot<R2>`] anchors for a custom [`Relationship`] `R2` instead of [`ChildOf`].
    pub fn with_related<R2: Relationship>(self) -> ApplyDiff<M, T, H, R2> {
        ApplyDiff {
            handler: self.handler,
            _marker: PhantomData,
        }
    }
}

impl<M: Component, R: Relationship> ApplyDiff<M, (), NoDiffHandler, R> {
    /// Reconciles slots using a [`Scene`] template via [`SceneDiffHandler`].
    ///
    /// Inserted rows are spawned from `template`. By default, a row whose item content changed is
    /// despawned and respawned from `template`; chain [`ApplyDiff::with_update`] to update
    /// existing rows in place instead. Moved and unchanged rows keep their entity. Use
    /// [`with_handler`](Self::with_handler) for custom move or removal behavior, or for
    /// scene-less spawning.
    ///
    /// Requires `ScenePlugin` and `AssetPlugin` (included in `DefaultPlugins`).
    pub fn with_scene<T, S, F>(self, template: F) -> ApplyDiff<M, T, SceneDiffHandler<F, S>, R>
    where
        T: DiffItem,
        S: Scene,
        F: FnMut(&T) -> S + Send + Sync + 'static,
    {
        ApplyDiff {
            handler: SceneDiffHandler::new(template),
            _marker: PhantomData,
        }
    }

    /// Reconciles slots using a custom [`DiffHandler`].
    pub fn with_handler<T, H>(self, handler: H) -> ApplyDiff<M, T, H, R>
    where
        T: DiffItem,
    {
        ApplyDiff {
            handler,
            _marker: PhantomData,
        }
    }
}

impl<M, T, F, S, R> ApplyDiff<M, T, SceneDiffHandler<F, S, RespawnOnUpdate>, R>
where
    M: Component,
    T: DiffItem,
    R: Relationship,
{
    /// Updates existing rows in place when their item's content changes, instead of despawning
    /// and respawning them from the scene template.
    ///
    /// [`DiffData<T>`] on the row entity is updated automatically before `update` runs, so rows
    /// keep their entity and local state (hover, focus, animations, child entities).
    pub fn with_update<U>(
        self,
        update: U,
    ) -> ApplyDiff<M, T, SceneDiffHandler<F, S, UpdateRow<U>>, R>
    where
        U: FnMut(&mut EntityWorldMut, &T) + Send + Sync + 'static,
    {
        ApplyDiff {
            handler: self.handler.with_update(update),
            _marker: PhantomData,
        }
    }
}

impl<M, T, H, R> SystemParamFunction<ApplyDiffMarker> for ApplyDiff<M, T, H, R>
where
    M: Component,
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
    T: DiffItem,
    H: DiffHandler<T, R>,
{
    type In = ();
    type Out = ();
    type Param = (
        &'static mut World,
        &'static mut SystemState<(
            Query<'static, 'static, Ref<'static, DiffFeed<T>>>,
            Option<Res<'static, DefaultDiffFeed<M, T>>>,
            Query<
                'static,
                'static,
                (
                    Entity,
                    Ref<'static, DiffSlot<R>>,
                    Option<Ref<'static, DiffSource>>,
                    Option<Ref<'static, R>>,
                ),
                With<M>,
            >,
        )>,
    );

    fn run(&mut self, _input: (), (world, state): SystemParamItem<Self::Param>) {
        let Ok((feeds_q, default_feed_res, all_slots_q)) = state.get_mut(world) else {
            return;
        };

        let default_feed = default_feed_res.as_deref().map(DefaultDiffFeed::entity);
        let mut anchors: Vec<(Entity, bool)> = Vec::new();
        let mut maybe_detach: Vec<(Entity, bool)> = Vec::new();

        for (entity, slot, source, rel) in &all_slots_q {
            let has_state = slot.initialized || !slot.rows.is_empty();
            let rel_changed = rel.as_ref().is_some_and(DetectChanges::is_changed);

            if rel.is_none() {
                if has_state {
                    maybe_detach.push((entity, false));
                } else if slot.is_changed() {
                    anchors.push((entity, false));
                }
                continue;
            }

            let meta_changed = slot.is_changed()
                || rel_changed
                || source.as_ref().is_some_and(DetectChanges::is_changed);
            let active_feed = source
                .as_deref()
                .map(|s| s.0)
                .or(default_feed)
                .and_then(|f| feeds_q.get(f).ok().map(|feed| (f, feed.revision)));

            let Some((feed_entity, revision)) = active_feed else {
                if has_state {
                    maybe_detach.push((entity, rel_changed));
                } else if meta_changed {
                    anchors.push((entity, rel_changed));
                }
                continue;
            };

            let feed_out_of_sync =
                !slot.initialized || slot.feed_cursor != Some((feed_entity, revision));
            if meta_changed || feed_out_of_sync {
                anchors.push((entity, rel_changed));
            }
        }

        // Only detach slots that were populated by this item type `T`.
        anchors.extend(
            maybe_detach
                .into_iter()
                .filter(|&(entity, _)| world.get::<SlotSnapshot<T>>(entity).is_some()),
        );

        if anchors.is_empty() {
            return;
        }

        // Advance the world change tick past `state`'s `last_run` so any nested slots,
        // feeds, or relationships spawned/mutated by handlers or observers during
        // reconciliation are detected on the next frame.
        world.increment_change_tick();
        reconcile_anchors::<R, T>(world, &anchors, default_feed, &mut self.handler);
    }
}

#[cfg(test)]
mod tests;
