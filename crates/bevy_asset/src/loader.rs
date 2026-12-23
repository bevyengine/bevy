use crate::{
    io::{AssetReaderError, MissingAssetSourceError, MissingProcessedAssetReaderError, Reader},
    loader_builders::NestedLoadBuilder,
    meta::{AssetHash, AssetMeta, AssetMetaDyn, MetaTransform, Settings},
    path::AssetPath,
    validate_path, Asset, AssetIndex, AssetLoadError, AssetLoaderError, AssetServer,
    AssetServerMode, Assets, ErasedAssetIndex, Handle, LoadedUntypedAsset, UntypedAssetId,
    UntypedHandle,
};
use alloc::{boxed::Box, string::ToString, sync::Arc, vec, vec::Vec};
use atomicow::CowArc;
use bevy_ecs::{
    error::{BevyError, ErrorChain},
    world::World,
};
use bevy_platform::collections::{hash_map::Entry, HashMap, HashSet};
use bevy_reflect::TypePath;
use bevy_tasks::{BoxedFuture, ConditionalSendFuture};
use core::{
    any::{type_name, Any, TypeId},
    convert::Infallible,
    panic::AssertUnwindSafe,
};
use derive_more::derive::From;
use futures_lite::FutureExt;
use ron::error::SpannedError;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use thiserror::Error;

/// Loads an [`Asset`] from a given byte [`Reader`]. This can accept [`AssetLoader::Settings`], which configure how the [`Asset`]
/// should be loaded.
///
/// This trait is generally used in concert with [`AssetReader`](crate::io::AssetReader) to load assets from a byte source.
///
/// For a complementary version of this trait that can save assets, see [`AssetSaver`](crate::saver::AssetSaver).
pub trait AssetLoader: TypePath + Send + Sync + 'static {
    /// The top level [`Asset`] loaded by this [`AssetLoader`].
    type Asset: Asset;
    /// The settings type used by this [`AssetLoader`].
    type Settings: Settings + Default + Serialize + for<'a> Deserialize<'a>;
    /// The type of [error](`std::error::Error`) which could be encountered by this loader.
    type Error: Into<BevyError>;
    /// Asynchronously loads [`AssetLoader::Asset`] (and any other labeled assets) from the bytes provided by [`Reader`].
    fn load(
        &self,
        reader: &mut dyn Reader,
        settings: &Self::Settings,
        load_context: &mut LoadContext<'_>,
    ) -> impl ConditionalSendFuture<Output = Result<Self::Asset, Self::Error>>;

    /// Returns a list of extensions supported by this [`AssetLoader`], without the preceding dot.
    /// Note that users of this [`AssetLoader`] may choose to load files with a non-matching extension.
    fn extensions(&self) -> &[&str];
}

/// Provides type-erased access to an [`AssetLoader`].
pub trait ErasedAssetLoader: Send + Sync + 'static {
    /// Asynchronously loads the asset(s) from the bytes provided by [`Reader`].
    fn load<'a>(
        &'a self,
        reader: &'a mut dyn Reader,
        settings: &'a dyn Settings,
        load_context: LoadContext<'a>,
    ) -> BoxedFuture<'a, Result<ErasedLoadedAsset, BevyError>>;

    /// Returns a list of extensions supported by this asset loader, without the preceding dot.
    fn extensions(&self) -> &[&str];
    /// Deserializes metadata from the input `meta` bytes into the appropriate type (erased as [`Box<dyn AssetMetaDyn>`]).
    fn deserialize_meta(&self, meta: &[u8]) -> Result<Box<dyn AssetMetaDyn>, DeserializeMetaError>;
    /// Returns the default meta value for the [`AssetLoader`] (erased as [`Box<dyn AssetMetaDyn>`]).
    fn default_meta(&self) -> Box<dyn AssetMetaDyn>;
    /// Returns the type path of the [`AssetLoader`].
    fn type_path(&self) -> &'static str;
    /// Returns the [`TypeId`] of the [`AssetLoader`].
    fn type_id(&self) -> TypeId;
    /// Returns the type name of the top-level [`Asset`] loaded by the [`AssetLoader`].
    fn asset_type_name(&self) -> &'static str;
    /// Returns the [`TypeId`] of the top-level [`Asset`] loaded by the [`AssetLoader`].
    fn asset_type_id(&self) -> TypeId;
}

