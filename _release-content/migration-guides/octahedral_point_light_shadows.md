---
title: Point light shadows use octahedral shadow maps
pull_requests: [26736]
---

Point lights now render their shadows into a single octahedral shadow map, in one render pass, instead of six cubemap faces.

- `PointLightShadowMap::size` is now the width and height of the octahedral map. The default changed from `1024` to `3072`, which keeps the coarsest texels the same size as before. Multiply custom sizes by 3 to keep a similar quality.
- `PointLight` requires `VisibleMeshEntities` instead of `CubemapFrusta` and `CubemapVisibleEntities`, like `SpotLight`. `update_point_light_frusta` was removed, as point lights only cull against the sphere of their range. `CubemapFrusta`, `CubemapVisibleEntities`, `CubeMapFace`, `CUBE_MAP_FACES` and `face_index_to_name` were removed, as nothing uses them anymore.
- The `NO_CUBE_ARRAY_TEXTURES_SUPPORT` shader def was removed, as no shader uses it anymore.
- `LightEntity::Point` no longer has a `face_index` field.
- The `point_shadow_textures` view binding is now a `texture_depth_2d_array` (`texture_depth_2d` on WebGL 2). The `sample_shadow_cubemap*` shader functions were renamed to `sample_point_shadow_map*`, and take the offset from the light in octahedral shadow space, which `octahedral_shadows::octahedral_shadow_space` converts to.
- Point light shadow views draw every mesh once per octant. Custom prepass vertex shaders that cast point light shadows must handle the `OCTAHEDRAL_SHADOW_MAP` shader def like `prepass.wesl` does: divide `instance_index` by `octahedral_shadows::OCTAHEDRAL_SHADOW_OCTANTS` to find the mesh, project the vertex into its octant, and write the octant's `clip_distances`, or `octahedral_shadow_clip_distances` when `OCTAHEDRAL_SHADOW_MAP_CLIP_EMULATION` is set. In that case, custom prepass fragment shaders must call `prepass_io::octahedral_shadow_clip`. As `clip_distances` is a vertex output only, leave out fragment entry points in the same file when `OCTAHEDRAL_SHADOW_MAP_CLIP_DISTANCES` is set.
- Custom render commands that draw meshes in the shadow phase must draw each instance `ViewInstanceMultiplier` times.
