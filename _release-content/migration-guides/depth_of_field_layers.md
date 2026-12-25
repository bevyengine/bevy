---
title: "`DepthOfFieldMode` has been removed"
pull_requests: [27197]
---

`DepthOfField` now uses a single technique, which replaces both the Gaussian and the bokeh mode. `DepthOfFieldMode` and `DepthOfField::mode` have been removed.
Out-of-focus lights now take the shape of the aperture, which is a circle by default. For the hexagons of `DepthOfFieldMode::Bokeh`, set `blades` to 6:

```rust
// 0.19
DepthOfField {
    mode: DepthOfFieldMode::Bokeh,
    focal_distance: 4.0,
    ..default()
}

// 0.20
DepthOfField {
    blades: 6,
    rotation: PI / 6.0,
    focal_distance: 4.0,
    ..default()
}
```

`focal_distance`, `sensor_height`, `aperture_f_stops`, `max_circle_of_confusion_diameter` and `max_depth` mean the same as before and have the same defaults. `max_circle_of_confusion_diameter` is now also limited to a fifth of the width of the view.

Other changes in behavior:

- Depth of field now runs in `Core3dSystems::EarlyPostProcess`, before temporal anti-aliasing, motion blur and bloom. It used to run after bloom. Systems ordered around it may need to move.
- It requires compute shaders, indirect draws, storage buffers in vertex shaders and `TextureFormat::Rgba16Float` storage textures. On platforms without them, it logs a warning and does nothing. WebGL2 is still not supported.

The types and systems of the previous implementation have been removed from `bevy_post_process::dof`:

- `AuxiliaryDepthOfFieldTexture`
- `DepthOfFieldGlobalBindGroup` and `DepthOfFieldGlobalBindGroupLayout`
- `DepthOfFieldPipeline`, `DepthOfFieldPipelines` and `DepthOfFieldPipelineKey`
- `ViewDepthOfFieldBindGroupLayouts`
- `init_dof_global_bind_group_layout`
- `configure_depth_of_field_view_targets`
- `prepare_auxiliary_depth_of_field_textures`, `prepare_depth_of_field_global_bind_group`, `prepare_depth_of_field_pipelines` and `prepare_depth_of_field_view_bind_group_layouts`
