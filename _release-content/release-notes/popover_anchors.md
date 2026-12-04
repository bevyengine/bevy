---
title: Popover anchors
authors: ["@jbuehler23"]
pull_requests: [26786]
---

A `Popover` no longer has to be a child of the node it is placed against.
Add a `PopoverAnchor` to place it next to another UI node with `PopoverAnchor::Entity`, or next to a point in UI space with `PopoverAnchor::Point`, such as the pointer position.
Without the component the popover is placed against its parent, as before.

A popover anchored to an entity is left where it is while that entity is missing or is drawn by another camera.

```rust
commands.spawn((
    Node::default(),
    Popover {
        positions: vec![PopoverPlacement {
            side: PopoverSide::Top,
            align: PopoverAlign::Center,
            gap: 8.0,
        }],
        window_margin: 4.0,
    },
    PopoverAnchor::Entity(button),
));
```