impl<L> ErasedAssetLoader for L
where
    L: AssetLoader + Send + Sync,
{
    /// Processes the asset in an asynchronous closure.
    fn load<'a>(
        &'a self,
        reader: &'a mut dyn Reader,
        settings: &'a dyn Settings,
        mut load_context: LoadContext<'a>,
    ) -> BoxedFuture<'a, Result<ErasedLoadedAsset, BevyError>> {
        Box::pin(async move {
            let settings = (settings as &dyn Any)
                .downcast_ref::<L::Settings>()
                .expect("AssetLoader settings should match the loader type");
            let asset = <L as AssetLoader>::load(self, reader, settings, &mut load_context)
                .await
                .map_err(Into::into)?;
            Ok(load_context.finish(asset).into())
        })
    }

    fn extensions(&self) -> &[&str] {
        <L as AssetLoader>::extensions(self)
    }

    fn deserialize_meta(&self, meta: &[u8]) -> Result<Box<dyn AssetMetaDyn>, DeserializeMetaError> {
        let meta = AssetMeta::<L, ()>::deserialize(meta)?;
        Ok(Box::new(meta))
    }

    fn default_meta(&self) -> Box<dyn AssetMetaDyn> {
        Box::new(AssetMeta::<L, ()>::new(crate::meta::AssetAction::Load {
            loader: self.type_path().to_string(),
            settings: L::Settings::default(),
        }))
    }

    fn type_path(&self) -> &'static str {
        L::type_path()
    }

    fn type_id(&self) -> TypeId {
        TypeId::of::<L>()
    }

    fn asset_type_name(&self) -> &'static str {
        type_name::<L::Asset>()
    }

    fn asset_type_id(&self) -> TypeId {
        TypeId::of::<L::Asset>()
    }
}

pub(crate) struct LabeledAsset {
    pub(crate) asset: ErasedLoadedAsset,
    pub(crate) handle: UntypedHandle,
}

/// The successful result of an [`AssetLoader::load`] call. This contains the loaded "root" asset and any other "labeled" assets produced
/// by the loader. It also holds the input [`AssetMeta`] (if it exists) and tracks dependencies:
/// * normal dependencies: dependencies that must be loaded as part of this asset load (ex: assets a given asset has handles to).
/// * Loader dependencies: dependencies whose actual asset values are used during the load process
pub struct LoadedAsset<A: Asset> {
    pub(crate) value: A,
    pub(crate) dependencies: HashSet<ErasedAssetIndex>,
    pub(crate) loader_dependencies: HashMap<AssetPath<'static>, AssetHash>,
    /// The subassets of this asset.
    pub(crate) labeled_assets: Vec<LabeledAsset>,
    /// The mapping from subasset labels to their index in [`Self::labeled_assets`].
    pub(crate) label_to_asset_index: HashMap<CowArc<'static, str>, usize>,
    /// The mapping from a subasset asset IDs to their index in [`Self::labeled_assets`].
    ///
    /// This is entirely redundant with [`Self::labeled_assets`], but it allows looking up the
    /// labeled asset by its asset ID.
    pub(crate) asset_id_to_asset_index: HashMap<UntypedAssetId, usize>,
}

impl<A: Asset> LoadedAsset<A> {
    /// Create a new loaded asset. This will use [`VisitAssetDependencies`](crate::VisitAssetDependencies) to populate `dependencies`.
    pub fn new_with_dependencies(value: A) -> Self {
        let mut dependencies = <HashSet<_>>::default();
        value.visit_dependencies(&mut |id| {
            let Ok(asset_index) = id.try_into() else {
                return;
            };
            dependencies.insert(asset_index);
        });
        LoadedAsset {
            value,
            dependencies,
            loader_dependencies: HashMap::default(),
            labeled_assets: Default::default(),
            label_to_asset_index: Default::default(),
            asset_id_to_asset_index: Default::default(),
        }
    }

    /// Cast (and take ownership) of the [`Asset`] value of the given type.
    pub fn take(self) -> A {
        self.value
    }

    /// Retrieves a reference to the internal [`Asset`] type.
    pub fn get(&self) -> &A {
        &self.value
    }

    /// Returns the [`ErasedLoadedAsset`] for the given label, if it exists.
    pub fn get_labeled(&self, label: impl AsRef<str>) -> Option<&ErasedLoadedAsset> {
        self.label_to_asset_index
            .get(label.as_ref())
            .map(|index| self.labeled_assets.get(*index).unwrap())
            .map(|a| &a.asset)
    }

    /// Returns the labeled asset given its asset ID if it exists.
    ///
    /// This can be used to get the asset from its handle since `&Handle` implements
    /// [`Into<UntypedAssetId>`].
    pub fn get_labeled_by_id(&self, id: impl Into<UntypedAssetId>) -> Option<&ErasedLoadedAsset> {
        let index = self.asset_id_to_asset_index.get(&id.into())?;
        let labeled = &self.labeled_assets[*index];
        Some(&labeled.asset)
    }

    /// Iterate over all labels for "labeled assets" in the loaded asset
    pub fn iter_labels(&self) -> impl Iterator<Item = &str> {
        self.label_to_asset_index.keys().map(|s| &**s)
    }
}

impl<A: Asset> From<A> for LoadedAsset<A> {
    fn from(asset: A) -> Self {
        LoadedAsset::new_with_dependencies(asset)
    }
}

