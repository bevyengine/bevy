---
title: Custom tonemapping lookup tables
authors: ["@jbuehler23"]
pull_requests: [26881]
---

You can now tonemap a camera through your own lookup table (LUT), so a game can have its own look instead of picking one of Bevy's built-in tonemappers.
Before, the only way to do this was to replace one of Bevy's bundled tables in the `TonemappingLuts` resource, which changed it for every camera and had to match the bundled table's size.

Set the camera's `Tonemapping` to `Tonemapping::CustomLut` with the table's image:

```rust
commands.spawn((
    Camera3d::default(),
    Tonemapping::CustomLut(images.add(my_lut)),
));
```

The table is a volume texture of any size, laid out like Bevy's bundled Blender Filmic table.
The `Tonemapping::CustomLut` docs describe the layout, and the `custom_tonemapping_lut` example bakes a table in code.
Each camera holds its own table, so cameras in the same app can use different ones.
