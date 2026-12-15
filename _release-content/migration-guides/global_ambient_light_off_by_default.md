---
title: "`GlobalAmbientLight` is now off by default"
pull_requests: [27000]
---

`GlobalAmbientLight::default()` now has a `brightness` of `0.0` instead of `80.0`.
To keep the old look, insert `GlobalAmbientLight { brightness: 80.0, ..default() }`.
