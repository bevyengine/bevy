---
title: Removed `InlineBoxKind`
pull_requests: [27115]
---

`InlineBoxKind` and the `InlineBox::kind` field have been removed, and `TextLayoutInfo::inline_boxes` has changed from `Vec<(Entity, InlineBoxKind, Rect)>` to `Vec<(Entity, Rect)>`.

This follows the update to `parley` 0.14, which removed `parley::InlineBoxKind`. All `InlineBox`es are now laid out in-flow; use a zero-sized `InlineBox` (`size: Vec2::ZERO`) where `InlineBoxKind::OutOfFlow` was previously used.

```rust
// Before
InlineBox {
    kind: InlineBoxKind::InFlow,
    size: Vec2::new(20.0, 10.0),
};

for (entity, _kind, rect) in &text_layout_info.inline_boxes {
    // ...
}

// After
InlineBox {
    size: Vec2::new(20.0, 10.0),
};

for (entity, rect) in &text_layout_info.inline_boxes {
    // ...
}
```
