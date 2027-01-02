---
title: Billboard Material
authors: ["@barsoosayque", "@tmstorey"]
pull_requests: [26411, 27048]
---

Billboards are meshes that always face the camera.
They're a classic way to bring 2D art into a 3D scene, such as character sprites, trees in the distance, particles, or icons above a character's head.

Bevy now has a built-in `BillboardMaterial`.
It's an extension over `StandardMaterial` using a `BillboardExtension`, so billboards are lit, textured and receive shadows like any other mesh:

```rust
commands.spawn((
    Mesh3d(meshes.add(Rectangle::new(1.0, 1.0))),
    MeshMaterial3d(billboard_materials.add(BillboardMaterial {
        base: StandardMaterial {
            base_color_texture: Some(asset_server.load("character.png")),
            alpha_mode: AlphaMode::Mask(0.5),
            ..default()
        },
        extension: BillboardExtension {
            lock_y: true,
            ..default()
        },
    })),
    Transform::from_xyz(0.0, 1.0, 0.0),
));
```

`BillboardExtension` has a `lock_y` setting that keeps the billboard upright, rotating it only around the world Y axis.
It also has a `screen_scale` setting to give it a constant scale on screen in physical pixels per world unit distance.

Billboards are rotated in the vertex shader, so they don't need per-frame `Transform` updates.
In addition, billboards that share a mesh can be batched together.

Culling bounds are automatically calculated from the mesh's `Aabb`, expanded into a cube that encloses the billboard at any rotation.
These bounds are used for both frustum and occlusion culling.
You can opt out with `NoFrustumCulling` or provide your own bounds with `NoAutoAabb`.

This is an initial implementation of the feature, and it has a few limitations for the time being:

- Billboards receive shadows but don't cast them, since in a shadow pass they would face the light instead of the camera
- Skinned and morphed meshes aren't supported
- Picking and raycasts don't work well yet, because they test against the unrotated mesh
