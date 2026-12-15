---
title: "`GlobalAmbientLight` is no longer inserted by default"
pull_requests: [27000]
---

`LightPlugin` no longer inserts `GlobalAmbientLight`, so scenes have no ambient light by default.

Ambient light adds the same flat color to every surface, from every direction, regardless of its surroundings.
This washes out shading, lifts every shadow to the same grey, and makes scenes look flat.
It is also added on top of every other source of indirect light, so scenes lit by an environment map or irradiance volume still received the default ambient light unless they removed it.
Other engines don't light scenes this way by default: Unreal has no constant ambient term and gets indirect light from a Sky Light or Lumen, and Unity derives its default ambient lighting from the skybox.

For better indirect lighting, use one of:

- `EnvironmentMapLight` on a camera, for diffuse lighting and reflections from prefiltered cubemaps.
- `GeneratedEnvironmentMapLight`, to filter a single cubemap at runtime.
- `AtmosphereEnvironmentMapLight`, to light the scene from a procedural `Atmosphere`.
- `IrradianceVolume` with a `LightProbe`, for baked indirect light that varies across the scene.
- `Lightmap`, for baked per-mesh lighting.
- `SolariLighting` (experimental), for real-time ray-traced global illumination.

To keep the old look, add `app.init_resource::<GlobalAmbientLight>()`, or add `AmbientLight` to a camera to set it for that camera only.

Systems that access `Res<GlobalAmbientLight>` or `ResMut<GlobalAmbientLight>` must insert it first or use `Option<Res<GlobalAmbientLight>>`.
