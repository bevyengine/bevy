---
title: Transform propagation rework
pull_requests: [26229]
---

The mostly-internal details of how transform propagation works have been modified, improving performance
and eliminating subtle UB.

As an end user, the important thing to know is that transform propagation now uses a single system:
`propagate_transforms`, replacing `mark_dirty_trees`, `propagate_parent_transforms` and `sync_simple_transforms`.

As part of this change, the `TransformTreeChanged` marker component has been deleted,
as this tracking now occurs inside of a single system.