/// A "type erased / boxed" counterpart to [`LoadedAsset`]. This is used in places where the loaded type is not statically known.
pub struct ErasedLoadedAsset {
    pub(crate) value: Box<dyn AssetContainer>,
    pub(crate) dependencies: HashSet<ErasedAssetIndex>,
    pub(crate) loader_dependencies: HashMap<AssetPath<'static>, AssetHash>,
    /// The subassets of this asset.
    pub(crate) labeled_assets: Vec<LabeledAsset>,
    /// The mapping from subasset labels to their index in [`Self::labeled_assets`].
    pub(crate) label_to_asset_index: HashMap<CowArc<'static, str>, usize>,
    /// The mapping from subasset asset IDs to their index in [`Self::labeled_assets`].
    ///
    /// This is entirely redundant with [`Self::labeled_assets`], but it allows looking up the
    /// labeled asset by its asset ID.
    pub(crate) asset_id_to_asset_index: HashMap<UntypedAssetId, usize>,
}

impl<A: Asset> From<LoadedAsset<A>> for ErasedLoadedAsset {
    fn from(asset: LoadedAsset<A>) -> Self {
        ErasedLoadedAsset {
            value: Box::new(asset.value),
            dependencies: asset.dependencies,
            loader_dependencies: asset.loader_dependencies,
            labeled_assets: asset.labeled_assets,
            label_to_asset_index: asset.label_to_asset_index,
            asset_id_to_asset_index: asset.asset_id_to_asset_index,
        }
    }
}

impl ErasedLoadedAsset {
    /// Cast (and take ownership) of the [`Asset`] value of the given type. This will return [`Some`] if
    /// the stored type matches `A` and [`None`] if it does not.
    pub fn take<A: Asset>(self) -> Option<A> {
        (self.value as Box<dyn Any>)
            .downcast::<A>()
            .map(|a| *a)
            .ok()
    }

    /// Retrieves a reference to the internal [`Asset`] type, if it matches the type `A`. Otherwise returns [`None`].
    pub fn get<A: Asset>(&self) -> Option<&A> {
        (&*self.value as &dyn Any).downcast_ref::<A>()
    }

    /// Retrieves the [`TypeId`] of the stored [`Asset`] type.
    pub fn asset_type_id(&self) -> TypeId {
        (*self.value).type_id()
    }

    /// Retrieves the `type_name` of the stored [`Asset`] type.
    pub fn asset_type_name(&self) -> &'static str {
        self.value.asset_type_name()
    }

    /// Returns the [`ErasedLoadedAsset`] for the given label, if it exists.
    pub fn get_labeled(&self, label: impl AsRef<str>) -> Option<&ErasedLoadedAsset> {
        self.label_to_asset_index
            .get(label.as_ref())
            .map(|index| self.labeled_assets.get(*index).unwrap())
            .map(|a| &a.asset)
    }

    /// Returns the labeled asset given its asset ID if it exists.
    ///
    /// This can be used to get the asset from its handle since `&Handle` implements
    /// [`Into<UntypedAssetId>`].
    pub fn get_labeled_by_id(&self, id: impl Into<UntypedAssetId>) -> Option<&ErasedLoadedAsset> {
        let index = self.asset_id_to_asset_index.get(&id.into())?;
        let labeled = &self.labeled_assets[*index];
        Some(&labeled.asset)
    }

    /// Iterate over all labels for "labeled assets" in the loaded asset
    pub fn iter_labels(&self) -> impl Iterator<Item = &str> {
        self.label_to_asset_index.keys().map(|s| &**s)
    }

    /// Cast this loaded asset as the given type. If the type does not match,
    /// the original type-erased asset is returned.
    #[cfg_attr(
        not(target_family = "wasm"),
        expect(
            clippy::result_large_err,
            reason = "Returning the passed in ErasedLoadedAsset"
        )
    )]
    pub fn downcast<A: Asset>(self) -> Result<LoadedAsset<A>, ErasedLoadedAsset> {
        // Any::downcast() loses the type on failure, so check manually
        if (&*self.value as &dyn Any).is::<A>() {
            let value = (self.value as Box<dyn Any>)
                .downcast::<A>()
                .expect("type was just checked with `is`");
            Ok(LoadedAsset {
                value: *value,
                dependencies: self.dependencies,
                loader_dependencies: self.loader_dependencies,
                labeled_assets: self.labeled_assets,
                label_to_asset_index: self.label_to_asset_index,
                asset_id_to_asset_index: self.asset_id_to_asset_index,
            })
        } else {
            Err(self)
        }
    }
}

/// A type erased container for an [`Asset`] value that is capable of inserting the [`Asset`] into a [`World`]'s [`Assets`] collection.
pub(crate) trait AssetContainer: Any + Send + Sync {
    fn insert(self: Box<Self>, id: AssetIndex, world: &mut World);
    fn asset_type_name(&self) -> &'static str;
}

