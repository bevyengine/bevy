---
title: Checkable menu items
authors: ["@jbuehler23"]
pull_requests: [26728]
---

Menus can now contain items that toggle a setting on and off, such as "Show Grid" in a view menu.

The headless `MenuItemCheckbox` widget is a `MenuItem` that accessibility tools report as a checkable menu item.
Activating it with a click or the keyboard emits a `ValueChange<bool>` with the new value and closes the menu, like a normal item does.
As with `Checkbox`, the app owns the `Checked` component, and `checkbox_self_update` can keep it in sync.

`FeathersMenuItemCheckbox` draws a check mark in front of the caption while the item is checked.

```rust
bsn! {
    @FeathersMenuItemCheckbox {
        @caption: bsn! { @caption("Show Grid") }
    }
    Checked
    on(checkbox_self_update)
}
```
