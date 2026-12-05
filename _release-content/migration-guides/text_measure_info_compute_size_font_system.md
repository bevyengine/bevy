---
title: "`TextMeasureInfo::compute_size`'s `FontCx` parameter has been removed"
pull_requests: [26825]
---

`TextMeasureInfo::compute_size`'s `_font_system: FontCx` parameter has been removed. It was not used for anything.

Consequently, the `font_system` field of `MeasureArgs` and the `font_system` parameter of `bevy_ui::layout::layout_tree::compute_layout` have also been removed. They only exisited to pass a `FontCx` through to `compute_size`.
