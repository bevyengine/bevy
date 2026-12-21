---
title: "`CubicBezierEasing` replaces `CubicSegment::new_bezier_easing` and `CubicSegment::ease`"
pull_requests: [27057]
---

`CubicSegment::new_bezier_easing` and `CubicSegment::ease` have been deprecated in favor of the new
[`CubicBezierEasing`](https://docs.rs/bevy/latest/bevy/curve/struct.CubicBezierEasing.html) type.

`CubicSegment<Vec2>` represents an arbitrary 2D parametric cubic curve `B(t) = (x(t), y(t))` and
does not guarantee that `x` starts at `0`, ends at `1`, or increases monotonically with `t`.
Calling `.ease()` on an arbitrary `CubicSegment<Vec2>` silently assumed those invariants.
`CubicBezierEasing` enforces them in the type system: endpoints are fixed at `(0, 0)` and `(1, 1)`,
control-point `x` coordinates are clamped to `0.0..=1.0` (while `y` may overshoot), and the type
implements `Curve<f32>` over `Interval::UNIT`.

Additionally, `DollyZoom::animation_curve` and `LookTo::animation_curve` in
`bevy_camera_controller` now store `CubicBezierEasing` instead of `CubicSegment<Vec2>`.

## Migration

Replace `CubicSegment::new_bezier_easing` with `CubicBezierEasing::new` (or a preset such as
`CubicBezierEasing::EASE`):

```rust
// Before
let curve: CubicSegment<Vec2> = CubicSegment::new_bezier_easing((0.25, 0.1), (0.25, 1.0));
let y = curve.ease(t);

// After
let curve = CubicBezierEasing::new((0.25, 0.1), (0.25, 1.0)); // or CubicBezierEasing::EASE
let y = curve.ease(t); // or curve.sample_clamped(t) / curve.sample(t)
```

If you need the underlying 2D parametric segment (for example, to draw the curve), call
`curve.to_cubic_segment()` or `CubicSegment::from(curve)`.
