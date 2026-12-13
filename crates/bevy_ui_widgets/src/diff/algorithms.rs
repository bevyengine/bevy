//! `Algorithms` contains diffing algorithms. Currently, [`calculate_diff`] uses keyed reconciliation
//! with common prefix/suffix trim and LIS minimal moves.
use alloc::{vec, vec::Vec};
use bevy_log::warn_once;
use bevy_platform::collections::HashMap;

use super::{DiffItem, DiffOp};

#[cfg(debug_assertions)]
fn assert_unique_ids<T: DiffItem>(label: &str, items: &[T]) {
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

            for (offset, item) in new[start..new_end].iter().enumerate() {
                let new_idx = start + offset;
                // `remove` instead of `get` guards release builds against duplicate IDs in `new`:
                // only the first occurrence matches an old entity, preventing double-matching.
                match old_index_by_id.remove(item.id()) {
                    Some(old_idx) => {
                        surviving_old[old_idx - start] = true;
                        survivors.push((old_idx, new_idx));
                        if !old[old_idx].content_eq(item) {
                            ops.push(DiffOp::Update { new_index: new_idx });
                        }
                    }
                    None => ops.push(DiffOp::Insert { new_index: new_idx }),
                }
            }

            // Stage 5: Compute LIS over surviving old indices to minimize Move ops.
            let in_lis = longest_increasing_subsequence(&survivors);

            // Stage 6: Emit Removes and Moves.
            ops.extend(
                surviving_old
                    .iter()
                    .enumerate()
                    .filter(|&(_, &survived)| !survived)
                    .map(|(offset, _)| DiffOp::Remove {
                        old_index: start + offset,
                    }),
            );
            ops.extend(survivors.iter().zip(in_lis).filter(|&(_, keep)| !keep).map(
                |(&(old_index, new_index), _)| DiffOp::Move {
                    old_index,
                    new_index,
                },
            ));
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
    let mut in_lis = vec![false; survivors.len()];
    if survivors.is_empty() {
        return in_lis;
    }

    // `tails[k]` = index into `survivors` of the smallest `old_idx`
    // that ends an increasing subsequence of length `k + 1`.
    let mut tails: Vec<usize> = Vec::new();
    // `prev[i]` = previous survivor index in the LIS ending at `i`.
    let mut prev: Vec<Option<usize>> = vec![None; survivors.len()];

    for (i, &(old_idx, _)) in survivors.iter().enumerate() {
        // Binary-search for the first tail whose `old_idx >= current old_idx`.
        let pos = tails.partition_point(|&t| survivors[t].0 < old_idx);
        if pos > 0 {
            prev[i] = Some(tails[pos - 1]);
        }
        match tails.get_mut(pos) {
            Some(slot) => *slot = i,
            None => tails.push(i),
        }
    }

    // Backtrack from the end of the longest subsequence.
    let mut cur = tails.last().copied();
    while let Some(idx) = cur {
        in_lis[idx] = true;
        cur = prev[idx];
    }

    in_lis
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct TestItem(u32);

    impl DiffItem for TestItem {
        type Id = u32;
        fn id(&self) -> &Self::Id {
            &self.0
        }
        fn content_eq(&self, other: &Self) -> bool {
            self.0 == other.0
        }
    }

    #[test]
    #[should_panic(expected = "duplicate DiffItem::Id in `new` slice at indices 0 and 1")]
    fn panics_on_duplicate_id_in_new_fast_path() {
        calculate_diff(&[], &[TestItem(1), TestItem(1)]);
    }

    #[test]
    #[should_panic(expected = "duplicate DiffItem::Id in `new` slice at indices 0 and 2")]
    fn panics_on_duplicate_id_in_new_keyed_path() {
        calculate_diff(
            &[TestItem(2), TestItem(1)],
            &[TestItem(1), TestItem(2), TestItem(1)],
        );
    }

    #[test]
    #[should_panic(expected = "duplicate DiffItem::Id in `old` slice at indices 0 and 1")]
    fn panics_on_duplicate_id_in_old() {
        calculate_diff(&[TestItem(1), TestItem(1)], &[TestItem(1)]);
    }
}
