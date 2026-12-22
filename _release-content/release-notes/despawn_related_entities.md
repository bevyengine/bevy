---
title: "`despawn_related_entities`"
authors: ["@rossleonardy"]
pull_requests: [27083]
---

`EntityWorldMut` and `EntityCommands` now have a `despawn_related_entities` method for despawning a specific subset of related entities in `O(N + K)` time instead of `O(N * K)` for ordered collections like `Children`:

```rust
commands
    .entity(parent)
    .despawn_related_entities::<Children>(&[child_a, child_c]);
```

Kept related entities preserve their relative order, while the despawned subset is moved to the back of the collection before despawning (which hooks and observers can observe).
