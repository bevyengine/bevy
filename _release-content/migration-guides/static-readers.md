---
title: AssetReader::read and AssetReader::read_meta now return 'static Readers.
pull_requests: [27215]
---

`AssetReader::read` and `AssetReader::read_meta` now must return a `'static` `Reader`. This means
reading files can no longer directly borrow from your asset source. You will need to use some
runtime "sharing" (e.g., `Arc`ing your data) for data that is shared between multiple readers.

```rust
// Before
impl AssetReader for MyReader {
    async fn read<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<impl Reader + 'a, AssetReaderError> {
        unimplemented!()
    }

    async fn read_meta<'a>(
      &'a self,
      path: &'a Path,
    ) -> Result<impl Reader + 'a, AssetReaderError> {
        unimplemented!()
    }

    // Everything else is the same...
}

// After

impl AssetReader for MyReader {
    async fn read<'a>(
        // Note: the self parameter is no longer `a.
        &self,
        // Note: we've changed to passing CowArc here, see the other migration guide.
        path: CowArc<'a, Path>,
    ) -> Result<impl Reader + 'static, AssetReaderError> {
        unimplemented!()
    }

    async fn read_meta<'a>(
      &self,
      path: CowArc<'a, Path>,
    ) -> Result<impl Reader + 'static, AssetReaderError> {
        unimplemented!()
    }

    // Everything else is the same...
}
```
