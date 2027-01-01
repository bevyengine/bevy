---
title: Curve editor widgets and shared curve plot primitives
authors: ["@rossleonardy"]
pull_requests: [27080]
---

`bevy_ui_widgets` now includes a shared curve plot view layer and a headless 0–1 cubic Bézier curve editor widget (`BezierCurve`), registered as part of `UiWidgetsPlugins`.

## Shared Curve Plot Primitives

The new `bevy_ui_widgets::curve` module provides building blocks shared across curve and future timeline editor widgets:

- `CurveViewport`: visible graph-space bounds (`min`, `max`), defaulting to the unit square.
- `CurvePlot`: plot node configuration with uniform logical-pixel `inset`.
- `CurveView`: coordinate conversion between graph space (2D `(x, y)` domain–value coordinates, `+y` up) and plot-local logical pixels (`+y` down) via `to_pixels`, `to_graph`, and `delta_to_graph`.
- `CurvePath` and `flatten_bezier`: adaptive de Casteljau chord-flatness subdivision (`FLATNESS = 0.25`, `MAX_DEPTH = 12`, capped at `MAX_PATH_POINTS = 257`) for rendering flattened polylines.

## Headless 0–1 Bézier Editor

`BezierCurve` edits a `BezierCurveValue(pub CubicBezierEasing)` over fixed endpoints `(0, 0)` and `(1, 1)`:

- Two control-point handles (`P1` and `P2`) with hit-testing and dragging. You can supply UI nodes or a shader.
- Dragging emits `ValueChange<BezierCurveValue>` (`is_final: false` while dragging, `true` on release, cancellation, or keyboard nudge); attach `bezier_curve_self_update` for uncontrolled state management.
- Pressing `Escape`, pointer cancellation, or disabling reverts the drag; removing `BezierCurveDrag` (including on despawn) automatically releases pointer capture.
- When focused, `Tab` / `Shift+Tab` cycles handle focus (`P1` / `P2`) and allows focus to leave at either end, while arrow keys nudge the focused handle (`Shift` for 10×).
- `BezierCurvePlugin` flattens the curve into `CurvePath` in `PostUpdate` (`BezierCurveSystems::FlattenPath`, after `UiSystems::Layout`).

```rust
use bevy_curve::CubicBezierEasing;
use bevy_ui_widgets::{
    bezier_curve_self_update, BezierCurve, BezierCurveValue, CurvePlot, CurveViewport,
};

commands
    .spawn((
        Node {
            width: px(200.0),
            height: px(200.0),
            ..default()
        },
        BezierCurve::default(),
        BezierCurveValue(CubicBezierEasing::EASE),
        CurvePlot::new(8.0),
        CurveViewport::new(Vec2::new(0.0, -0.5), Vec2::new(1.0, 1.5)),
    ))
    .observe(bezier_curve_self_update);
```
