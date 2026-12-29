---
title: Firava and fallback fonts in Feathers
authors: ["@viridia"]
pull_requests: [26955]
---

Bevy Feathers now uses Firava, a variable version of the Fira Sans font. This gives developers
access to the full range of font weights from 100 to 900, not just Regular or Bold.

The look of Feathers has not changed.

The embedded fonts shrink from about 1.9 MB to about 330 KB. This is largely due to the fact that
Firava drops support for Cyrillic and Greek scripts. To mitigate this, two new examples have been
added that demonstrate how to display glyphs in other scripts besides Latin.

A new API has been added for adding fallback fonts: `FontCx::add_fallback_family`. This takes fonts
per script, for example Devanagari for India or Thai for Thailand.

With system_font_discovery, OS fonts fill in other scripts automatically.
