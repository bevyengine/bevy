---
title: Popover anchors and arrows
authors: ["@jbuehler23"]
pull_requests: [26786, 26787]
---

A `Popover` no longer has to be a child of the node it is placed against.
Add a `PopoverAnchor` to place it next to another UI node with `PopoverAnchor::Entity`, or next to a point in UI space with `PopoverAnchor::Point`, such as the pointer position.
Without the component the popover is placed against its parent, as before.

A popover anchored to an entity is left where it is while that entity is missing or is drawn by another camera.

A direct child of the popover with `PopoverArrow` is placed just outside the edge of the popover that faces the anchor and rotated to point at it, and it follows the popover to whichever of its listed placements is chosen.
Draw the arrow pointing up and size its node to fit, and use a gap at least as large as the arrow's height.
The sides of the arrow keep a margin from the popover's corners, and it is hidden when the anchor is too small to reach from outside that margin.
`PopoverArrowPosition` on the same entity records the edge and offset it was placed at.
The arrow is positioned absolutely and ignores picking.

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
    children![(
        Node {
            position_type: PositionType::Absolute,
            width: px(12),
            height: px(6),
            ..default()
        },
        ImageNode::new(arrow_image),
        PopoverArrow { corner_margin: 10.0 },
    )],
));
```
