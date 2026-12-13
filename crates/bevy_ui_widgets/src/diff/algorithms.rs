//! Diffing and reconciliation algorithms.
//!
//! Currently, [`calculate_diff`] uses keyed reconciliation with common prefix/suffix trim and LIS
//! minimal moves, and the internal reconciliation algorithm applies edit scripts to [`DiffSlot`]
//! anchors while preserving sibling order and [`DiffRetained`] rows.
use alloc::{boxed::Box, vec, vec::Vec};
use bevy_ecs::{
    entity::EntityHashMap,
    prelude::*,
    relationship::{
        OrderedRelationshipSourceCollection, Relationship, RelationshipSourceCollection,
        RelationshipTarget,
    },
    world::CommandQueue,
};
use bevy_log::warn_once;
use bevy_platform::collections::HashMap;

use super::{
    DiffData, DiffFeed, DiffHandler, DiffItem, DiffOp, DiffPlan, DiffRetained, DiffSlot,
    DiffSource, RemoveAction, UpdateAction,
};

#[cfg(debug_assertions)]
fn assert_unique_ids<T: DiffItem>(label: &str, items: &[T]) {
    if items.len() <= 1 {
        return;
    }
    let mut seen: HashMap<&T::Id, usize> = HashMap::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        if let Some(first) = seen.insert(item.id(), index) {
            panic!(
                "duplicate DiffItem::Id in `{label}` slice at indices {first} and {index}; \
                 every item in a diff input must have a unique Id"
            );
        }
    }
}

/// `calculate_diff` runs several passes to generate a list of operations from an old and new
/// list of [`DiffItem`]:
///
/// 1. Checks the prefix and suffix for common items.
/// 2. Computes removals/insertions/updates on the middle slice using keyed diff.
/// 3. Uses the longest increasing subsequence algorithm on surviving old indices to minimize `Move`
///    operations.
///
/// `DiffItem::Id` must be unique across each input slice. Debug builds assert uniqueness across
/// both `old` and `new`; release builds emit `warn_once!` on duplicate `old` middle-slice IDs
/// and prevent duplicate `new` IDs from matching the same old row twice.
pub fn calculate_diff<T: DiffItem>(old: &[T], new: &[T]) -> Vec<DiffOp> {
    #[cfg(debug_assertions)]
    {
        assert_unique_ids("old", old);
        assert_unique_ids("new", new);
    }

    let mut ops = Vec::new();

    // Stage 1: Trim common prefix and suffix.
    let mut start = 0;
    let min_len = old.len().min(new.len());
    while start < min_len && old[start].id() == new[start].id() {
        if !old[start].content_eq(&new[start]) {
            ops.push(DiffOp::Update { new_index: start });
        }
        start += 1;
    }

    let mut old_end = old.len();
    let mut new_end = new.len();
    while old_end > start && new_end > start && old[old_end - 1].id() == new[new_end - 1].id() {
        old_end -= 1;
        new_end -= 1;
        if !old[old_end].content_eq(&new[new_end]) {
            ops.push(DiffOp::Update { new_index: new_end });
        }
    }

    // Stage 2: Reconcile the remaining middle slice.
    match (old_end - start, new_end - start) {
        (0, 0) => {}
        (0, _) => {
            ops.extend((start..new_end).map(|new_index| DiffOp::Insert { new_index }));
        }
        (_, 0) => {
            ops.extend((start..old_end).map(|old_index| DiffOp::Remove { old_index }));
        }
        (old_mid_len, new_mid_len) => {
            // Stage 3: Index old middle items by ID for O(1) lookup.
            let mut old_index_by_id: HashMap<&T::Id, usize> = HashMap::with_capacity(old_mid_len);
            for (offset, item) in old[start..old_end].iter().enumerate() {
                if old_index_by_id.insert(item.id(), start + offset).is_some() {
                    warn_once!(
                        "duplicate DiffItem::Id detected in `old` diff slice; \
                         every item in a diff input must have a unique Id"
                    );
                }
            }

            // Stage 4: Walk new middle items, pairing survivors and emitting Inserts/Updates.
            // Track `surviving_old` in a dense Vec<bool> rather than draining `old_index_by_id`
            // because Remove ops are emitted in ascending `old_index` order.
            let mut survivors: Vec<(usize, usize)> =
                Vec::with_capacity(new_mid_len.min(old_mid_len));
            let mut surviving_old = vec![false; old_mid_len];
            let mut survivors_sorted = true;
            let mut prev_old_idx = 0;

            for (offset, item) in new[start..new_end].iter().enumerate() {
                let new_idx = start + offset;
                // `remove` instead of `get` guards release builds against duplicate IDs in `new`:
                // only the first occurrence matches an old entity, preventing double-matching.
                match old_index_by_id.remove(item.id()) {
                    Some(old_idx) => {
                        surviving_old[old_idx - start] = true;
                        if !survivors.is_empty() && old_idx < prev_old_idx {
                            survivors_sorted = false;
                        }
                        prev_old_idx = old_idx;
                        survivors.push((old_idx, new_idx));
                        if !old[old_idx].content_eq(item) {
                            ops.push(DiffOp::Update { new_index: new_idx });
                        }
                    }
                    None => ops.push(DiffOp::Insert { new_index: new_idx }),
                }
            }

            // Stage 5: Emit Removes, then compute LIS only if survivors changed relative order.
            ops.extend(
                surviving_old
                    .iter()
                    .enumerate()
                    .filter(|&(_, &survived)| !survived)
                    .map(|(offset, _)| DiffOp::Remove {
                        old_index: start + offset,
                    }),
            );
            if !survivors_sorted {
                let in_lis = longest_increasing_subsequence(&survivors);
                ops.extend(survivors.iter().zip(in_lis).filter(|&(_, keep)| !keep).map(
                    |(&(old_index, new_index), _)| DiffOp::Move {
                        old_index,
                        new_index,
                    },
                ));
            }
        }
    }

    ops
}

