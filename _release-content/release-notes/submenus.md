---
title: Submenus
authors: ["@jbuehler23"]
pull_requests: [26806]
---

Menus in `bevy_ui_widgets` can now nest.
A `SubmenuItem` is a menu item whose first `MenuPopup` child is a nested menu.
The popup's `MenuFocusState` says whether it is open, and its `Visibility` and the item's `Expanded` follow it.
Give that popup a `Popover` to place it beside the item.
The nested menu opens when the pointer rests on the item for `SUBMENU_HOVER_DELAY`, on a click, on Enter or Space, or on the arrow key across the menu that holds the item, which is Right in a column and Down in a row such as a menu bar.
Focus moves to its first item.
Escape, or the opposite arrow key, closes only the nested menu and gives focus back to its item, while activating an item inside it closes every menu.
Clicking the item of an open submenu keeps it open and focuses the item.
A disabled submenu item, or one whose popup holds no items, does not open.

Hovering another item in the same menu closes the open submenu only after the same delay, so the pointer can cross other items on its way into the submenu.
The item has `Expanded` while its submenu is open, and tells assistive technology that it opens a menu.

Pointer button, drag and scroll events on a popup no longer bubble up past it, and pressing a divider or the padding of a popup no longer closes it.

A `MenuEvent` with the new `MenuAction::CloseSubmenu` closes only the nested popup that sent it.
An observer on the item can also spawn the popup with `MenuFocusState::Opening` when the item sends `MenuAction::Open`, and despawn it on `CloseSubmenu` or `CloseAll`.

```rust
commands.spawn((
    SubmenuItem,
    children![
        Text::new("More"),
        (
            MenuPopup::default(),
            children![(MenuItem, Text::new("Nested"))],
        ),
    ],
));
```
