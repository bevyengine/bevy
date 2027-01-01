---
title: LoadBuilder::with_guard has been removed.
pull_requests: [27089]
---

`LoadBuilder::with_guard` has been removed because it was unreliable and difficult to use. Consider either polling
`AssetServer::is_loaded`/`AssetServer::load_state`. or using `AssetServer::wait_for_asset` to
asynchronously wait. See the `multi_asset_sync` example for a demonstration.