/// Computes the Longest Increasing Subsequence (LIS) over `survivors` (ordered by `new_index`,
/// compared by `old_index`) using O(N log N) patience sorting.
///
/// Returns `in_lis` where `in_lis[i]` is `true` if `survivors[i]` belongs to the LIS and can stay
/// in place without a [`DiffOp::Move`].
fn longest_increasing_subsequence(survivors: &[(usize, usize)]) -> Vec<bool> {
    const NO_PREV: usize = usize::MAX;

    let mut in_lis = vec![false; survivors.len()];
    if survivors.is_empty() {
        return in_lis;
    }

    // `tails[k]` = index into `survivors` of the smallest `old_idx`
    // that ends an increasing subsequence of length `k + 1`.
    let mut tails: Vec<usize> = Vec::new();
    // `prev[i]` = previous survivor index in the LIS ending at `i` (`NO_PREV` if none).
    let mut prev: Vec<usize> = vec![NO_PREV; survivors.len()];

    for (i, &(old_idx, _)) in survivors.iter().enumerate() {
        // Binary-search for the first tail whose `old_idx >= current old_idx`.
        let pos = tails.partition_point(|&t| survivors[t].0 < old_idx);
        if pos > 0 {
            prev[i] = tails[pos - 1];
        }
        match tails.get_mut(pos) {
            Some(slot) => *slot = i,
            None => tails.push(i),
        }
    }

    // Backtrack from the end of the longest subsequence.
    let mut cur = tails.last().copied().unwrap_or(NO_PREV);
    while cur != NO_PREV {
        in_lis[cur] = true;
        cur = prev[cur];
    }

    in_lis
}

struct ReconcilePlan {
    target: Entity,
    feed_entity: Entity,
    feed_revision: u64,
    feed_prev_len: usize,
    initialized: bool,
    feed_cursor: Option<(Entity, u64)>,
    last_target: Option<Entity>,
    reparented: bool,
    rel_changed: bool,
    feed_unchanged: bool,
    all_rows_alive: bool,
}

enum SlotAction {
    Skip,
    Detach,
    ReparentOnly {
        target: Entity,
        last_target: Option<Entity>,
    },
    Reconcile(ReconcilePlan),
}

enum EditPlan<'a> {
    Incremental(&'a [DiffOp]),
    FullReset,
}

