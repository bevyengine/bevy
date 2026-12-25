---
title: Reset resources and components on state transitions
authors: ["@tetrationgames"]
pull_requests: [27178]
---

State scoping covers entities and messages, but resetting values still took a hand-written system for each one.

```rust
app.reset_on_enter::<Score>(GameState::InGame)
    .reset_on_exit::<Selection>(GameState::InGame)
    .reset_on_enter_with(GameState::InGame, |health: &mut Health| health.current = health.max);
```

These work on resources and components, setting each value to its `Default`.
The `_with` forms take a closure for partial or non-default resets.
The initial state counts as entered, so its resets replace values inserted while building the app.
