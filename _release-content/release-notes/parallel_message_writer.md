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

Importantly, we don't recommend using this by default. Synchronization can be expensive, so measure before you use this tool!
In systems with heavy parallel work, the improvements can be significant however there's buffering overhead so it's not always faster than MessageWriter for systems with trivial work.

| Writer                               | Trivial work | About 240 ns per entity |
| ------------------------------------ | ------------ | ----------------------- |
| `MessageWriter`                      | 149 µs       | 24.5 ms                 |
| `Commands::write_message`            | 1.82 ms      | 27.8 ms                 |
| `ParallelMessageWriter`              | 203 µs       | 4.58 ms                 |
| `ParallelCommands` + `write_message` | 1.97 ms      | 6.63 ms                 |
