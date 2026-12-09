---
title: Parallel message writing
authors: ["@tetrationgames"]
pull_requests: [26885]
---

`ParallelMessageWriter<M>` is now available for cases where multiple systems write messages in parallel, or when heavy work is parallelized and written to via `par_iter` and the like.

Messages written this way are available at the next sync point.

```rust
fn cast_rays(rays: Query<(Entity, &Ray)>, hits: ParallelMessageWriter<RayHit>) {
    rays.par_iter().for_each(|(entity, ray)| {
        if let Some(target) = raycast(ray) {
            hits.write(RayHit { ray: entity, target });
        }
    });
}
```
