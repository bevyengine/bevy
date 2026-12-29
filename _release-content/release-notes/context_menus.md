---
title: Context menus
authors: ["@jbuehler23"]
pull_requests: [26807]
---

`bevy_ui_widgets` now has context menus.
Add `HasContextMenu` to an entity, and a secondary click on it or a descendant, or the menu key or Shift+F10 (the standard shortcut where there is no menu key) while it or a descendant has focus, sends it a `ContextMenuRequest`.
The request names the clicked or focused descendant in `target`, so a list can tell which row was asked about.
It also carries the position the menu opens from and a `HitData` in `hit`, whose camera is the one whose UI the menu belongs to.
For a click it is the pointer hit, so an owner in the 3D scene can tell where it was clicked.
A click opens the menu at the pointer, and a key opens it at the bottom left corner of the focused entity.
Owners that are not UI nodes, such as a sprite or a mesh picked in the 3D scene, open the menu in the UI of the camera that picked them.

An observer of the request spawns the popup: a `ContextMenu`, which is a `MenuPopup`, placed with `ContextMenu::popover()` and a `PopoverAnchor::Point` at the requested position.
It focuses its first item when it opens.
From there it behaves like any other popup menu, including submenus.
It closes when an item is activated, on Escape, when focus leaves it, when its owner is despawned or when its window loses focus, and the popup is despawned.
Unless focus has already moved elsewhere, closing gives focus back to the entity that had it once the menu was requested, which is the right-clicked entity when it can take focus.
Only one context menu is open at a time, and its owner holds it in `OpenContextMenu`.

```rust
commands.spawn((Node::default(), HasContextMenu)).observe(
    |request: On<ContextMenuRequest>, mut commands: Commands| {
        let mut popup = commands.spawn((
            ContextMenu::new(request.entity),
            ContextMenu::popover(),
            PopoverAnchor::Point(request.position),
            children![(MenuItem, Text::new("Copy"))],
        ));
        if let Some(hit) = &request.hit {
            popup.insert(UiTargetCamera(hit.camera));
        }
    },
);
```
