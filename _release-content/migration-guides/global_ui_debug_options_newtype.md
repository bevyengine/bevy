---
title: "`GlobalUiDebugOptions` now newtypes `UiDebugOptions`"
pull_requests: [25289]
---

`GlobalUiDebugOptions` is now a newtype wrapper around `UiDebugOptions`.

`GlobalUiDebugOptions` implements `Deref` and `DerefMut`, so field access and `toggle()` still work, but struct literals must be updated:


```rust
// 0.19
commands.insert_resource(GlobalUiDebugOptions {
    enabled: true,
    line_width: 2.,
    ..default()
});

// 0.20
commands.insert_resource(GlobalUiDebugOptions(UiDebugOptions {
    enabled: true,
    line_width: 2.,
    ..default()
}));
```
