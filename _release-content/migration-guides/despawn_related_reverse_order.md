---
title: "`despawn_related` and `despawn_children` now despawn entities in reverse order"
pull_requests: [27025]
---

`EntityWorldMut::despawn_related`, `EntityWorldMut::despawn_children`, `EntityCommands::despawn_related`, and `EntityCommands::despawn_children` now despawn related entities in reverse iteration order (back-to-front) instead of front-to-back.

Previously, despawning front-to-back removed index `0` from the `RelationshipTarget` collection on each `Relationship::on_discard` hook, shifting all remaining elements left on every removal and causing `O(N^2)` behavior for `Vec`, `SmallVec`, and `IndexSet`-backed relationships (such as `Children`). Iterating in reverse pops from the tail in `O(1)`, reducing the total cost to `O(N)`.

Most code needs no changes. If you rely on related entities being despawned front-to-back, collect and despawn the entities manually:

```rust
// 0.19 (despawned front-to-back)
world.entity_mut(parent).despawn_children();

// 0.20 (if front-to-back despawn order is strictly required)
if let Some(children) = world.get::<Children>(parent) {
    let to_despawn = children.to_vec();
    // Optional: detach first to avoid O(N^2) shifts if `ChildOf` is not needed during despawn hooks.
    // world.entity_mut(parent).detach_all_children();
    for child in to_despawn {
        world.despawn(child);
    }
}
```
