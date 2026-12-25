---
title: "`ContactShadows` has a new `compute` field"
pull_requests: [27209]
---

`ContactShadows` has a new `compute: bool` field, which moves the contact shadows of one directional light into a compute pass.
It defaults to `false`, which preserves the previous behavior.

If you construct `ContactShadows` without `..Default::default()`, add `compute: false`.

`ContactShadowsUniform` has a new `mask_light: u32` field, which must be `u32::MAX` if the compute pass isn't used.
Its `_padding` field, which only existed with the `webgl` feature, has been removed.
