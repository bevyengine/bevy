---
title: AssetPaths are "fully qualified" and default:// maps to the default asset source.
pull_requests: [26819]
---

When loading an asset, the string you pass to `asset_server.load()` is converted into an
`AssetPath`. The `AssetPath` holds three pieces: the asset source ID, the path, and the subasset
name. For example, for the string `weird://a/b/c#d/e/f`, the asset source ID is `weird`, the path is
`a/b/c` and the subasset name is `d/e/f`.

If however you omitted the asset source, this would become [`AssetSourceId::Default`]. Now, in Bevy
0.21, omitting the asset source will automatically fill in `default`. The result is that now all
`AssetPath`s are "fully qualified". This also means that loading `a/b/c` and `default://a/b/c` will
point to the same asset!

This has resulted in several API changes:

- `AssetSourceId` has been deleted. Uses of `AssetSourceId::Name` should just pass the `CowArc`
  directly. Uses of `AssetSourceId::Default` should be replaced with `DEFAULT_ASSET_SOURCE_NAME`.
- `App::register_asset_source` now takes a string (or any type convertible to `CowArc<'a, str>`)
  instead of an `AssetSourceId`.
- `AssetPath::resolve_str` and `AssetPath::resolve_embed_str` have been deleted. Call
  `AssetPath::resolve` and `AssetPath::resolve_embed` instead.
- `AssetPath::resolve` and `AssetPath::resolve_embed` now takes a `&str` instead of an `AssetPath`.
  If you were using these versions that take an `AssetPath`, come chat with us to tell us about your
  use case!
- `AssetSource::id` has been renamed to `AssetSource::name`.
- `AssetSources::ids` has been renamed to `AssetSources::names`.
