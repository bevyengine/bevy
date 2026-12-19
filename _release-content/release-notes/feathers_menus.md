---
title: Feathers submenus and context menus
authors: ["@jbuehler23"]
pull_requests: [26808]
---

Feathers now styles submenus and context menus.
`FeathersSubmenuItem` is a menu item with a chevron at its trailing edge that opens its `items` in a nested popup to its side, flipping to the other side near the window edge.
The first nested item lines up with the submenu item, an open submenu draws above the menu that holds it, and the submenu item stays highlighted while its submenu is open.

```rust
bsn! {
    @FeathersSubmenuItem {
        @caption: bsn! { @caption("More") },
        @items: bsn_list! {
            @FeathersMenuItem {
                @caption: bsn! { @caption("Nested") }
            }
        },
    }
}
```

`context_menu` builds the popup for a `ContextMenuRequest`, opened at the requested point with its first item focused:

```rust
commands.spawn((Node::default(), HasContextMenu)).observe(
    |request: On<ContextMenuRequest>, mut commands: Commands| {
        commands.spawn_scene(context_menu(
            request.event(),
            bsn_list! {
                @FeathersMenuItem {
                    @caption: bsn! { @caption("Copy") }
                }
            },
        ));
    },
);
```

See the menu and the context menu in the `feathers_gallery` example.
