//! Diffing and reconciliation algorithms.
//!
//! Currently, [`calculate_diff`] uses keyed reconciliation with common prefix/suffix trim and LIS
//! minimal moves, and the internal reconciliation algorithm applies edit scripts to [`DiffSlot`]
//! anchors while preserving sibling order.
use alloc::{vec, vec::Vec};
use bevy_ecs::{
    entity::{EntityHashMap, EntityHashSet},
    prelude::*,
    relationship::{
        OrderedRelationshipSourceCollection, Relationship, RelationshipSourceCollection,
        RelationshipTarget,
    },
};
use bevy_log::warn_once;
use bevy_platform::collections::HashMap;

use super::{DiffContext, DiffFeed, DiffHandler, DiffItem, DiffOp, DiffPlan, DiffSlot, DiffSource};

/// `calculate_diff` runs several passes to generate a list of operations from an old and new
/// list of [`DiffItem`]:
///
/// 1. Checks the prefix and suffix for common items.
/// 2. Computes removals/insertions/updates on the middle slice using keyed diff.
/// 3. Uses the longest increasing subsequence algorithm on surviving old indices to minimize `Move`
///    operations.
///
/// `DiffItem::Id` must be unique across each input slice. Duplicate `old` middle-slice IDs emit
/// `warn_once!`, and duplicate `new` IDs are prevented from matching the same old row twice.
pub fn calculate_diff<T: DiffItem>(old: &[T], new: &[T]) -> Vec<DiffOp> {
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
                // `remove` instead of `get` guards against duplicate IDs in `new`:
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
    reparented: bool,
    rel_changed: bool,
    feed_unchanged: bool,
    all_rows_alive: bool,
}

enum SlotAction {
    Skip,
    Detach,
    Reconcile(ReconcilePlan),
}

