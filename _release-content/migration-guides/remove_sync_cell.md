---
title: bevy_platform::cell::SyncCell has been removed
pull_requests: [2702]
---

`bevy_platform::cell::SyncCell` has been removed in favor of the new `core::sync::SyncView`.

- replace uses of `SyncCell::get` with `SyncView::as_mut`
- replace uses of `SyncCell::to_inner` with `SyncView::into_inner`
