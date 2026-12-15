---
title: "`GlobalAmbientLight` is no longer inserted by default"
pull_requests: [27000]
---

`LightPlugin` no longer inserts `GlobalAmbientLight`, so scenes have no ambient light by default.
To keep the old look, add `app.init_resource::<GlobalAmbientLight>()`.

Systems that access `Res<GlobalAmbientLight>` or `ResMut<GlobalAmbientLight>` must insert it first or use `Option<Res<GlobalAmbientLight>>`.
