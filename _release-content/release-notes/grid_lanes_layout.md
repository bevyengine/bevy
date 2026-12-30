---
title: CSS Grid Lanes Layout Support
authors: ["@rossleonardy"]
pull_requests: [27114]
---

`bevy_ui` now supports CSS Grid Level 3 Grid Lanes (masonry) layouts via an update to `taffy` 0.17.

In a Grid Lanes container, grid tracks exist along one axis (the "grid axis") and child items are packed along the perpendicular "stacking axis" into the shortest qualifying run of tracks (see [WebKit's introduction to CSS Grid Lanes](https://webkit.org/blog/17660/introducing-css-grid-lanes/) for visual examples).

## Usage

Set `display: Display::GridLanes` on a `Node` alongside your grid template tracks:

```rust
Node {
    display: Display::GridLanes,
    grid_template_columns: RepeatedGridTrack::fr(3, 1.0),
    fit_tolerance: FitTolerance::Normal,
    row_gap: px(12.0),
    column_gap: px(12.0),
    ..default()
}
```

Use `grid_template_columns` for vertical (column) lanes, or set only `grid_template_rows` for horizontal (row) lanes.

- `fit_tolerance: FitTolerance`: Controls the tie-breaking threshold for auto-placement (`Normal` for `1em`, `Infinite` for strict cursor order, or `Val(...)` for an explicit length/percentage).
