---
title: "Cascade components only include views matching the light's `RenderLayers`"
pull_requests: [26943]
---

`Cascades`, `CascadesFrusta`, and `CascadesVisibleEntities` now only contain entries for views whose `RenderLayers` intersect the directional light's `RenderLayers`. Previously, every active view had an entry even when the light was not rendered for that view.

When looking up a view in these maps, use `get`/`get_mut` instead of indexing by camera entity. Indexing a camera that is outside the light's render layers can now panic.

```rust
// 0.20
let cascades = &light.cascades.cascades[&camera_entity];

// 0.21
let Some(cascades) = light.cascades.cascades.get(&camera_entity) else {
    continue;
};
```

`RenderLayers` changes applied after `UpdateDirectionalLightCascades` (for example in `Last`) are picked up by cascade generation on the next frame. Extraction tolerates the missing entries in the meantime.
