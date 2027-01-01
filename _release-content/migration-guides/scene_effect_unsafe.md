---
title: "`SceneEffect::apply` is unsafe"
pull_requests: [27284]
---

`SceneEffect::apply` is now an `unsafe fn`, because the `BundleWriter` must only be used with the `World` of the `TemplateContext`. Add `unsafe` to your implementations of `SceneEffect`. An implementation must not replace `context.entity`. Applying a scene panics if one of its templates or effects replaces the `World`.

The fields `insert_relationship` and `insert_relationship_target` of `RelatedResolvedScenes` are now private. Use `RelatedResolvedScenes::new` to create it.