/// Reconciles candidate `(anchor, rel_changed)` slots against their subscribed [`DiffFeed<T>`]
/// (or `default_feed`) using a type-erased [`DiffHandler<T>`].
///
/// Kept independent of slot/feed marker types (`M`, `P`) and handler type (`H`) to minimize
/// monomorphization.
pub(super) fn reconcile_anchors<R, T>(
    world: &mut World,
    anchors: &[(Entity, bool)],
    default_feed: Option<Entity>,
    handler: &mut dyn DiffHandler<T>,
) where
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
    T: DiffItem,
{
    for &(anchor, rel_changed) in anchors {
        match classify_slot::<R, T>(world, anchor, rel_changed, default_feed) {
            SlotAction::Skip => {}
            SlotAction::Detach => {
                detach_slot::<R, T>(world, anchor, handler);
            }
            SlotAction::ReparentOnly {
                target,
                last_target,
            } => {
                reparent_only_slot::<R>(world, anchor, target, last_target);
            }
            SlotAction::Reconcile(plan) => {
                reconcile_slot::<R, T>(world, anchor, plan, handler);
            }
        }
    }
}

fn classify_slot<R, T>(
    world: &World,
    anchor: Entity,
    rel_changed: bool,
    default_feed: Option<Entity>,
) -> SlotAction
where
    R: Relationship,
    T: DiffItem,
{
    let Some(slot) = world.get::<DiffSlot<R>>(anchor) else {
        return SlotAction::Skip;
    };
    // Read `R` and `DiffSource` fresh per anchor so mutations from an earlier anchor's
    // `queue.apply(world)` are reflected here.
    let target_opt = world.get::<R>(anchor).map(Relationship::get);
    let source_opt = world.get::<DiffSource>(anchor).map(|s| s.0);

    let reparent_if_needed = |target: Entity| {
        let reparented = slot.last_target.is_some_and(|prev| prev != target);
        let has_managed = !slot.rows.is_empty()
            || world
                .get::<DiffRetained>(anchor)
                .is_some_and(|r| !r.rows.is_empty());
        if (reparented || rel_changed) && has_managed {
            SlotAction::ReparentOnly {
                target,
                last_target: slot.last_target,
            }
        } else {
            SlotAction::Skip
        }
    };

    match (target_opt, source_opt.or(default_feed)) {
        (None, _) => SlotAction::Detach,
        (Some(target), None) => reparent_if_needed(target),
        (Some(target), Some(feed_entity)) => match world.get::<DiffFeed<T>>(feed_entity) {
            None => {
                warn_once!(
                    "DiffSource entity {feed_entity} on DiffSlot {anchor} does not have a matching DiffFeed."
                );
                reparent_if_needed(target)
            }
            Some(feed) => {
                let all_rows_alive = slot.rows.iter().all(|e| world.get_entity(e).is_ok());
                let reparented = slot.last_target.is_some_and(|prev| prev != target);
                let feed_unchanged = slot.feed_cursor == Some((feed_entity, feed.revision));
                if slot.initialized
                    && all_rows_alive
                    && !reparented
                    && !rel_changed
                    && feed_unchanged
                {
                    SlotAction::Skip
                } else {
                    SlotAction::Reconcile(ReconcilePlan {
                        target,
                        feed_entity,
                        feed_revision: feed.revision,
                        feed_prev_len: feed.prev_len,
                        initialized: slot.initialized,
                        feed_cursor: slot.feed_cursor,
                        last_target: slot.last_target,
                        reparented,
                        rel_changed,
                        feed_unchanged,
                        all_rows_alive,
                    })
                }
            }
        },
    }
}

fn reparent_only_slot<R>(
    world: &mut World,
    anchor: Entity,
    target: Entity,
    last_target: Option<Entity>,
) where
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
{
    let mut rows = world
        .get_mut::<DiffSlot<R>>(anchor)
        .map(|mut s| core::mem::take(&mut s.bypass_change_detection().rows))
        .unwrap_or_default();
    let mut retained = world
        .get_mut::<DiffRetained>(anchor)
        .map(|mut r| core::mem::take(&mut r.rows))
        .unwrap_or_default();

    remap_dead_row_anchors(world, &rows, &mut retained);
    rows.retain(|&e| world.get_entity(e).is_ok());
    retained.retain(|&(e, _)| {
        world
            .get::<R>(e)
            .is_some_and(|r| r.get() == target || Some(r.get()) == last_target)
    });

    let mut queue = CommandQueue::default();
    {
        let mut commands = Commands::new(&mut queue, world);
        for e in rows.iter().chain(retained.iter().map(|&(e, _)| e)) {
            if world.get::<R>(e).is_none_or(|r| r.get() != target) {
                commands.entity(e).try_insert(R::from(target));
            }
        }
        splice_after_anchor::<R>(&mut commands, target, anchor, &rows, &retained);
    }

    if let Some(mut slot_comp) = world.get_mut::<DiffSlot<R>>(anchor) {
        let slot = slot_comp.bypass_change_detection();
        slot.rows = rows;
        slot.last_target = Some(target);
    }
    write_retained(world, anchor, retained);
    queue.apply(world);
}

