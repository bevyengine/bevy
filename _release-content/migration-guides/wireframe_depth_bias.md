---
title: "`WireframeConfig` and `WireframeMaterial` have new depth bias fields"
pull_requests: [26299]
---

`WireframeConfig` has a new `default_depth_bias: DepthBiasState` field, and
`WireframeMaterial` has a new `depth_bias: DepthBiasState` field. These allow
tuning wireframe depth bias to prevent Z-fighting (flickering) against the
underlying mesh. A per-entity `WireframeDepthBias` component can override the
global default.

Struct literals for these types that don't use `..default()` no longer compile.
Add the new fields explicitly, or use `..default()` to preserve the previous
behavior:

```rust
let config = WireframeConfig {
    global: true,
    default_depth_bias: WireframeDepthBias::default().0,
    ..default()
};
```
