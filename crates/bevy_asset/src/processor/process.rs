use core::any::TypeId;

use crate::{
    io::{
        AssetReaderError, AssetWriterError, MissingAssetWriterError,
        MissingProcessedAssetReaderError, MissingProcessedAssetWriterError, Reader, Writer,
    },
    loaders::AssetLoaders,
    meta::{
        AssetAction, AssetHash, AssetMeta, AssetMetaDyn, ProcessDependencyInfo, ProcessedInfo,
        ProcessedInfoMinimal, Settings,
    },
    processor::AssetProcessor,
    saver::{AssetSaver, SavedAsset},
    transformer::{AssetTransformer, IdentityAssetTransformer, TransformedAsset},
    validate_path, AssetIndex, AssetLoadError, AssetLoader, AssetMetaCheck, AssetPath, AssetServer,
    AssetServerMode, DeserializeMetaError, DropEvent, ErasedAssetLoader, ErasedLoadedAsset, Handle,
    LoadContext, LoadContextBackend, LoadDirectError, LoadedAsset, LoadedUntypedAsset,
    MissingAssetLoaderForExtensionError, MissingAssetLoaderForTypeNameError, ReadAssetError,
    ReaderRef, StrongHandle, UnapprovedPathMode, UntypedHandle,
};
use alloc::{
    borrow::ToOwned,
    boxed::Box,
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};
use bevy_ecs::error::{BevyError, ErrorChain};
use bevy_platform::{
    collections::{hash_map::Entry, HashMap},
    sync::{Mutex, PoisonError},
};
use bevy_reflect::TypePath;
use bevy_tasks::{BoxedFuture, ConditionalSendFuture};
use bevy_utils::TypeIdHashMap;
use crossbeam_channel::{bounded, Sender};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Asset "processor" logic that reads input asset bytes (stored on [`ProcessContext`]), processes the value in some way,
/// and then writes the final processed bytes with [`Writer`]. The resulting bytes must be loadable with the given [`Process::OutputLoader`].
///
/// This is a "low level", maximally flexible interface. Most use cases are better served by the [`LoadTransformAndSave`] implementation
/// of [`Process`].
pub trait Process: TypePath + Send + Sync + Sized + 'static {
    /// The configuration / settings used to process the asset. This will be stored in the [`AssetMeta`] and is user-configurable per-asset.
    type Settings: Settings + Default + Serialize + for<'a> Deserialize<'a>;
    /// The [`AssetLoader`] that will be used to load the final processed asset.
    type OutputLoader: AssetLoader;
    /// Processes the asset stored on `context` in some way using the settings stored on `meta`. The results are written to `writer`. The
    /// final written processed asset is loadable using [`Process::OutputLoader`]. This load will use the returned [`AssetLoader::Settings`].
    fn process(
        &self,
        context: &mut ProcessContext,
        settings: &Self::Settings,
        writer: &mut Writer,
    ) -> impl ConditionalSendFuture<
        Output = Result<<Self::OutputLoader as AssetLoader>::Settings, ProcessError>,
    >;
}

/// A flexible [`Process`] implementation that loads the source [`Asset`] using the `L` [`AssetLoader`], then transforms
/// the `L` asset into an `S` [`AssetSaver`] asset using the `T` [`AssetTransformer`], and lastly saves the asset using the `S` [`AssetSaver`].
///
/// When creating custom processors, it is generally recommended to use the [`LoadTransformAndSave`] [`Process`] implementation,
/// as it encourages you to separate your code into an [`AssetLoader`] capable of loading assets without processing enabled,
/// an [`AssetTransformer`] capable of converting from an `L` asset to an `S` asset, and
/// an [`AssetSaver`] that allows you save any `S` asset. However you can
/// also implement [`Process`] directly if [`LoadTransformAndSave`] feels limiting or unnecessary.
///
/// If your [`Process`] does not need to transform the [`Asset`], you can use [`IdentityAssetTransformer`] as `T`.
/// This will directly return the input [`Asset`], allowing your [`Process`] to directly load and then save an [`Asset`].
/// However, this pattern should only be used for cases such as file format conversion.
/// Otherwise, consider refactoring your [`AssetLoader`] and [`AssetSaver`] to isolate the transformation step into an explicit [`AssetTransformer`].
///
/// This uses [`LoadTransformAndSaveSettings`] to configure the processor.
///
/// [`Asset`]: crate::Asset
#[derive(TypePath)]
pub struct LoadTransformAndSave<
    L: AssetLoader,
    T: AssetTransformer<AssetInput = L::Asset>,
    S: AssetSaver<Asset = T::AssetOutput>,
