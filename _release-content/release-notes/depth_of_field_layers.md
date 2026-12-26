---
title: Better depth of field
authors: ["@aevyrie"]
pull_requests: [27197]
---

Depth of field has been rewritten with the approach of current game engines: the image is blurred at low resolution, into one layer for what is nearer than the focus and another for the rest.

- Blurred things in the foreground now blur past their outlines, over what is behind them.
- Things in focus no longer bleed into the blurred background.
- Small bright lights become clean discs with the shape of the aperture. It can be round or have any number of blades, straight or curved, set with the new `blades`, `roundness` and `rotation` fields of `DepthOfField`.
- It runs before temporal anti-aliasing, motion blur and bloom, so bloom now glows around the discs. With a `MotionVectorPrepass` and `Msaa::Off`, it also averages out the flicker of tiny glints.
- The image is blurred at a quarter of its width and height by default. For finer detail in slight blurs, at a higher cost, set `resolution` to `DepthOfFieldResolution::Half`.

```rust
commands.spawn((
    Camera3d::default(),
    DepthOfField {
        focal_distance: 4.0,
        aperture_f_stops: 1.4,
        // An aperture with seven slightly curved blades.
        blades: 7,
        roundness: 0.3,
        ..default()
    },
    MotionVectorPrepass,
    Msaa::Off,
));
```