impl<A: Asset> AssetContainer for A {
    fn insert(self: Box<Self>, index: AssetIndex, world: &mut World) {
        // We only ever call this if we know the asset is still alive, so it is fine to unwrap here.
        world
            .resource_mut::<Assets<A>>()
            .insert(index, *self)
            .expect("the AssetIndex is still valid");
    }

    fn asset_type_name(&self) -> &'static str {
        type_name::<A>()
    }
}

/// An error that occurs when attempting an async load using [`NestedLoadBuilder`].
#[derive(Error, Debug)]
pub enum LoadDirectError {
    /// Loading an asset path with a subasset at the end is unsupported. See issue [#18291].
    ///
    /// [#18291]: https://github.com/bevyengine/bevy/issues/18291
    #[error("Requested to load an asset path ({0:?}) with a subasset, but this is unsupported. See issue #18291")]
    RequestedSubasset(AssetPath<'static>),
    /// A general [`AssetLoadError`] for an asset dependency.
    #[error("Failed to load dependency {dependency:?}: {error}")]
    LoadError {
        /// Which dependency failed.
        dependency: AssetPath<'static>,
        /// The original error for that dependency.
        error: Box<AssetLoadError>,
    },
}

/// An error that occurs while deserializing [`AssetMeta`].
#[derive(Error, Debug, Clone, PartialEq, Eq, From)]
pub enum DeserializeMetaError {
    /// Failed to deserialize the asset metadata.
    #[error("Failed to deserialize asset meta: {0}")]
    #[from(SpannedError)]
    DeserializeSettings(SpannedError),
    /// Failed to deserialize the minimal asset metadata.
    #[error("Failed to deserialize minimal asset meta: {0}")]
    DeserializeMinimal(SpannedError),
}

/// A context that provides access to assets in [`AssetLoader`]s, tracks dependencies, and collects asset load state.
///
/// Any asset state accessed by [`LoadContext`] will be tracked and stored for use in dependency events and asset preprocessing.
pub struct LoadContext<'a> {
    pub(crate) backend: &'a dyn LoadContextBackend,
    /// Specifies whether dependencies that are loaded deferred should be loaded.
    ///
    /// This allows us to skip loads for cases where we're never going to use the asset and we just
    /// need the dependency information, for example during asset processing.
    pub(crate) should_load_dependencies: bool,
    populate_hashes: bool,
    asset_path: AssetPath<'static>,
    pub(crate) dependencies: HashSet<ErasedAssetIndex>,
    /// Direct dependencies used by this loader.
    pub(crate) loader_dependencies: HashMap<AssetPath<'static>, AssetHash>,
    /// Stores the subassets added to this context.
    pub(crate) labeled_assets: Vec<LabeledAsset>,
    /// Maps the label of a subasset to the index into [`Self::labeled_assets`].
    pub(crate) label_to_asset_index: HashMap<CowArc<'static, str>, usize>,
    /// Maps the subasset asset ID to the index into [`Self::labeled_assets`].
    ///
    /// This is entirely redundant with [`Self::labeled_assets`], but it allows looking up the
    /// labeled asset by its asset ID.
    pub(crate) asset_id_to_asset_index: HashMap<UntypedAssetId, usize>,
}

impl<'a> LoadContext<'a> {
    /// Loads an asset by creating a [`LoadContext`] and then loading using it.
    pub(crate) async fn load_with_settings_loader_and_reader(
        asset_server: &AssetServer,
        asset_path: &AssetPath<'_>,
        settings: &dyn Settings,
        loader: &dyn ErasedAssetLoader,
        reader: &mut dyn Reader,
        load_dependencies: bool,
        populate_hashes: bool,
    ) -> Result<ErasedLoadedAsset, AssetLoadError> {
        // TODO: experiment with this
        let asset_path = asset_path.clone_owned();
        let load_context = LoadContext::new(
            asset_server,
            asset_path.clone(),
            load_dependencies,
            populate_hashes,
        );
        let load = AssertUnwindSafe(loader.load(reader, settings, load_context)).catch_unwind();
        #[cfg(feature = "trace")]
        let load = {
            use tracing::Instrument;

            let span = tracing::info_span!(
                "asset loading",
                loader = loader.type_path(),
                asset = asset_path.to_string()
            );
            load.instrument(span)
        };
        load.await
            .map_err(|_| AssetLoadError::AssetLoaderPanic {
                path: asset_path.clone_owned(),
                loader_name: loader.type_path(),
            })?
            .map_err(|e| {
                AssetLoadError::AssetLoaderError(AssetLoaderError {
                    path: asset_path.clone_owned(),
                    loader_name: loader.type_path(),
                    error: e.into(),
                })
            })
    }