fn remap_dead_row_anchors(
    world: &World,
    rows: &[Entity],
    retained: &mut [(Entity, Option<Entity>)],
) {
    if retained.is_empty() {
        return;
    }
    let mut next_alive_for_dead: EntityHashMap<Option<Entity>> = EntityHashMap::default();
    let mut next_alive: Option<Entity> = None;
    for &e in rows.iter().rev() {
        if world.get_entity(e).is_ok() {
            next_alive = Some(e);
        } else {
            next_alive_for_dead.insert(e, next_alive);
        }
    }
    if next_alive_for_dead.is_empty() {
        return;
    }
    for (_, before_row) in retained {
        if let Some(anchor_row) = *before_row
            && let Some(&remapped) = next_alive_for_dead.get(&anchor_row)
        {
            *before_row = remapped;
        }
    }
}

fn detach_slot<R, T>(world: &mut World, anchor: Entity, handler: &mut dyn DiffHandler<T>)
where
    R: Relationship,
    T: DiffItem,
{
    let has_rows = world
        .get::<DiffSlot<R>>(anchor)
        .is_some_and(|s| s.initialized || !s.rows.is_empty());
    let has_retained = world
        .get::<DiffRetained>(anchor)
        .is_some_and(|r| !r.rows.is_empty());
    if !has_rows && !has_retained {
        warn_once!(
            "DiffSlot entity {anchor} has no relationship target; \
             relate DiffSlot to the target container."
        );
        return;
    }

    // Use `bypass_change_detection()` on internal DiffSlot writes so we don't re-trigger
    // `Changed<DiffSlot<R>>` on the next frame (SystemState::get_mut advances world tick).
    let mut rows = world
        .get_mut::<DiffSlot<R>>(anchor)
        .map(|mut s| core::mem::take(&mut s.bypass_change_detection().rows))
        .unwrap_or_default();
    let mut retained = world
        .get_mut::<DiffRetained>(anchor)
        .map(|mut r| core::mem::take(&mut r.rows))
        .unwrap_or_default();
    for (_, before_row) in &mut retained {
        *before_row = None;
    }

    let mut queue = CommandQueue::default();
    {
        let mut commands = Commands::new(&mut queue, world);
        for e in rows.drain(..) {
            if handler.remove(e, world, &mut commands) == RemoveAction::Retain {
                retained.push((e, None));
            }
        }
    }

    let keep_last_target = !retained.is_empty();
    if let Some(mut slot_comp) = world.get_mut::<DiffSlot<R>>(anchor) {
        let slot = slot_comp.bypass_change_detection();
        slot.initialized = false;
        slot.rows = rows;
        slot.feed_cursor = None;
        if !keep_last_target {
            slot.last_target = None;
        }
    }
    write_retained(world, anchor, retained);
    queue.apply(world);

    let needs_prune = world
        .get::<DiffRetained>(anchor)
        .is_some_and(|r| r.rows.iter().any(|&(e, _)| world.get_entity(e).is_err()));
    if needs_prune {
        let mut pruned = world
            .get_mut::<DiffRetained>(anchor)
            .map(|mut r| core::mem::take(&mut r.rows))
            .unwrap_or_default();
        pruned.retain(|&(e, _)| world.get_entity(e).is_ok());
        if pruned.is_empty()
            && let Some(mut slot_comp) = world.get_mut::<DiffSlot<R>>(anchor)
        {
            slot_comp.bypass_change_detection().last_target = None;
        }
        write_retained(world, anchor, pruned);
    }
}

