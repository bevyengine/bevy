---
title: "`Tonemapping::CustomLut` and `get_lut_bindings`"
pull_requests: [26881]
---

`Tonemapping` has a new variant, `Tonemapping::CustomLut`, which must be handled during `match` statements.
It tonemaps a camera through the lookup table in its `CustomTonemappingLut` component.

`get_lut_bindings` now takes the `RenderDevice` as its first argument and the view's `Option<&CustomTonemappingLut>` after the `Tonemapping` argument, so that a view with `Tonemapping::CustomLut` is bound to its own table.
Query the component on the view and pass it along:

```rust
// 0.20
let (lut_view, lut_sampler) =
    get_lut_bindings(&images, &tonemapping_luts, tonemapping, &fallback_image);

// 0.21
let (lut_view, lut_sampler) = get_lut_bindings(
    &render_device,
    &images,
    &tonemapping_luts,
    tonemapping,
    custom_lut,
    &fallback_image,
);
```

`MeshPipelineKey`, `Mesh2dPipelineKey` and `SpritePipelineKey` have a new `TONEMAP_METHOD_CUSTOM_LUT` value.
Custom pipelines that turn the `TONEMAP_METHOD_*` bits into shader defs should push the `TONEMAP_METHOD_CUSTOM_LUT` shader def for it.
