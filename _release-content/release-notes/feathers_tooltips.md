---
title: Feathers tooltips
authors: ["@jbuehler23"]
pull_requests: [26790]
---

Feathers now draws tooltips. Give a widget a `Tooltip` and `FeathersTooltipPlugin`, which `FeathersPlugins` adds, shows a themed popup with an arrow pointing at the widget while the tooltip is shown.
`Tooltip::default()`, which has no text, shows the widget's `AccessibleLabel`.

```rust
let tooltip = Tooltip::new("Save the scene");
bsn! {
    @FeathersButton {
        @caption: bsn! { @caption("Save") }
    }
    tooltip
}
```

For more than a line of text, add `FeathersTooltipContent` with a function that builds the content from the widget's entity and the world.
It runs each time the tooltip is shown, and a shown tooltip updates in place when its `Tooltip` or content component changes.

`FeathersTooltip` is the popup on its own, which can be spawned as a child of a widget or with a `PopoverAnchor`. The `tokens::TOOLTIP_BG`, `TOOLTIP_BORDER` and `TOOLTIP_TEXT` tokens set its colors.

See the tooltips in the `feathers_gallery` example.
