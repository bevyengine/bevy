---
title: Try entity commands are now been deprecated
pull_requests: [26766]
---

The `EntityCommands` that start with `try_*` are now being deprecated as that will now be the default behaviour for the non try variants.

This is done because these errors generally just add noise to the console, and due to the actual execution of these commands being deferred; are not suited to be handled at an individual systems level.

If you wish to retain the previous behaviour of the non `try_*` variants, you can use the new `warn_` versions.

```rust
/// 0.20
entity_commands.try_insert(SomeComponent);
entity_commands.try_despawn();
entity_commands.despawn();

/// 0.21
entity_commands.insert(SomeComponent);
entity_commands.despawn();
entity_commands.warn_despawn();
```
