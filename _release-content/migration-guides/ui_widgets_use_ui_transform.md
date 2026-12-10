---
title: "`FeathersToggleSwitch` and `DragProxy` now position via `UiTransform`"
pull_requests: [26903]
---

`FeathersToggleSwitch` and `DragProxyPlugin` now move their visuals with `UiTransform::translation` instead of mutating `Node::left` and `Node::top`. This avoids triggering UI layout recalculations while toggling or dragging.

`FeathersToggleSwitch` now keeps its inner slide child anchored at `Node { left: percent(0), .. }` and toggles its position using `UiTransform::translation.x` (`Val::ZERO` when unchecked, `percent(100)` when checked) instead of switching `Node::left` between `percent(0)` and `percent(50)`.

- If your systems, themes, or tests inspect or override the toggle slide's horizontal position, use `UiTransform::translation.x` (or `UiGlobalTransform`) instead of `Node::left`.
- Avoid setting a custom `UiTransform::translation.x` on the toggle slide entity, as `ToggleSwitchPlugin` overwrites it on state changes.

`DragProxyPlugin` now anchors a `DragProxy` entity's `Node` at `PositionType::Absolute` with `left: Val::ZERO`, `top: Val::ZERO`, `right: Val::Auto`, and `bottom: Val::Auto`, and writes the pointer position (`Val2::px(...)`) to `UiTransform::translation`. `UiTransform::scale` and `UiTransform::rotation` are preserved.

- If you inspect a `DragProxy` entity's position in systems or tests, read `UiTransform::translation` (or `UiGlobalTransform`) instead of `Node::left` and `Node::top`.
- If you apply a custom `UiTransform::translation` (such as `Val2::percent(-50.0, -50.0)` to center the proxy on the cursor), place that offset on a child node instead, or use `DragProxy::offset` for logical pixel offsets:

```rust
// Before
commands.spawn((
    DragProxy {
        pointer_id,
        offset: Vec2::ZERO,
    },
    Node::default(),
    UiTransform::from_translation(Val2::percent(-50.0, -50.0)),
));

// After
commands.spawn((
    DragProxy {
        pointer_id,
        offset: Vec2::ZERO,
    },
    Node::default(),
    children![(
        Node::default(),
        UiTransform::from_translation(Val2::percent(-50.0, -50.0)),
    )],
));
```
