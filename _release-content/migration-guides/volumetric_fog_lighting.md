---
title: "Volumetric fog is lit differently: light attenuation, and the phase function for point and spot lights"
pull_requests: [26796]
---

The light scattered by a `FogVolume` (volumetric fog with `VolumetricLight`s) has changed in two ways. Scenes that use volumetric fog will look different.

Lights are now attenuated over the fog they actually cross to reach each point of the volume: up to the edge of the `FogVolume` for a `DirectionalLight`, and up to the light, or the volume's edge if it is nearer, for a `PointLight` or `SpotLight`.
Previously every light was attenuated over the volume's whole bounding radius, wherever the light and the point were, so the fog got darker as the volume got larger.
Fog is now brighter close to a light and on the side of the volume the light comes in by, and large or dense volumes that were almost unlit are now lit.

`PointLight`s and `SpotLight`s are now scattered with the same Henyey-Greenstein phase function as `DirectionalLight`s, so `FogVolume::scattering_asymmetry` applies to them.
Previously they were scattered as if the phase function were 1.
Their fog is now dimmer: multiplied by 1/4π (about 0.08) with `scattering_asymmetry: 0.0`, and with the default of `0.5` by about 0.48 when looking toward the light, 0.04 from the side and 0.02 when looking away from it.

If this changes the look of your scene:

- `FogVolume::light_intensity` scales the fog of every light in that volume. Lower it if the fog is now too bright, raise it if it is too dim.
- There is no per-light control. If only the fog of a `PointLight` or `SpotLight` is too dim, raise that light's `intensity`, which also brightens the surfaces it lights.
- `FogVolume::scattering_asymmetry` now changes how the fog of point and spot lights looks from different directions. Use `0.0` for fog that looks the same from every side.
