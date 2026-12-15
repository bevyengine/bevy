---
title: Tooltips
authors: ["@jbuehler23"]
pull_requests: [26788, 26789]
---

Bevy now has tooltips!
Add a `Tooltip` to a button or any other entity, and it shows when the player rests the mouse pointer on the entity or moves focus to it with a keyboard or gamepad.

```rust
commands.spawn((Button, Tooltip::new("Save the scene")));
```

Tooltips wait a moment before the first one shows, then show right away as the player moves along a row of controls.
A click, a scroll or Escape hides them, and nothing shows while a mouse button is held.
Widgets that are `InteractionDisabled` still show their tooltips, which is a good place to say why they are disabled.

The widget is headless. It triggers `ShowTooltip` and `HideTooltip` on the entity, and your app or a widget library draws the popup.
`TooltipPopup` places that popup next to the entity, moves it to another side when it does not fit, and draws it above dialogs and menus.
Screen readers announce the tooltip as the description of the entity.
