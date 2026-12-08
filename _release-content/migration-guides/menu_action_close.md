---
title: "Menu popups stop pointer events, and `MenuAction` has a `CloseSubmenu` variant"
pull_requests: [26806]
---

A `MenuPopup` now stops pointer button, drag and scroll events (`PointerPress`, `PointerRelease`, `PointerClick`, `PointerCancel`, the drag events and `PointerScroll`) from bubbling past it, and keeps focus where it is when a part of it that cannot take focus is pressed.
An observer on an ancestor of a popup, such as the menu entity or a panel the menu sits in, no longer sees clicks made inside the popup, and pressing a divider or the padding of a popup no longer closes the menu.
Observe the popup or its items to react to those events instead.
Hover and move events still bubble.

`MenuAction` gained a `CloseSubmenu` variant, sent when a nested popup closes while the menus around it stay open.
A `SubmenuItem` handles it for its own popup, so it reaches a menu's owner only when sent from a popup that is not nested.
Matches on `MenuAction` need an arm for it, which can usually share the `CloseAll` arm:

```rust
match event.action {
    MenuAction::CloseAll | MenuAction::CloseSubmenu => close_popup(),
    // ...
}
```