> {
    loader: Option<L>,
    transformer: T,
    saver: S,
}

impl<L: AssetLoader, S: AssetSaver<Asset = L::Asset>> From<S>
    for LoadTransformAndSave<L, IdentityAssetTransformer<L::Asset>, S>
{
    fn from(value: S) -> Self {
        LoadTransformAndSave {
            loader: None,
            transformer: IdentityAssetTransformer::new(),
            saver: value,
        }
    }
}

/// Settings for the [`LoadTransformAndSave`] [`Process::Settings`] implementation.
///
/// `LoaderSettings` corresponds to [`AssetLoader::Settings`], `TransformerSettings` corresponds to [`AssetTransformer::Settings`],
/// and `SaverSettings` corresponds to [`AssetSaver::Settings`].
#[derive(Serialize, Deserialize, Default)]
pub struct LoadTransformAndSaveSettings<LoaderSettings, TransformerSettings, SaverSettings> {
    /// The [`AssetLoader::Settings`] for [`LoadTransformAndSave`].
    pub loader_settings: LoaderSettings,
    /// The [`AssetTransformer::Settings`] for [`LoadTransformAndSave`].
    pub transformer_settings: TransformerSettings,
    /// The [`AssetSaver::Settings`] for [`LoadTransformAndSave`].
    pub saver_settings: SaverSettings,
}

impl<
        L: AssetLoader,
        T: AssetTransformer<AssetInput = L::Asset>,
        S: AssetSaver<Asset = T::AssetOutput>,
    > LoadTransformAndSave<L, T, S>
{
    /// Creates an instance that will first load with the provided `loader`, then transform with the
    /// given `transformer`, and finally save with the given `saver`.
    pub fn new(loader: L, transformer: T, saver: S) -> Self {
        LoadTransformAndSave {
            loader: Some(loader),
            transformer,
            saver,
        }
    }

    /// Creates an instance from the given `transformer` and `saver`, but where the loader is
    /// "implied", and looked up in the [`AssetServer`] during processing.
    ///
    /// This means that a loader of type `L` must have been registered in the [`AssetServer`].
    ///
    /// [`AssetServer`]: crate::AssetServer
    pub fn with_implicit_loader(transformer: T, saver: S) -> Self {
        LoadTransformAndSave {
            loader: None,
            transformer,
            saver,
        }
    }
}

