---
title: "`ContactShadows::thickness` is now relative to the length of a step"
pull_requests: [27296]
---

`ContactShadows::thickness` has been replaced by `ContactShadows::thickness_in_steps`, which is relative to the length of a ray marching step instead of a distance in world space. The length of a step is `length / linear_steps`.

The default is now `2.0`. With the default `length` and `linear_steps`, this is a thickness of `0.0375` instead of `0.1`, which makes the shadows of thin objects more accurate, but some contact shadows lighter.

To keep the previous look, convert the thickness to steps:

```rust
// 0.19
ContactShadows {
    thickness: 0.1,
    ..default()
}

// 0.20
ContactShadows {
    // thickness * linear_steps / length
    thickness_in_steps: 0.1 * 16.0 / 0.3,
    ..default()
}
```
