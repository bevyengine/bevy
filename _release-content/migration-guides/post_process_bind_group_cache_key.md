---
title: "`PostProcessBindGroupCache::should_update` has been removed"
pull_requests: []
---

`PostProcessBindGroupCache::update` now does the check itself.
It takes a key for everything the bind groups hold besides the main textures, or `()` if there is nothing else.
`new` and `generate_bind_groups` take the same key.

```rust
// Before
if cache.should_update(view_target) {
    cache.update(view_target, builder);
}

// After
cache.update(view_target, uniform_buffer.id(), builder);
```