/// An error that is encountered during [`Process::process`].
#[derive(Error, Debug)]
pub enum ProcessError {
    #[error(transparent)]
    MissingAssetLoaderForExtension(#[from] MissingAssetLoaderForExtensionError),
    #[error(transparent)]
    MissingAssetLoaderForTypeName(#[from] MissingAssetLoaderForTypeNameError),
    /// No processor with that name is registered..
    #[error("The processor '{0}' does not exist")]
    #[from(ignore)]
    MissingProcessor(String),
    /// The given short name is ambiguous between several processors.
    #[error("The processor '{processor_short_name}' is ambiguous between several processors: {ambiguous_processor_names:?}")]
    AmbiguousProcessor {
        /// The given string for the processor name.
        processor_short_name: String,
        /// The list of processors that might match it.
        ambiguous_processor_names: Vec<&'static str>,
    },
    /// Encountered an [`AssetReaderError`] for this path.
    #[error("Encountered an AssetReader error for '{path}': {err}")]
    #[from(ignore)]
    AssetReaderError {
        path: AssetPath<'static>,
        err: AssetReaderError,
    },
    /// Encountered an [`AssetWriterError`] for this path.
    #[error("Encountered an AssetWriter error for '{path}': {err}")]
    #[from(ignore)]
    AssetWriterError {
        path: AssetPath<'static>,
        err: AssetWriterError,
    },
    #[error(transparent)]
    MissingAssetWriterError(#[from] MissingAssetWriterError),
    #[error(transparent)]
    MissingProcessedAssetReaderError(#[from] MissingProcessedAssetReaderError),
    #[error(transparent)]
    MissingProcessedAssetWriterError(#[from] MissingProcessedAssetWriterError),
    /// Encountered an [`AssetReaderError`] when reading the asset metadata for this path.
    #[error("Failed to read asset metadata for {path}: {err}")]
    #[from(ignore)]
    ReadAssetMetaError {
        path: AssetPath<'static>,
        err: AssetReaderError,
    },
    #[error(transparent)]
    DeserializeMetaError(#[from] DeserializeMetaError),
    #[error(transparent)]
    AssetLoadError(#[from] AssetLoadError),
    /// The wrong meta type was passed into a processor.
    /// This is probably an internal implementation error.
    #[error("The wrong meta type was passed into a processor. This is probably an internal implementation error.")]
    WrongMetaType,
    /// Encountered an error while saving the asset.
    #[error("Encountered an error while saving the asset: {0}")]
    #[from(ignore)]
    AssetSaveError(BevyError),
    /// Encountered an error while transforming the asset.
    #[error("Encountered an error while transforming the asset: {}", ErrorChain(&**.0))]
    #[from(ignore)]
    AssetTransformError(Box<dyn core::error::Error + Send + Sync + 'static>),
    /// Assets without extensions are not supported.
    #[error("Assets without extensions are not supported.")]
    ExtensionRequired,
}

impl<Loader, Transformer, Saver> Process for LoadTransformAndSave<Loader, Transformer, Saver>
where
    Loader: AssetLoader,
    Transformer: AssetTransformer<AssetInput = Loader::Asset>,
    Saver: AssetSaver<Asset = Transformer::AssetOutput>,
{
    type Settings =
        LoadTransformAndSaveSettings<Loader::Settings, Transformer::Settings, Saver::Settings>;
    type OutputLoader = Saver::OutputLoader;

    async fn process(
        &self,
        context: &mut ProcessContext<'_>,
        settings: &Self::Settings,
        writer: &mut Writer,
    ) -> Result<<Self::OutputLoader as AssetLoader>::Settings, ProcessError> {
        let loaded_asset = if let Some(loader) = self.loader.as_ref() {
            context
                .load_self_with_loader::<Loader>(loader, &settings.loader_settings)
                .await?
        } else {
            context
                .load_self::<Loader>(&settings.loader_settings)
                .await?
        };

        let pre_transformed_asset = TransformedAsset::from_loaded(loaded_asset);

        let post_transformed_asset = self
            .transformer
            .transform(pre_transformed_asset, &settings.transformer_settings)
            .await
            .map_err(|err| ProcessError::AssetTransformError(err.into()))?;

        let saved_asset =
            SavedAsset::<Transformer::AssetOutput>::from_transformed(&post_transformed_asset);

        let output_settings = self
            .saver
            .save(
                writer,
                saved_asset,
                &settings.saver_settings,
                context.path.clone(),
            )
            .await
            .map_err(|error| ProcessError::AssetSaveError(error.into()))?;
        Ok(output_settings)
    }
}

/// A type-erased variant of [`Process`] that enables interacting with processor implementations without knowing
/// their type.
pub trait ErasedProcessor: Send + Sync {
    /// Type-erased variant of [`Process::process`].
    fn process<'a>(
        &'a self,
        context: &'a mut ProcessContext,
        settings: &'a dyn Settings,
        writer: &'a mut Writer,
    ) -> BoxedFuture<'a, Result<Box<dyn AssetMetaDyn>, ProcessError>>;
    /// Deserialized `meta` as type-erased [`AssetMeta`], operating under the assumption that it matches the meta
    /// for the underlying [`Process`] impl.
    fn deserialize_meta(&self, meta: &[u8]) -> Result<Box<dyn AssetMetaDyn>, DeserializeMetaError>;
    /// Returns the type-path of the original [`Process`].
    fn type_path(&self) -> &'static str;
    /// Returns the short type path of this processor.
    fn short_type_path(&self) -> &'static str;
    /// Returns the default type-erased [`AssetMeta`] for the underlying [`Process`] impl.
    fn default_meta(&self, processor_path_kind: MetaTypePathKind) -> Box<dyn AssetMetaDyn>;
}

/// Specifies which kind of path to use to specify a type.
pub enum MetaTypePathKind {
    /// Use the short type path.
    Short,
    /// Use the fully-qualified type path.
    Long,
}

impl<P: Process> ErasedProcessor for P {
    fn process<'a>(
        &'a self,
        context: &'a mut ProcessContext,
        settings: &'a dyn Settings,
        writer: &'a mut Writer,
    ) -> BoxedFuture<'a, Result<Box<dyn AssetMetaDyn>, ProcessError>> {
        Box::pin(async move {
            let settings = (settings as &dyn core::any::Any)
                .downcast_ref()
                .ok_or(ProcessError::WrongMetaType)?;
            let loader_settings = <P as Process>::process(self, context, settings, writer).await?;
            let output_meta: Box<dyn AssetMetaDyn> =
                Box::new(AssetMeta::<P::OutputLoader, ()>::new(AssetAction::Load {
                    loader: <P::OutputLoader as TypePath>::type_path().to_string(),
                    settings: loader_settings,
                }));
            Ok(output_meta)
        })
    }

    fn deserialize_meta(&self, meta: &[u8]) -> Result<Box<dyn AssetMetaDyn>, DeserializeMetaError> {
        let meta: AssetMeta<(), P> = ron::de::from_bytes(meta)?;
        Ok(Box::new(meta))
    }

    fn type_path(&self) -> &'static str {
        P::type_path()
    }

    fn short_type_path(&self) -> &'static str {
        P::short_type_path()
    }

    fn default_meta(&self, processor_path_kind: MetaTypePathKind) -> Box<dyn AssetMetaDyn> {
        let type_path = match processor_path_kind {
            MetaTypePathKind::Short => P::short_type_path(),
            MetaTypePathKind::Long => P::type_path(),
        };
        Box::new(AssetMeta::<(), P>::new(AssetAction::Process {
            processor: type_path.to_string(),
            settings: P::Settings::default(),
        }))
    }
}

/// Provides scoped data access to the [`AssetProcessor`].
/// This must only expose processor data that is represented in the asset's hash.
pub struct ProcessContext<'a> {
    /// The "new" processed info for the final processed asset. It is [`ProcessContext`]'s
    /// job to populate `process_dependencies` with any asset dependencies used to process
    /// this asset (ex: loading an asset value from the [`AssetServer`] of the [`AssetProcessor`])
    ///
    /// DO NOT CHANGE ANY VALUES HERE OTHER THAN APPENDING TO `process_dependencies`
    ///
    /// Do not expose this publicly as it would be too easily to invalidate state.
    ///
    /// [`AssetServer`]: crate::server::AssetServer
    pub(crate) new_processed_info: &'a mut ProcessedInfo,
    /// This exists to expose access to asset values (via the [`AssetServer`]).
    ///
    /// ANY ASSET VALUE THAT IS ACCESSED SHOULD BE ADDED TO `new_processed_info.process_dependencies`
    ///
    /// Do not expose this publicly as it would be too easily to invalidate state by forgetting to update
    /// `process_dependencies`.
    ///
    /// [`AssetServer`]: crate::server::AssetServer
    processor: &'a AssetProcessor,
    path: &'a AssetPath<'static>,
    reader: Box<dyn Reader>,
    /// The allocator for giving out fake handles during processing.
    ///
    /// [`Process`] implementations read bytes and write bytes; any handles we give out should never
    /// "escape" into the real world, nor to other process instances. So we can use a separate
    /// handle allocator for each [`Process`].
    handle_allocator: Mutex<ProcessHandleAllocator>,
}

impl<'a> ProcessContext<'a> {
    pub(crate) fn new(
        processor: &'a AssetProcessor,
        path: &'a AssetPath<'static>,
        reader: Box<dyn Reader>,
        new_processed_info: &'a mut ProcessedInfo,
    ) -> Self {
        Self {
            processor,
            path,
            reader,
            new_processed_info,
            handle_allocator: Default::default(),
        }
    }

    /// Load the source asset using the `L` [`AssetLoader`] and the passed in `meta` config.
    /// This will take the "load dependencies" (asset values used when loading with `L`]) and
    /// register them as "process dependencies" because they are asset values required to process the
    /// current asset.
    #[deprecated = "Use `ProcessContext::load_self` instead"]
    pub async fn load_source_asset<L: AssetLoader>(
        &mut self,
        settings: &L::Settings,
    ) -> Result<LoadedAsset<L::Asset>, AssetLoadError> {
        self.load_self::<L>(settings).await
    }

    /// Finds the loader of type `L` in the [`AssetServer`], then uses that loader to load the asset
    /// currently being processed.
    ///
    /// [`AssetServer`]: crate::AssetServer
    pub async fn load_self<L: AssetLoader>(
        &mut self,
        settings: &L::Settings,
    ) -> Result<LoadedAsset<L::Asset>, AssetLoadError> {
        let loader_name = <L as TypePath>::type_path();
        let loader = AssetLoaders::get_by_name_async(
            self.processor
                .loaders
                .read()
                .unwrap_or_else(PoisonError::into_inner),
            loader_name,
        )
        .await?;
        let loaded_asset = self
            .load_self_with_erased_loader(&*loader, settings)
            .await?;

        // Note: we can't use unwrap because the error is the original asset (which doesn't impl
        // Debug).
        let Ok(loaded_asset) = loaded_asset.downcast() else {
            // This should be impossible, since we looked up the loader by its type, and the loader
            // type tells us its output type.
            panic!("Loader of type L did not return asset of type L::Asset");
        };
        Ok(loaded_asset)
    }

    /// Loads the asset currently being processed with the given loader.
    ///
    /// This is the same as [`Self::load_self`], but avoids looking up the loader. This allows users
    /// to create asset loaders that they **do not** need to register, but can still be used when
    /// processing assets.
    pub async fn load_self_with_loader<L: AssetLoader>(
        &mut self,
        loader: &L,
        settings: &L::Settings,
    ) -> Result<LoadedAsset<L::Asset>, AssetLoadError> {
        let loaded_asset = self.load_self_with_erased_loader(loader, settings).await?;

        // Note: we can't use unwrap because the error is the original asset (which doesn't impl
        // Debug).
        let Ok(loaded_asset) = loaded_asset.downcast() else {
            // This should be impossible, since we loaded using the provided loader.
            panic!("Loader of type L did not return asset of type L::Asset");
        };
        Ok(loaded_asset)
    }

    /// Loads the asset currently being processed with the given dynamically-typed loader.
    ///
    /// This is the same as [`Self::load_self_with_loader`], but not generic, allowing the type of
    /// the loader to be selected at runtime.
    pub async fn load_self_with_erased_loader(
        &mut self,
        loader: &dyn ErasedAssetLoader,
        settings: &dyn Settings,
    ) -> Result<ErasedLoadedAsset, AssetLoadError> {
        let backend = ProcessLoadBackend {
            processor: self.processor,
            handle_allocator: &self.handle_allocator,
            loader_dependency_to_hash: Default::default(),
        };
        let loaded_asset = LoadContext::load_with_settings_loader_and_reader(
            &backend,
            self.path,
            settings,
            loader,
            &mut self.reader,
        )
        .await?;
        for (path, full_hash) in backend
            .loader_dependency_to_hash
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
        {
            self.new_processed_info
                .process_dependencies
                .push(ProcessDependencyInfo {
                    full_hash,
                    path: path.to_owned(),
                });
        }
        Ok(loaded_asset)
    }

    /// The path of the asset being processed.
    #[inline]
    pub fn path(&self) -> &AssetPath<'static> {
        self.path
    }

    /// The reader for the asset being processed.
    #[inline]
    pub fn asset_reader(&mut self) -> &mut dyn Reader {
        &mut self.reader
    }
}

/// A significantly simplified version of [`AssetIndexAllocator`].
///
/// For processing, we don't need the garbage collection aspects of the regular allocator (since
/// everything gets cleaned up at the end of processing), or the atomicity (since we put this
/// allocator behind a [`Mutex`] anyway).
///
/// [`AssetIndexAllocator`]: crate::AssetIndexAllocator
struct ProcessHandleAllocator {
    /// A monotonically increasing index.
    ///
    /// Every handle we give out will be a unique index. We never reclaim indices, and all asset
    /// types are drawn from this same pool.
    next_index: u32,
    /// A fake sender used to create handles.
    ///
    /// We never care about the drop events, because we never do garbage collection anyway. We need
    /// this sender to stick into handles though.
    dummy_sender: Sender<DropEvent>,
    /// Maps the path and the type of an asset to the handle we've allocated for that path and type.
    ///
    /// We store strong handles because we don't care about doing garbage collection for the asset
    /// handles. These will get cleaned up once the processor finishes.
    path_to_type_to_handle: HashMap<AssetPath<'static>, TypeIdHashMap<Arc<StrongHandle>>>,
}

impl Default for ProcessHandleAllocator {
    fn default() -> Self {
        // Create a channel and then immediately drop the receiver. We never care about these
        // messages. For reasons I don't understand, crossbeam_channel has `never` for a receiver
        // with no messages, but not a version for senders. So this is the workaround.
        let (dummy_sender, _) = bounded(0);
        Self {
            next_index: 0,
            dummy_sender,
            path_to_type_to_handle: Default::default(),
        }
    }
}

impl ProcessHandleAllocator {
    fn get_or_create_handle(&mut self, path: AssetPath<'static>, type_id: TypeId) -> UntypedHandle {
        match self
            .path_to_type_to_handle
            .entry(path.clone())
            .or_default()
            .entry(type_id)
        {
            Entry::Occupied(entry) => UntypedHandle::Strong(entry.get().clone()),
            Entry::Vacant(entry) => {
                let index = self.next_index;
                self.next_index += 1;
                let strong_handle = Arc::new(StrongHandle {
                    index: AssetIndex {
                        generation: 0,
                        index,
                    },
                    type_id,
                    asset_server_managed: true,
                    path: Some(path.clone()),
                    drop_sender: self.dummy_sender.clone(),
                });
                entry.insert(strong_handle.clone());
                UntypedHandle::Strong(strong_handle)
            }
        }
    }
}

/// [`LoadContextBackend`] used for loading assets from within a [`Process`] implementation.
struct ProcessLoadBackend<'a> {
    /// The asset processor itself.
    processor: &'a AssetProcessor,
    /// The handle allocator for this process instance (shared across all loads).
    handle_allocator: &'a Mutex<ProcessHandleAllocator>,
    /// The dependencies of this load, and the hash that it was read with.
    loader_dependency_to_hash: Mutex<HashMap<AssetPath<'static>, AssetHash>>,
}

