---
title: Summary tick API changes
pull_requests: [26763]
---

Summary ticks now support concurrent and out-of-order updates and provide conservative change detection.

- `AtomicTick` has been replaced by `AtomicSummaryTick`. This affects `ComponentTickCells::summary_tick`, `Table::get_summary_tick`, `Column::get_summary_tick`, and the `summary_tick` argument of `Mut::new`, `ContiguousRef::new`, `ContiguousMut::new`, `ContiguousComponentTicksRef::new` and `ContiguousComponentTicksMut::new`.
- `AtomicSummaryTick::get` returns a `SummaryTick` instead of a `Tick`. Use `SummaryTick::may_have_changed` instead of `Tick::is_newer_than`.
- `AtomicTick::set` has been replaced by `AtomicSummaryTick::update`, which only advances the summary if the given tick is newer.
- `AtomicTick`'s `Default` implementation has been removed. Summary ticks can no longer be created manually. Pass `None` or a reference to an existing `AtomicSummaryTick` where a summary tick argument is required.
- `ContiguousComponentTicksRef::summary_tick_is_changed` has been renamed to `summary_tick_may_have_changed`, reflecting its conservative change detection semantics.

```rust
// 0.20
let may_have_changed = table
    .get_summary_tick(component_id)
    .is_none_or(|summary| summary.get().is_newer_than(last_run, this_run));

// 0.21
let may_have_changed = table
    .get_summary_tick(component_id)
    .is_none_or(|summary| summary.get().may_have_changed(last_run, this_run));
```

`Column::with_capacity` now requires the current world change tick as an additional argument.

```rust
// 0.20
let column = Column::with_capacity(component_info, capacity);

// 0.21
let column = Column::with_capacity(component_info, capacity, world.change_tick());
```
