---
title: Fog volumes dim the light on surfaces
authors: ["@PathHuman"]
pull_requests: [26893]
---

Light passing through a `FogVolume` used to reach surfaces at full strength: a floor under thick smoke was lit as if the air were clear. The new `FogVolume::surface_shadows` lets fog dim directional, point and spot lights on their way to surfaces, so smoke and mist darken what lies beneath them.

At `0.0` (the default) nothing changes. At `1.0`, light is dimmed by the fog it crosses, following Beer's law with the volume's own `density_factor`, `absorption` and `scattering`: the denser or deeper the fog, the less light gets through. Values in between dim less.

```rust
commands.spawn((
    FogVolume {
        density_factor: 0.8,
        surface_shadows: 1.0,
        ..default()
    },
    Transform::from_scale(Vec3::new(8.0, 3.5, 5.0)),
));
```

It is computed while surfaces are lit, with no extra pass. See the new `fog_volume_surface_shadows` example. Not covered yet: rect lights, fog volumes with a `density_texture`, and WebGL2.
