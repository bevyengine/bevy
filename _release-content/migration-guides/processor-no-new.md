---
title: AssetProcessor can no longer be constructed.
pull_requests: [27261]
---

`AssetProcessor::new` is now private. If you need to construct one, create an `App` with an
`AssetPlugin` with `use_asset_processor_override` set to `true`, and `mode` set to
`AssetMode::Processed`.
