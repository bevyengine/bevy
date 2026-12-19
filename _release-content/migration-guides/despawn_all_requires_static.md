---
title: "`World::despawn_all` now requires a `'static` lifetime on it's generics"
pull_requests: [27061]
---

The `despawn_all` commands and methods now require their generic parameters to
have a static lifetime. If you're passing external generics to these functions
they will themselves have to require a static lifetime.

```rust
// Before
fn despawn_all_mine<D: QueryData>(
    world: &mut World,
    mut cond: impl FnMut(D::Item<'_, '_>) -> bool
) {
    world.despawn_all_where::<(&MyComponent, D), ()>(|(_, data)| cond(data));
}

// After
fn despawn_all_mine<D: QueryData + 'static>(
    world: &mut World,
    mut cond: impl FnMut(D::Item<'_, '_>) -> bool
) {
    world.despawn_all_where::<(&MuComponent, D), ()>(|(_, data)| cond(data));
}
```