    /// Creates a new [`LoadContext`] instance.
    pub(crate) fn new(
        backend: &'a dyn LoadContextBackend,
        asset_path: AssetPath<'static>,
        should_load_dependencies: bool,
        populate_hashes: bool,
    ) -> Self {
        Self {
            backend,
            asset_path,
            populate_hashes,
            should_load_dependencies,
            dependencies: HashSet::default(),
            loader_dependencies: HashMap::default(),
            labeled_assets: Default::default(),
            label_to_asset_index: Default::default(),
            asset_id_to_asset_index: Default::default(),
        }
    }

    /// Begins a new labeled asset load. Use the returned [`LoadContext`] to load
    /// dependencies for the new asset and call [`LoadContext::finish`] to finalize the asset load.
    /// When finished, make sure you call [`LoadContext::add_loaded_labeled_asset`] to add the results back to the parent
    /// context.
    /// Prefer [`LoadContext::labeled_asset_scope`] when possible, which will automatically add
    /// the labeled [`LoadContext`] back to the parent context.
    /// [`LoadContext::begin_labeled_asset`] exists largely to enable parallel asset loading.
    ///
    /// See [`AssetPath`] for more on labeled assets.
    ///
    /// ```no_run
    /// # use bevy_asset::{Asset, LoadContext};
    /// # use bevy_reflect::TypePath;
    /// # #[derive(Asset, TypePath, Default)]
    /// # struct Image;
    /// # let load_context: LoadContext = panic!();
    /// let mut handles = Vec::new();
    /// for i in 0..2 {
    ///     let labeled = load_context.begin_labeled_asset();
    ///     handles.push(std::thread::spawn(move || {
    ///         (i.to_string(), labeled.finish(Image::default()))
    ///     }));
    /// }
    ///
    /// for handle in handles {
    ///     let (label, loaded_asset) = handle.join().unwrap();
    ///     load_context.add_loaded_labeled_asset(label, loaded_asset);
    /// }
    /// ```
    pub fn begin_labeled_asset(&self) -> LoadContext<'_> {
        LoadContext::new(
            self.backend,
            self.asset_path.clone(),
            self.should_load_dependencies,
            self.populate_hashes,
        )
    }

    /// Creates a new [`LoadContext`] for the given `label`. The `load` function is responsible for loading an [`Asset`] of
    /// type `A`. `load` will be called immediately and the result will be used to finalize the [`LoadContext`], resulting in a new
    /// [`LoadedAsset`], which is registered under the `label` label.
    ///
    /// This exists to remove the need to manually call [`LoadContext::begin_labeled_asset`] and then manually register the
    /// result with [`LoadContext::add_loaded_labeled_asset`].
    ///
    /// See [`AssetPath`] for more on labeled assets.
    pub fn labeled_asset_scope<A: Asset, E>(
        &mut self,
        label: impl Into<CowArc<'static, str>>,
        load: impl FnOnce(&mut LoadContext) -> Result<A, E>,
    ) -> Result<Handle<A>, E> {
        let mut context = self.begin_labeled_asset();
        let asset = load(&mut context)?;
        let loaded_asset = context.finish(asset);
        Ok(self.add_loaded_labeled_asset(label, loaded_asset))
    }

    /// This will add the given `asset` as a "labeled [`Asset`]" with the `label` label.
    ///
    /// # Warning
    ///
    /// This will not assign dependencies to the given `asset`. If adding an asset
    /// with dependencies generated from calls such as [`LoadContext::load`], use
    /// [`LoadContext::labeled_asset_scope`] or [`LoadContext::begin_labeled_asset`] to generate a
    /// new [`LoadContext`] to track the dependencies for the labeled asset.
    ///
    /// See [`AssetPath`] for more on labeled assets.
    pub fn add_labeled_asset<A: Asset>(
        &mut self,
        label: impl Into<CowArc<'static, str>>,
        asset: A,
    ) -> Handle<A> {
        let Ok(handle) = self.labeled_asset_scope(label, |_| Ok::<_, Infallible>(asset));
        handle
    }

    /// Add a [`LoadedAsset`] that is a "labeled sub asset" of the root path of this load context.
    /// This can be used in combination with [`LoadContext::begin_labeled_asset`] to parallelize
    /// sub asset loading.
    ///
    /// See [`AssetPath`] for more on labeled assets.
    pub fn add_loaded_labeled_asset<A: Asset>(
        &mut self,
        label: impl Into<CowArc<'static, str>>,
        loaded_asset: LoadedAsset<A>,
    ) -> Handle<A> {
        self.add_erased_loaded_labeled_asset_internal(
            label.into(),
            loaded_asset.into(),
            Some(type_name::<A>()),
        )
        .typed_debug_checked()
    }

    /// Adds an [`ErasedLoadedAsset`] that is a "labeled sub asset" of the root path of this load
    /// context. This can be used in combination with [`LoadContext::begin_labeled_asset`] to
    /// parallelize sub asset loading.
    ///
    /// See [`AssetPath`] for more on labeled assets.
    pub fn add_erased_loaded_labeled_asset(
        &mut self,
        label: impl Into<CowArc<'static, str>>,
        loaded_asset: ErasedLoadedAsset,
    ) -> UntypedHandle {
        self.add_erased_loaded_labeled_asset_internal(label.into(), loaded_asset, None)
    }

    /// Internal versions of the above that are type erased, but still may include `type_name` for
    /// debug information.
    fn add_erased_loaded_labeled_asset_internal(
        &mut self,
        label: CowArc<'static, str>,
        loaded_asset: ErasedLoadedAsset,
        type_name: Option<&str>,
    ) -> UntypedHandle {
        let labeled_path = self.asset_path.clone().with_label(label.clone());
        let handle = self.backend.create_handle_for_subasset_path(
            labeled_path,
            loaded_asset.asset_type_id(),
            type_name,
        );
        let asset = LabeledAsset {
            asset: loaded_asset,
            handle: handle.clone(),
        };
        match self.label_to_asset_index.entry(label) {
            Entry::Occupied(entry) => {
                // TODO: We should probably treat this as an error. It seems unlikely someone wants
                // to replace a subasset - this is probably accidental.
                let index = *entry.get();
                // Note: we don't need to mess with the `asset_id_to_asset_index` here, since we
                // know the same path to `get_or_create_path_handle` will return the same handle as
                // long as the handle remains alive, and we hold the handle in `LabeledAsset`.
                self.labeled_assets[index] = asset;
            }
            Entry::Vacant(entry) => {
                entry.insert(self.labeled_assets.len());
                self.asset_id_to_asset_index
                    .insert(handle.id(), self.labeled_assets.len());
                self.labeled_assets.push(asset);
            }
        }
        handle
    }

    /// Returns `true` if an asset with the label `label` exists in this context.
    ///
    /// See [`AssetPath`] for more on labeled assets.
    pub fn has_labeled_asset<'b>(&self, label: impl Into<CowArc<'b, str>>) -> bool {
        let path = self.asset_path.clone().with_label(label.into());
        self.backend.has_labeled_asset(path)
    }

    /// "Finishes" this context by populating the final [`Asset`] value.
    pub fn finish<A: Asset>(mut self, value: A) -> LoadedAsset<A> {
        // At this point, we assume the asset/subasset is "locked in" and won't be changed, so we
        // can ensure all the dependencies are included (in case a handle was used without loading
        // it through this `LoadContext`). If in the future we provide an API for mutating assets in
        // `LoadedAsset`, `ErasedLoadedAsset`, or `LoadContext` (for mutating existing subassets),
        // we should move this to some point after those mutations are not possible. This spot is
        // convenient because we still have access to the static type of `A`.
        value.visit_dependencies(&mut |asset_id| {
            let (type_id, index) = match asset_id {
                UntypedAssetId::Index { type_id, index } => (type_id, index),
                // UUID assets can't be loaded anyway, so just ignore this ID.
                UntypedAssetId::Uuid { .. } => return,
            };
            self.dependencies
                .insert(ErasedAssetIndex { index, type_id });
        });
        LoadedAsset {
            value,
            dependencies: self.dependencies,
            loader_dependencies: self.loader_dependencies,
            labeled_assets: self.labeled_assets,
            label_to_asset_index: self.label_to_asset_index,
            asset_id_to_asset_index: self.asset_id_to_asset_index,
        }
    }

    /// Gets the source asset path for this load context.
    pub fn path(&self) -> &AssetPath<'static> {
        &self.asset_path
    }

    /// Reads the asset at the given path and returns its bytes.
    #[deprecated = "Use `LoadContext::read_asset` instead."]
    #[expect(deprecated, reason = "Deprecated error type for deprecated function")]
    pub async fn read_asset_bytes<'b, 'c>(
        &'b mut self,
        path: impl Into<AssetPath<'c>>,
    ) -> Result<Vec<u8>, ReadAssetBytesError> {
        let path = path.into();
        let mut reader = self.read_asset(path.clone()).await?;
        let mut bytes = vec![];
        reader
            .read_to_end(&mut bytes)
            .await
            .map_err(|error| ReadAssetBytesError::Io {
                path: path.path().to_path_buf(),
                error,
            })?;
        Ok(bytes)
    }

    /// Reads the asset at the given path and returns its reader.
    pub async fn read_asset<'b>(
        &'b mut self,
        path: impl Into<AssetPath<'b>>,
    ) -> Result<Box<dyn Reader>, ReadAssetError> {
        let path = path.into();
        let reader = self.backend.read_asset(path).await?;
        Ok(reader)
    }

    /// Returns a handle to an asset of type `A` with the label `label`. This [`LoadContext`] must produce an asset of the
    /// given type and the given label or the dependencies of this asset will never be considered "fully loaded". However you
    /// can call this method before _or_ after adding the labeled asset.
    pub fn get_label_handle<'b, A: Asset>(
        &mut self,
        label: impl Into<CowArc<'b, str>>,
    ) -> Handle<A> {
        let path = self.asset_path.clone().with_label(label);
        let handle = self.backend.create_handle_for_subasset_path(
            path,
            TypeId::of::<A>(),
            Some(type_name::<A>()),
        );
        // `get_or_create_path_handle` always returns a Strong variant, so we are safe to unwrap.
        let index = (&handle).try_into().unwrap();
        self.dependencies.insert(index);
        handle.typed_debug_checked()
    }

    /// Returns the labeled asset if it exists.
    pub fn get_labeled(&self, label: impl AsRef<str>) -> Option<&ErasedLoadedAsset> {
        let index = self.label_to_asset_index.get(label.as_ref())?;
        let labeled = &self.labeled_assets[*index];
        Some(&labeled.asset)
    }

    /// Returns the labeled asset given its asset ID if it exists.
    ///
    /// This can be used to get the asset from its handle since `&Handle` implements
    /// [`Into<UntypedAssetId>`].
    pub fn get_labeled_by_id(&self, id: impl Into<UntypedAssetId>) -> Option<&ErasedLoadedAsset> {
        let index = self.asset_id_to_asset_index.get(&id.into())?;
        let labeled = &self.labeled_assets[*index];
        Some(&labeled.asset)
    }

    /// Create a builder for loading nested assets in this context.
    #[must_use]
    pub fn load_builder(&mut self) -> NestedLoadBuilder<'a, '_> {
        NestedLoadBuilder::new(self)
    }

    /// Retrieves a handle for the asset at the given path and adds that path as a dependency of the asset.
    /// If the current context is a normal [`AssetServer::load`], an actual asset load will be kicked off immediately, which ensures the load happens
    /// as soon as possible.
    /// "Normal loads" kicked from within a normal Bevy App will generally configure the context to kick off loads immediately.
    /// If the current context is configured to not load dependencies automatically (ex: [`AssetProcessor`](crate::processor::AssetProcessor)),
    /// a load will not be kicked off automatically. It is then the calling context's responsibility to begin a load if necessary.
    ///
    /// If you need to override asset settings, asset type, or load directly, please see [`LoadContext::load_builder`].
    pub fn load<'b, A: Asset>(&mut self, path: impl Into<AssetPath<'b>>) -> Handle<A> {
        self.load_builder().load(path)
    }
}

