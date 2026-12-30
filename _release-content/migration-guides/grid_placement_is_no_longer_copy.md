---
title: "`GridPlacement` is no longer `Copy`"
pull_requests: [26992]
---

To support CSS named grid areas, named grid lines, and named spans, `GridPlacement` now stores `GridTrackPlacement` endpoints that can hold `Cow<'static, str>` names.

- `GridPlacement` no longer implements `Copy`. Replace implicit copies with `.clone()`.
- `GridPlacement::get_start`, `GridPlacement::get_end`, and `GridPlacement::get_span` now take `&self` instead of `self`.
- `GridPlacement::DEFAULT` (and `GridPlacement::auto()`, `GridPlacement::start(...)`, `GridPlacement::end(...)`) now use `GridTrackPlacement::Auto` for unspecified endpoints rather than storing an implicit `span: 1`:
  - `GridPlacement::get_span()` now returns `None` unless a numeric span was explicitly set.
  - `GridPlacement::span(1)` is no longer equal to `GridPlacement::DEFAULT` (`span(1)` has `start: Span(1), end: Auto`, whereas `DEFAULT` has `start: Auto, end: Auto`).
- `GridPlacement::set_span` now replaces `end` when `start` is already set to a line (or replaces `start` when only `end` is set). Previously, calling `set_span` when both `start` and `end` were set (e.g. `GridPlacement::start_end(1, 3).set_span(5)`) ignored the span; it now produces a placement starting at line 1 with a span of 5.
- `Node` has three new fields: `grid_template_areas`, `grid_template_column_names`, and `grid_template_row_names`. If you construct `Node` without `..default()`, initialize them to `None`, `Vec::new()`, and `Vec::new()` respectively.

```rust
// 0.19
let placement = GridPlacement::start(2);
let first = Node { grid_column: placement, ..default() };
let second = Node { grid_column: placement, ..default() };

// 0.20
let placement = GridPlacement::start(2);
let first = Node { grid_column: placement.clone(), ..default() };
let second = Node { grid_column: placement, ..default() };
```
