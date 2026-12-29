---
title: "Val calc"
authors: ["@ickshonpe"]
pull_requests: [26694]
---

`Val` now has a `Calc` variant that calculates a length with a function (similar to the CSS `calc` function).

`Calc`s are constructed using the `calc` method:

```rust
// Half of the parent's length minus 10px, but at least a quarter of the viewport's height.
let width = Val::calc(|ctx| (ctx.percent(50.) - 10.).max(ctx.vh(25.)));
```

The function is given a context that converts lengths in each unit to logical pixels, and returns a length in logical pixels.

`MinTrackSizingFunction` and `MaxTrackSizingFunction` can also accept `Calc`s:

```rust
// A quarter of the viewport's width, clamped between 200px and 400px.
let sidebar: GridTrack = GridTrack::calc(|ctx| ctx.vw(25.).clamp(200., 400.));

// Two equal columns, leaving room for a 16px gap.
let columns: RepeatedGridTrack = RepeatedGridTrack::calc(2, |ctx| ctx.percent(50.) - 8.);

// Minimum size scales with the font size, but is at least 120px.
let label_width: GridTrack = GridTrack::minmax(
    MinTrackSizingFunction::calc(|ctx| ctx.em(10.).max(120.)),
    MaxTrackSizingFunction::Fraction(1.),
);

// Maximum size is half of the grid's size, minus 16px for a gap.
let panel_width: GridTrack = GridTrack::minmax(
    MinTrackSizingFunction::Px(200.),
    MaxTrackSizingFunction::calc(|ctx| ctx.percent(50.) - 16.),
);
```

Internally the `Calc` variant holds a `CalcId` wrapping a `u16` id. This limits the maximum number of distinct `Calc` functions to `65536`. Resubmitting the same function in `calc` will return a `Calc` with the same `CalcId`. `Calc` functions are never evicted, adding over `65536` will cause a panic. Because only non-capturing functions are allowed the number of distinct functions is fixed at compile time, so this shouldn't be an issue. Care needs to be taken with `hotpatching` though, since each patch can register new functions and eventually exhaust the available IDs.
