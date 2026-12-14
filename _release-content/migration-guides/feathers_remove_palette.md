---
title: Remove `bevy_feathers::palette`
pull_requests: []
---

`bevy_feathers::palette` has been removed. Each built-in theme (`bevy_feathers::dark_theme` and `bevy_feathers::light_theme`) now defines its own internal semantic color constants.

- For themed UI styling, use `UiTheme` and design tokens in `bevy_feathers::tokens` (e.g. `ThemeBackgroundColor`, `ThemeBorderColor`, `ThemeTextColor`, or `theme.color(&tokens::...)`).
- For unthemed basic colors, use `Color::NONE`, `Color::BLACK`, `Color::WHITE`, or `bevy_color::palettes`.
