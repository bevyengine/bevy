---
title: Radial gradient focal offset
pull_requests: []
---

`RadialGradient` now has a `focal_offset: UiPosition` field that moves the color origin without moving the gradient’s outline.

- Add `focal_offset: default()` to exhaustive struct literals to keep the focus centered.
- Add `..` to exhaustive patterns that ignore the new field.
- `RadialGradient::new` and literals using `..default()` need no changes.

Named and reflected data without the field defaults to a centered focus. Check positional binary formats and older readers separately.
