---
title: "`Tonemapping` holds a custom lookup table and is no longer `Copy`"
pull_requests: [26881]
---

`Tonemapping` has a new variant, `Tonemapping::CustomLut(Handle<Image>)`, which must be handled in `match` statements.
Because it holds a handle, `Tonemapping` no longer implements `Copy`.
Use `.clone()` or borrow it where you copied it before.

`bevy_pbr::tonemapping_pipeline_key` and `bevy_sprite_render::tonemapping_pipeline_key` now take `&Tonemapping`:

```rust
// 0.20
view_key |= tonemapping_pipeline_key(*tonemapping);

// 0.21
view_key |= tonemapping_pipeline_key(tonemapping);
```

`get_lut_bindings` now takes the `RenderDevice` as its first argument, and binds the view's own table for `Tonemapping::CustomLut`:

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
    &fallback_image,
);
```

`MeshPipelineKey`, `Mesh2dPipelineKey` and `SpritePipelineKey` have a new `TONEMAP_METHOD_CUSTOM_LUT` value.
Custom pipelines that turn the `TONEMAP_METHOD_*` bits into shader defs should push the `TONEMAP_METHOD_CUSTOM_LUT` shader def for it.
