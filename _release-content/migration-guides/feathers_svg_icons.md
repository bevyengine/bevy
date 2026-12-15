---
title: Feathers icons are drawn from SVG documents
pull_requests: []
---

Feathers and the inspector now draw their icons from SVG documents instead of PNG images, so
icons stay sharp at any scale factor.

The `icon` and `icon_untinted` templates in `bevy_feathers::display` take the asset path of an
SVG document instead of an image. The paths in `bevy_feathers::constants::icons` now end in
`.svg`.

`.svg` files load as `Image`s by default, so an SVG used as an icon needs a `.meta` file beside it
that selects `SvgDocumentLoader`:

```ron
(
    meta_format_version: "1.0",
    asset: Load(
        loader: "bevy_image::svg::SvgDocumentLoader",
        settings: (),
    ),
)
```

For icons embedded with `embedded_asset!`, embed the `.meta` file too:

```rust
embedded_asset!(app, "icons/my_icon.svg");
embedded_asset!(app, "icons/my_icon.svg.meta");
```

To keep showing a PNG or other image, spawn an `ImageNode` yourself:

```rust
// Before
bsn! { @icon("icons/my_icon.png") }

// After
bsn! {
    Node { height: px(14) }
    ImageNode { image: "icons/my_icon.png" }
    ThemedIcon
}
```

The `bevy_feathers` cargo feature no longer enables `png`.
