---
title: SVG Assets
authors: ["@rossleonardy"]
pull_requests: [26602, 26737]
---

SVG is the standard format for vector graphics.
There's a huge ecosystem of artists and designers who produce them,
and a lot of existing assets that Bevy users should be able to use.

With the `svg` cargo feature enabled, Bevy can load `.svg` files in two ways, depending on how you want to use them.

## 1. SVGs as images

`SvgImageLoader` loads an `.svg` file, rasterizes it, and gives you a `Handle<Image>`.
It's the default loader for `.svg` files and works like any other image format loader,
so you can use the result in UI `ImageNode`s, sprites, textures, et cetera.

In `bsn!` templates, you can use a path to an `.svg` file anywhere you can use an image:

```rust
bsn! {
    ImageNode {
        image: "branding/icon.svg"
    }
}
```

SVGs are rasterized at their intrinsic size by default. To rasterize them at another size, use `SvgImageLoaderSettings`:

```rust
let icon: Handle<Image> = asset_server
    .load_builder()
    .with_settings(|settings: &mut SvgImageLoaderSettings| {
        settings.size = SvgRasterSize::Height(48);
    })
    .load("branding/icon.svg");
```

`SvgRasterSize` can also scale the intrinsic size (`Scale`), set the width (`Width`), or fit the image inside a box (`Fit`).
The SVG's aspect ratio is always kept.

By default, the loader generates mipmaps, rasterizing each level from the vector source so smaller levels stay sharp.
This is useful for textures and images that are drawn at a different size than they were loaded at.
For images that are always drawn at their own size, such as UI icons, you can turn mipmaps off:

```rust
let icon: Handle<Image> = asset_server
    .load_builder()
    .with_settings(|settings: &mut SvgImageLoaderSettings| {
        settings.generate_mipmaps = false;
    })
    .load("branding/icon.svg");
```

`SvgImageLoaderSettings` also sets the image's `sampler` and `asset_usage`.
The image loader always rasterizes the whole document. To rasterize individual elements, load the file as an `Svg`, not an `Image`.

## 2. SVGs as documents

If you load an `.svg` file as an `Svg` instead of an `Image`, you can keep the parsed document in memory.
You can then rasterize the whole document, or any element in it, as many times and at as many sizes as you like.

To load an `.svg` file as an `Svg` document, add a `.meta` file specifying `SvgDocumentLoader` (for example, `icon_sheet.svg.meta`):

```ron
(
    meta_format_version: "1.0",
    asset: Load(
        loader: "bevy_image::svg::SvgDocumentLoader",
        settings: (),
    ),
)
```

Then you can load it as an `Svg` and rasterize a single icon from a sheet of icons by its `id`:

```rust
let icon_sheet: Handle<Svg> = asset_server.load("icon_sheet.svg");

// Once it has loaded:
let svg = svgs.get(&icon_sheet).unwrap();
let filter_icon: Image = svg.to_image(SvgImageOptions {
    selector: SvgSelector::ElementById("filter".into()),
    size: SvgRasterSize::Height(24),
    ..default()
})?;
let filter_icon: Handle<Image> = images.add(filter_icon);
```

You can directly parse SVG data with `Svg::parse`.
For full control over placement, such as packing icons into an atlas,
`Svg::raster_layout` and `Svg::rasterize` give you raw RGBA pixels.

## Caveats

- `<text>` and `<image>` elements are not supported. The loader skips them with a warning.
- Files referenced by `<image>` are never read.
- Animation, scripting and `<foreignObject>` are not supported.
- Only elements that are drawn can be selected by `id`. Ids inside `<defs>` or `<symbol>` aren't found.
  To select an icon from a `<symbol>` sprite sheet, give the `<use>` element that draws it an `id` and select that.
