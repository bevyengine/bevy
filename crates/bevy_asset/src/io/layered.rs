use crate::io::{AssetReader, AssetReaderError, ErasedAssetReader, PathStream, Reader};
use alloc::{boxed::Box, vec::Vec};
use atomicow::CowArc;
use bevy_platform::collections::HashSet;
use futures_lite::StreamExt;
use std::path::Path;
use tracing::warn;

/// An [`AssetReader`] that tries multiple readers in order until one succeeds.
///
/// Assets and their metadata can come from different layers.
/// Directory listings include entries from all layers, with duplicates removed.
///
/// Errors other than `NotFound` are logged, and returned if no layer succeeds.
/// The exception is metadata, which is `NotFound` if any layer reports that, so defaults still apply.
pub struct LayeredAssetReader {
    layers: Vec<Box<dyn ErasedAssetReader>>,
}

impl LayeredAssetReader {
    /// Creates a new [`LayeredAssetReader`], with `layers` in priority order.
    pub fn new(layers: Vec<Box<dyn ErasedAssetReader>>) -> Self {
        Self { layers }
    }
}

fn skip(layer: usize, path: &Path, error: AssetReaderError, first: &mut Option<AssetReaderError>) {
    if !matches!(error, AssetReaderError::NotFound(_)) {
        warn!(
            "Skipping asset layer {layer} for {}: {error}",
            path.display()
        );
        first.get_or_insert(error);
    }
}

fn not_served(path: &Path, error: Option<AssetReaderError>) -> AssetReaderError {
    error.unwrap_or_else(|| AssetReaderError::NotFound(path.to_path_buf()))
}

impl AssetReader for LayeredAssetReader {
    async fn read<'a>(
        &'a self,
        path: CowArc<'a, Path>,
    ) -> Result<impl Reader + 'static, AssetReaderError> {
        let mut error = None;
        for (index, layer) in self.layers.iter().enumerate() {
            match layer.read(path.clone()).await {
                Ok(reader) => return Ok(reader),
                Err(e) => skip(index, &path, e, &mut error),
            }
        }
        Err(not_served(&path, error))
    }

    async fn read_meta<'a>(
        &'a self,
        path: CowArc<'a, Path>,
    ) -> Result<impl Reader + 'static, AssetReaderError> {
        let mut error = None;
        let mut missing = false;
        for (index, layer) in self.layers.iter().enumerate() {
            match layer.read_meta(path.clone()).await {
                Ok(reader) => return Ok(reader),
                Err(e) => {
                    missing |= matches!(e, AssetReaderError::NotFound(_));
                    skip(index, &path, e, &mut error);
                }
            }
        }
        // `AssetServer` only falls back to default metadata on `NotFound`.
        Err(not_served(&path, error.filter(|_| !missing)))
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        let mut listed = false;
        let mut error = None;
        for (index, layer) in self.layers.iter().enumerate() {
            match layer.read_directory(path).await {
                Ok(mut stream) => {
                    listed = true;
                    while let Some(entry) = stream.next().await {
                        if seen.insert(entry.clone()) {
                            entries.push(entry);
                        }
                    }
                }
                Err(e) => skip(index, path, e, &mut error),
            }
        }
        if !listed {
            return Err(not_served(path, error));
        }
        let stream: Box<PathStream> = Box::new(futures_lite::stream::iter(entries));
        Ok(stream)
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        let mut answered = false;
        let mut error = None;
        for (index, layer) in self.layers.iter().enumerate() {
            match layer.is_directory(path).await {
                Ok(true) => return Ok(true),
                Ok(false) => answered = true,
                Err(e) => skip(index, path, e, &mut error),
            }
        }
        if answered {
            Ok(false)
        } else {
            Err(not_served(path, error))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LayeredAssetReader;
    use crate::io::{
        memory::MemoryAssetReader, AssetReader, AssetReaderError, ErasedAssetReader, PathStream,
        Reader, VecReader,
    };
    use alloc::{boxed::Box, vec, vec::Vec};
    use atomicow::CowArc;
    use bevy_tasks::block_on;
    use futures_lite::StreamExt;
    use std::path::Path;

    struct Failing;

    impl AssetReader for Failing {
        async fn read<'a>(
            &'a self,
            _: CowArc<'a, Path>,
        ) -> Result<impl Reader + 'static, AssetReaderError> {
            Err::<VecReader, _>(AssetReaderError::HttpError(503))
        }

        async fn read_meta<'a>(
            &'a self,
            _: CowArc<'a, Path>,
        ) -> Result<impl Reader + 'static, AssetReaderError> {
            Err::<VecReader, _>(AssetReaderError::HttpError(503))
        }

        async fn read_directory<'a>(
            &'a self,
            _: &'a Path,
        ) -> Result<Box<PathStream>, AssetReaderError> {
            Err(AssetReaderError::HttpError(503))
        }

        async fn is_directory<'a>(&'a self, _: &'a Path) -> Result<bool, AssetReaderError> {
            Err(AssetReaderError::HttpError(503))
        }
    }

    #[test]
    fn layered_reader() {
        let top = MemoryAssetReader::default();
        top.root.insert_asset_text(Path::new("d/a.txt"), "top");
        let base = MemoryAssetReader::default();
        base.root.insert_asset_text(Path::new("d/a.txt"), "base");
        base.root.insert_asset_text(Path::new("d/b.txt"), "base");
        let layered =
            LayeredAssetReader::new(vec![Box::new(Failing), Box::new(top), Box::new(base)]);
        let reader: &dyn ErasedAssetReader = &layered;

        block_on(async {
            for (path, expected) in [("d/a.txt", "top"), ("d/b.txt", "base")] {
                let mut bytes = Vec::new();
                let path = CowArc::Borrowed(Path::new(path));
                let mut file = reader.read(path).await.unwrap();
                file.read_to_end(&mut bytes).await.unwrap();
                assert_eq!(bytes, expected.as_bytes());
            }
            let entries = reader.read_directory(Path::new("d")).await.unwrap();
            assert_eq!(entries.count().await, 2);
            let meta = reader
                .read_meta(CowArc::Borrowed(Path::new("d/a.txt")))
                .await;
            assert!(matches!(meta, Err(AssetReaderError::NotFound(_))));
        });
    }
}
