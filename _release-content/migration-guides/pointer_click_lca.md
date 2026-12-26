---
title: "`PointerClick` now targets the lowest common ancestor when press and release targets differ"
pull_requests: [27144]
---

Getting closer to the [W3C Pointer Events specification](https://www.w3.org/TR/pointerevents/#event-dispatch):

Previously, we fired `PointerClick` when the pointer pressed and released over the exact same entity.
If you nudge the mouse at all mid-click, you can easily miss the entity. Say you click text on a button,
the whole event can disappear if your pointer migrates from the text area to the button area, despite both being
"clickable".

Now it will work like this:

- If the pointer is released while captured via `PointerCaptureMap`, `PointerClick` targets the capturing entity.
- If the pressed and released entities are the same, `PointerClick` targets that entity.
- If the pressed and released entities are different, `PointerClick` targets their lowest common inclusive ancestor.
- If they share no common ancestor, no `PointerClick` gets emitted.

Dragging from one widget onto a sibling now emits a `PointerClick` targeting their lowest common ancestor.
Containers that handle clicks for focus clearing or selection should handle this.
If you want an observer on a container to react only to clicks on specific descendants (ignoring clicks that land on the container itself), you can look at `click.original_event_target()`:

```rust
fn on_container_click(
    click: On<PointerClick>,
    items: Query<(), With<MyItem>>,
    parents: Query<&ChildOf>,
) {
    let target = click.original_event_target();
    if target == click.entity {
        return;
    }
    let clicked_item = items.contains(target)
        || parents
            .iter_ancestors(target)
            .take_while(|&ancestor| ancestor != click.entity)
            .any(|ancestor| items.contains(ancestor));
    if !clicked_item {
        return;
    }
    // Handle item click...
}
```