/// Reconciles candidate `(anchor, rel_changed)` slots against their subscribed [`DiffFeed<T>`]
/// (or `default_feed`) using a type-erased [`DiffHandler<T, R>`].
pub(super) fn reconcile_anchors<R, T>(
    world: &mut World,
    anchors: &[(Entity, bool)],
    default_feed: Option<Entity>,
    handler: &mut dyn DiffHandler<T, R>,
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
    // Read `R` and `DiffSource` per anchor so mutations from an earlier anchor are reflected here.
    let target_opt = world.get::<R>(anchor).map(Relationship::get);
    let source_opt = world.get::<DiffSource>(anchor).map(|s| s.0);

    match (target_opt, source_opt.or(default_feed)) {
        (None, _) => SlotAction::Detach,
        (Some(_), None) => SlotAction::Skip,
        (Some(target), Some(feed_entity)) => match world.get::<DiffFeed<T>>(feed_entity) {
            None => {
                warn_once!(
                    "DiffSource entity {feed_entity} on DiffSlot {anchor} does not have a matching DiffFeed."
                );
                SlotAction::Skip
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

fn detach_slot<R, T>(world: &mut World, anchor: Entity, handler: &mut dyn DiffHandler<T, R>)
where
    R: Relationship,
    T: DiffItem,
{
    let Some((has_rows, last_target)) = world
        .get::<DiffSlot<R>>(anchor)
        .map(|s| (s.initialized || !s.rows.is_empty(), s.last_target))
    else {
        return;
    };
    if !has_rows {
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

    handler.detach(world, last_target, &mut rows);

    if let Some(mut slot_comp) = world.get_mut::<DiffSlot<R>>(anchor) {
        let slot = slot_comp.bypass_change_detection();
        slot.initialized = false;
        slot.rows = rows;
        slot.feed_cursor = None;
        slot.last_target = None;
    }
}

fn reconcile_slot<R, T>(
    world: &mut World,
    anchor: Entity,
    plan: ReconcilePlan,
    handler: &mut dyn DiffHandler<T, R>,
) where
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
    T: DiffItem,
{
    let target = plan.target;

    // Fast path: same target, rows alive, feed unchanged, only `R` was re-inserted -> resplice.
    if plan.initialized && plan.all_rows_alive && !plan.reparented && plan.feed_unchanged {
        if plan.rel_changed {
            let rows = world
                .get_mut::<DiffSlot<R>>(anchor)
                .map(|mut s| core::mem::take(&mut s.bypass_change_detection().rows))
                .unwrap_or_default();
            splice_after_anchor::<R>(world, target, anchor, &rows);
            if let Some(mut slot_comp) = world.get_mut::<DiffSlot<R>>(anchor) {
                let slot = slot_comp.bypass_change_detection();
                slot.rows = rows;
                slot.last_target = Some(target);
            }
        }
        return;
    }

    // Stage 1: Take current rows out of the anchor.
    // Bypass change detection so internal reconciliation never re-triggers `Changed<DiffSlot<R>>`.
    let mut rows = world
        .get_mut::<DiffSlot<R>>(anchor)
        .map(|mut s| core::mem::take(&mut s.bypass_change_detection().rows))
        .unwrap_or_default();

    // Stage 2: Temporarily take `items` and `plan` out of `DiffFeed<T>` so we can pass
    // borrowed slices alongside `&mut World` to `handler.apply` without cloning `items`.
    let Some((feed_items, feed_plan)) =
        world
            .get_mut::<DiffFeed<T>>(plan.feed_entity)
            .map(|mut feed| {
                let feed = feed.bypass_change_detection();
                (
                    core::mem::take(&mut feed.items),
                    core::mem::take(&mut feed.plan),
                )
            })
    else {
        if let Some(mut slot_comp) = world.get_mut::<DiffSlot<R>>(anchor) {
            slot_comp.bypass_change_detection().rows = rows;
        }
        return;
    };

    let use_feed_ops = plan.initialized
        && plan.all_rows_alive
        && !plan.reparented
        && !plan.feed_unchanged
        && rows.len() == plan.feed_prev_len
        && plan.feed_cursor.is_some_and(|(e, r)| {
            e == plan.feed_entity && r.checked_add(1) == Some(plan.feed_revision)
        });

    let ops: Option<&[DiffOp]> = if use_feed_ops {
        match &feed_plan {
            DiffPlan::Edit(ops) => Some(ops.as_slice()),
            DiffPlan::Unchanged => Some(&[]),
        }
    } else {
        None
    };

    // Stage 3: Invoke the handler directly on `&mut World`.
    let mut ctx = DiffContext {
        anchor,
        target,
        items: &feed_items,
        ops,
        rows: &mut rows,
    };
    handler.apply(world, &mut ctx);

    // Restore `DiffFeed<T>` fields without triggering change detection.
    if let Some(mut feed) = world.get_mut::<DiffFeed<T>>(plan.feed_entity) {
        let feed = feed.bypass_change_detection();
        feed.items = feed_items;
        feed.plan = feed_plan;
    }

    // If `anchor` was despawned or `DiffSlot<R>` was removed during `handler.apply`, clean up
    // any rows still tracked in `rows` so nothing leaks.
    if world.get::<DiffSlot<R>>(anchor).is_none() {
        handler.detach(world, Some(target), &mut rows);
        return;
    }

    // If `R` was re-inserted on the same target alongside an incremental edit (e.g. update-only),
    // ensure rows are spliced after `anchor`'s new position.
    if plan.rel_changed && use_feed_ops {
        splice_after_anchor::<R>(world, target, anchor, &rows);
    }

    // Stage 4: Write back slot state bypassing change detection so internal updates don't
    // re-trigger `Changed<DiffSlot<R>>` next frame.
    if let Some(mut slot_comp) = world.get_mut::<DiffSlot<R>>(anchor) {
        let slot = slot_comp.bypass_change_detection();
        slot.initialized = true;
        slot.rows = rows;
        slot.feed_cursor = Some((plan.feed_entity, plan.feed_revision));
        slot.last_target = Some(target);
    }
}

/// Removes `rows` from `target`'s [`RelationshipTarget`] collection in a single O(N) pass and
/// despawns each entity, avoiding O(N^2) per-entity `Vec::remove` scans and shifts on bulk
/// removal (including partial removals and multi-slot containers).
///
/// Drains `rows` in place.
pub fn batch_despawn_related<R: Relationship>(
    world: &mut World,
    target: Option<Entity>,
    rows: &mut Vec<Entity>,
) {
    // Hold surviving siblings aside behind a single sentinel so `R::on_discard` does O(1) work
    // per despawn without falsely removing/re-adding `R::RelationshipTarget`.
    let deferred = (rows.len() > 1)
        .then_some(target)
        .flatten()
        .and_then(|target| {
            let mut target_ent = world.get_entity_mut(target).ok()?;
            let rel_target = target_ent.get::<R::RelationshipTarget>()?;
            let to_remove: EntityHashSet = rows.iter().collect();
            let prev_len = rel_target.collection().len();
            let remaining: Vec<Entity> = rel_target
                .collection()
                .iter()
                .filter(|e| !to_remove.contains(e))
                .collect();
            if remaining.len() == prev_len {
                return None;
            }
            if let Some(mut rt) = target_ent.get_mut::<R::RelationshipTarget>() {
                rt.collection_mut_risky().clear();
                if let Some(&sentinel) = remaining.first() {
                    rt.collection_mut_risky().add(sentinel);
                    return Some((target, sentinel, remaining));
                }
            }
            target_ent.remove::<R::RelationshipTarget>();
            None
        });

    for entity in rows.drain(..) {
        if let Ok(ent) = world.get_entity_mut(entity) {
            ent.despawn();
        }
    }

    let Some((target, sentinel, mut remaining)) = deferred else {
        return;
    };
    remaining.retain(|&e| world.get::<R>(e).is_some_and(|r| r.get() == target));

    let Ok(mut target_ent) = world.get_entity_mut(target) else {
        if <R::RelationshipTarget as RelationshipTarget>::LINKED_SPAWN {
            for entity in remaining {
                if let Ok(ent) = world.get_entity_mut(entity) {
                    ent.despawn();
                }
            }
        }
        return;
    };

    if let Some(rt) = target_ent.get::<R::RelationshipTarget>() {
        let extras: Vec<Entity> = rt.collection().iter().filter(|&e| e != sentinel).collect();
        if !extras.is_empty() {
            let seen: EntityHashSet = remaining.iter().collect();
            remaining.extend(extras.into_iter().filter(|e| !seen.contains(e)));
        }
    }

    if remaining.is_empty() {
        if let Some(mut rt) = target_ent.get_mut::<R::RelationshipTarget>() {
            rt.collection_mut_risky().clear();
        }
        target_ent.remove::<R::RelationshipTarget>();
    } else if let Some(mut rt) = target_ent.get_mut::<R::RelationshipTarget>() {
        let collection = rt.collection_mut_risky();
        collection.clear();
        collection.extend_from_iter(remaining);
    } else {
        let mut collection =
            <<R::RelationshipTarget as RelationshipTarget>::Collection as RelationshipSourceCollection>::with_capacity(
                remaining.len(),
            );
        collection.extend_from_iter(remaining);
        target_ent.insert(R::RelationshipTarget::from_collection_risky(collection));
    }
}

/// Reorders `rows` in `target`'s [`RelationshipTarget`] collection so they appear immediately
/// after `anchor`, preserving the relative order of all unmanaged siblings before and after
/// `anchor`.
pub fn splice_after_anchor<R>(world: &mut World, target: Entity, anchor: Entity, rows: &[Entity])
where
    R: Relationship,
    <R::RelationshipTarget as RelationshipTarget>::Collection: OrderedRelationshipSourceCollection,
{
    if rows.is_empty() {
        return;
    }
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
    if collection.len() >= start + rows.len()
        && collection
            .iter()
            .skip(start)
            .take(rows.len())
            .eq(rows.iter().copied())
    {
        return;
    }

    // Single pass over `collection`: track which `rows` entities are present while
    // splitting unmanaged siblings into before/after the anchor.
    let mut managed_present: EntityHashMap<bool> = EntityHashMap::with_capacity(rows.len());
    for &row in rows {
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
    for &row in rows {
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

    #[test]
    fn duplicate_ids_do_not_panic_or_double_match() {
        let old = [TestItem(1, 10), TestItem(2, 20), TestItem(1, 30)];
        let new = [
            TestItem(2, 20),
            TestItem(1, 10),
            TestItem(1, 40),
            TestItem(3, 50),
        ];
        let ops = calculate_diff(&old, &new);

        // One old `1` is removed and the duplicate `1` in `new` is inserted rather than matching twice.
        assert!(ops.contains(&DiffOp::Remove { old_index: 0 }));
        assert!(ops.contains(&DiffOp::Insert { new_index: 2 }));
        assert!(ops.contains(&DiffOp::Insert { new_index: 3 }));
    }
}
