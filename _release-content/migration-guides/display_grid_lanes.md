---
title: "New `Display::GridLanes` variant and `Node` fields for Grid Lanes layout"
pull_requests: [27114]
---

`bevy_ui` has been updated to `taffy` 0.17 with support for CSS Grid Level 3 Grid Lanes layouts.

This adds:

- A new `Display::GridLanes` variant.
- Two new fields on `Node`: `grid_lanes_direction: GridLanesDirection` and `fit_tolerance: FitTolerance`.

## Migration

If you exhaustively `match` on `Display`, handle the new `Display::GridLanes` variant:

```rust
match node.display {
    Display::Flex => { /* ... */ }
    Display::Grid => { /* ... */ }
    Display::GridLanes => { /* ... */ }
    Display::Block => { /* ... */ }
    Display::None => { /* ... */ }
}
```

If you construct `Node` without `..default()`, include `grid_lanes_direction` and `fit_tolerance` (or add `..default()`).
