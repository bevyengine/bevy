---
title: AssetProcessor no longer has a `server` method.
pull_requests: [27261]
---

`AssetProcessor::server` has been deleted. Access the `AssetServer` directly from the world if
needed, or access the processor's sources with `AssetProcessor::sources`.
