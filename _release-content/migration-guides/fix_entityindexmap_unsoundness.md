---
title: EntityEquivalentIndexMap no longer implement DerefMut to IndexMap
pull_requests: [26107]
---

For the purpose of fixing a soundness issue `EntityEquivalentIndexMap` can no longer implement `DerefMut` to `IndexMap` or safely yield mutable references to it. It now directly implements most mutable methods of `IndexMap`, and a new `EntityEquivalentIndexMap::as_index_map_unchecked` unsafe method was added to get a `&mut IndexMap` if necessary.

`EntityEquivalentIndexSet::from_index_set` was also renamed to `from_index_map_unchecked` and made unsafe, with the precondition that the map does not contain duplicates.
