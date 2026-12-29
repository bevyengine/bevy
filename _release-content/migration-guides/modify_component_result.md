---
title: "`modify_component` returns a `Result` instead of a nested `Option`"
pull_requests: [27059]
---

- `World::modify_component` and `modify_component_by_id` now return a `Result`, rather than a nested `Result<Option>`
- `EntityWorldMut::modify_component` and `modify_component_by_id` also return `Result<R, ModifyComponentError>` instead of `Option<R>`. The `World` versions wrap entity fetch failures as `ModifyComponentError::EntityFetch`, where they previously returned `EntityMutableFetchError` directly.

A missing component, previously `Ok(None)` or `None`, is now `ModifyComponentError::MissingComponent`.