impl LoadContextBackend for ProcessLoadBackend<'_> {
    fn create_handle_for_subasset_path<'a>(
        &self,
        path: AssetPath<'a>,
        type_id: TypeId,
        _type_name: Option<&str>,
    ) -> UntypedHandle {
        self.handle_allocator
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_create_handle(path.into_owned(), type_id)
    }

    fn has_labeled_asset<'a>(&self, path: AssetPath<'a>) -> bool {
        self.handle_allocator
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .path_to_type_to_handle
            .contains_key(&path.into_owned())
    }

    fn load_deferred_typed(
        &self,
        path: AssetPath<'static>,
        type_id: TypeId,
        _type_name: Option<&str>,
        _meta_transform: Option<crate::meta::MetaTransform>,
        _override_unapproved: bool,
    ) -> UntypedHandle {
        // We don't actually need to load these assets. The `Process` won't be able to access them
        // anyway, so we can just create fake handles here.
        self.handle_allocator
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_create_handle(path.into_owned(), type_id)
    }

    fn load_deferred_untyped(
        &self,
        path: AssetPath<'static>,
        _meta_transform: Option<crate::meta::MetaTransform>,
        _override_unapproved: bool,
    ) -> Handle<LoadedUntypedAsset> {
        // We don't actually need to load these assets. The `Process` won't be able to access them
        // anyway, so we can just create fake handles here.
        self.handle_allocator
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_create_handle(path.into_owned(), TypeId::of::<LoadedUntypedAsset>())
            .typed_debug_checked()
    }

    fn load_immediate<'a>(
        &'a self,
        path: AssetPath<'static>,
        reader: Option<&'a mut dyn Reader>,
        meta_transform: Option<crate::meta::MetaTransform>,
        override_unapproved: bool,
    ) -> BoxedFuture<'a, Result<(Arc<dyn ErasedAssetLoader>, ErasedLoadedAsset), LoadDirectError>>
    {
        Box::pin(async move {
            validate_path(&path, override_unapproved, UnapprovedPathMode::Forbid).map_err(
                |err| LoadDirectError::LoadError {
                    dependency: path.clone(),
                    error: Box::new(err),
                },
            )?;

            let (mut meta, loader, mut reader) = if let Some(reader) = reader {
                let loader = AssetLoaders::get_by_path_async(
                    self.processor
                        .loaders
                        .read()
                        .unwrap_or_else(PoisonError::into_inner),
                    &path,
                )
                .await
                .map_err(|error| LoadDirectError::LoadError {
                    dependency: path.clone(),
                    error: Box::new(error.into()),
                })?;
                let meta = loader.default_meta();
                (meta, loader, ReaderRef::Borrowed(reader))
            } else {
                let (meta, loader, reader) = AssetServer::get_meta_loader_and_reader_internal(
                    &path,
                    self.processor.sources(),
                    &self.processor.loaders,
                    AssetServerMode::Processed,
                    &AssetMetaCheck::Always,
                )
                .await
                .map_err(|error| LoadDirectError::LoadError {
                    dependency: path.clone(),
                    error: Box::new(error),
                })?;
                self.loader_dependency_to_hash
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(
                        path.clone(),
                        meta.processed_info()
                            .as_ref()
                            .map(|info| info.full_hash)
                            // The default here **should never** be hit since we only get to read
                            // a file if it has been processed. But just in case, we will avoid
                            // panicking.
                            .unwrap_or_default(),
                    );
                (meta, loader, ReaderRef::Boxed(reader))
            };

            if let Some(meta_transform) = meta_transform {
                meta_transform(&mut *meta);
            }

            match LoadContext::load_with_settings_loader_and_reader(
                self,
                &path,
                meta.loader_settings().expect("meta corresponds to a load"),
                &*loader,
                reader.as_mut(),
            )
            .await
            {
                Ok(value) => Ok((loader, value)),
                Err(error) => Err(LoadDirectError::LoadError {
                    dependency: path.clone(),
                    error: Box::new(error),
                }),
            }
        })
    }

    fn read_asset<'a>(
        &'a self,
        path: AssetPath<'a>,
    ) -> BoxedFuture<'a, Result<Box<dyn Reader>, ReadAssetError>> {
        Box::pin(async move {
            match validate_path(
                &path,
                /*override_unapproved=*/ false,
                UnapprovedPathMode::Forbid,
            ) {
                Ok(()) => {}
                Err(AssetLoadError::EmptyPath(path)) => {
                    return Err(ReadAssetError::EmptyPath(path))
                }
                Err(AssetLoadError::UnapprovedPath(path)) => {
                    return Err(ReadAssetError::UnapprovedPath(path))
                }
                // `validate_path` returns no other kinds of errors.
                Err(_) => unreachable!(),
            }

            let source = self.processor.get_source(path.source())?;
            // We always read from the processed source for dependent assets.
            let asset_reader = source.processed_reader()?;
            let reader = asset_reader
                .read(path.path_cow())
                .await
                .map_err(Into::<ReadAssetError>::into)?;

            // NOTE: ensure meta is read while the asset bytes reader is still active to ensure
            // transactionality. See `ProcessorGatedReader` for more info.
            let meta_bytes = asset_reader.read_meta_bytes(path.path()).await?;

            let minimal: ProcessedInfoMinimal = ron::de::from_bytes(&meta_bytes)
                .map_err(DeserializeMetaError::DeserializeMinimal)?;
            let processed_info = minimal
                .processed_info
                .ok_or(ReadAssetError::MissingAssetHash)?;

            self.loader_dependency_to_hash
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(path.into_owned(), processed_info.full_hash);

            Ok(reader)
        })
    }
}
