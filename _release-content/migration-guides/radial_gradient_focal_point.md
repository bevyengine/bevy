---
title: Radial gradient focal offset
pull_requests: []
---

Bevy 0.20 adds `focal_offset: UiPosition` to the [`RadialGradient` struct from `bevy_ui` 0.19.1](https://docs.rs/bevy_ui/0.19.1/bevy_ui/gradients/struct.RadialGradient.html). It lets the color transition start away from the gradient center while keeping the outer shape fixed.

If you specify every field in a struct literal, add `focal_offset: default()` to preserve the centered appearance. The existing constructor and literals using `..default()` require no changes. Add `..` to exhaustive patterns if you do not need the offset.

```rust
let gradient = RadialGradient {
    position: UiPosition::LEFT,
    focal_offset: UiPosition::CENTER.at_px(20., 0.),
    ..default()
};
```

This places the focus 20 logical pixels to the right of the gradient center. To restore automatic centering, set the offset to `UiPosition::CENTER`. Percentage offsets use the full node dimensions.

Old named data and reflected structures without the field default to zero displacement. Check positional binary formats separately before migrating saved gradients. Older readers may reject the additional field.
