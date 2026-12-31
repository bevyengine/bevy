---
title: Const color constructors and palettes
authors: ["@tetrationgames"]
pull_requests: [26813]
---

`bevy_color` palettes can now be built entirely at compile time: alpha, hue and mixing methods
are `const` on every color space type (`Color` gets the alpha ones), and hex strings parse with
`Srgba::from_hex` and `Color::from_hex`, or the `srgba!` macro, which rejects invalid literals at
compile time.

```rust
use bevy_color::{srgba, Color, Oklcha, Srgba};

struct Chrome;

impl Chrome {
    const PANEL: Oklcha = Oklcha::lch(0.06, 0.0, 260.0);
    const TEXT: Color = Color::Oklcha(Self::PANEL.with_lightness(0.92));
    const DIM: Color = Color::Oklcha(Self::PANEL.with_lightness(0.72).with_alpha(0.6));
    const ACCENT: Oklcha = Oklcha::lch(0.83, 0.12, 225.0);
    const WARNING: Oklcha = Self::ACCENT.with_hue(90.0);
    const HOVER: Oklcha = Self::ACCENT.rotate_hue(15.0);
    const BETWEEN: Oklcha = Self::ACCENT.mix(&Self::WARNING, 0.5);
    const OCEAN: Srgba = srgba!("#2d4a7a");
}
```

Trait methods and color space conversions are still runtime-only.
