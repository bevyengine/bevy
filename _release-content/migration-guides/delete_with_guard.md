---
title: LoadBuilder::with_guard has been deleted.
pull_requests: [27089]
---

`LoadBuilder::with_guard` has been deleted. Consider either polling
`AssetServer::is_loaded`/`AssetServer::load_state`. or using `AssetServer::wait_for_asset` to
asynchronously wait.