fn reconcile_slot<R, T>(
    world: &mut World,
    anchor: Entity,
    mut plan: ReconcilePlan,
    handler: &mut dyn DiffHandler<T>,
) where
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
    T: DiffItem,
{
    let target = plan.target;

    // Stage 1: Take current rows & retained rows out of the anchor and prune dead entries.
    // Bypass change detection so internal reconciliation never re-triggers `Changed<DiffSlot<R>>`.
    let mut rows = world
        .get_mut::<DiffSlot<R>>(anchor)
        .map(|mut s| core::mem::take(&mut s.bypass_change_detection().rows))
        .unwrap_or_default();
    let mut retained = world
        .get_mut::<DiffRetained>(anchor)
        .map(|mut r| core::mem::take(&mut r.rows))
        .unwrap_or_default();
    if !plan.all_rows_alive {
        remap_dead_row_anchors(world, &rows, &mut retained);
        rows.retain(|&e| world.get_entity(e).is_ok());
    }
    if !retained.is_empty() {
        retained.retain(|&(e, _)| {
            world
                .get::<R>(e)
                .is_some_and(|r| r.get() == target || Some(r.get()) == plan.last_target)
        });
    }

    // Stage 2: Choose between incremental ops (feed plan or fallback re-diff) and full reset.
    let use_feed_ops = plan.initialized
        && plan.all_rows_alive
        && !plan.feed_unchanged
        && rows.len() == plan.feed_prev_len
        && plan.feed_cursor.is_some_and(|(e, r)| {
            e == plan.feed_entity && r.checked_add(1) == Some(plan.feed_revision)
        });

    // Stage 3: Apply the chosen edit plan via `DiffHandler` and queue sibling splicing.
    let mut queue = CommandQueue::default();
    let mut in_place_updates: Vec<(Entity, T)> = Vec::new();
    let mut newly_inserted: Vec<Entity> = Vec::new();
    {
        let feed = world.get::<DiffFeed<T>>(plan.feed_entity).unwrap();
        let fallback_ops = if !use_feed_ops
            && plan.initialized
            && !(plan.all_rows_alive && plan.feed_unchanged)
            && !rows.is_empty()
        {
            rows.iter()
                .map(|e| world.get::<DiffData<T>>(e).map(|d| d.0.clone()))
                .collect::<Option<Vec<T>>>()
                .map(|old_items| calculate_diff(&old_items, &feed.items))
        } else {
            None
        };
        let edit_plan = if plan.initialized && plan.all_rows_alive && plan.feed_unchanged {
            EditPlan::Incremental(&[])
        } else if use_feed_ops {
            match &feed.plan {
                DiffPlan::Edit(ops) => EditPlan::Incremental(ops.as_slice()),
                DiffPlan::Unchanged => EditPlan::Incremental(&[]),
            }
        } else if let Some(ops) = fallback_ops.as_deref() {
            EditPlan::Incremental(ops)
        } else {
            EditPlan::FullReset
        };

        let mut commands = Commands::new(&mut queue, world);
        match edit_plan {
            EditPlan::Incremental(ops) => {
                let has_structural_ops = ops.iter().any(|op| !matches!(op, DiffOp::Update { .. }));
                let mut replacements: Vec<(Entity, Entity, bool)> = Vec::new();
                let mut order_changed = false;

                // Fast path: when there are no structural ops (update-only or pure reparent),
                // avoid allocating structural scratch Vecs and update `rows` directly in place.
                let structural_state = if has_structural_ops {
                    let old_rows = core::mem::take(&mut rows);
                    let mut old: Vec<Option<Entity>> = old_rows.iter().map(Some).collect();
                    let mut removed_flags = vec![false; old_rows.len()];
                    let mut newly_retained = vec![false; old_rows.len()];
                    let mut next: Vec<Option<Entity>> = vec![None; feed.items.len()];

                    // Structural pass: Remove, Move, Insert.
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
                                    handler.moved(e, old_index, new_index, world, &mut commands);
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

                    // Place LIS survivors in order into remaining slots.
                    let mut unmoved = old.into_iter().flatten();
                    for entry in &mut next {
                        if entry.is_none() {
                            *entry = unmoved.next();
                        }
                    }
                    rows = next.into_iter().flatten().collect();

                    Some((old_rows, removed_flags, newly_retained))
                } else {
                    None
                };

                // Update pass: run `handler.update` now that `rows[new_index]` holds the entity.
                for &op in ops {
                    if let DiffOp::Update { new_index } = op {
                        let entity = rows[new_index];
                        let new_item = &feed.items[new_index];
                        let action = match world.get::<DiffData<T>>(entity) {
                            Some(data) => {
                                handler.update(entity, &data.0, new_item, world, &mut commands)
                            }
                            None => UpdateAction::Keep,
                        };
                        match action {
                            UpdateAction::Replace(new_entity) if new_entity != entity => {
                                let retain_old = handler.remove(entity, world, &mut commands)
                                    == RemoveAction::Retain;
                                commands
                                    .entity(new_entity)
                                    .try_insert((R::from(target), DiffData(new_item.clone())));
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

                match structural_state {
                    Some((old_rows, removed_flags, newly_retained)) => {
                        retained = remap_retained_rows(
                            &old_rows,
                            &removed_flags,
                            &newly_retained,
                            &replacements,
                            retained,
                        );
                    }
                    None if !replacements.is_empty() => {
                        let rep_map: EntityHashMap<Entity> = replacements
                            .iter()
                            .map(|&(old_e, new_e, _)| (old_e, new_e))
                            .collect();
                        for (_, before_row) in &mut retained {
                            if let Some(old_e) = *before_row
                                && let Some(&new_e) = rep_map.get(&old_e)
                            {
                                *before_row = Some(new_e);
                            }
                        }
                        for &(old_e, new_e, retain_old) in &replacements {
                            if retain_old {
                                retained.push((old_e, Some(new_e)));
                            }
                        }
                    }
                    None => {}
                }

                // On reparenting or re-inserting `R`, re-attach/re-splice rows after `anchor`.
                if plan.reparented {
                    for e in rows.iter().chain(retained.iter().map(|&(e, _)| e)) {
                        if world.get::<R>(e).is_none_or(|r| r.get() != target) {
                            commands.entity(e).try_insert(R::from(target));
                        }
                    }
                    order_changed = true;
                } else if plan.rel_changed {
                    order_changed = true;
                }

                if order_changed {
                    splice_after_anchor::<R>(&mut commands, target, anchor, &rows, &retained);
                }
            }
            EditPlan::FullReset => {
                plan.initialized = true;
                let old_rows = core::mem::take(&mut rows);
                let removed_flags = vec![true; old_rows.len()];
                let mut newly_retained = vec![false; old_rows.len()];
                for (old_index, e) in old_rows.iter().enumerate() {
                    if handler.remove(e, world, &mut commands) == RemoveAction::Retain {
                        newly_retained[old_index] = true;
                    }
                }
                retained =
                    remap_retained_rows(&old_rows, &removed_flags, &newly_retained, &[], retained);
                for item in &feed.items {
                    let e = handler.insert(item, world, &mut commands);
                    commands
                        .entity(e)
                        .try_insert((R::from(target), DiffData(item.clone())));
                    newly_inserted.push(e);
                    rows.push(e);
                }
                if plan.reparented {
                    for &(e, _) in &retained {
                        if world.get::<R>(e).is_none_or(|r| r.get() != target) {
                            commands.entity(e).try_insert(R::from(target));
                        }
                    }
                }
                splice_after_anchor::<R>(&mut commands, target, anchor, &rows, &retained);
            }
        }
    }

    // Stage 4: Apply in-place DiffData updates, write back slot state, and flush commands.
    for (entity, new_item) in in_place_updates {
        if let Some(mut data) = world.get_mut::<DiffData<T>>(entity) {
            data.0 = new_item;
        } else if let Ok(mut ent) = world.get_entity_mut(entity) {
            ent.insert(DiffData(new_item));
        }
    }

    // Write back DiffSlot and DiffRetained before applying queued commands so `on_discard` hooks
    // see the full row lists if a command/observer despawns `anchor`. Bypass change detection on
    // `DiffSlot<R>` so internal state updates don't re-trigger `Changed<DiffSlot<R>>` next frame.
    if let Some(mut slot_comp) = world.get_mut::<DiffSlot<R>>(anchor) {
        let slot = slot_comp.bypass_change_detection();
        slot.initialized = plan.initialized;
        slot.rows = rows;
        slot.feed_cursor = Some((plan.feed_entity, plan.feed_revision));
        slot.last_target = Some(target);
    }
    write_retained(world, anchor, retained);

    queue.apply(world);

    // If `anchor` was despawned or `DiffSlot<R>` was removed during `queue.apply`, despawn any
    // rows that were materialized by later commands in the same queue.
    if world.get::<DiffSlot<R>>(anchor).is_none() {
        for e in newly_inserted {
            if let Ok(ent) = world.get_entity_mut(e) {
                ent.despawn();
            }
        }
        return;
    }

    // Prune any retained rows that were despawned or detached during `queue.apply`, reading
    // immutably first to avoid unnecessary change ticks.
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
        pruned.retain(|&(e, _)| world.get::<R>(e).is_some_and(|rel| rel.get() == target));
        write_retained(world, anchor, pruned);
    }
}

fn write_retained(world: &mut World, anchor: Entity, retained: Vec<(Entity, Option<Entity>)>) {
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

    let replacement_map: EntityHashMap<(Entity, bool)> = replacements
        .iter()
        .map(|&(old_e, new_e, retain)| (old_e, (new_e, retain)))
        .collect();

    let survived_as: Vec<Option<Entity>> = old_rows
        .iter()
        .enumerate()
        .map(|(i, &e)| {
            if removed[i] {
                None
            } else if let Some(&(new_e, _)) = replacement_map.get(&e) {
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
    let mut prev_anchor_order: Vec<Entity> = Vec::new();
    let mut prev_trailing: Vec<Entity> = Vec::new();
    for (ret_e, before_row) in prev_retained {
        match before_row {
            Some(anchor_row) => {
                prev_by_anchor
                    .entry(anchor_row)
                    .or_insert_with(|| {
                        prev_anchor_order.push(anchor_row);
                        Vec::new()
                    })
                    .push(ret_e);
            }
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
        } else if let Some(&(new_e, true)) = replacement_map.get(&old_e) {
            out.push((old_e, Some(new_e)));
        }
    }
    // Emit any remaining orphaned retained rows in deterministic original order.
    for anchor_row in prev_anchor_order {
        if let Some(orphaned) = prev_by_anchor.remove(&anchor_row) {
            for ret_e in orphaned {
                out.push((ret_e, None));
            }
        }
    }
    for ret_e in prev_trailing {
        out.push((ret_e, None));
    }
    out
}

fn build_desired_rows(rows: &[Entity], retained: &[(Entity, Option<Entity>)]) -> Box<[Entity]> {
    if retained.is_empty() {
        return rows.into();
    }
    let mut before_map: EntityHashMap<Vec<Entity>> = EntityHashMap::default();
    let mut anchor_order: Vec<Entity> = Vec::new();
    let mut trailing: Vec<Entity> = Vec::new();
    for &(ret_e, before_row) in retained {
        match before_row {
            Some(anchor_row) => {
                before_map
                    .entry(anchor_row)
                    .or_insert_with(|| {
                        anchor_order.push(anchor_row);
                        Vec::new()
                    })
                    .push(ret_e);
            }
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
    for anchor_row in anchor_order {
        if let Some(leftover) = before_map.remove(&anchor_row) {
            combined.extend(leftover);
        }
    }
    combined.extend(trailing);
    combined.into_boxed_slice()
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
    let desired = build_desired_rows(rows, retained);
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

        // Single pass over `collection`: track which `desired` entities are present while
        // splitting unmanaged siblings into before/after the anchor.
        let mut managed_present: EntityHashMap<bool> = EntityHashMap::with_capacity(desired.len());
        for &row in desired.iter() {
            managed_present.insert(row, false);
        }

        let mut reordered = Vec::with_capacity(collection.len());
        let mut after = Vec::new();
        for (i, child) in collection.iter().enumerate() {
            if let Some(present) = managed_present.get_mut(&child) {
                *present = true;
            } else if i < start {
                reordered.push(child);
            } else {
                after.push(child);
            }
        }
        for &row in desired.iter() {
            if managed_present.remove(&row) == Some(true) {
                reordered.push(row);
            }
        }
        reordered.extend(after);

        if reordered.iter().eq(collection.iter()) {
            return;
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

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct TestItem(u32, u32);

    impl TestItem {
        fn id_only(id: u32) -> Self {
            Self(id, id)
        }
    }

    impl DiffItem for TestItem {
        type Id = u32;
        fn id(&self) -> &Self::Id {
            &self.0
        }
        fn content_eq(&self, other: &Self) -> bool {
            self.1 == other.1
        }
    }

    #[test]
    fn prefix_suffix_updates_and_sorted_survivors_skip_moves() {
        let old = [
            TestItem(1, 10),
            TestItem(2, 20),
            TestItem(3, 30),
            TestItem(4, 40),
        ];
        let new = [
            TestItem(1, 11),
            TestItem(2, 20),
            TestItem(5, 50),
            TestItem(4, 41),
        ];
        let ops = calculate_diff(&old, &new);
        assert!(ops.contains(&DiffOp::Update { new_index: 0 }));
        assert!(ops.contains(&DiffOp::Update { new_index: 3 }));
        assert!(ops.contains(&DiffOp::Remove { old_index: 2 }));
        assert!(ops.contains(&DiffOp::Insert { new_index: 2 }));
        assert!(!ops.iter().any(|op| matches!(op, DiffOp::Move { .. })));
    }

    #[test]
    fn lis_emits_minimal_moves_for_rotation_and_reversal() {
        let old: Vec<TestItem> = (1..=5).map(TestItem::id_only).collect();
        // Rotate right by 1: [5, 1, 2, 3, 4] -> LIS is [1, 2, 3, 4], so only 1 Move needed.
        let rotated = [5, 1, 2, 3, 4]
            .into_iter()
            .map(TestItem::id_only)
            .collect::<Vec<_>>();
        let rot_moves: Vec<_> = calculate_diff(&old, &rotated)
            .into_iter()
            .filter(|op| matches!(op, DiffOp::Move { .. }))
            .collect();
        assert_eq!(
            rot_moves,
            vec![DiffOp::Move {
                old_index: 4,
                new_index: 0
            }]
        );

        // Full reversal: [5, 4, 3, 2, 1] -> LIS length 1, so 4 Moves needed.
        let reversed: Vec<TestItem> = (1..=5).rev().map(TestItem::id_only).collect();
        let rev_move_count = calculate_diff(&old, &reversed)
            .into_iter()
            .filter(|op| matches!(op, DiffOp::Move { .. }))
            .count();
        assert_eq!(rev_move_count, 4);
    }

    #[test]
    fn randomized_diff_ops_always_reconstruct_target() {
        let mut seed: u64 = 0xfeed_face_cafe_babe;
        let mut next_u64 = || -> u64 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            seed
        };

        let mut old: Vec<TestItem> = Vec::new();
        for _ in 0..200 {
            let len = (next_u64() % 18) as usize;
            let mut ids: Vec<u32> = (0..24).collect();
            for i in (1..ids.len()).rev() {
                let j = (next_u64() as usize) % (i + 1);
                ids.swap(i, j);
            }
            let new: Vec<TestItem> = ids
                .into_iter()
                .take(len)
                .map(|id| TestItem(id, (next_u64() % 4) as u32))
                .collect();

            let ops = calculate_diff(&old, &new);

            // Simulate applying `ops` to `old`
            let mut old_slots: Vec<Option<TestItem>> = old.iter().cloned().map(Some).collect();
            let mut next_slots: Vec<Option<TestItem>> = vec![None; new.len()];
            for &op in &ops {
                match op {
                    DiffOp::Remove { old_index } => {
                        assert!(old_slots[old_index].take().is_some());
                    }
                    DiffOp::Move {
                        old_index,
                        new_index,
                    } => {
                        next_slots[new_index] = old_slots[old_index].take();
                    }
                    DiffOp::Insert { new_index } => {
                        next_slots[new_index] = Some(new[new_index].clone());
                    }
                    DiffOp::Update { .. } => {}
                }
            }
            let mut survivors = old_slots.into_iter().flatten();
            for slot in &mut next_slots {
                if slot.is_none() {
                    *slot = survivors.next();
                }
            }
            assert!(survivors.next().is_none());
            let mut reconstructed: Vec<TestItem> = next_slots.into_iter().flatten().collect();
            for &op in &ops {
                if let DiffOp::Update { new_index } = op {
                    reconstructed[new_index].1 = new[new_index].1;
                }
            }
            assert_eq!(reconstructed, new);
            old = new;
        }
    }
}
