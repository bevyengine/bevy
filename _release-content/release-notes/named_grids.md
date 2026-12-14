---
title: Named CSS Grid Areas and Grid Lines
authors: ["@rossleonardy"]
pull_requests: [26992]
---

Bevy UI's CSS Grid layout now supports **named grid template areas** and **named grid lines**.
Instead of tracking numeric row and column indices across complex layouts, you can declare 
semantic region names and line names directly on grid containers. Then, place children by name.

## Named Grid Template Areas

Define named regions on a grid container using `GridTemplateAreas::parse` 
(or `FromStr` / `GridTemplateAreas::from_areas`) and assign it to `Node::grid_template_areas`. Children can then be 
placed into a region with `GridPlacement::area`:

```rust
let areas = GridTemplateAreas::parse(&[
    "header  header",
    "sidebar main",
    "footer  footer",
])
.unwrap();

commands
    .spawn(Node {
        display: Display::Grid,
        grid_template_columns: vec![GridTrack::px(200.0), GridTrack::flex(1.0)],
        grid_template_rows: vec![
            GridTrack::px(64.0),
            GridTrack::flex(1.0),
            GridTrack::px(48.0),
        ],
        grid_template_areas: Some(areas),
        ..default()
    })
    .with_children(|parent| {
        for area in ["header", "sidebar", "main", "footer"] {
            parent.spawn(Node {
                grid_row: GridPlacement::area(area),
                grid_column: GridPlacement::area(area),
                ..default()
            });
        }
    });
```

Cells consisting of `.` (or `...`) represent unnamed cells, and `GridTemplateAreas::parse` validates that all rows
have matching column counts and every named area forms a single contiguous rectangle.

## Named Grid Lines and Spans

You can also name individual grid lines on a container via `Node::grid_template_column_names` and
`Node::grid_template_row_names`, or inside repeated tracks with `RepeatedGridTrack::with_line_names`. 
Grid items can reference those lines with `GridPlacement::named_start`, `named_start_index`, `named_end`, 
`named_end_index`, `named_start_end`, `named_span`, or `GridTrackPlacement`:

```rust
Node {
    grid_column: GridPlacement::named_start_end("content-start", "content-end"),
    grid_row: GridPlacement::named_start("row-top").set_named_span("row-line", 2),
    ..default()
}
```

See the new `named_grid` example for a visual demonstration, and MDN's guides on [grid template areas](https://developer.mozilla.org/en-US/docs/Web/CSS/CSS_grid_layout/Grid_template_areas) and [layout using named grid lines](https://developer.mozilla.org/en-US/docs/Web/CSS/CSS_grid_layout/Layout_using_named_grid_lines) for more background on how CSS named grids work.
