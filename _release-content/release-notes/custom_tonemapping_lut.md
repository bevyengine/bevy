---
title: Per-camera tonemapping lookup tables
authors: ["@jbuehler23"]
pull_requests: [26881]
---

A camera can tonemap through its own 3D lookup table.
Set its `Tonemapping` to `Tonemapping::CustomLut` and add a `CustomTonemappingLut` that holds the table's image.
Each camera picks its own table, so an editor viewport, a game view and preview cameras in the same app can each use a different one.

```rust
commands.spawn((
    Camera3d::default(),
    Tonemapping::CustomLut,
    CustomTonemappingLut { image: images.add(my_lut) },
));
```

The table is a 3D image of any size, in a format the device can filter such as `Rgba16Float`, with a linear, clamp-to-edge sampler.
The x, y and z axes are red, green and blue. Each covers the log2 of a scene-linear channel divided by 0.18, from `CustomTonemappingLut::MIN_STOPS` (-11) to `CustomTonemappingLut::MAX_STOPS` (12), and each texel holds the linear display color for that input.
`CustomTonemappingLut::texel_input` gives the scene-linear value a texel stands for, and the `custom_tonemapping_lut` example uses it to build a table in code.
