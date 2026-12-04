---
title: Tooltips
authors: ["@jbuehler23"]
pull_requests: [26788, 26789]
---

`bevy_ui_widgets` now decides when tooltips show and hide.
Add a `Tooltip` to an entity, and once the mouse pointer rests on it or a descendant, or visible keyboard focus stays on it, for the warmup in the `TooltipDelays` resource, a `ShowTooltip` event is sent to it.
`HideTooltip` follows when the pointer or focus moves away, when the window loses the pointer or focus, and when the entity is despawned.
A click, scroll or Escape hides the tooltip until the pointer moves to another entity, and no tooltip shows while a mouse button is held, so dragging a slider across other controls shows nothing.
Moving from one tooltip to the next within the cooldown shows the next one at once.

The events carry no styling: the app or a widget library spawns and despawns the popup.
`ShowTooltip::anchor` is the entity itself when it is a UI node, or the pointer position when it is something else, such as a mesh picked in the 3D scene.
`ShowTooltip::camera` names the camera whose UI the popup belongs to, so tooltips work in every window.

Each tooltip has a preferred side and can override the warmup, and `show_on_focus: false` limits it to the pointer.
Disabled entities still show their tooltips, which is a good place to say why they are disabled.

```rust
commands.spawn((
    Button,
    Tooltip {
        side: PopoverSide::Bottom,
        warmup: Some(Duration::from_millis(300)),
        ..Tooltip::new("Save the scene")
    },
));
```

For the popup itself, `TooltipPopup` places a node next to its `PopoverAnchor` on a preferred side, trying the anchor's start and end when centered does not fit, then the opposite side.
It is drawn above dialogs and menus and outside clipping containers, content without its own `Pickable` lets the pointer through, and it is listed as the description of the anchor's accessibility node.
