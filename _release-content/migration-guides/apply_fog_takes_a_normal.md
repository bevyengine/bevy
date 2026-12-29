---
title: "`apply_fog` takes a world space normal"
pull_requests: [27186]
---

The `apply_fog` shader function in `bevy_pbr::render::pbr_functions` now requires an additional `world_normal: vec3<f32>` argument.

It is used to look up the shadows of directional lights, so that surfaces in shadow get less of their glow in the fog.

If a custom shader calls `apply_fog` directly, pass the result of the new `world_normal_without_normal_map` function, which works in both forward and deferred shaders. It can use screen space derivatives, so call it in uniform control flow:

```wgsl
// 0.20
apply_fog(
    view_bindings::fog,
    output_color,
    pbr_input.world_position.xyz,
    view_bindings::view.world_position.xyz,
    pbr_input.frag_coord.xy,
);

// 0.21
let world_normal = world_normal_without_normal_map(pbr_input);
apply_fog(
    view_bindings::fog,
    output_color,
    pbr_input.world_position.xyz,
    world_normal,
    view_bindings::view.world_position.xyz,
    pbr_input.frag_coord.xy,
);
```
