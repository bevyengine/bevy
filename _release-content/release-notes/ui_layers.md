---
title: UI layers
authors: ["@jbuehler23"]
pull_requests: [27042]
---

`UiLayer` places a UI node and its descendants on a layer that is drawn above every lower layer and receives interactions first.
Give the HUD, the pause menu and modal dialogs their own layers, and each one stays above the last however its nodes set their z-indices.
A `GlobalZIndex` now only competes with nodes on the same layer, so a damage number with a high `GlobalZIndex` in the HUD no longer covers the pause menu.
Nodes without a `UiLayer` are on the layer of their nearest ancestor that has one, or on layer `0`.
`UiLayer` has constants for common tiers, `DEFAULT`, `MENU`, `MODAL`, `TRANSITION` and `DEV_TOOLS`, and any other `i32` works too.

```rust
commands.spawn((Node::default(), UiLayer::DEFAULT));
commands.spawn((Node::default(), UiLayer::MENU));
```
