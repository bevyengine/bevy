---
title: Feathers uses Firava instead of Fira Sans
pull_requests: [26955]
---

`fonts::BOLD` and `fonts::BOLD_ITALIC` are removed from Feathers. Use `fonts::SANS` with `FontWeight::BOLD` and the italic style.

`fonts::REGULAR` and `fonts::ITALIC` are now variable Firava files.

Code that names the family `"Fira Sans"` and expects feathers' embedded fonts should use `"Firava"`, or `fonts::SANS`.

The embedded://bevy_feathers/assets/fonts/FiraSans-\*.ttf paths no longer exist.

For Greek or Cyrillic in feathers widgets, either enable system_font_discovery or load a font
and call `add_fallback_family(*b"Grek", …)` and `add_fallback_family(*b"Cyrl", …)`.