/// A trait abstracting over the underlying backend handling loads of assets coming from a
/// [`LoadContext`].
pub(crate) trait LoadContextBackend: Send + Sync {
    fn create_handle_for_subasset_path<'a>(
        &self,
        path: AssetPath<'a>,
        type_id: TypeId,
        type_name: Option<&str>,
    ) -> UntypedHandle;

    fn has_labeled_asset<'a>(&self, path: AssetPath<'a>) -> bool;

    fn load_deferred_typed(
        &self,
        path: AssetPath<'static>,
        type_id: TypeId,
        type_name: Option<&str>,
        meta_transform: Option<MetaTransform>,
        override_unapproved: bool,
    ) -> UntypedHandle;

    fn load_deferred_untyped(
        &self,
        path: AssetPath<'static>,
        meta_transform: Option<MetaTransform>,
        override_unapproved: bool,
    ) -> Handle<LoadedUntypedAsset>;

    fn load_immediate<'a>(
        &'a self,
        path: AssetPath<'static>,
        reader: Option<&'a mut dyn Reader>,
        meta_transform: Option<MetaTransform>,
        override_unapproved: bool,
    ) -> BoxedFuture<'a, Result<(Arc<dyn ErasedAssetLoader>, ErasedLoadedAsset), LoadDirectError>>;

    fn read_asset<'a>(
        &'a self,
        path: AssetPath<'a>,
    ) -> BoxedFuture<'a, Result<Box<dyn Reader>, ReadAssetError>>;
}

