---
title: "`DepthOfFieldMode` has been removed"
pull_requests: [27197]
---

`DepthOfFieldMode` and `DepthOfField::mode` have been removed, because `DepthOfField` now uses a single technique instead of the separate Gaussian and bokeh modes.

Out-of-focus lights now have the shape of the aperture, which is a circle by default. To get hexagons like those of `DepthOfFieldMode::Bokeh`, set `blades` to 6:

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

The meaning and defaults of `focal_distance`, `sensor_height`, `aperture_f_stops`, `max_circle_of_confusion_diameter` and `max_depth` haven't changed. However, `max_circle_of_confusion_diameter` is now limited to a fifth of the width of the view.

Other changes in behavior:

- Depth of field now runs in `Core3dSystems::EarlyPostProcess`, before temporal anti-aliasing, motion blur and bloom. It previously ran after bloom. You may need to update the ordering of systems that run before or after it.
- It now requires compute shaders, indirect draws, storage buffers in vertex shaders and `TextureFormat::Rgba16Float` storage textures. On platforms that don't support these, it logs a warning and does nothing. WebGL2 is still not supported.

The types and systems of the previous implementation have been removed from `bevy_post_process::dof`:

- `AuxiliaryDepthOfFieldTexture`
- `DepthOfFieldGlobalBindGroup` and `DepthOfFieldGlobalBindGroupLayout`
- `DepthOfFieldPipeline`, `DepthOfFieldPipelines` and `DepthOfFieldPipelineKey`
- `ViewDepthOfFieldBindGroupLayouts`
- `init_dof_global_bind_group_layout`
- `configure_depth_of_field_view_targets`
- `prepare_auxiliary_depth_of_field_textures`, `prepare_depth_of_field_global_bind_group`, `prepare_depth_of_field_pipelines` and `prepare_depth_of_field_view_bind_group_layouts`
