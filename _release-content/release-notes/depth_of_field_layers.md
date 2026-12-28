---
title: Better depth of field
authors: ["@aevyrie"]
pull_requests: [27197]
---

Bevy's depth of field has been rewritten using the techniques of modern game engines. The image is now blurred at a low resolution, in separate layers for the background and the foreground.

- Blurry foreground objects now spread over whatever is behind them, instead of being cut off at their silhouette.
- Objects in focus no longer bleed into the blurry background.
- Small bright lights now have clean bokeh with the shape of the aperture. The aperture can be round, or have any number of straight or curved blades, which you can configure with the new `blades`, `roundness` and `rotation` fields of `DepthOfField`.
- The effect now runs before temporal anti-aliasing, motion blur and bloom, so bright bokeh has bloom too. With a `MotionVectorPrepass` and `Msaa::Off`, it also reduces the flickering of small highlights.
- By default, the blur is calculated at a quarter of the width and height of the view. Set `resolution` to `DepthOfFieldResolution::Half` for finer detail in slightly blurry areas, at a higher cost.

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