impl LoadContextBackend for AssetServer {
    fn create_handle_for_subasset_path<'a>(
        &self,
        path: AssetPath<'a>,
        type_id: TypeId,
        type_name: Option<&str>,
    ) -> UntypedHandle {
        self.get_or_create_path_handle_erased(path, type_id, type_name, None)
    }

    fn has_labeled_asset<'a>(&self, path: AssetPath<'a>) -> bool {
        // TODO: This impl is a little crazy. We shouldn't need to go to the asset server just to
        // find out if **this** load has a labeled asset. However, subassets for this load could be
        // inside another `LoadContext` acquired in this load through
        // `LoadContext::begin_labeled_asset`. We could instead make the labeled assets be shared
        // between all `LoadContext`s in the same load, in which case we can just check the
        // `LoadContext::label_to_asset_index` map. This current impl is also wrong: something
        // outside this loader may have tried to load this handle, so they may have the handle!
        !self.get_handles_untyped(&path).is_empty()
    }

    fn load_deferred_typed(
        &self,
        path: AssetPath<'static>,
        type_id: TypeId,
        type_name: Option<&str>,
        meta_transform: Option<MetaTransform>,
        override_unapproved: bool,
    ) -> UntypedHandle {
        self.load_with_meta_transform(
            path,
            type_id,
            type_name,
            meta_transform,
            override_unapproved,
        )
    }

    fn load_deferred_untyped(
        &self,
        path: AssetPath<'static>,
        meta_transform: Option<MetaTransform>,
        override_unapproved: bool,
    ) -> Handle<LoadedUntypedAsset> {
        self.load_unknown_type_with_meta_transform(path, meta_transform, override_unapproved)
    }

    fn load_immediate<'a>(
        &'a self,
        path: AssetPath<'static>,
        reader: Option<&'a mut dyn Reader>,
        meta_transform: Option<MetaTransform>,
        override_unapproved: bool,
    ) -> BoxedFuture<'a, Result<(Arc<dyn ErasedAssetLoader>, ErasedLoadedAsset), LoadDirectError>>
    {
        // Utility type for handling the sources of reader references
        enum ReaderRef<'a> {
            Borrowed(&'a mut dyn Reader),
            Boxed(Box<dyn Reader + 'a>),
        }

        impl ReaderRef<'_> {
            pub fn as_mut(&mut self) -> &mut dyn Reader {
                match self {
                    ReaderRef::Borrowed(r) => &mut **r,
                    ReaderRef::Boxed(b) => &mut **b,
                }
            }
        }

        Box::pin(async move {
            validate_path(&path, override_unapproved, self.data.unapproved_path_mode).map_err(
                |err| LoadDirectError::LoadError {
                    dependency: path.clone(),
                    error: Box::new(err),
                },
            )?;

            self.write_infos().stats.started_load_tasks += 1;
            let (mut meta, loader, mut reader) = if let Some(reader) = reader {
                let loader = self
                    .get_asset_loader_with_path(path.clone())
                    .await
                    .map_err(|error| LoadDirectError::LoadError {
                        dependency: path.clone(),
                        error: Box::new(error.into()),
                    })?;
                let meta = loader.default_meta();
                (meta, loader, ReaderRef::Borrowed(reader))
            } else {
                // TODO: Check override unapproved here.
                let (meta, loader, reader) =
                    self.get_meta_loader_and_reader(&path)
                        .await
                        .map_err(|error| LoadDirectError::LoadError {
                            dependency: path.clone(),
                            error: Box::new(error),
                        })?;
                (meta, loader, ReaderRef::Boxed(reader))
            };

            if let Some(meta_transform) = meta_transform {
                meta_transform(&mut *meta);
            }

            match LoadContext::load_with_settings_loader_and_reader(
                self,
                &path,
                meta.loader_settings().expect("meta cooresponds to a load"),
                &*loader,
                reader.as_mut(),
                // TODO: Delete these.
                true,
                false,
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
                self.data.unapproved_path_mode,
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

            let source = self.get_source(path.source())?;
            let asset_reader = match self.mode() {
                AssetServerMode::Unprocessed => source.reader(),
                AssetServerMode::Processed => source.processed_reader()?,
            };
            asset_reader
                .read(path.path_cow())
                .await
                .map_err(Into::<ReadAssetError>::into)
        })
    }
}

