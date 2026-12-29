---
title: Included scenes are looked up when a scene is resolved
pull_requests: []
---

A scene that includes another scene (`bsn! { :"player.scene" }`) now keeps the resolved included scene. It was looked up again each time the scene was spawned. If an included scene asset changes, scenes that were already resolved keep the old one until they are loaded again.

- `ResolvedScene::include_cached` takes the `Arc<ResolvedSceneRoot>` in `ScenePatch::resolved` as a second argument.
- Resolving a scene now fails if an included scene is not resolved. `ApplySceneError::UnresolvedCachedScene` was replaced by `ResolveSceneError::UnresolvedCachedScene`. `ApplySceneError::MissingCachedScene` was removed, and `ResolveSceneError::MissingSceneDependency` is its counterpart.
- `ResolveContext::cached` was removed. The included scene belongs to the `ResolvedScene`.
- `ResolvedScene::get_or_insert_template`, `get_or_insert_from_template` and `get_or_insert_erased_template`, and `NameEntityReference::resolve_inline` no longer take a `ResolveContext`.
- `ErasedTemplate` has a new method, `component_type_id`. Types that implement `Template` have it already.
- If you implement `SceneEffect` for a type that adds a component, override `SceneEffect::component_type_id` to return the type of that component. A scene can then replace the component when it includes another scene that adds it.
