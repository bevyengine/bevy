---
title: "`clone_components` now clones all components; `clone_only::<B>` clones a bundle"
pull_requests: [27099]
---

`clone_components::<B>` is now `clone_only::<B>`. `clone_components` now clones all components.

This change was made to provide a simple API for cloning all components from an entity.

To migrate: all occurrences of `clone_components::<B>` now become `clone_only::<B>`.