/// An error produced when calling [`LoadContext::read_asset`]
#[derive(Error, Debug)]
pub enum ReadAssetError {
    #[error("Attempted to load an asset with an empty path \"{0}\"")]
    EmptyPath(AssetPath<'static>),
    #[error("Asset path \"{0}\" is unapproved. See `UnapprovedPathMode` for details.")]
    UnapprovedPath(AssetPath<'static>),
    #[error(transparent)]
    DeserializeMetaError(#[from] DeserializeMetaError),
    #[error(transparent)]
    AssetReaderError(#[from] AssetReaderError),
    #[error(transparent)]
    MissingAssetSourceError(#[from] MissingAssetSourceError),
    #[error(transparent)]
    MissingProcessedAssetReaderError(#[from] MissingProcessedAssetReaderError),
    #[error("The LoadContext for this read_asset call requires hash metadata, but it was not provided. This is likely an internal implementation error.")]
    MissingAssetHash,
}

/// An error produced when calling [`LoadContext::read_asset_bytes`]
#[deprecated = "Use `ReadAssetError` instead."]
#[derive(Error, Debug)]
pub enum ReadAssetBytesError {
    /// Error while trying to get the reader for the asset.
    #[error(transparent)]
    ReadAssetError(#[from] ReadAssetError),
    /// Encountered an I/O error while loading an asset.
    #[error("Encountered an io error while loading asset at `{}`: {}", path.display(), ErrorChain(.error))]
    Io {
        path: PathBuf,
        error: std::io::Error,
    },
}
