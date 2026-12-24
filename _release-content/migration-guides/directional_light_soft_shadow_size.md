---
title: "`DirectionalLight::soft_shadow_size` is replaced by `soft_shadows_enabled`"
pull_requests: [27168]
---

`DirectionalLight::soft_shadow_size` has been replaced by `DirectionalLight::soft_shadows_enabled`. The size of the light now comes from the `SunDisk` component, so that the softness of the shadows matches the size of the visible sun.

`SunDisk::angular_size` is the angular diameter of the light in radians. The old size did not have a unit, so it cannot be converted. Lights without a `SunDisk` use the size of the sun as seen from Earth, which only gives slightly soft shadows. Use a larger size for softer shadows:

```rust
// 0.20
commands.spawn(DirectionalLight {
    shadow_maps_enabled: true,
    soft_shadow_size: Some(10.0),
    ..default()
});

// 0.21
commands.spawn((
    DirectionalLight {
        shadow_maps_enabled: true,
        soft_shadows_enabled: true,
        ..default()
    },
    SunDisk {
        angular_size: 0.05,
        ..default()
    },
));
```

`SunDisk::OFF` has a size of zero, so lights that use it have hard shadows. To hide the sun but keep soft shadows, set only `SunDisk::intensity` to `0.0`.
