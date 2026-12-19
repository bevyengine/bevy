---
title: UI compositing
authors: ["@ickshonpe"]
pull_requests: [27097]
---

`bevy_ui` now supports basic compositing through the `UiCompositeNode` component.

The `UiCompositeNode` node and all its non-lifted descendants are drawn using the given `UiCompositeNodeMaterial`. Composite nodes can be nested, in which case the innermost node is drawn with its material first and then the result is then drawn as part of the next innermost group.

```rust
// The panel and its children are drawn together as a single image at half opacity.
commands.spawn((
    Node {
        padding: UiRect::all(px(20)),
        ..default()
    },
    BackgroundColor(Color::BLACK),
    UiCompositeNode::opacity(0.5),
    children![Text::new("Hello")],
));
```
