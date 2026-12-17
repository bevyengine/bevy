---
title: Gltf assets are now much more direct.
pull_requests: [26929, 27019]
---

Previously, `Gltf` assets had many different subassets. Some of these like `Image` and `Mesh` were
useful directly -- many of our Bevy APIs accept these handles directly. However, some were specific
to `Gltf`, like `GltfMesh`, `GltfMaterial`, `GltfNode`, and `GltfSkin`. These are mostly only useful
if you want to access the data directly (the contents of the `GltfMesh`, as opposed to just
referencing its `Handle`).

Having these `Gltf` pieces be separate subassets made them harder to access. You had to get the
handle from the `Gltf`, then get the `Res<Assets<GltfMesh>>`, and then call `.get()` on that with
the handle. This is cumbersome!

In this release, `Gltf` now just stores these pieces directly. `Image`, `Mesh`, and other
Bevy-native parts remain as subassets so you can reference them by handle. These are the resulting
changes:

- `Gltf::named_meshes`, `Gltf::named_materials`, `Gltf::named_nodes`, `Gltf::named_skins`, and
  `Gltf::named_animations` now all store indices into their appropriate `Vec`s.
- `GltfMesh`, `GltfMaterial`, `GltfNode`, and `GltfSkin` no longer store their index.
- `GltfPrimitive::index` and `GltfPrimitive::parent_mesh_index` have been removed.
- `Gltf::animations` now stores a `GltfAnimation` struct holding the clip handle (instead of
  `Gltf::animations` holding the handles directly). Note: the clip handle is only held if the
  `bevy_gltf/bevy_animation` feature is enabled.
- `GltfExtensionHandler::on_material` now takes a `GltfMaterialKey` instead of a label and a handle.
- `GltfExtensionHandler::on_spawn_mesh_and_material` now takes a `GltfMaterialKey` instead of a
  label.
- `GltfExtensionHandler::on_material` is now called for the default GLTF material.
- `GltfExtensionHandler::on_animations_collected` now takes a slice of `GltfAnimation`s, and the
  mapping from animation name to its index into that slice.
