//! In the context of game development, an "asset" is a piece of content that is loaded from disk and displayed in the game.
//! Typically, these are authored by artists and designers (in contrast to code),
//! are relatively large in size, and include everything from textures and models to sounds and music to levels and scripts.
//!
//! This presents two main challenges:
//! - Assets take up a lot of memory; simply storing a copy for each instance of an asset in the game would be prohibitively expensive.
//! - Loading assets from disk is slow, and can cause long load times and delays.
//!
//! These problems play into each other, for if assets are expensive to store in memory,
//! then larger game worlds will need to load them from disk as needed, ideally without a loading screen.
//!
//! As is common in Rust, non-blocking asset loading is done using `async`, with background tasks used to load assets while the game is running.
//! Bevy coordinates these tasks using the [`AssetServer`] resource, storing each loaded asset in a strongly-typed [`Assets<T>`] collection (also a resource).
//! [`Handle`]s serve as an id-based reference to entries in the [`Assets`] collection, allowing them to be cheaply shared between systems,
//! and providing a way to initialize objects (generally entities) before the required assets are loaded.
//! In short: [`Handle`]s are not the assets themselves, they just tell how to look them up!
//!
//! ## Loading assets
//!
//! The [`AssetServer`] is the main entry point for loading assets.
//! Typically, you'll use the [`AssetServer::load`] method to load an asset from disk, which returns a [`Handle`].
//! Note that this method does not attempt to reload the asset if it has already been loaded: as long as at least one handle has not been dropped,
//! calling [`AssetServer::load`] on the same path will return the same handle.
//! The handle that's returned can be used to instantiate various [`Component`]s that require asset data to function,
//! which will then be spawned into the world as part of an entity.
//!
//! To avoid assets "popping" into existence, you may want to check that all of the required assets are loaded before transitioning to a new scene.
//! This can be done by checking the [`LoadState`] of the asset handle using [`AssetServer::is_loaded_with_dependencies`],
//! which will be `true` when the asset is ready to use.
//!
//! Keep track of what you're waiting on by using a [`HashSet`] of asset handles or similar data structure,
//! which iterate over and poll in your update loop, and transition to the new scene once all assets are loaded.
//! Bevy's built-in states system can be very helpful for this!
//!
//! # Modifying entities that use assets
//!
//! If we later want to change the asset data a given component uses (such as changing an entity's material), we have three options:
//!
//! 1. Change the handle stored on the responsible component to the handle of a different asset
//! 2. Despawn the entity and spawn a new one with the new asset data.
//! 3. Use the [`Assets`] collection to directly modify the current handle's asset data
//!
//! The first option is the most common: just query for the component that holds the handle, and mutate it, pointing to the new asset.
//! Check how the handle was passed in to the entity when it was spawned: if a mesh-related component required a handle to a mesh asset,
//! you'll need to find that component via a query and change the handle to the new mesh asset.
//! This is so commonly done that you should think about strategies for how to store and swap handles in your game.
//!
//! The second option is the simplest, but can be slow if done frequently,
//! and can lead to frustrating bugs as references to the old entity (such as what is targeting it) and other data on the entity are lost.
//! Generally, this isn't a great strategy.
//!
//! The third option has different semantics: rather than modifying the asset data for a single entity, it modifies the asset data for *all* entities using this handle.
//! While this might be what you want, it generally isn't!
//!
//! # Hot reloading assets
//!
//! Bevy supports asset hot reloading, allowing you to change assets on disk and see the changes reflected in your game without restarting.
//! When enabled, any changes to the underlying asset file will be detected by the [`AssetServer`], which will then reload the asset,
//! mutating the asset data in the [`Assets`] collection and thus updating all entities that use the asset.
//! While it has limited uses in published games, it is very useful when developing, as it allows you to iterate quickly.
//!
//! To enable asset hot reloading on desktop platforms, enable `bevy`'s `file_watcher` cargo feature.
//! To toggle it at runtime, you can use the `watch_for_changes_override` field in the [`AssetPlugin`] to enable or disable hot reloading.
//!
//! # Procedural asset creation
//!
//! Not all assets are loaded from disk: some are generated at runtime, such as procedural materials, sounds or even levels.
//! After creating an item of a type that implements [`Asset`], you can add it to the [`Assets`] collection using [`Assets::add`].
//! Once in the asset collection, this data can be operated on like any other asset.
//!
//! Note that, unlike assets loaded from a file path, no general mechanism currently exists to deduplicate procedural assets:
//! calling [`Assets::add`] for every entity that needs the asset will create a new copy of the asset for each entity,
//! quickly consuming memory.
//!
//! ## Handles and reference counting
//!
//! [`Handle`] (or their untyped counterpart [`UntypedHandle`]) are used to reference assets in the [`Assets`] collection,
//! and are the primary way to interact with assets in Bevy.
//! As a user, you'll be working with handles a lot!
//!
//! The most important thing to know about handles is that they are reference counted: when you clone a handle, you're incrementing a reference count.
//! When the object holding the handle is dropped (generally because an entity was despawned), the reference count is decremented.
//! When the reference count hits zero, the asset it references is removed from the [`Assets`] collection.
//!
//! This reference counting is a simple, largely automatic way to avoid holding onto memory for game objects that are no longer in use.
//! However, it can lead to surprising behavior if you're not careful!
//!
//! There are two categories of problems to watch out for:
//! - never dropping a handle, causing the asset to never be removed from memory
//! - dropping a handle too early, causing the asset to be removed from memory while it's still in use
//!
//! The first problem is less critical for beginners, as for tiny games, you can often get away with simply storing all of the assets in memory at once,
//! and loading them all at the start of the game.
//! As your game grows, you'll need to be more careful about when you load and unload assets,
//! segmenting them by level or area, and loading them on-demand.
//! This problem generally arises when handles are stored in a persistent "collection" or "manifest" of possible objects (generally in a resource),
//! which is convenient for easy access and zero-latency spawning, but can result in high but stable memory usage.
//!
//! The second problem is more concerning, and looks like your models or textures suddenly disappearing from the game.
//! Debugging reveals that the *entities* are still there, but nothing is rendering!
//! This is because the assets were removed from memory while they were still in use.
//! You were probably too aggressive with the use of weak handles (which don't increment the reference count of the asset): think through the lifecycle of your assets carefully!
//! As soon as an asset is loaded, you must ensure that at least one strong handle is held to it until all matching entities are out of sight of the player.
//!
//! # Asset dependencies
//!
//! Some assets depend on other assets to be loaded before they can be loaded themselves.
//! For example, a 3D model might require both textures and meshes to be loaded,
//! or a 2D level might require a tileset to be loaded.
//!
//! The assets that are required to load another asset are called "dependencies".
//! An asset is only considered fully loaded when it and all of its dependencies are loaded.
//! Asset dependencies can be declared when implementing the [`Asset`] trait by implementing the [`VisitAssetDependencies`] trait,
//! and the `#[dependency]` attribute can be used to automatically derive this implementation.
//!
//! # Custom asset types
//!
//! While Bevy comes with implementations for a large number of common game-oriented asset types (often behind off-by-default feature flags!),
//! implementing a custom asset type can be useful when dealing with unusual, game-specific, or proprietary formats.
//!
//! Defining a new asset type is as simple as implementing the [`Asset`] trait.
//! This requires [`TypePath`] for metadata about the asset type,
//! and [`VisitAssetDependencies`] to track asset dependencies.
//! In simple cases, you can derive [`Asset`] and [`Reflect`] and be done with it: the required supertraits will be implemented for you.
//!
//! With a new asset type in place, we now need to figure out how to load it.
//! While [`AssetReader`](io::AssetReader) describes strategies to read asset bytes from various sources,
//! [`AssetLoader`] is the trait that actually turns those into your desired in-memory format.
//! Generally, (only) [`AssetLoader`] needs to be implemented for custom assets, as the [`AssetReader`](io::AssetReader) implementations are provided by Bevy.
//!
//! However, [`AssetLoader`] shouldn't be implemented for your asset type directly: instead, this is implemented for a "loader" type
//! that can store settings and any additional data required to load your asset, while your asset type is used as the [`AssetLoader::Asset`] associated type.
//! As the trait documentation explains, this allows various [`AssetLoader::Settings`] to be used to configure the loader.
//!
//! After the loader is implemented, it needs to be registered with the [`AssetServer`] using [`App::register_asset_loader`](AssetApp::register_asset_loader).
//! Once your asset type is loaded, you can use it in your game like any other asset type!
//!

#![expect(missing_docs, reason = "Not all docs are written yet, see #3492.")]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc(
    html_logo_url = "https://bevy.org/assets/icon.png",
    html_favicon_url = "https://bevy.org/assets/icon.png"
)]
#![no_std]

extern crate alloc;
extern crate std;

// Required to make proc macros work in bevy itself.
extern crate self as bevy_asset;

pub mod asset_changed;
pub mod io;
pub mod meta;
pub mod processor;
pub mod saver;
pub mod transformer;

/// The asset prelude.
///
/// This includes the most common types in this crate, re-exported for your convenience.
pub mod prelude {
    #[doc(hidden)]
    pub use crate::asset_changed::AssetChanged;

    #[doc(hidden)]
    pub use crate::{
        asset_value, Asset, AssetApp, AssetEvent, AssetId, AssetMode, AssetPlugin, AssetServer,
        Assets, DirectAssetAccessExt, Handle, UntypedHandle,
    };
}

mod assets;
mod direct_access_ext;
mod event;
mod folder;
mod handle;
mod id;
mod loader;
mod loader_builders;
mod path;
mod reflect;
mod render_asset;
mod server;

pub use assets::*;
pub use bevy_asset_macros::{Asset, VisitAssetDependencies};
use bevy_diagnostic::{Diagnostic, DiagnosticsStore, RegisterDiagnostic};
pub use direct_access_ext::DirectAssetAccessExt;
pub use event::*;
pub use folder::*;
pub use futures_lite::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
pub use handle::*;
pub use id::*;
pub use loader::*;
pub use loader_builders::NestedLoadBuilder;
pub use path::*;
pub use reflect::*;
pub use render_asset::*;
pub use server::*;

pub use uuid;

pub mod common_loaders;

use crate::{
    io::{embedded::EmbeddedAssetRegistry, AssetSourceBuilder, AssetSourceBuilders, AssetSourceId},
    processor::{AssetProcessor, Process},
};
use alloc::{
    boxed::Box,
    collections::{BTreeMap, BTreeSet, VecDeque},
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};
use bevy_app::{App, Plugin, PostUpdate, PreUpdate};
use bevy_ecs::{prelude::Component, schedule::common_conditions::resource_exists};
use bevy_ecs::{
    reflect::AppTypeRegistry,
    schedule::{IntoScheduleConfigs, SystemSet},
    world::FromWorld,
};
use bevy_platform::collections::{HashMap, HashSet};
use bevy_reflect::{FromReflect, GetTypeRegistration, Reflect, TypePath};
use core::any::TypeId;
use tracing::error;

/// Provides "asset" loading and processing functionality. An [`Asset`] is a "runtime value" that is loaded from an [`AssetSource`],
/// which can be something like a filesystem, a network, etc.
///
/// Supports flexible "modes", such as [`AssetMode::Processed`] and
/// [`AssetMode::Unprocessed`] that enable using the asset workflow that best suits your project.
///
/// [`AssetSource`]: io::AssetSource
pub struct AssetPlugin {
    /// The default file path to use (relative to the project root) for unprocessed assets.
    pub file_path: String,
    /// The default file path to use (relative to the project root) for processed assets.
    pub processed_file_path: String,
    /// If set, will override the default "watch for changes" setting. By default "watch for changes" will be `false` unless
    /// the `watch` cargo feature is set. `watch` can be enabled manually, or it will be automatically enabled if a specific watcher
    /// like `file_watcher` is enabled.
    ///
    /// Most use cases should leave this set to [`None`] and enable a specific watcher feature such as `file_watcher` to enable
    /// watching for dev-scenarios.
    pub watch_for_changes_override: Option<bool>,
    /// If set, will override the default "use asset processor" setting. By default "use asset
    /// processor" will be `false` unless the `asset_processor` cargo feature is set.
    ///
    /// Most use cases should leave this set to [`None`] and enable the `asset_processor` cargo
    /// feature.
    pub use_asset_processor_override: Option<bool>,
    /// The [`AssetMode`] to use for this server.
    pub mode: AssetMode,
    /// How/If asset meta files should be checked.
    pub meta_check: AssetMetaCheck,
    /// How to handle load requests of files that are outside the approved directories.
    ///
    /// Approved folders are [`AssetPlugin::file_path`] and the folder of each
    /// [`AssetSource`](io::AssetSource). Subfolders within these folders are also valid.
    pub unapproved_path_mode: UnapprovedPathMode,
}

/// Determines how to react to attempts to load assets not inside the approved folders.
///
/// Approved folders are [`AssetPlugin::file_path`] and the folder of each
/// [`AssetSource`](io::AssetSource). Subfolders within these folders are also valid.
///
/// It is strongly discouraged to use [`Allow`](UnapprovedPathMode::Allow) if your
/// app will include scripts or modding support, as it could allow arbitrary file
/// access for malicious code.
///
/// The default value is [`Forbid`](UnapprovedPathMode::Forbid).
///
/// See [`AssetPath::is_unapproved`](crate::AssetPath::is_unapproved)
#[derive(Clone, Copy, Default)]
pub enum UnapprovedPathMode {
    /// Unapproved asset loading is allowed. This is strongly discouraged.
    Allow,
    /// Fails to load any asset that is unapproved, unless [`LoadBuilder::override_unapproved`] is
    /// used.
    Deny,
    /// Fails to load any asset that is unapproved.
    #[default]
    Forbid,
}

/// Controls whether or not assets are pre-processed before being loaded.
///
/// This setting is controlled by setting [`AssetPlugin::mode`].
///
/// When building on web, asset preprocessing can cause problems due to the lack of filesystem access.
/// See [bevy#10157](https://github.com/bevyengine/bevy/issues/10157) for context.
#[derive(Debug)]
pub enum AssetMode {
    /// Loads assets from their [`AssetSource`]'s default [`AssetReader`] without any "preprocessing".
    ///
    /// [`AssetReader`]: io::AssetReader
    /// [`AssetSource`]: io::AssetSource
    Unprocessed,
    /// Assets will be "pre-processed". This enables assets to be imported / converted / optimized ahead of time.
    ///
    /// Assets will be read from their unprocessed [`AssetSource`] (defaults to the `assets` folder),
    /// processed according to their [`AssetMeta`], and written to their processed [`AssetSource`] (defaults to the `imported_assets/Default` folder).
    ///
    /// By default, this assumes the processor _has already been run_. It will load assets from their final processed [`AssetReader`].
    ///
    /// When developing an app, you should enable the `asset_processor` cargo feature, which will run the asset processor at startup. This should generally
    /// be used in combination with the `file_watcher` cargo feature, which enables hot-reloading of assets that have changed. When both features are enabled,
    /// changes to "original/source assets" will be detected, the asset will be re-processed, and then the final processed asset will be hot-reloaded in the app.
    ///
    /// [`AssetMeta`]: meta::AssetMeta
    /// [`AssetSource`]: io::AssetSource
    /// [`AssetReader`]: io::AssetReader
    Processed,
}

/// Configures how / if meta files will be checked. If an asset's meta file is not checked, the default meta for the asset
/// will be used.
#[derive(Debug, Default, Clone)]
pub enum AssetMetaCheck {
    /// Always check if assets have meta files. If the meta does not exist, the default meta will be used.
    #[default]
    Always,
    /// Only look up meta files for the provided paths. The default meta will be used for any paths not contained in this set.
    Paths(HashSet<AssetPath<'static>>),
    /// Never check if assets have meta files and always use the default meta. If meta files exist, they will be ignored and the default meta will be used.
    Never,
}

impl Default for AssetPlugin {
    fn default() -> Self {
        Self {
            mode: AssetMode::Unprocessed,
            file_path: Self::DEFAULT_UNPROCESSED_FILE_PATH.to_string(),
            processed_file_path: Self::DEFAULT_PROCESSED_FILE_PATH.to_string(),
            watch_for_changes_override: None,
            use_asset_processor_override: None,
            meta_check: AssetMetaCheck::default(),
            unapproved_path_mode: UnapprovedPathMode::default(),
        }
    }
}

impl AssetPlugin {
    const DEFAULT_UNPROCESSED_FILE_PATH: &'static str = "assets";
    /// NOTE: this is in the Default sub-folder to make this forward compatible with "import profiles"
    /// and to allow us to put the "processor transaction log" at `imported_assets/log`
    const DEFAULT_PROCESSED_FILE_PATH: &'static str = "imported_assets/Default";
}

impl Plugin for AssetPlugin {
    fn build(&self, app: &mut App) {
        let embedded = EmbeddedAssetRegistry::default();
        {
            let mut sources = app
                .world_mut()
                .get_resource_or_init::<AssetSourceBuilders>();
            sources.init_default_source(
                &self.file_path,
                (!matches!(self.mode, AssetMode::Unprocessed))
                    .then_some(self.processed_file_path.as_str()),
            );
            embedded.register_source(&mut sources);
        }
        {
            let watch = self
                .watch_for_changes_override
                .unwrap_or(cfg!(feature = "watch"));
            match self.mode {
                AssetMode::Unprocessed => {
                    let mut builders = app.world_mut().resource_mut::<AssetSourceBuilders>();
                    let sources = builders.build_sources(watch, false);

                    app.insert_resource(AssetServer::new_with_meta_check(
                        Arc::new(sources),
                        AssetServerMode::Unprocessed,
                        self.meta_check.clone(),
                        watch,
                        self.unapproved_path_mode,
                    ));
                }
                AssetMode::Processed => {
                    let use_asset_processor = self
                        .use_asset_processor_override
                        .unwrap_or(cfg!(feature = "asset_processor"));
                    if use_asset_processor {
                        let mut builders = app.world_mut().resource_mut::<AssetSourceBuilders>();
                        let (processor, sources) = AssetProcessor::new(&mut builders, watch);
                        // the main asset server shares loaders with the processor asset server
                        app.insert_resource(AssetServer::new_with_loaders(
                            sources,
                            processor.server().data.loaders.clone(),
                            AssetServerMode::Processed,
                            AssetMetaCheck::Always,
                            watch,
                            self.unapproved_path_mode,
                        ))
                        .insert_resource(processor)
                        .add_systems(bevy_app::Startup, AssetProcessor::start);
                    } else {
                        let mut builders = app.world_mut().resource_mut::<AssetSourceBuilders>();
                        let sources = builders.build_sources(false, watch);
                        app.insert_resource(AssetServer::new_with_meta_check(
                            Arc::new(sources),
                            AssetServerMode::Processed,
                            AssetMetaCheck::Always,
                            watch,
                            self.unapproved_path_mode,
                        ));
                    }
                }
            }
        }
        app.insert_resource(embedded)
            .init_asset::<LoadedFolder>()
            .init_asset::<LoadedUntypedAsset>()
            .init_asset::<()>()
            .add_message::<UntypedAssetLoadFailedEvent>()
            .configure_sets(
                PreUpdate,
                AssetTrackingSystems.after(handle_internal_asset_events),
            )
            // `handle_internal_asset_events` requires the use of `&mut World`,
            // and as a result has ambiguous system ordering with all other systems in `PreUpdate`.
            // This is virtually never a real problem: asset loading is async and so anything that interacts directly with it
            // needs to be robust to stochastic delays anyways.
            .add_systems(
                PreUpdate,
                (
                    handle_internal_asset_events.ambiguous_with_all(),
                    // TODO: Remove the run condition and use `If` once
                    // https://github.com/bevyengine/bevy/issues/21549 is resolved.
                    publish_asset_server_diagnostics.run_if(resource_exists::<DiagnosticsStore>),
                )
                    .chain(),
            )
            .register_diagnostic(Diagnostic::new(AssetServer::STARTED_LOAD_COUNT));
    }
}

/// Declares that this type is an asset,
/// which can be loaded and managed by the [`AssetServer`] and stored in [`Assets`] collections.
///
/// Generally, assets are large, complex, and/or expensive to load from disk, and are often authored by artists or designers.
///
/// [`TypePath`] is largely used for diagnostic purposes, and should almost always be implemented by deriving [`Reflect`] on your type.
/// [`VisitAssetDependencies`] is used to track asset dependencies, and an implementation is automatically generated when deriving [`Asset`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an `Asset`",
    label = "invalid `Asset`",
    note = "consider annotating `{Self}` with `#[derive(Asset)]`"
)]
pub trait Asset: VisitAssetDependencies + TypePath + Send + Sync + 'static {}

/// A trait for components that can be used as asset identifiers, e.g. handle wrappers.
pub trait AsAssetId: Component {
    /// The underlying asset type.
    type Asset: Asset;

    /// Retrieves the asset id from this component.
    fn as_asset_id(&self) -> AssetId<Self::Asset>;
}

/// This trait defines how to visit the dependencies of an asset.
/// For example, a 3D model might require both textures and meshes to be loaded.
///
/// Note that this trait is automatically implemented when deriving [`Asset`].
pub trait VisitAssetDependencies {
    /// Apply the `visit` closure to every asset dependency.
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId));
}

impl<A: Asset> VisitAssetDependencies for Handle<A> {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        visit(self.id().untyped());
    }
}

impl VisitAssetDependencies for UntypedHandle {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        visit(self.id());
    }
}

impl VisitAssetDependencies for UntypedAssetId {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        visit(*self);
    }
}

impl<V: VisitAssetDependencies> VisitAssetDependencies for Option<V> {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        if let Some(dependency) = self {
            dependency.visit_dependencies(visit);
        }
    }
}

impl<V: VisitAssetDependencies, const N: usize> VisitAssetDependencies for [V; N] {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        for dependency in self {
            dependency.visit_dependencies(visit);
        }
    }
}

impl<V: VisitAssetDependencies> VisitAssetDependencies for [V] {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        for dependency in self {
            dependency.visit_dependencies(visit);
        }
    }
}

impl<V: VisitAssetDependencies> VisitAssetDependencies for Box<V> {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        self.as_ref().visit_dependencies(visit);
    }
}

impl<V: VisitAssetDependencies> VisitAssetDependencies for Vec<V> {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        for dependency in self {
            dependency.visit_dependencies(visit);
        }
    }
}

impl<V: VisitAssetDependencies> VisitAssetDependencies for VecDeque<V> {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        for dependency in self {
            dependency.visit_dependencies(visit);
        }
    }
}

impl<V: VisitAssetDependencies> VisitAssetDependencies for HashSet<V> {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        for dependency in self {
            dependency.visit_dependencies(visit);
        }
    }
}

impl<V: VisitAssetDependencies, K> VisitAssetDependencies for HashMap<K, V> {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        for dependency in self.values() {
            dependency.visit_dependencies(visit);
        }
    }
}

impl<V: VisitAssetDependencies> VisitAssetDependencies for BTreeSet<V> {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        for dependency in self {
            dependency.visit_dependencies(visit);
        }
    }
}

impl<V: VisitAssetDependencies, K> VisitAssetDependencies for BTreeMap<K, V> {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        for dependency in self.values() {
            dependency.visit_dependencies(visit);
        }
    }
}

/// Adds asset-related builder methods to [`App`].
pub trait AssetApp {
    /// Registers the given `loader` in the [`App`]'s [`AssetServer`].
    fn register_asset_loader<L: AssetLoader>(&mut self, loader: L) -> &mut Self;
    /// Registers the given `processor` in the [`App`]'s [`AssetProcessor`].
    fn register_asset_processor<P: Process>(&mut self, processor: P) -> &mut Self;
    /// Registers the given [`AssetSourceBuilder`] with the given `id`.
    ///
    /// Note that asset sources must be registered before adding [`AssetPlugin`] to your application,
    /// since registered asset sources are built at that point and not after.
    fn register_asset_source(
        &mut self,
        id: impl Into<AssetSourceId<'static>>,
        source: AssetSourceBuilder,
    ) -> &mut Self;
    /// Sets the default asset processor for the given `extension`.
    fn set_default_asset_processor<P: Process>(&mut self, extension: &str) -> &mut Self;
    /// Initializes the given loader in the [`App`]'s [`AssetServer`].
    fn init_asset_loader<L: AssetLoader + FromWorld>(&mut self) -> &mut Self;
    /// Initializes the given [`Asset`] in the [`App`] by:
    /// * Registering the [`Asset`] in the [`AssetServer`]
    /// * Initializing the [`AssetEvent`] resource for the [`Asset`]
    /// * Adding other relevant systems and resources for the [`Asset`]
    /// * Ignoring schedule ambiguities in [`Assets`] resource. Any time a system takes
    ///   mutable access to this resource this causes a conflict, but they rarely actually
    ///   modify the same underlying asset.
    fn init_asset<A: Asset>(&mut self) -> &mut Self;
    /// Registers the asset type `T` using `[App::register]`,
    /// and adds [`ReflectAsset`] type data to `T` and [`ReflectHandle`] type data to [`Handle<T>`] in the type registry.
    ///
    /// This enables reflection code to access assets. For detailed information, see the docs on [`ReflectAsset`] and [`ReflectHandle`].
    fn register_asset_reflect<A>(&mut self) -> &mut Self
    where
        A: Asset + Reflect + FromReflect + GetTypeRegistration;
    /// Preregisters a loader for the given extensions, that will block asset loads until a real loader
    /// is registered.
    fn preregister_asset_loader<L: AssetLoader>(&mut self, extensions: &[&str]) -> &mut Self;
}

impl AssetApp for App {
    fn register_asset_loader<L: AssetLoader>(&mut self, loader: L) -> &mut Self {
        self.world()
            .resource::<AssetServer>()
            .register_loader(loader);
        self
    }

    fn register_asset_processor<P: Process>(&mut self, processor: P) -> &mut Self {
        if let Some(asset_processor) = self.world().get_resource::<AssetProcessor>() {
            asset_processor.register_processor(processor);
        }
        self
    }

    fn register_asset_source(
        &mut self,
        id: impl Into<AssetSourceId<'static>>,
        source: AssetSourceBuilder,
    ) -> &mut Self {
        let id = id.into();
        if self.world().get_resource::<AssetServer>().is_some() {
            error!("{} must be registered before `AssetPlugin` (typically added as part of `DefaultPlugins`)", id);
        }

        {
            let mut sources = self
                .world_mut()
                .get_resource_or_init::<AssetSourceBuilders>();
            sources.insert(id, source);
        }

        self
    }

    fn set_default_asset_processor<P: Process>(&mut self, extension: &str) -> &mut Self {
        if let Some(asset_processor) = self.world().get_resource::<AssetProcessor>() {
            asset_processor.set_default_processor::<P>(extension);
        }
        self
    }

    fn init_asset_loader<L: AssetLoader + FromWorld>(&mut self) -> &mut Self {
        let loader = L::from_world(self.world_mut());
        self.register_asset_loader(loader)
    }

    fn init_asset<A: Asset>(&mut self) -> &mut Self {
        let assets = Assets::<A>::default();
        self.world()
            .resource::<AssetServer>()
            .register_asset(&assets);
        if self.world().contains_resource::<AssetProcessor>() {
            let processor = self.world().resource::<AssetProcessor>();
            // The processor should have its own handle provider separate from the Asset storage
            // to ensure the id spaces are entirely separate. Not _strictly_ necessary, but
            // desirable.
            processor
                .server()
                .register_handle_provider(AssetHandleProvider::new(
                    TypeId::of::<A>(),
                    Arc::new(AssetIndexAllocator::default()),
                ));
        }
        self.insert_resource(assets)
            .allow_ambiguous_resource::<Assets<A>>()
            .add_message::<AssetEvent<A>>()
            .add_message::<AssetLoadFailedEvent<A>>()
            .register_type::<Handle<A>>()
            .add_systems(
                PostUpdate,
                Assets::<A>::asset_events
                    .run_if(Assets::<A>::asset_events_condition)
                    .in_set(AssetEventSystems),
            )
            .add_systems(
                PreUpdate,
                Assets::<A>::track_assets.in_set(AssetTrackingSystems),
            )
    }

    fn register_asset_reflect<A>(&mut self) -> &mut Self
    where
        A: Asset + Reflect + FromReflect + GetTypeRegistration,
    {
        let type_registry = self.world().resource::<AppTypeRegistry>();
        {
            let mut type_registry = type_registry.write();

            type_registry.register::<A>();
            type_registry.register::<Handle<A>>();
            type_registry.register::<HandleTemplate<A>>();
            type_registry.register_type_data::<A, ReflectAsset>();
            type_registry.register_type_data::<Handle<A>, ReflectHandle>();
            type_registry
                .register_type_conversion::<String, HandleTemplate<A>, _>(|s| Ok(s.into()));
        }

        self
    }

    fn preregister_asset_loader<L: AssetLoader>(&mut self, extensions: &[&str]) -> &mut Self {
        self.world_mut()
            .resource_mut::<AssetServer>()
            .preregister_loader::<L>(extensions);
        self
    }
}

/// A system set that holds all "track asset" operations.
#[derive(SystemSet, Hash, Debug, PartialEq, Eq, Clone)]
pub struct AssetTrackingSystems;

/// A system set where events accumulated in [`Assets`] are applied to the [`AssetEvent`] [`Messages`] resource.
///
/// [`Messages`]: bevy_ecs::message::Messages
#[derive(Debug, Hash, PartialEq, Eq, Clone, SystemSet)]
pub struct AssetEventSystems;

#[cfg(test)]
mod tests {
    use crate::{
        folder::LoadedFolder,
        handle::Handle,
        io::{
            gated::{GateOpener, GatedReader},
            memory::{Dir, MemoryAssetReader, MemoryAssetWriter},
            AssetReader, AssetReaderError, AssetSourceBuilder, AssetSourceEvent, AssetSourceId,
            AssetWatcher, Reader,
        },
        loader::{AssetLoader, LoadContext},
        Asset, AssetApp, AssetEvent, AssetId, AssetLoadError, AssetLoadFailedEvent, AssetPath,
        AssetPlugin, AssetServer, Assets, InvalidGenerationError, LoadDirectError, LoadState,
        LoadedAsset, LoadedUntypedAsset, UnapprovedPathMode, UntypedHandle, VisitAssetDependencies,
        WriteDefaultMetaError,
    };
    use alloc::{
        boxed::Box,
        format,
        string::{String, ToString},
        sync::Arc,
        vec,
        vec::Vec,
    };
    use async_channel::{Receiver, Sender};
    use atomicow::CowArc;
    use bevy_app::{App, TaskPoolPlugin, Update};
    use bevy_diagnostic::{DiagnosticsPlugin, DiagnosticsStore};
    use bevy_ecs::{
        message::MessageCursor,
        prelude::*,
        schedule::{LogLevel, ScheduleBuildSettings},
    };
    use bevy_platform::{
        collections::{HashMap, HashSet},
        sync::{Mutex, PoisonError},
    };
    use bevy_reflect::{Reflect, TypePath};
    use bevy_tasks::{block_on, futures::check_ready, AsyncComputeTaskPool};
    use core::{any::TypeId, assert_matches, mem::DropGuard, time::Duration};
    use crossbeam_channel::TryRecvError;
    use derive_more::derive::From;
    use futures_lite::{future::yield_now, AsyncReadExt};
    use ron::ser::PrettyConfig;
    use serde::{Deserialize, Serialize};
    use std::path::{Path, PathBuf};
    use thiserror::Error;

    #[derive(Asset, Debug, Default, Reflect)]
    pub struct CoolText {
        pub text: String,
        pub embedded: String,
        #[dependency]
        pub dependencies: Vec<Handle<CoolText>>,
        #[dependency]
        pub sub_texts: Vec<Handle<SubText>>,
    }

    #[derive(Asset, TypePath, Debug)]
    pub struct SubText {
        pub text: String,
    }

    /// An asset whose loader performs a nested *untyped* load, to exercise
    /// [`NestedLoadBuilder::load_untyped`](crate::NestedLoadBuilder::load_untyped).
    #[derive(Asset, TypePath, Debug)]
    pub struct UntypedDependent {
        #[dependency]
        pub dependency: Handle<LoadedUntypedAsset>,
    }

    #[derive(Default, TypePath)]
    pub struct UntypedDependentLoader;

    impl AssetLoader for UntypedDependentLoader {
        type Asset = UntypedDependent;

        type Settings = ();

        type Error = std::io::Error;

        async fn load(
            &self,
            reader: &mut dyn Reader,
            _settings: &Self::Settings,
            load_context: &mut LoadContext<'_>,
        ) -> Result<Self::Asset, Self::Error> {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            Ok(UntypedDependent {
                dependency: load_context.load_builder().load_untyped("../a.cool.ron"),
            })
        }

        fn extensions(&self) -> &[&str] {
            &["untyped_dependent"]
        }
    }

    #[derive(Serialize, Deserialize, Default)]
    pub struct CoolTextRon {
        pub text: String,
        pub dependencies: Vec<String>,
        pub embedded_dependencies: Vec<String>,
        pub sub_texts: Vec<String>,
    }

    #[derive(Default, TypePath)]
    pub struct CoolTextLoader;

    #[derive(Error, Debug, From)]
    pub enum CoolTextLoaderError {
        #[error(transparent)]
        #[from(LoadDirectError)]
        CannotLoadDependency(LoadDirectError),
        #[error("A RON error occurred during loading: {0}")]
        #[from(ron::error::SpannedError)]
        RonSpannedError(ron::error::SpannedError),
        #[error("An IO error occurred during loading: {0}")]
        #[from(std::io::Error)]
        Io(std::io::Error),
    }

    impl AssetLoader for CoolTextLoader {
        type Asset = CoolText;

        type Settings = ();

        type Error = CoolTextLoaderError;

        async fn load(
            &self,
            reader: &mut dyn Reader,
            _settings: &Self::Settings,
            load_context: &mut LoadContext<'_>,
        ) -> Result<Self::Asset, Self::Error> {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            let mut ron: CoolTextRon = ron::de::from_bytes(&bytes)?;
            let mut embedded = String::new();
            for dep in ron.embedded_dependencies {
                let loaded = load_context
                    .load_builder()
                    .load_value::<CoolText>(&dep)
                    .await?;
                let cool = loaded.get();
                embedded.push_str(&cool.text);
            }
            Ok(CoolText {
                text: ron.text,
                embedded,
                dependencies: ron
                    .dependencies
                    .iter()
                    .map(|p| load_context.load(p))
                    .collect(),
                sub_texts: ron
                    .sub_texts
                    .drain(..)
                    .map(|text| load_context.add_labeled_asset(text.clone(), SubText { text }))
                    .collect(),
            })
        }

        fn extensions(&self) -> &[&str] {
            &["cool.ron"]
        }
    }

    /// A dummy [`CoolText`] asset reader that only succeeds after `failure_count` times it's read from for each asset.
    #[derive(Default, Clone)]
    pub struct UnstableMemoryAssetReader {
        pub attempt_counters: Arc<Mutex<HashMap<Box<Path>, usize>>>,
        pub load_delay: Duration,
        memory_reader: MemoryAssetReader,
        failure_count: usize,
    }

    impl UnstableMemoryAssetReader {
        pub fn new(root: Dir, failure_count: usize) -> Self {
            Self {
                load_delay: Duration::from_millis(10),
                memory_reader: MemoryAssetReader { root },
                attempt_counters: Default::default(),
                failure_count,
            }
        }
    }

    impl AssetReader for UnstableMemoryAssetReader {
        async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
            self.memory_reader.is_directory(path).await
        }
        async fn read_directory<'a>(
            &'a self,
            path: &'a Path,
        ) -> Result<Box<bevy_asset::io::PathStream>, AssetReaderError> {
            self.memory_reader.read_directory(path).await
        }
        async fn read_meta<'a>(
            &'a self,
            path: CowArc<'a, Path>,
        ) -> Result<impl Reader + 'static, AssetReaderError> {
            self.memory_reader.read_meta(path).await
        }
        async fn read<'a>(
            &'a self,
            path: CowArc<'a, Path>,
        ) -> Result<impl Reader + 'static, AssetReaderError> {
            let attempt_number = {
                let mut attempt_counters = self.attempt_counters.lock().unwrap();
                if let Some(existing) = attempt_counters.get_mut(path.as_ref()) {
                    *existing += 1;
                    *existing
                } else {
                    attempt_counters.insert(path.as_ref().into(), 1);
                    1
                }
            };

            if attempt_number <= self.failure_count {
                let io_error = std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    format!(
                        "Simulated failure {attempt_number} of {}",
                        self.failure_count
                    ),
                );
                let wait = self.load_delay;
                return async move {
                    std::thread::sleep(wait);
                    Err(AssetReaderError::Io(io_error.into()))
                }
                .await;
            }

            self.memory_reader.read(path).await
        }
    }

    /// Creates a basic asset app and an in-memory file system.
    pub(crate) fn create_app() -> (App, Dir) {
        let mut app = App::new();
        let dir = Dir::default();
        let dir_clone = dir.clone();
        let dir_clone2 = dir.clone();
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || {
                Box::new(MemoryAssetReader {
                    root: dir_clone.clone(),
                })
            })
            .with_writer(move |_| {
                Some(Box::new(MemoryAssetWriter {
                    root: dir_clone2.clone(),
                }))
            }),
        )
        .add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin {
                watch_for_changes_override: Some(false),
                use_asset_processor_override: Some(false),
                ..Default::default()
            },
            DiagnosticsPlugin,
        ));
        (app, dir)
    }

    fn create_app_with_gate(dir: Dir) -> (App, GateOpener) {
        let mut app = App::new();
        let (gated_memory_reader, gate_opener) = GatedReader::new(MemoryAssetReader { root: dir });
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || Box::new(gated_memory_reader.clone())),
        )
        .add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin {
                watch_for_changes_override: Some(false),
                use_asset_processor_override: Some(false),
                ..Default::default()
            },
            DiagnosticsPlugin,
        ));
        (app, gate_opener)
    }

    pub fn run_app_until(app: &mut App, mut predicate: impl FnMut(&mut World) -> Option<()>) {
        for _ in 0..LARGE_ITERATION_COUNT {
            app.update();
            if predicate(app.world_mut()).is_some() {
                return;
            }
        }

        panic!("Ran out of loops to return `Some` from `predicate`");
    }

    const LARGE_ITERATION_COUNT: usize = 10000;

    fn get<A: Asset>(world: &World, id: AssetId<A>) -> Option<&A> {
        world.resource::<Assets<A>>().get(id)
    }

    fn get_started_load_count(world: &World) -> usize {
        world
            .resource::<DiagnosticsStore>()
            .get_measurement(&AssetServer::STARTED_LOAD_COUNT)
            .map(|measurement| measurement.value as _)
            .unwrap_or_default()
    }

    #[test]
    fn preregistered_loader_notifies_pending_loads() {
        let (mut app, _) = create_app();
        app.preregister_asset_loader::<CoolTextLoader>(&["cool.ron"]);
        let server = app.world().resource::<AssetServer>().clone();
        let (waiting_sender, waiting_receiver) = std::sync::mpsc::channel();
        let (result_sender, result_receiver) = std::sync::mpsc::channel();
        let mut tasks = Vec::new();

        for _ in 0..2 {
            let server = server.clone();
            let waiting_sender = waiting_sender.clone();
            let result_sender = result_sender.clone();
            tasks.push(bevy_tasks::IoTaskPool::get().spawn(async move {
                let mut loader =
                    Box::pin(server.get_asset_loader_with_type_name(CoolTextLoader::type_path()));
                // Poll first so registration cannot race ahead of the pending lookup.
                assert!(check_ready(&mut loader).is_none());
                waiting_sender.send(()).unwrap();
                loader.await.unwrap();
                result_sender.send(()).unwrap();
            }));
        }

        for _ in 0..2 {
            waiting_receiver
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
        }
        app.register_asset_loader(CoolTextLoader);
        bevy_tasks::IoTaskPool::get().with_local_executor(|executor| while executor.try_tick() {});
        for _ in 0..2 {
            result_receiver
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
        }
        for task in tasks {
            block_on(task);
        }
    }

    #[test]
    fn preregistered_loader_loads_dependencies() {
        let (mut app, dir) = create_app();
        app.init_asset::<CoolText>()
            .init_asset::<SubText>()
            .preregister_asset_loader::<CoolTextLoader>(&["cool.ron"]);
        dir.insert_asset_text(
            Path::new("parent.cool.ron"),
            r#"(
                text: "parent",
                dependencies: ["child.cool.ron"],
                embedded_dependencies: [],
                sub_texts: [],
            )"#,
        );
        dir.insert_asset_text(
            Path::new("child.cool.ron"),
            r#"(
                text: "child",
                dependencies: [],
                embedded_dependencies: [],
                sub_texts: [],
            )"#,
        );
        let server = app.world().resource::<AssetServer>().clone();
        let parent: Handle<CoolText> = server.load("parent.cool.ron");
        assert!(!server.is_loaded(&parent));

        app.register_asset_loader(CoolTextLoader);
        run_app_until(&mut app, |_| {
            server.is_loaded_with_dependencies(&parent).then_some(())
        });
        let assets = app.world().resource::<Assets<CoolText>>();
        let parent = assets.get(&parent).unwrap();
        assert_eq!(parent.text, "parent");
        assert_eq!(parent.dependencies.len(), 1);
        let child = assets.get(&parent.dependencies[0]).unwrap();
        assert_eq!(child.text, "child");
    }

    #[derive(Resource, Default)]
    struct StoredEvents(Vec<AssetEvent<CoolText>>);

    fn store_asset_events(
        mut reader: MessageReader<AssetEvent<CoolText>>,
        mut storage: ResMut<StoredEvents>,
    ) {
        storage.0.extend(reader.read().cloned());
    }

    /// Serializes `text` into a `CoolText` that can be loaded.
    ///
    /// This doesn't support all the features of `CoolText`, so more complex scenarios may require
    /// doing this manually.
    pub(crate) fn serialize_as_cool_text(text: &str) -> String {
        let cool_text_ron = CoolTextRon {
            text: text.into(),
            dependencies: vec![],
            embedded_dependencies: vec![],
            sub_texts: vec![],
        };
        ron::ser::to_string_pretty(&cool_text_ron, PrettyConfig::new().new_line("\n")).unwrap()
    }

    #[test]
    fn load_dependencies() {
        let dir = Dir::default();

        let a_path = "a.cool.ron";
        let a_ron = r#"
(
    text: "a",
    dependencies: [
        "foo/b.cool.ron",
        "c.cool.ron",
    ],
    embedded_dependencies: [],
    sub_texts: [],
)"#;
        let b_path = "foo/b.cool.ron";
        let b_ron = r#"
(
    text: "b",
    dependencies: [],
    embedded_dependencies: [],
    sub_texts: [],
)"#;

        let c_path = "c.cool.ron";
        let c_ron = r#"
(
    text: "c",
    dependencies: [
        "d.cool.ron",
    ],
    embedded_dependencies: ["a.cool.ron", "foo/b.cool.ron"],
    sub_texts: ["hello"],
)"#;

        let d_path = "d.cool.ron";
        let d_ron = r#"
(
    text: "d",
    dependencies: [],
    embedded_dependencies: [],
    sub_texts: [],
)"#;

        dir.insert_asset_text(Path::new(a_path), a_ron);
        dir.insert_asset_text(Path::new(b_path), b_ron);
        dir.insert_asset_text(Path::new(c_path), c_ron);
        dir.insert_asset_text(Path::new(d_path), d_ron);

        #[derive(Resource)]
        struct IdResults {
            b_id: AssetId<CoolText>,
            c_id: AssetId<CoolText>,
            d_id: AssetId<CoolText>,
        }

        let (mut app, gate_opener) = create_app_with_gate(dir);
        app.init_asset::<CoolText>()
            .init_asset::<SubText>()
            .init_resource::<StoredEvents>()
            .register_asset_loader(CoolTextLoader)
            .add_systems(Update, store_asset_events);
        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle: Handle<CoolText> = asset_server.load(a_path);
        let a_id = handle.id();
        app.update();
        assert_eq!(get_started_load_count(app.world()), 1);

        {
            let a_text = get::<CoolText>(app.world(), a_id);
            let (a_load, a_deps, a_rec_deps) = asset_server.get_load_states(a_id).unwrap();
            assert!(a_text.is_none(), "a's asset should not exist yet");
            assert!(a_load.is_loading());
            assert!(a_deps.is_loading());
            assert!(a_rec_deps.is_loading());
        }

        // Allow "a" to load ... wait for it to finish loading and validate results
        // Dependencies are still gated so they should not be loaded yet
        gate_opener.open(a_path);
        run_app_until(&mut app, |world| {
            let a_text = get::<CoolText>(world, a_id)?;
            let (a_load, a_deps, a_rec_deps) = asset_server.get_load_states(a_id).unwrap();
            assert_eq!(a_text.text, "a");
            assert_eq!(a_text.dependencies.len(), 2);
            assert!(a_load.is_loaded());
            assert!(a_deps.is_loading());
            assert!(a_rec_deps.is_loading());

            let b_id = a_text.dependencies[0].id();
            let b_text = get::<CoolText>(world, b_id);
            let (b_load, b_deps, b_rec_deps) = asset_server.get_load_states(b_id).unwrap();
            assert!(b_text.is_none(), "b component should not exist yet");
            assert!(b_load.is_loading());
            assert!(b_deps.is_loading());
            assert!(b_rec_deps.is_loading());

            let c_id = a_text.dependencies[1].id();
            let c_text = get::<CoolText>(world, c_id);
            let (c_load, c_deps, c_rec_deps) = asset_server.get_load_states(c_id).unwrap();
            assert!(c_text.is_none(), "c component should not exist yet");
            assert!(c_load.is_loading());
            assert!(c_deps.is_loading());
            assert!(c_rec_deps.is_loading());
            Some(())
        });
        assert_eq!(get_started_load_count(app.world()), 3);

        // Allow "b" to load ... wait for it to finish loading and validate results
        // "c" should not be loaded yet
        gate_opener.open(b_path);
        run_app_until(&mut app, |world| {
            let a_text = get::<CoolText>(world, a_id)?;
            let (a_load, a_deps, a_rec_deps) = asset_server.get_load_states(a_id).unwrap();
            assert_eq!(a_text.text, "a");
            assert_eq!(a_text.dependencies.len(), 2);
            assert!(a_load.is_loaded());
            assert!(a_deps.is_loading());
            assert!(a_rec_deps.is_loading());

            let b_id = a_text.dependencies[0].id();
            let b_text = get::<CoolText>(world, b_id)?;
            let (b_load, b_deps, b_rec_deps) = asset_server.get_load_states(b_id).unwrap();
            assert_eq!(b_text.text, "b");
            assert!(b_load.is_loaded());
            assert!(b_deps.is_loaded());
            assert!(b_rec_deps.is_loaded());

            let c_id = a_text.dependencies[1].id();
            let c_text = get::<CoolText>(world, c_id);
            let (c_load, c_deps, c_rec_deps) = asset_server.get_load_states(c_id).unwrap();
            assert!(c_text.is_none(), "c component should not exist yet");
            assert!(c_load.is_loading());
            assert!(c_deps.is_loading());
            assert!(c_rec_deps.is_loading());
            Some(())
        });
        assert_eq!(get_started_load_count(app.world()), 3);

        // Allow "c" to load ... wait for it to finish loading and validate results
        // all "a" dependencies should be loaded now
        gate_opener.open(c_path);

        // Re-open a and b gates to allow c to load embedded deps (gates are closed after each load)
        gate_opener.open(a_path);
        gate_opener.open(b_path);
        run_app_until(&mut app, |world| {
            let a_text = get::<CoolText>(world, a_id)?;
            let (a_load, a_deps, a_rec_deps) = asset_server.get_load_states(a_id).unwrap();
            assert_eq!(a_text.text, "a");
            assert_eq!(a_text.embedded, "");
            assert_eq!(a_text.dependencies.len(), 2);
            assert!(a_load.is_loaded());

            let b_id = a_text.dependencies[0].id();
            let b_text = get::<CoolText>(world, b_id)?;
            let (b_load, b_deps, b_rec_deps) = asset_server.get_load_states(b_id).unwrap();
            assert_eq!(b_text.text, "b");
            assert_eq!(b_text.embedded, "");
            assert!(b_load.is_loaded());
            assert!(b_deps.is_loaded());
            assert!(b_rec_deps.is_loaded());

            let c_id = a_text.dependencies[1].id();
            let c_text = get::<CoolText>(world, c_id)?;
            let (c_load, c_deps, c_rec_deps) = asset_server.get_load_states(c_id).unwrap();
            assert_eq!(c_text.text, "c");
            assert_eq!(c_text.embedded, "ab");
            assert!(c_load.is_loaded());
            assert!(
                c_deps.is_loading(),
                "c deps should not be loaded yet because d has not loaded"
            );
            assert!(
                c_rec_deps.is_loading(),
                "c rec deps should not be loaded yet because d has not loaded"
            );

            let sub_text_id = c_text.sub_texts[0].id();
            let sub_text = get::<SubText>(world, sub_text_id)
                .expect("subtext should exist if c exists. it came from the same loader");
            assert_eq!(sub_text.text, "hello");
            let (sub_text_load, sub_text_deps, sub_text_rec_deps) =
                asset_server.get_load_states(sub_text_id).unwrap();
            assert!(sub_text_load.is_loaded());
            assert!(sub_text_deps.is_loaded());
            assert!(sub_text_rec_deps.is_loaded());

            let d_id = c_text.dependencies[0].id();
            let d_text = get::<CoolText>(world, d_id);
            let (d_load, d_deps, d_rec_deps) = asset_server.get_load_states(d_id).unwrap();
            assert!(d_text.is_none(), "d component should not exist yet");
            assert!(d_load.is_loading());
            assert!(d_deps.is_loading());
            assert!(d_rec_deps.is_loading());

            assert!(
                a_deps.is_loaded(),
                "If c has been loaded, the a deps should all be considered loaded"
            );
            assert!(
                a_rec_deps.is_loading(),
                "d is not loaded, so a's recursive deps should still be loading"
            );
            world.insert_resource(IdResults { b_id, c_id, d_id });
            Some(())
        });
        assert_eq!(get_started_load_count(app.world()), 6);

        gate_opener.open(d_path);
        run_app_until(&mut app, |world| {
            let a_text = get::<CoolText>(world, a_id)?;
            let (_a_load, _a_deps, a_rec_deps) = asset_server.get_load_states(a_id).unwrap();
            let c_id = a_text.dependencies[1].id();
            let c_text = get::<CoolText>(world, c_id)?;
            let (c_load, c_deps, c_rec_deps) = asset_server.get_load_states(c_id).unwrap();
            assert_eq!(c_text.text, "c");
            assert_eq!(c_text.embedded, "ab");

            let d_id = c_text.dependencies[0].id();
            let d_text = get::<CoolText>(world, d_id)?;
            let (d_load, d_deps, d_rec_deps) = asset_server.get_load_states(d_id).unwrap();
            assert_eq!(d_text.text, "d");
            assert_eq!(d_text.embedded, "");

            assert!(c_load.is_loaded());
            assert!(c_deps.is_loaded());
            assert!(c_rec_deps.is_loaded());

            assert!(d_load.is_loaded());
            assert!(d_deps.is_loaded());
            assert!(d_rec_deps.is_loaded());

            assert!(
                a_rec_deps.is_loaded(),
                "d is loaded, so a's recursive deps should be loaded"
            );
            Some(())
        });

        assert_eq!(get_started_load_count(app.world()), 6);

        {
            let mut texts = app.world_mut().resource_mut::<Assets<CoolText>>();
            let mut a = texts.get_mut(a_id).unwrap();
            a.text = "Changed".to_string();
        }

        drop(handle);

        app.update();
        assert_eq!(
            app.world().resource::<Assets<CoolText>>().len(),
            0,
            "CoolText asset entities should be despawned when no more handles exist"
        );
        app.update();
        // this requires a second update because the parent asset was freed in the previous app.update()
        assert_eq!(
            app.world().resource::<Assets<SubText>>().len(),
            0,
            "SubText asset entities should be despawned when no more handles exist"
        );
        let events = app.world_mut().remove_resource::<StoredEvents>().unwrap();
        let id_results = app.world_mut().remove_resource::<IdResults>().unwrap();
        let expected_events = vec![
            AssetEvent::Added { id: a_id },
            AssetEvent::LoadedWithDependencies {
                id: id_results.b_id,
            },
            AssetEvent::Added {
                id: id_results.b_id,
            },
            AssetEvent::Added {
                id: id_results.c_id,
            },
            AssetEvent::LoadedWithDependencies {
                id: id_results.d_id,
            },
            AssetEvent::LoadedWithDependencies {
                id: id_results.c_id,
            },
            AssetEvent::LoadedWithDependencies { id: a_id },
            AssetEvent::Added {
                id: id_results.d_id,
            },
            AssetEvent::Modified { id: a_id },
            AssetEvent::Unused { id: a_id },
            AssetEvent::Removed { id: a_id },
            AssetEvent::Unused {
                id: id_results.b_id,
            },
            AssetEvent::Removed {
                id: id_results.b_id,
            },
            AssetEvent::Unused {
                id: id_results.c_id,
            },
            AssetEvent::Removed {
                id: id_results.c_id,
            },
            AssetEvent::Unused {
                id: id_results.d_id,
            },
            AssetEvent::Removed {
                id: id_results.d_id,
            },
        ];
        assert_eq!(events.0, expected_events);
    }

    #[test]
    fn failure_load_states() {
        let dir = Dir::default();

        let a_path = "a.cool.ron";
        let a_ron = r#"
(
    text: "a",
    dependencies: [
        "b.cool.ron",
        "c.cool.ron",
    ],
    embedded_dependencies: [],
    sub_texts: []
)"#;
        let b_path = "b.cool.ron";
        let b_ron = r#"
(
    text: "b",
    dependencies: [],
    embedded_dependencies: [],
    sub_texts: []
)"#;

        let c_path = "c.cool.ron";
        let c_ron = r#"
(
    text: "c",
    dependencies: [
        "d.cool.ron",
    ],
    embedded_dependencies: [],
    sub_texts: []
)"#;

        let d_path = "d.cool.ron";
        let d_ron = r#"
(
    text: "d",
    dependencies: [],
    OH NO THIS ASSET IS MALFORMED
    embedded_dependencies: [],
    sub_texts: []
)"#;

        dir.insert_asset_text(Path::new(a_path), a_ron);
        dir.insert_asset_text(Path::new(b_path), b_ron);
        dir.insert_asset_text(Path::new(c_path), c_ron);
        dir.insert_asset_text(Path::new(d_path), d_ron);

        let (mut app, gate_opener) = create_app_with_gate(dir);
        app.init_asset::<CoolText>()
            .register_asset_loader(CoolTextLoader);
        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle: Handle<CoolText> = asset_server.load(a_path);
        let a_id = handle.id();

        app.update();
        assert_eq!(get_started_load_count(app.world()), 1);
        {
            let other_handle: Handle<CoolText> = asset_server.load(a_path);
            assert_eq!(
                other_handle, handle,
                "handles from consecutive load calls should be equal"
            );
            assert_eq!(
                other_handle.id(),
                handle.id(),
                "handle ids from consecutive load calls should be equal"
            );

            app.update();
            // Only one load still!
            assert_eq!(get_started_load_count(app.world()), 1);
        }

        gate_opener.open(a_path);
        gate_opener.open(b_path);
        gate_opener.open(c_path);
        gate_opener.open(d_path);

        run_app_until(&mut app, |world| {
            let a_text = get::<CoolText>(world, a_id)?;
            let (a_load, a_deps, a_rec_deps) = asset_server.get_load_states(a_id).unwrap();

            let b_id = a_text.dependencies[0].id();
            let b_text = get::<CoolText>(world, b_id)?;
            let (b_load, b_deps, b_rec_deps) = asset_server.get_load_states(b_id).unwrap();

            let c_id = a_text.dependencies[1].id();
            let c_text = get::<CoolText>(world, c_id)?;
            let (c_load, c_deps, c_rec_deps) = asset_server.get_load_states(c_id).unwrap();

            let d_id = c_text.dependencies[0].id();
            let d_text = get::<CoolText>(world, d_id);
            let (d_load, d_deps, d_rec_deps) = asset_server.get_load_states(d_id).unwrap();

            if !d_load.is_failed() {
                // wait until d has exited the loading state
                return None;
            }

            assert!(d_text.is_none());
            assert!(d_load.is_failed());
            assert!(d_deps.is_failed());
            assert!(d_rec_deps.is_failed());

            assert_eq!(a_text.text, "a");
            assert!(a_load.is_loaded());
            assert!(a_deps.is_loaded());
            assert!(a_rec_deps.is_failed());

            assert_eq!(b_text.text, "b");
            assert!(b_load.is_loaded());
            assert!(b_deps.is_loaded());
            assert!(b_rec_deps.is_loaded());

            assert_eq!(c_text.text, "c");
            assert!(c_load.is_loaded());
            assert!(c_deps.is_failed());
            assert!(c_rec_deps.is_failed());

            assert!(asset_server.load_state(a_id).is_loaded());
            assert!(asset_server.dependency_load_state(a_id).is_loaded());
            assert!(asset_server
                .recursive_dependency_load_state(a_id)
                .is_failed());

            assert!(asset_server.is_loaded(a_id));
            assert!(asset_server.is_loaded_with_direct_dependencies(a_id));
            assert!(!asset_server.is_loaded_with_dependencies(a_id));

            Some(())
        });

        assert_eq!(get_started_load_count(app.world()), 4);
    }

    #[test]
    fn dependency_load_states() {
        let a_path = "a.cool.ron";
        let a_ron = r#"
(
    text: "a",
    dependencies: [
        "b.cool.ron",
        "c.cool.ron",
    ],
    embedded_dependencies: [],
    sub_texts: []
)"#;
        let b_path = "b.cool.ron";
        let b_ron = r#"
(
    text: "b",
    dependencies: [],
    MALFORMED
    embedded_dependencies: [],
    sub_texts: []
)"#;

        let c_path = "c.cool.ron";
        let c_ron = r#"
(
    text: "c",
    dependencies: [],
    embedded_dependencies: [],
    sub_texts: []
)"#;

        let dir = Dir::default();
        dir.insert_asset_text(Path::new(a_path), a_ron);
        dir.insert_asset_text(Path::new(b_path), b_ron);
        dir.insert_asset_text(Path::new(c_path), c_ron);

        let (mut app, gate_opener) = create_app_with_gate(dir);
        app.init_asset::<CoolText>()
            .register_asset_loader(CoolTextLoader);
        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle: Handle<CoolText> = asset_server.load(a_path);
        let a_id = handle.id();

        app.update();
        assert_eq!(get_started_load_count(app.world()), 1);

        gate_opener.open(a_path);
        run_app_until(&mut app, |world| {
            let _a_text = get::<CoolText>(world, a_id)?;
            let (a_load, a_deps, a_rec_deps) = asset_server.get_load_states(a_id).unwrap();
            assert!(a_load.is_loaded());
            assert!(a_deps.is_loading());
            assert!(a_rec_deps.is_loading());
            Some(())
        });

        assert_eq!(get_started_load_count(app.world()), 3);

        gate_opener.open(b_path);
        run_app_until(&mut app, |world| {
            let a_text = get::<CoolText>(world, a_id)?;
            let b_id = a_text.dependencies[0].id();

            let (b_load, _b_deps, _b_rec_deps) = asset_server.get_load_states(b_id).unwrap();
            if !b_load.is_failed() {
                // wait until b fails
                return None;
            }

            let (a_load, a_deps, a_rec_deps) = asset_server.get_load_states(a_id).unwrap();
            assert!(a_load.is_loaded());
            assert!(a_deps.is_failed());
            assert!(a_rec_deps.is_failed());
            Some(())
        });

        assert_eq!(get_started_load_count(app.world()), 3);

        gate_opener.open(c_path);
        run_app_until(&mut app, |world| {
            let a_text = get::<CoolText>(world, a_id)?;
            let c_id = a_text.dependencies[1].id();
            // wait until c loads
            let _c_text = get::<CoolText>(world, c_id)?;

            let (a_load, a_deps, a_rec_deps) = asset_server.get_load_states(a_id).unwrap();
            assert!(a_load.is_loaded());
            assert!(
                a_deps.is_failed(),
                "Successful dependency load should not overwrite a previous failure"
            );
            assert!(
                a_rec_deps.is_failed(),
                "Successful dependency load should not overwrite a previous failure"
            );
            Some(())
        });

        assert_eq!(get_started_load_count(app.world()), 3);
    }

    const SIMPLE_TEXT: &str = r#"
(
    text: "dep",
    dependencies: [],
    embedded_dependencies: [],
    sub_texts: [],
)"#;
    #[test]
    fn keep_gotten_strong_handles() {
        let dir = Dir::default();
        dir.insert_asset_text(Path::new("dep.cool.ron"), SIMPLE_TEXT);

        let (mut app, _) = create_app_with_gate(dir);
        app.init_asset::<CoolText>()
            .init_asset::<SubText>()
            .init_resource::<StoredEvents>()
            .register_asset_loader(CoolTextLoader)
            .add_systems(Update, store_asset_events);

        let id = {
            let handle = {
                let mut texts = app.world_mut().resource_mut::<Assets<CoolText>>();
                let handle = texts.add(CoolText::default());
                texts.get_strong_handle(handle.id()).unwrap()
            };

            app.update();

            {
                let text = app.world().resource::<Assets<CoolText>>().get(&handle);
                assert!(text.is_some());
            }
            handle.id()
        };
        // handle is dropped
        app.update();
        assert!(
            app.world().resource::<Assets<CoolText>>().get(id).is_none(),
            "asset has no handles, so it should have been dropped last update"
        );
    }

    #[test]
    fn manual_asset_management() {
        let dir = Dir::default();
        let dep_path = "dep.cool.ron";

        dir.insert_asset_text(Path::new(dep_path), SIMPLE_TEXT);

        let (mut app, gate_opener) = create_app_with_gate(dir);
        app.init_asset::<CoolText>()
            .init_asset::<SubText>()
            .init_resource::<StoredEvents>()
            .register_asset_loader(CoolTextLoader)
            .add_systems(Update, store_asset_events);

        let hello = "hello".to_string();
        let empty = "".to_string();

        let id = {
            let handle = {
                let mut texts = app.world_mut().resource_mut::<Assets<CoolText>>();
                texts.add(CoolText {
                    text: hello.clone(),
                    embedded: empty.clone(),
                    dependencies: vec![],
                    sub_texts: Vec::new(),
                })
            };

            app.update();

            {
                let text = app
                    .world()
                    .resource::<Assets<CoolText>>()
                    .get(&handle)
                    .unwrap();
                assert_eq!(text.text, hello);
            }
            handle.id()
        };
        // handle is dropped
        app.update();
        assert!(
            app.world().resource::<Assets<CoolText>>().get(id).is_none(),
            "asset has no handles, so it should have been dropped last update"
        );
        // remove event is emitted
        app.update();
        let events = core::mem::take(&mut app.world_mut().resource_mut::<StoredEvents>().0);
        let expected_events = vec![
            AssetEvent::Added { id },
            AssetEvent::Unused { id },
            AssetEvent::Removed { id },
        ];

        // No loads have occurred yet.
        assert_eq!(get_started_load_count(app.world()), 0);

        assert_eq!(events, expected_events);

        let dep_handle = app.world().resource::<AssetServer>().load(dep_path);

        app.update();
        assert_eq!(get_started_load_count(app.world()), 1);

        let a = CoolText {
            text: "a".to_string(),
            embedded: empty,
            // this dependency is behind a manual load gate, which should prevent 'a' from emitting a LoadedWithDependencies event
            dependencies: vec![dep_handle.clone()],
            sub_texts: Vec::new(),
        };
        let a_handle = app.world().resource::<AssetServer>().load_asset(a);

        // load_asset does not count as a load.
        assert_eq!(get_started_load_count(app.world()), 1);

        app.update();
        // TODO: ideally it doesn't take two updates for the added event to emit
        app.update();

        let events = core::mem::take(&mut app.world_mut().resource_mut::<StoredEvents>().0);
        let expected_events = vec![AssetEvent::Added { id: a_handle.id() }];
        assert_eq!(events, expected_events);

        gate_opener.open(dep_path);
        loop {
            app.update();
            let events = core::mem::take(&mut app.world_mut().resource_mut::<StoredEvents>().0);
            if events.is_empty() {
                continue;
            }
            let expected_events = vec![
                AssetEvent::LoadedWithDependencies {
                    id: dep_handle.id(),
                },
                AssetEvent::LoadedWithDependencies { id: a_handle.id() },
            ];
            assert_eq!(events, expected_events);
            break;
        }

        assert_eq!(get_started_load_count(app.world()), 1);

        app.update();
        let events = core::mem::take(&mut app.world_mut().resource_mut::<StoredEvents>().0);
        let expected_events = vec![AssetEvent::Added {
            id: dep_handle.id(),
        }];
        assert_eq!(events, expected_events);
    }

    #[derive(Asset, TypePath)]
    struct BlockedDependencyAsset;

    /// A loader that signals it started and then never finishes, so its asset stays loading.
    #[derive(TypePath)]
    struct BlockedDependencyLoader {
        entered: Sender<()>,
    }

    impl AssetLoader for BlockedDependencyLoader {
        type Asset = BlockedDependencyAsset;
        type Settings = ();
        type Error = std::io::Error;

        async fn load(
            &self,
            _reader: &mut dyn Reader,
            _settings: &Self::Settings,
            _load_context: &mut LoadContext<'_>,
        ) -> Result<Self::Asset, Self::Error> {
            self.entered.send_blocking(()).unwrap();
            core::future::pending::<()>().await;
            Ok(BlockedDependencyAsset)
        }

        fn extensions(&self) -> &[&str] {
            &["blocked_dep"]
        }
    }

    #[derive(Asset, TypePath)]
    struct UnusedDependencyAsset;

    #[derive(TypePath)]
    struct UnusedDependencyLoader {
        handle: Arc<Mutex<Option<Handle<BlockedDependencyAsset>>>>,
        release: Option<Receiver<()>>,
    }

    impl AssetLoader for UnusedDependencyLoader {
        type Asset = UnusedDependencyAsset;
        type Settings = ();
        type Error = std::io::Error;

        async fn load(
            &self,
            _reader: &mut dyn Reader,
            _settings: &Self::Settings,
            load_context: &mut LoadContext<'_>,
        ) -> Result<Self::Asset, Self::Error> {
            let handle = load_context.load::<BlockedDependencyAsset>("dep.blocked_dep");
            *self.handle.lock().unwrap() = Some(handle);
            if let Some(release) = &self.release {
                release.recv().await.unwrap();
            }
            Ok(UnusedDependencyAsset)
        }

        fn extensions(&self) -> &[&str] {
            &["unused_dep"]
        }
    }

    fn create_unused_dependency_app(
        handle: Arc<Mutex<Option<Handle<BlockedDependencyAsset>>>>,
        parent_release: Option<Receiver<()>>,
        dep_entered: Sender<()>,
    ) -> App {
        let (mut app, dir) = create_app();
        dir.insert_asset_text(Path::new("dep.blocked_dep"), "");
        dir.insert_asset_text(Path::new("parent.unused_dep"), "");
        app.init_asset::<BlockedDependencyAsset>()
            .init_asset::<UnusedDependencyAsset>()
            .register_asset_loader(BlockedDependencyLoader {
                entered: dep_entered,
            })
            .register_asset_loader(UnusedDependencyLoader {
                handle,
                release: parent_release,
            });
        app
    }

    #[test]
    fn dropping_dependency_handle_during_load_releases_parent() {
        let handle_slot = Arc::new(Mutex::new(None));
        let (entered_sender, entered_receiver) = async_channel::unbounded();
        let mut app = create_unused_dependency_app(handle_slot.clone(), None, entered_sender);
        let asset_server = app.world().resource::<AssetServer>().clone();
        let parent_handle = asset_server.load::<UnusedDependencyAsset>("parent.unused_dep");
        let parent_id = parent_handle.id();

        run_app_until(&mut app, |_| {
            asset_server.load_state(parent_id).is_loaded().then_some(())
        });
        run_app_until(&mut app, |_| {
            entered_receiver.try_recv().is_ok().then_some(())
        });

        let dep_handle = handle_slot
            .lock()
            .unwrap()
            .take()
            .expect("loader should have created the dependency handle");
        let dep_id = dep_handle.id();
        let (load_state, dep_load_state, rec_dep_load_state) =
            asset_server.get_load_states(parent_id).unwrap();
        assert!(load_state.is_loaded());
        assert!(dep_load_state.is_loading());
        assert!(rec_dep_load_state.is_loading());
        assert!(asset_server.load_state(dep_id).is_loading());

        drop(dep_handle);
        run_app_until(&mut app, |world| {
            let events = collect_asset_events::<UnusedDependencyAsset>(world);
            events
                .iter()
                .any(|event| event.is_loaded_with_dependencies(parent_id))
                .then_some(())
        });

        let (_load_state, dep_load_state, rec_dep_load_state) =
            asset_server.get_load_states(parent_id).unwrap();
        assert!(dep_load_state.is_loaded());
        assert!(rec_dep_load_state.is_loaded());
        assert!(asset_server.is_loaded_with_dependencies(&parent_handle));
    }

    #[test]
    fn dropping_dependency_handle_before_parent_finishes_load_releases_parent() {
        let handle_slot = Arc::new(Mutex::new(None));
        let (parent_release_sender, parent_release_receiver) = async_channel::unbounded();
        let (entered_sender, entered_receiver) = async_channel::unbounded();
        let mut app = create_unused_dependency_app(
            handle_slot.clone(),
            Some(parent_release_receiver),
            entered_sender,
        );
        let asset_server = app.world().resource::<AssetServer>().clone();
        let parent_handle = asset_server.load::<UnusedDependencyAsset>("parent.unused_dep");
        let parent_id = parent_handle.id();

        // Wait until the parent holds the dependency handle and the dependency's loader has started.
        let mut dep_entered = false;
        run_app_until(&mut app, |_| {
            dep_entered |= entered_receiver.try_recv().is_ok();
            (dep_entered && handle_slot.lock().unwrap().is_some()).then_some(())
        });
        let dep_handle = handle_slot.lock().unwrap().take().unwrap();
        let dep_id = dep_handle.id();
        assert!(asset_server.load_state(dep_id).is_loading());

        drop(dep_handle);
        app.update();
        assert!(asset_server.get_load_states(dep_id).is_none());
        assert!(asset_server.load_state(parent_id).is_loading());

        parent_release_sender.send_blocking(()).unwrap();
        run_app_until(&mut app, |world| {
            let events = collect_asset_events::<UnusedDependencyAsset>(world);
            events
                .iter()
                .any(|event| event.is_loaded_with_dependencies(parent_id))
                .then_some(())
        });

        let (_load_state, dep_load_state, rec_dep_load_state) =
            asset_server.get_load_states(parent_id).unwrap();
        assert!(dep_load_state.is_loaded());
        assert!(rec_dep_load_state.is_loaded());
        assert!(asset_server.is_loaded_with_dependencies(&parent_handle));
    }

    #[test]
    fn load_folder() {
        let dir = Dir::default();

        let a_path = "text/a.cool.ron";
        let a_ron = r#"
(
    text: "a",
    dependencies: [
        "b.cool.ron",
    ],
    embedded_dependencies: [],
    sub_texts: [],
)"#;
        let b_path = "b.cool.ron";
        let b_ron = r#"
(
    text: "b",
    dependencies: [],
    embedded_dependencies: [],
    sub_texts: [],
)"#;

        let c_path = "text/c.cool.ron";
        let c_ron = r#"
(
    text: "c",
    dependencies: [
    ],
    embedded_dependencies: [],
    sub_texts: [],
)"#;
        dir.insert_asset_text(Path::new(a_path), a_ron);
        dir.insert_asset_text(Path::new(b_path), b_ron);
        dir.insert_asset_text(Path::new(c_path), c_ron);

        let (mut app, gate_opener) = create_app_with_gate(dir);
        app.init_asset::<CoolText>()
            .init_asset::<SubText>()
            .register_asset_loader(CoolTextLoader);
        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle: Handle<LoadedFolder> = asset_server.load_folder("text");

        // The folder started loading. The task will also try to start loading the first asset in
        // the folder. With the multi_threaded feature this check is racing with the first load, so
        // allow 1 or 2 load tasks to start.
        app.update();
        let started_load_tasks = get_started_load_count(app.world());
        assert!((1..=2).contains(&started_load_tasks));

        gate_opener.open(a_path);
        gate_opener.open(b_path);
        gate_opener.open(c_path);

        let mut cursor = MessageCursor::default();
        run_app_until(&mut app, |world| {
            let events = world.resource::<Messages<AssetEvent<LoadedFolder>>>();
            let asset_server = world.resource::<AssetServer>();
            let loaded_folders = world.resource::<Assets<LoadedFolder>>();
            let cool_texts = world.resource::<Assets<CoolText>>();
            for event in cursor.read(events) {
                if let AssetEvent::LoadedWithDependencies { id } = event
                    && *id == handle.id()
                {
                    let loaded_folder = loaded_folders.get(&handle).unwrap();
                    let a_handle: Handle<CoolText> =
                        asset_server.get_handle("text/a.cool.ron").unwrap();
                    let c_handle: Handle<CoolText> =
                        asset_server.get_handle("text/c.cool.ron").unwrap();

                    let mut found_a = false;
                    let mut found_c = false;
                    for asset_handle in &loaded_folder.handles {
                        if asset_handle.id() == a_handle.id().untyped() {
                            found_a = true;
                        } else if asset_handle.id() == c_handle.id().untyped() {
                            found_c = true;
                        }
                    }
                    assert!(found_a);
                    assert!(found_c);
                    assert_eq!(loaded_folder.handles.len(), 2);

                    let a_text = cool_texts.get(&a_handle).unwrap();
                    let b_text = cool_texts.get(&a_text.dependencies[0]).unwrap();
                    let c_text = cool_texts.get(&c_handle).unwrap();

                    assert_eq!("a", a_text.text);
                    assert_eq!("b", b_text.text);
                    assert_eq!("c", c_text.text);

                    return Some(());
                }
            }
            None
        });
        assert_eq!(get_started_load_count(app.world()), 4);
    }

    /// Tests that `AssetLoadFailedEvent<A>` events are emitted and can be used to retry failed assets.
    #[test]
    fn load_error_events() {
        #[derive(Resource, Default)]
        struct ErrorTracker {
            tick: u64,
            failures: usize,
            queued_retries: Vec<(AssetPath<'static>, AssetId<CoolText>, u64)>,
            finished_asset: Option<AssetId<CoolText>>,
        }

        fn asset_event_handler(
            mut events: MessageReader<AssetEvent<CoolText>>,
            mut tracker: ResMut<ErrorTracker>,
        ) {
            for event in events.read() {
                if let AssetEvent::LoadedWithDependencies { id } = event {
                    tracker.finished_asset = Some(*id);
                }
            }
        }

        fn asset_load_error_event_handler(
            server: Res<AssetServer>,
            mut errors: MessageReader<AssetLoadFailedEvent<CoolText>>,
            mut tracker: ResMut<ErrorTracker>,
        ) {
            // In the real world, this would refer to time (not ticks)
            tracker.tick += 1;

            // Retry loading past failed items
            let now = tracker.tick;
            tracker
                .queued_retries
                .retain(|(path, old_id, retry_after)| {
                    if now > *retry_after {
                        let new_handle = server.load::<CoolText>(path);
                        assert_eq!(&new_handle.id(), old_id);
                        false
                    } else {
                        true
                    }
                });

            // Check what just failed
            for error in errors.read() {
                let (load_state, _, _) = server.get_load_states(error.id).unwrap();
                assert!(load_state.is_failed());
                assert_eq!(*error.path.source(), AssetSourceId::Name("unstable".into()));
                match &error.error {
                    AssetLoadError::AssetReaderError(read_error) => match read_error {
                        AssetReaderError::Io(_) => {
                            tracker.failures += 1;
                            if tracker.failures <= 2 {
                                // Retry in 10 ticks
                                tracker.queued_retries.push((
                                    error.path.clone(),
                                    error.id,
                                    now + 10,
                                ));
                            } else {
                                panic!(
                                    "Unexpected failure #{} (expected only 2)",
                                    tracker.failures
                                );
                            }
                        }
                        _ => panic!("Unexpected error type {}", read_error),
                    },
                    _ => panic!("Unexpected error type {}", error.error),
                }
            }
        }

        let a_path = "text/a.cool.ron";
        let a_ron = r#"
(
    text: "a",
    dependencies: [],
    embedded_dependencies: [],
    sub_texts: [],
)"#;

        let dir = Dir::default();
        dir.insert_asset_text(Path::new(a_path), a_ron);
        let unstable_reader = UnstableMemoryAssetReader::new(dir, 2);

        let mut app = App::new();
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || {
                // This reader is unused, but we set it here so we don't accidentally use the
                // filesystem.
                Box::new(MemoryAssetReader {
                    root: Dir::default(),
                })
            }),
        )
        .register_asset_source(
            "unstable",
            AssetSourceBuilder::new(move || Box::new(unstable_reader.clone())),
        )
        .add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin {
                watch_for_changes_override: Some(false),
                use_asset_processor_override: Some(false),
                ..Default::default()
            },
        ))
        .init_asset::<CoolText>()
        .register_asset_loader(CoolTextLoader)
        .init_resource::<ErrorTracker>()
        .add_systems(
            Update,
            (asset_event_handler, asset_load_error_event_handler).chain(),
        );

        let asset_server = app.world().resource::<AssetServer>().clone();
        let a_path = format!("unstable://{a_path}");
        let a_handle: Handle<CoolText> = asset_server.load(a_path);
        let a_id = a_handle.id();

        run_app_until(&mut app, |world| {
            let tracker = world.resource::<ErrorTracker>();
            match tracker.finished_asset {
                Some(asset_id) => {
                    assert_eq!(asset_id, a_id);
                    let assets = world.resource::<Assets<CoolText>>();
                    let result = assets.get(asset_id).unwrap();
                    assert_eq!(result.text, "a");
                    Some(())
                }
                None => None,
            }
        });
    }

    #[test]
    fn ignore_system_ambiguities_on_assets() {
        let mut app = create_app().0;
        app.init_asset::<CoolText>();

        fn uses_assets(_asset: ResMut<Assets<CoolText>>) {}
        app.add_systems(Update, (uses_assets, uses_assets));
        app.edit_schedule(Update, |s| {
            s.set_build_settings(ScheduleBuildSettings {
                ambiguity_detection: LogLevel::Error,
                ..Default::default()
            });
        });

        // running schedule does not error on ambiguity between the 2 uses_assets systems
        app.world_mut().run_schedule(Update);
    }

    // This test is not checking a requirement, but documenting a current limitation. We simply are
    // not capable of loading subassets when doing nested immediate loads.
    #[test]
    fn error_on_nested_immediate_load_of_subasset() {
        let (mut app, dir) = create_app();
        dir.insert_asset_text(
            Path::new("a.cool.ron"),
            r#"(
    text: "b",
    dependencies: [],
    embedded_dependencies: [],
    sub_texts: ["A"],
)"#,
        );
        dir.insert_asset_text(Path::new("empty.txt"), "");

        app.init_asset::<CoolText>()
            .init_asset::<SubText>()
            .register_asset_loader(CoolTextLoader);

        #[derive(TypePath)]
        struct NestedLoadOfSubassetLoader;

        impl AssetLoader for NestedLoadOfSubassetLoader {
            type Asset = TestAsset;
            type Error = LoadDirectError;
            type Settings = ();

            async fn load(
                &self,
                _: &mut dyn Reader,
                _: &Self::Settings,
                load_context: &mut LoadContext<'_>,
            ) -> Result<Self::Asset, Self::Error> {
                // We expect this load to fail.
                load_context
                    .load_builder()
                    .load_value::<SubText>("a.cool.ron#A")
                    .await?;
                Ok(TestAsset)
            }

            fn extensions(&self) -> &[&str] {
                &["txt"]
            }
        }

        app.init_asset::<TestAsset>()
            .register_asset_loader(NestedLoadOfSubassetLoader);

        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle = asset_server.load::<TestAsset>("empty.txt");

        run_app_until(&mut app, |_world| match asset_server.load_state(&handle) {
            LoadState::Loading => None,
            LoadState::Failed(err) => {
                let error_message = format!("{err}");
                assert!(error_message.contains("Requested to load an asset path (a.cool.ron#A) with a subasset, but this is unsupported"), "what? \"{error_message}\"");
                Some(())
            }
            state => panic!("Unexpected asset state: {state:?}"),
        });
    }

    // validate the Asset derive macro for various asset types
    #[derive(Asset, TypePath)]
    pub struct TestAsset;

    // Test that `VisitAssetDependencies` can be derived without deriving
    // `Asset`, and that the type can be used as a `#[dependency]` within an
    // asset.
    #[derive(VisitAssetDependencies)]
    pub struct TestNonAssetType(#[dependency] Handle<TestAsset>);

    #[derive(Asset, TypePath)]
    #[expect(
        dead_code,
        reason = "This exists to ensure that `#[derive(Asset)]` works on enums. The inner variants are known not to be used."
    )]
    pub enum EnumTestAsset {
        Unnamed(#[dependency] Handle<TestAsset>),
        Named {
            #[dependency]
            handle: Handle<TestAsset>,
            #[dependency]
            vec_handles: Vec<Handle<TestAsset>>,
            #[dependency]
            embedded: TestAsset,
            #[dependency]
            set_handles: HashSet<Handle<TestAsset>>,
            #[dependency]
            untyped_set_handles: HashSet<UntypedHandle>,
            #[dependency]
            map_handles: HashMap<String, Handle<TestAsset>>,
            #[dependency]
            untyped_map_handles: HashMap<String, UntypedHandle>,
            #[dependency]
            non_asset_type: TestNonAssetType,
        },
        StructStyle(#[dependency] TestAsset),
        Empty,
    }

    #[expect(
        dead_code,
        reason = "This struct is used as a compilation test to test the derive macros, and as such is intentionally never constructed."
    )]
    #[derive(Asset, TypePath)]
    pub struct StructTestAsset {
        #[dependency]
        handle: Handle<TestAsset>,
        #[dependency]
        embedded: TestAsset,
        #[dependency]
        array_handles: [Handle<TestAsset>; 5],
        #[dependency]
        untyped_array_handles: [UntypedHandle; 5],
        #[dependency]
        set_handles: HashSet<Handle<TestAsset>>,
        #[dependency]
        untyped_set_handles: HashSet<UntypedHandle>,
        #[dependency]
        map_handles: HashMap<String, Handle<TestAsset>>,
        #[dependency]
        untyped_map_handles: HashMap<String, UntypedHandle>,
        #[dependency]
        non_asset_type: TestNonAssetType,
    }

    #[expect(
        dead_code,
        reason = "This struct is used as a compilation test to test the derive macros, and as such is intentionally never constructed."
    )]
    #[derive(Asset, TypePath)]
    pub struct TupleTestAsset(#[dependency] Handle<TestAsset>);

    fn unapproved_path_setup(mode: UnapprovedPathMode) -> App {
        let dir = Dir::default();
        let a_path = "../a.cool.ron";
        let a_ron = r#"
(
    text: "a",
    dependencies: [],
    embedded_dependencies: [],
    sub_texts: [],
)"#;

        dir.insert_asset_text(Path::new(a_path), a_ron);

        // An approved asset that declares the unapproved asset above as a dependency, so that the
        // unapproved path is reached through a nested load from inside an `AssetLoader`.
        let dependent_path = "dependent.cool.ron";
        let dependent_ron = r#"
(
    text: "dependent",
    dependencies: ["../a.cool.ron"],
    embedded_dependencies: [],
    sub_texts: [],
)"#;

        dir.insert_asset_text(Path::new(dependent_path), dependent_ron);

        // Reached through a nested *untyped* load; the contents are unused.
        dir.insert_asset_text(Path::new("dependent.untyped_dependent"), "");

        let mut app = App::new();
        let memory_reader = MemoryAssetReader { root: dir };
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || Box::new(memory_reader.clone())),
        )
        .add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin {
                unapproved_path_mode: mode,
                watch_for_changes_override: Some(false),
                use_asset_processor_override: Some(false),
                ..Default::default()
            },
        ));
        app.init_asset::<CoolText>()
            .register_asset_loader(CoolTextLoader);

        app
    }

    #[test]
    fn unapproved_path_forbid_does_not_load_even_with_override() {
        let app = unapproved_path_setup(UnapprovedPathMode::Forbid);

        let asset_server = app.world().resource::<AssetServer>().clone();
        assert_eq!(
            asset_server
                .load_builder()
                .override_unapproved()
                .load::<CoolText>("../a.cool.ron"),
            Handle::default()
        );
    }

    #[test]
    fn unapproved_path_deny_does_not_load() {
        let app = unapproved_path_setup(UnapprovedPathMode::Deny);

        let asset_server = app.world().resource::<AssetServer>().clone();
        assert_eq!(
            asset_server.load::<CoolText>("../a.cool.ron"),
            Handle::default()
        );
    }

    #[test]
    fn unapproved_path_deny_loads_with_override() {
        let mut app = unapproved_path_setup(UnapprovedPathMode::Deny);

        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle = asset_server
            .load_builder()
            .override_unapproved()
            .load::<CoolText>("../a.cool.ron");
        assert_ne!(handle, Handle::default());

        // Make sure this asset actually loads.
        run_app_until(&mut app, |_| asset_server.is_loaded(&handle).then_some(()));
    }

    /// Regression test for [#21584](https://github.com/bevyengine/bevy/issues/21584).
    ///
    /// Rejecting an unapproved path yields a default (`Uuid`) handle, but nested loads assumed
    /// they always received a `Strong` handle and unwrapped the conversion, panicking inside the
    /// asset loader. The nested load should instead be skipped, matching the behavior of a
    /// top-level [`AssetServer::load`] of an unapproved path.
    #[test]
    fn unapproved_path_deny_does_not_panic_in_nested_load() {
        let mut app = unapproved_path_setup(UnapprovedPathMode::Deny);

        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle = asset_server.load::<CoolText>("dependent.cool.ron");

        run_app_until(&mut app, |_| {
            matches!(
                asset_server.load_state(&handle),
                LoadState::Loaded | LoadState::Failed(_)
            )
            .then_some(())
        });

        assert!(
            matches!(asset_server.load_state(&handle), LoadState::Loaded),
            "an unapproved dependency should be rejected without failing the whole load, but got {:?}",
            asset_server.load_state(&handle)
        );

        let cool_text = get::<CoolText>(app.world(), handle.id()).unwrap();
        assert_eq!(cool_text.text, "dependent");
        // The rejected dependency resolves to a default handle rather than panicking.
        assert_eq!(cool_text.dependencies, vec![Handle::default()]);
    }

    /// Regression test for [#21584](https://github.com/bevyengine/bevy/issues/21584), covering the
    /// untyped nested load path, which rejects unapproved paths the same way.
    #[test]
    fn unapproved_path_deny_does_not_panic_in_nested_untyped_load() {
        let mut app = unapproved_path_setup(UnapprovedPathMode::Deny);
        app.init_asset::<UntypedDependent>()
            .register_asset_loader(UntypedDependentLoader);

        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle = asset_server.load::<UntypedDependent>("dependent.untyped_dependent");

        run_app_until(&mut app, |_| {
            matches!(
                asset_server.load_state(&handle),
                LoadState::Loaded | LoadState::Failed(_)
            )
            .then_some(())
        });

        assert!(
            matches!(asset_server.load_state(&handle), LoadState::Loaded),
            "an unapproved untyped dependency should be rejected without failing the whole load, but got {:?}",
            asset_server.load_state(&handle)
        );

        let dependent = get::<UntypedDependent>(app.world(), handle.id()).unwrap();
        assert_eq!(dependent.dependency, Handle::default());
    }

    #[test]
    fn unapproved_path_allow_loads() {
        let mut app = unapproved_path_setup(UnapprovedPathMode::Allow);

        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle = asset_server.load::<CoolText>("../a.cool.ron");
        assert_ne!(handle, Handle::default());

        // Make sure this asset actually loads.
        run_app_until(&mut app, |_| asset_server.is_loaded(&handle).then_some(()));
    }

    #[test]
    fn unapproved_path_deny_async_untyped_loads() {
        let mut app = unapproved_path_setup(UnapprovedPathMode::Forbid);

        let asset_server = app.world().resource::<AssetServer>().clone();
        let mut task = AsyncComputeTaskPool::get().spawn(async move {
            asset_server
                .load_builder()
                .load_untyped_async("../a.cool.ron")
                .await
        });

        run_app_until(&mut app, |_| task.is_finished().then_some(()));
        assert_matches!(
            check_ready(&mut task).unwrap(),
            Err(AssetLoadError::UnapprovedPath(path)) if path == AssetPath::from("../a.cool.ron")
        );
    }

    #[test]
    fn load_untyped_async_loads_with_settings() {
        let (mut app, dir) = create_app();

        app.init_asset::<U8Asset>().register_asset_loader(U8Loader);

        dir.insert_asset_text(Path::new("abc.u8"), "");

        let asset_server = app.world().resource::<AssetServer>().clone();
        let mut task = AsyncComputeTaskPool::get().spawn(async move {
            asset_server
                .load_builder()
                .with_settings(|settings: &mut U8LoaderSettings| {
                    settings.0 = 123;
                })
                .load_untyped_async("abc.u8")
                .await
        });

        run_app_until(&mut app, |_| task.is_finished().then_some(()));
        let handle = check_ready(&mut task).unwrap().unwrap();
        // Update once more, just to make sure there's no race condition between the task finishing
        // and the load event being processed by the app.
        app.update();

        let handle = handle.try_typed::<U8Asset>().unwrap();
        assert_eq!(
            app.world()
                .resource::<Assets<U8Asset>>()
                .get(&handle)
                .unwrap()
                .0,
            123
        );
    }

    #[test]
    fn insert_dropped_handle_returns_error() {
        let mut app = create_app().0;

        app.init_asset::<TestAsset>();

        let handle = app.world().resource::<Assets<TestAsset>>().reserve_handle();
        // We still have the asset ID, but we've dropped the handle so the asset is no longer live.
        let asset_id = handle.id();
        drop(handle);

        // Allow `Assets` to detect the dropped handle.
        app.world_mut()
            .run_system_cached(Assets::<TestAsset>::track_assets)
            .unwrap();

        let AssetId::Index { index, .. } = asset_id else {
            unreachable!("Reserving a handle always produces an index");
        };

        // Try to insert an asset into the dropped handle's spot. This should not panic.
        assert_eq!(
            app.world_mut()
                .resource_mut::<Assets<TestAsset>>()
                .insert(asset_id, TestAsset),
            Err(InvalidGenerationError::Removed { index })
        );
    }

    /// A loader that notifies a sender when the loader has started, and blocks on a receiver to
    /// simulate a long asset loader.
    // Note: we can't just use the GatedReader, since currently we hold the handle until after
    // we've selected the reader. The GatedReader blocks this process, so we need to wait until
    // we gate in the loader instead.
    #[derive(TypePath)]
    struct GatedLoader {
        in_loader_sender: Sender<()>,
        gate_receiver: Receiver<()>,
        /// An extra sender for indicating whether the task continued after the gate was opened or
        /// not.
        finished_sender: Option<crossbeam_channel::Sender<u32>>,
    }

    impl AssetLoader for GatedLoader {
        type Asset = TestAsset;
        type Error = std::io::Error;
        type Settings = ();

        async fn load(
            &self,
            _reader: &mut dyn Reader,
            _settings: &Self::Settings,
            _load_context: &mut LoadContext<'_>,
        ) -> Result<Self::Asset, Self::Error> {
            let _on_drop = self.finished_sender.clone().map(|sender| {
                DropGuard::new((), move |()| {
                    let _ = sender.send(999);
                })
            });

            self.in_loader_sender.send_blocking(()).unwrap();
            let _ = self.gate_receiver.recv().await;
            // There's technically a race condition above. It is possible that this order happens:
            // 1. This loader sends through `in_loader_sender`.
            // 2. The cancellation tests receive through the `in_loader_sender` channel.
            // 3. The cancellation tests drop their handle, then update the app, which drops the
            //    `Task` (which cancels the task).
            // 4. The cancellation tests send through the `gate_receiver` channel.
            // 5. This loader receives through `gate_receiver` **without yielding** because there's
            //    already a message in the channel.
            // This would mean that the loader never yields and therefore never gets a chance to be
            // cancelled. This explicit yield gives us that chance to be cancelled. This however
            // depends on the async runtime not doing anything "clever" (e.g., re-polling the future
            // if it's woken immediately after returning `Poll::Pending`).
            yield_now().await;

            if let Some(finished_sender) = self.finished_sender.as_ref() {
                finished_sender.send(1).unwrap();
            }
            Ok(TestAsset)
        }

        fn extensions(&self) -> &[&str] {
            &["ron"]
        }
    }

    #[test]
    fn dropping_handle_while_loading_cancels_load() {
        let (mut app, dir) = create_app();

        let (in_loader_sender, in_loader_receiver) = async_channel::bounded(1);
        let (gate_sender, gate_receiver) = async_channel::bounded(1);
        let (finished_sender, finished_receiver) = crossbeam_channel::bounded(1);

        app.init_asset::<TestAsset>()
            .register_asset_loader(GatedLoader {
                in_loader_sender,
                gate_receiver,
                finished_sender: Some(finished_sender),
            });

        let path = Path::new("abc.ron");
        dir.insert_asset_text(path, "blah");

        let asset_server = app.world().resource::<AssetServer>().clone();

        // Start loading the asset. This load will get blocked by the gate.
        let handle = asset_server.load::<TestAsset>(path);
        assert!(asset_server.get_load_state(&handle).unwrap().is_loading());
        app.update();

        // Make sure we are inside the loader before continuing.
        in_loader_receiver.recv_blocking().unwrap();

        let asset_id = handle.id();
        // Dropping the handle and doing another update should result in the load being cancelled.
        drop(handle);
        app.update();
        assert!(asset_server.get_load_state(asset_id).is_none());

        // Unblock the loader and then update a few times, showing that the asset never loads.
        gate_sender.send_blocking(()).unwrap();
        let mut messages = vec![];
        run_app_until(&mut app, |world| {
            messages.extend(
                world
                    .resource::<Messages<AssetEvent<TestAsset>>>()
                    .iter_current_update_messages(),
            );
            match finished_receiver.try_recv() {
                Ok(999) => Some(()),
                Ok(x) => panic!("only expected drop message, but got {x}"),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => panic!("cannot be disconnected"),
            }
        });
        for message in messages {
            match message {
                AssetEvent::Unused { .. } => {}
                message => panic!("No asset events are allowed: {message:?}"),
            }
        }
    }

    #[test]
    fn dropping_subasset_handle_while_loading_cancels_load() {
        let (mut app, dir) = create_app();

        let (in_loader_sender, in_loader_receiver) = async_channel::bounded(1);
        let (gate_sender, gate_receiver) = async_channel::bounded(1);
        let (finished_sender, finished_receiver) = crossbeam_channel::bounded(1);

        app.init_asset::<TestAsset>()
            .register_asset_loader(GatedLoader {
                in_loader_sender,
                gate_receiver,
                finished_sender: Some(finished_sender),
            });

        let path = Path::new("abc.ron");
        dir.insert_asset_text(path, "blah");

        let asset_server = app.world().resource::<AssetServer>().clone();

        // Start loading the subasset. This load will get blocked by the gate.
        // Note: it doesn't matter that the subasset doesn't actually end up existing, since the
        // asset system doesn't know that until after the load completes, which we cancel anyway.
        let handle = asset_server.load::<TestAsset>("abc.ron#sub");
        assert!(asset_server.get_load_state(&handle).unwrap().is_loading());
        app.update();

        // Make sure we are inside the loader before continuing.
        in_loader_receiver.recv_blocking().unwrap();

        let asset_id = handle.id();
        // Dropping the handle and doing another update should result in the load being cancelled.
        drop(handle);
        app.update();
        assert!(asset_server.get_load_state(asset_id).is_none());

        // Unblock the loader and then update a few times, showing that the asset never loads.
        gate_sender.send_blocking(()).unwrap();
        let mut messages = vec![];
        run_app_until(&mut app, |world| {
            messages.extend(
                world
                    .resource::<Messages<AssetEvent<TestAsset>>>()
                    .iter_current_update_messages(),
            );
            match finished_receiver.try_recv() {
                Ok(999) => Some(()),
                Ok(x) => panic!("only expected drop message, but got {x}"),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => panic!("cannot be disconnected"),
            }
        });
        for message in messages {
            match message {
                AssetEvent::Unused { .. } => {}
                message => panic!("No asset events are allowed: {message:?}"),
            }
        }
    }

    // Creates a basic app with the default asset source engineered to get back the asset event
    // sender.
    fn create_app_with_source_event_sender() -> (App, Dir, Sender<AssetSourceEvent>) {
        let mut app = App::new();
        let dir = Dir::default();
        let memory_reader = MemoryAssetReader { root: dir.clone() };

        // Create a channel to pass the source event sender back to us.
        let (sender_sender, sender_receiver) = crossbeam_channel::bounded(1);

        struct FakeWatcher;
        impl AssetWatcher for FakeWatcher {}

        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || Box::new(memory_reader.clone())).with_watcher(
                move |sender| {
                    sender_sender.send(sender).unwrap();
                    Some(Box::new(FakeWatcher))
                },
            ),
        )
        .add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin {
                watch_for_changes_override: Some(true),
                use_asset_processor_override: Some(false),
                ..Default::default()
            },
        ));

        let sender = sender_receiver.try_recv().unwrap();

        (app, dir, sender)
    }

    fn collect_asset_events<A: Asset>(world: &mut World) -> Vec<AssetEvent<A>> {
        world
            .resource_mut::<Messages<AssetEvent<A>>>()
            .drain()
            .collect()
    }

    fn collect_asset_load_failed_events<A: Asset>(
        world: &mut World,
    ) -> Vec<AssetLoadFailedEvent<A>> {
        world
            .resource_mut::<Messages<AssetLoadFailedEvent<A>>>()
            .drain()
            .collect()
    }

    #[test]
    fn reloads_asset_after_source_event() {
        let (mut app, dir, source_events) = create_app_with_source_event_sender();
        let asset_server = app.world().resource::<AssetServer>().clone();

        dir.insert_asset_text(
            Path::new("abc.cool.ron"),
            r#"(
    text: "a",
    dependencies: [],
    embedded_dependencies: [],
    sub_texts: [],
)"#,
        );

        app.init_asset::<CoolText>()
            .init_asset::<SubText>()
            .register_asset_loader(CoolTextLoader);

        let handle: Handle<CoolText> = asset_server.load("abc.cool.ron");
        run_app_until(&mut app, |world| {
            let messages = collect_asset_events(world);
            if messages.is_empty() {
                return None;
            }
            assert_eq!(
                messages,
                [
                    AssetEvent::LoadedWithDependencies { id: handle.id() },
                    AssetEvent::Added { id: handle.id() },
                ]
            );
            Some(())
        });

        // Sending an asset event should result in the asset being reloaded - resulting in a
        // "Modified" message.
        source_events
            .send_blocking(AssetSourceEvent::ModifiedAsset(PathBuf::from(
                "abc.cool.ron",
            )))
            .unwrap();

        run_app_until(&mut app, |world| {
            let messages = collect_asset_events(world);
            if messages.is_empty() {
                return None;
            }
            assert_eq!(
                messages,
                [
                    AssetEvent::LoadedWithDependencies { id: handle.id() },
                    AssetEvent::Modified { id: handle.id() }
                ]
            );
            Some(())
        });
    }

    #[test]
    fn added_asset_reloads_previously_missing_asset() {
        let (mut app, dir, source_events) = create_app_with_source_event_sender();
        let asset_server = app.world().resource::<AssetServer>().clone();

        app.init_asset::<CoolText>()
            .init_asset::<SubText>()
            .register_asset_loader(CoolTextLoader);

        let handle: Handle<CoolText> = asset_server.load("abc.cool.ron");
        run_app_until(&mut app, |world| {
            let failed_ids = collect_asset_load_failed_events(world)
                .drain(..)
                .map(|event| event.id)
                .collect::<Vec<_>>();
            if failed_ids.is_empty() {
                return None;
            }
            assert_eq!(failed_ids, [handle.id()]);
            Some(())
        });

        // The asset has already been considered as failed to load. Now we add the asset data, and
        // send an AddedAsset event.
        dir.insert_asset_text(
            Path::new("abc.cool.ron"),
            r#"(
    text: "a",
    dependencies: [],
    embedded_dependencies: [],
    sub_texts: [],
)"#,
        );
        source_events
            .send_blocking(AssetSourceEvent::AddedAsset(PathBuf::from("abc.cool.ron")))
            .unwrap();

        run_app_until(&mut app, |world| {
            let messages = collect_asset_events(world);
            if messages.is_empty() {
                return None;
            }
            assert_eq!(
                messages,
                [
                    AssetEvent::LoadedWithDependencies { id: handle.id() },
                    AssetEvent::Added { id: handle.id() }
                ]
            );
            Some(())
        });
    }

    /// A simple asset storing just a u8.
    #[derive(Asset, TypePath)]
    struct U8Asset(u8);

    /// Settings for [`U8Loader`], which stores the value that the returned [`U8Asset`] will store.
    #[derive(Serialize, Deserialize, Default)]
    struct U8LoaderSettings(u8);

    /// A loader that loads a [`U8Asset`] by ignoring the reader entirely and just getting the value
    /// from its loader settings.
    #[derive(TypePath)]
    struct U8Loader;

    impl AssetLoader for U8Loader {
        type Asset = U8Asset;
        type Settings = U8LoaderSettings;
        type Error = LoadDirectError;

        async fn load(
            &self,
            _: &mut dyn Reader,
            settings: &Self::Settings,
            _: &mut LoadContext<'_>,
        ) -> Result<Self::Asset, Self::Error> {
            Ok(U8Asset(settings.0))
        }

        fn extensions(&self) -> &[&str] {
            &["u8"]
        }
    }

    #[test]
    fn same_asset_different_settings() {
        // Test loading the same asset twice with different settings. This should
        // produce two distinct assets.

        // Create a test asset and setup the app.

        let (mut app, dir) = create_app();
        dir.insert_asset(Path::new("test.u8"), &[]);

        app.init_asset::<U8Asset>().register_asset_loader(U8Loader);

        let asset_server = app.world().resource::<AssetServer>();

        // Load the test asset twice but with different settings.

        fn load(asset_server: &AssetServer, path: &'static str, value: u8) -> Handle<U8Asset> {
            asset_server
                .load_builder()
                .with_settings(move |s: &mut U8LoaderSettings| s.0 = value)
                .load::<U8Asset>(path)
        }

        let handle_1 = load(asset_server, "test.u8", 1);
        let handle_2 = load(asset_server, "test.u8", 2);

        // Handles should be different.

        // These handles should be different, but due to
        // https://github.com/bevyengine/bevy/pull/21564, they are not. Once 21564 is fixed, we
        // should replace these expects.
        //
        // assert_ne!(handle_1, handle_2);
        assert_eq!(handle_1, handle_2);

        run_app_until(&mut app, |world| {
            let (Some(asset_1), Some(asset_2)) = (
                world.resource::<Assets<U8Asset>>().get(&handle_1),
                world.resource::<Assets<U8Asset>>().get(&handle_2),
            ) else {
                return None;
            };

            // Values should match the settings.

            // These values should be different, but due to
            // https://github.com/bevyengine/bevy/pull/21564, they are not. Once 21564 is fixed, we
            // should replace these expects.
            //
            // assert_eq!(asset_1.0, 1);
            // assert_eq!(asset_2.0, 2);
            assert_eq!(asset_1.0, asset_2.0);

            Some(())
        });
    }

    #[test]
    fn loading_two_subassets_does_not_start_two_loads() {
        let (mut app, dir) = create_app();
        dir.insert_asset(Path::new("test.txt"), &[]);

        #[derive(TypePath)]
        struct TwoSubassetLoader;

        impl AssetLoader for TwoSubassetLoader {
            type Asset = TestAsset;
            type Settings = ();
            type Error = std::io::Error;

            async fn load(
                &self,
                _reader: &mut dyn Reader,
                _settings: &Self::Settings,
                load_context: &mut LoadContext<'_>,
            ) -> Result<Self::Asset, Self::Error> {
                load_context.add_labeled_asset("A", TestAsset);
                load_context.add_labeled_asset("B", TestAsset);
                Ok(TestAsset)
            }

            fn extensions(&self) -> &[&str] {
                &["txt"]
            }
        }

        app.init_asset::<TestAsset>()
            .register_asset_loader(TwoSubassetLoader);

        let asset_server = app.world().resource::<AssetServer>().clone();
        let _subasset_1: Handle<TestAsset> = asset_server.load("test.txt#A");
        let _subasset_2: Handle<TestAsset> = asset_server.load("test.txt#B");

        app.update();

        // Due to https://github.com/bevyengine/bevy/issues/12756, this expectation fails. Once
        // #12756 is fixed, we should swap these asserts.
        //
        // assert_eq!(get_started_load_count(app.world()), 1);
        assert_eq!(get_started_load_count(app.world()), 2);
    }

    /// A loader that immediately returns a [`TestAsset`].
    #[derive(TypePath)]
    struct TrivialLoader;

    impl AssetLoader for TrivialLoader {
        type Asset = TestAsset;
        type Settings = ();
        type Error = std::io::Error;

        async fn load(
            &self,
            _reader: &mut dyn Reader,
            _settings: &Self::Settings,
            _load_context: &mut LoadContext<'_>,
        ) -> Result<Self::Asset, Self::Error> {
            Ok(TestAsset)
        }

        fn extensions(&self) -> &[&str] {
            &["txt"]
        }
    }

    #[test]
    fn get_strong_handle_prevents_reload_when_asset_still_alive() {
        let (mut app, dir) = create_app();
        dir.insert_asset(Path::new("test.txt"), &[]);

        app.init_asset::<TestAsset>()
            .register_asset_loader(TrivialLoader);

        let asset_server = app.world().resource::<AssetServer>().clone();
        let original_handle: Handle<TestAsset> = asset_server.load("test.txt");

        // Wait for the asset to load.
        run_app_until(&mut app, |world| {
            world
                .resource::<Assets<TestAsset>>()
                .get(&original_handle)
                .map(|_| ())
        });

        assert_eq!(get_started_load_count(app.world()), 1);

        // Get a new strong handle from the original handle's ID.
        let new_handle = app
            .world_mut()
            .resource_mut::<Assets<TestAsset>>()
            .get_strong_handle(original_handle.id())
            .unwrap();

        // Drop the original handle. This should still leave the asset alive.
        drop(original_handle);

        app.update();
        assert!(app
            .world()
            .resource::<Assets<TestAsset>>()
            .get(&new_handle)
            .is_some());

        let _other_handle: Handle<TestAsset> = asset_server.load("test.txt");
        app.update();
        // The asset server should **not** have started a new load, since the asset is still alive.

        // Due to https://github.com/bevyengine/bevy/issues/20651, we do get a second load. Once
        // #20651 is fixed, we should swap these asserts.
        //
        // assert_eq!(get_started_load_count(app.world()), 1);
        assert_eq!(get_started_load_count(app.world()), 2);
    }

    #[test]
    fn immediate_nested_asset_loads_dependency() {
        let (mut app, dir) = create_app();

        /// This asset holds a handle to its dependency.
        #[derive(Asset, TypePath)]
        struct DeferredNested(Handle<TestAsset>);

        #[derive(TypePath)]
        struct DeferredNestedLoader;

        impl AssetLoader for DeferredNestedLoader {
            type Asset = DeferredNested;
            type Settings = ();
            type Error = std::io::Error;

            async fn load(
                &self,
                reader: &mut dyn Reader,
                _: &Self::Settings,
                load_context: &mut LoadContext<'_>,
            ) -> Result<Self::Asset, Self::Error> {
                let mut nested_path = String::new();
                reader.read_to_string(&mut nested_path).await?;
                Ok(DeferredNested(load_context.load(nested_path)))
            }

            fn extensions(&self) -> &[&str] {
                &["defer"]
            }
        }

        /// This asset holds a handle a dependency of one of its dependencies.
        #[derive(Asset, TypePath)]
        struct ImmediateNested(Handle<TestAsset>);

        #[derive(TypePath)]
        struct ImmediateNestedLoader;

        impl AssetLoader for ImmediateNestedLoader {
            type Asset = ImmediateNested;
            type Settings = ();
            type Error = std::io::Error;

            async fn load(
                &self,
                reader: &mut dyn Reader,
                _: &Self::Settings,
                load_context: &mut LoadContext<'_>,
            ) -> Result<Self::Asset, Self::Error> {
                let mut nested_path = String::new();
                reader.read_to_string(&mut nested_path).await?;
                let deferred_nested: LoadedAsset<DeferredNested> = load_context
                    .load_builder()
                    .load_value(nested_path)
                    .await
                    .unwrap();
                Ok(ImmediateNested(deferred_nested.get().0.clone()))
            }

            fn extensions(&self) -> &[&str] {
                &["immediate"]
            }
        }

        app.init_asset::<TestAsset>()
            .init_asset::<DeferredNested>()
            .init_asset::<ImmediateNested>()
            .register_asset_loader(TrivialLoader)
            .register_asset_loader(DeferredNestedLoader)
            .register_asset_loader(ImmediateNestedLoader);

        dir.insert_asset_text(Path::new("a.immediate"), "b.defer");
        dir.insert_asset_text(Path::new("b.defer"), "c.txt");
        dir.insert_asset_text(Path::new("c.txt"), "hiya");

        let server = app.world().resource::<AssetServer>().clone();
        let immediate_handle: Handle<ImmediateNested> = server.load("a.immediate");

        run_app_until(&mut app, |world| {
            let immediate_assets = world.resource::<Assets<ImmediateNested>>();
            let immediate = immediate_assets.get(&immediate_handle)?;

            let test_asset_handle = immediate.0.clone();
            world
                .resource::<Assets<TestAsset>>()
                .get(&test_asset_handle)?;

            // The immediate asset is loaded, and the asset it got from its immediate load is also
            // loaded.
            Some(())
        });
    }

    pub(crate) fn read_asset_as_string(dir: &Dir, path: &Path) -> String {
        let bytes = dir.get_asset(path).unwrap();
        str::from_utf8(bytes.value()).unwrap().to_string()
    }

    pub(crate) fn read_meta_as_string(dir: &Dir, path: &Path) -> String {
        let bytes = dir.get_metadata(path).unwrap();
        str::from_utf8(bytes.value()).unwrap().to_string()
    }

    #[test]
    fn writes_default_meta_for_loader() {
        let (mut app, source) = create_app();

        app.register_asset_loader(CoolTextLoader);

        const ASSET_PATH: &str = "abc.cool.ron";
        source.insert_asset_text(Path::new(ASSET_PATH), "blah");

        let asset_server = app.world().resource::<AssetServer>().clone();
        block_on(asset_server.write_default_loader_meta_file_for_path(ASSET_PATH)).unwrap();

        assert_eq!(
            read_meta_as_string(&source, Path::new(ASSET_PATH)),
            r#"(
    meta_format_version: "1.0",
    asset: Load(
        loader: "bevy_asset::tests::CoolTextLoader",
        settings: (),
    ),
)"#
        );
    }

    #[test]
    fn write_default_meta_does_not_overwrite() {
        let (mut app, source) = create_app();

        app.register_asset_loader(CoolTextLoader);

        const ASSET_PATH: &str = "abc.cool.ron";
        source.insert_asset_text(Path::new(ASSET_PATH), "blah");
        const META_TEXT: &str = "hey i'm walkin here!";
        source.insert_meta_text(Path::new(ASSET_PATH), META_TEXT);

        let asset_server = app.world().resource::<AssetServer>().clone();
        assert!(matches!(
            block_on(asset_server.write_default_loader_meta_file_for_path(ASSET_PATH)),
            Err(WriteDefaultMetaError::MetaAlreadyExists)
        ));

        assert_eq!(
            read_meta_as_string(&source, Path::new(ASSET_PATH)),
            META_TEXT
        );
    }

    #[test]
    fn asset_dependency_is_tracked_when_not_loaded() {
        let (mut app, dir) = create_app();

        #[derive(Asset, TypePath)]
        struct AssetWithDep {
            #[dependency]
            dep: Handle<TestAsset>,
        }

        #[derive(TypePath)]
        struct AssetWithDepLoader;

        impl AssetLoader for AssetWithDepLoader {
            type Asset = TestAsset;
            type Settings = ();
            type Error = std::io::Error;

            async fn load(
                &self,
                _reader: &mut dyn Reader,
                _settings: &Self::Settings,
                load_context: &mut LoadContext<'_>,
            ) -> Result<Self::Asset, Self::Error> {
                // Load the asset in the root context, but then put the handle in the subasset. So
                // the subasset's (internal) load context never loaded `dep`.
                let dep = load_context.load::<TestAsset>("abc.ron");
                load_context.add_labeled_asset("subasset", AssetWithDep { dep });
                Ok(TestAsset)
            }

            fn extensions(&self) -> &[&str] {
                &["with_deps"]
            }
        }

        // Write some data so the loaders have something to load (even though they don't use the
        // data).
        dir.insert_asset_text(Path::new("abc.ron"), "");
        dir.insert_asset_text(Path::new("blah.with_deps"), "");

        let (in_loader_sender, in_loader_receiver) = async_channel::bounded(1);
        let (gate_sender, gate_receiver) = async_channel::bounded(1);
        app.init_asset::<TestAsset>()
            .init_asset::<AssetWithDep>()
            .register_asset_loader(GatedLoader {
                in_loader_sender,
                gate_receiver,
                finished_sender: None,
            })
            .register_asset_loader(AssetWithDepLoader);

        let asset_server = app.world().resource::<AssetServer>().clone();
        let subasset_handle: Handle<AssetWithDep> = asset_server.load("blah.with_deps#subasset");

        run_app_until(&mut app, |_| {
            asset_server.is_loaded(&subasset_handle).then_some(())
        });
        // Even though the subasset is loaded, and its load context never loaded its dependency, it
        // still depends on its dependency, so that is tracked correctly here.
        assert!(!asset_server.is_loaded_with_dependencies(&subasset_handle));

        let dep_handle: Handle<TestAsset> = app
            .world()
            .resource::<Assets<AssetWithDep>>()
            .get(&subasset_handle)
            .unwrap()
            .dep
            .clone();

        // Pass the gate in the dependency loader.
        in_loader_receiver.recv_blocking().unwrap();
        gate_sender.send_blocking(()).unwrap();

        run_app_until(&mut app, |_| {
            asset_server.is_loaded(&dep_handle).then_some(())
        });
        // Now that the dependency is loaded, the subasset is counted as loaded with dependencies!
        assert!(asset_server.is_loaded_with_dependencies(&subasset_handle));
    }

    // A simplified version of `LoadState` for easier comparison.
    #[derive(Debug, PartialEq, Eq)]
    enum TestLoadState {
        NotLoaded,
        Loading,
        Loaded,
        Failed(TestAssetLoadError),
    }

    // A simplified subset of `AssetLoadError` for easier comparison.
    #[derive(Debug, PartialEq, Eq)]
    enum TestAssetLoadError {
        RequestedHandleTypeMismatch {
            requested: TypeId,
            actual_asset_name: &'static str,
        },
        MissingAssetLoader,
        AssetReaderErrorNotFound,
        AssetLoaderError,
        MissingLabel,
    }

    impl From<LoadState> for TestLoadState {
        fn from(value: LoadState) -> Self {
            match value {
                LoadState::NotLoaded => Self::NotLoaded,
                LoadState::Loading => Self::Loading,
                LoadState::Loaded => Self::Loaded,
                LoadState::Failed(err) => Self::Failed((&*err).into()),
            }
        }
    }

    impl From<&AssetLoadError> for TestAssetLoadError {
        fn from(value: &AssetLoadError) -> TestAssetLoadError {
            match value {
                AssetLoadError::RequestedHandleTypeMismatch (err) => Self::RequestedHandleTypeMismatch {
                    requested: err.requested,
                    actual_asset_name: err.actual_asset_name,
                },
                AssetLoadError::MissingAssetLoader { .. } => Self::MissingAssetLoader,
                AssetLoadError::AssetReaderError(AssetReaderError::NotFound(_)) => {
                    Self::AssetReaderErrorNotFound
                }
                AssetLoadError::AssetLoaderError { .. } => Self::AssetLoaderError,
                AssetLoadError::MissingLabel { .. } => Self::MissingLabel,
                _ => panic!("TestAssetLoadError's From<&AssetLoaderError> is missing a case for AssetLoadError \"{:?}\".", value),
            }
        }
    }

    // An asset type that doesn't have a registered loader.
    #[derive(Asset, TypePath)]
    struct LoaderlessAsset;

    // Load the given path and test that `AssetServer::get_load_state` returns
    // the given state.
    fn test_load_state<A: Asset>(
        label: &'static str,
        path: &'static str,
        expected_load_state: TestLoadState,
    ) {
        let (mut app, dir) = create_app();

        app.init_asset::<CoolText>()
            .init_asset::<SubText>()
            .init_asset::<LoaderlessAsset>()
            .register_asset_loader(CoolTextLoader);

        dir.insert_asset_text(
            Path::new("test.cool.ron"),
            r#"
(
    text: "test",
    dependencies: [],
    embedded_dependencies: [],
    sub_texts: ["subasset"],
)"#,
        );

        dir.insert_asset_text(Path::new("malformed.cool.ron"), "MALFORMED");

        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle = asset_server.load::<A>(path);
        let mut load_state = TestLoadState::NotLoaded;

        for _ in 0..LARGE_ITERATION_COUNT {
            app.update();
            load_state = asset_server.get_load_state(&handle).unwrap().into();
            if load_state == expected_load_state {
                break;
            }
        }

        assert!(
            load_state == expected_load_state,
            "For test \"{}\", expected {:?} but got {:?}.",
            label,
            expected_load_state,
            load_state,
        );
    }

    // Tests that `AssetServer::get_load_state` returns the correct state after
    // various loads, some of which trigger errors.
    #[test]
    fn load_failure() {
        test_load_state::<CoolText>("root asset exists", "test.cool.ron", TestLoadState::Loaded);

        test_load_state::<SubText>(
            "sub-asset exists",
            "test.cool.ron#subasset",
            TestLoadState::Loaded,
        );

        test_load_state::<CoolText>(
            "root asset does not exist",
            "does_not_exist.cool.ron",
            TestLoadState::Failed(TestAssetLoadError::AssetReaderErrorNotFound),
        );

        test_load_state::<CoolText>(
            "sub-asset of root asset that does not exist",
            "does_not_exist.cool.ron#subasset",
            TestLoadState::Failed(TestAssetLoadError::AssetReaderErrorNotFound),
        );

        test_load_state::<SubText>(
            "sub-asset does not exist",
            "test.cool.ron#does_not_exist",
            TestLoadState::Failed(TestAssetLoadError::MissingLabel),
        );

        test_load_state::<CoolText>(
            "sub-asset is not requested type",
            "test.cool.ron#subasset",
            TestLoadState::Failed(TestAssetLoadError::RequestedHandleTypeMismatch {
                requested: TypeId::of::<CoolText>(),
                actual_asset_name: "bevy_asset::tests::SubText",
            }),
        );

        test_load_state::<CoolText>(
            "malformed root asset",
            "malformed.cool.ron",
            TestLoadState::Failed(TestAssetLoadError::AssetLoaderError),
        );

        test_load_state::<CoolText>(
            "sub-asset of malformed root asset",
            "malformed.cool.ron#subasset",
            TestLoadState::Failed(TestAssetLoadError::AssetLoaderError),
        );

        test_load_state::<LoaderlessAsset>(
            "root asset has no loader",
            "loaderless",
            TestLoadState::Failed(TestAssetLoadError::MissingAssetLoader),
        );
    }

    #[test]
    fn load_empty_path_returns_default() {
        let mut app = create_app().0;

        // Not necessary but better to make things more realistic to ensure we hit the right error
        // case.
        app.init_asset::<TestAsset>()
            .register_asset_loader(TrivialLoader);

        const TYPE_ID: TypeId = TypeId::of::<TestAsset>();

        fn boring_settings(_: &mut ()) {}

        let asset_server = app.world().resource::<AssetServer>().clone();

        for path in ["", "no_path://#WithALabel"] {
            assert_eq!(asset_server.load(path), Handle::<TestAsset>::default());
            assert_eq!(
                asset_server.load_builder().override_unapproved().load(path),
                Handle::<TestAsset>::default()
            );
            assert_eq!(
                asset_server
                    .load_builder()
                    .with_settings(boring_settings)
                    .load(path),
                Handle::<TestAsset>::default()
            );
            assert_eq!(
                asset_server.load_builder().load_erased(TYPE_ID, path),
                Handle::<TestAsset>::default()
            );
            assert_eq!(
                asset_server.load_builder().override_unapproved().load(path),
                Handle::<TestAsset>::default()
            );
            assert_eq!(
                asset_server.load_builder().load_untyped(path),
                Handle::default()
            );
            assert!(matches!(
                block_on(asset_server.load_builder().load_untyped_async(path)),
                Err(AssetLoadError::EmptyPath(reported_path)) if AssetPath::from(path) == reported_path
            ));
            assert_eq!(
                asset_server
                    .load_builder()
                    .with_settings(|_: &mut ()| {})
                    .load(path),
                Handle::<TestAsset>::default()
            );
            assert_eq!(
                asset_server
                    .load_builder()
                    .with_settings(|_: &mut ()| {})
                    .override_unapproved()
                    .load(path),
                Handle::<TestAsset>::default()
            );
        }
    }

    #[test]
    fn resource_are_dependencies_loaded() {
        let (mut app, dir) = create_app();
        dir.insert_asset_text(Path::new("abc.txt"), "");
        dir.insert_asset_text(Path::new("def.txt"), "");
        dir.insert_asset_text(Path::new("ghi.txt"), "");

        app.init_asset::<TestAsset>()
            .register_asset_loader(TrivialLoader);

        let asset_server = app.world().resource::<AssetServer>().clone();

        #[derive(Resource, VisitAssetDependencies)]
        struct MyAssetHolder {
            #[dependency]
            abc: Handle<TestAsset>,
            #[dependency]
            def: Handle<TestAsset>,
            #[dependency]
            ghi: Handle<TestAsset>,
        }

        app.insert_resource(MyAssetHolder {
            abc: asset_server.load("abc.txt"),
            def: asset_server.load("def.txt"),
            ghi: asset_server.load("ghi.txt"),
        });

        assert!(!asset_server.are_dependencies_loaded(app.world().resource::<MyAssetHolder>()));
        assert!(
            !asset_server.are_direct_dependencies_loaded(app.world().resource::<MyAssetHolder>())
        );

        run_app_until(&mut app, |world| {
            asset_server
                .are_dependencies_loaded(world.resource::<MyAssetHolder>())
                .then_some(())
        });
        assert!(
            asset_server.are_direct_dependencies_loaded(app.world().resource::<MyAssetHolder>())
        );
    }

    #[test]
    fn hot_reload_folder() {
        let (mut app, dir, event_sender) = create_app_with_source_event_sender();

        app.init_asset::<CoolText>()
            .init_asset::<SubText>()
            .register_asset_loader(CoolTextLoader);

        let abc_path = Path::new("dir/abc.cool.ron");
        let def_path = Path::new("dir/def.cool.ron");
        dir.insert_asset_text(abc_path, &serialize_as_cool_text("abc"));
        dir.insert_asset_text(def_path, &serialize_as_cool_text("def"));

        let asset_server = app.world().resource::<AssetServer>().clone();

        let folder_handle = asset_server.load_folder("dir");
        run_app_until(&mut app, |_| {
            asset_server
                .is_loaded_with_dependencies(&folder_handle)
                .then_some(())
        });

        let folder = app
            .world()
            .resource::<Assets<LoadedFolder>>()
            .get(&folder_handle)
            .unwrap();
        assert_eq!(folder.handles.len(), 2);
        let mut handles = folder
            .handles
            .iter()
            .cloned()
            .map(UntypedHandle::typed::<CoolText>)
            .collect::<Vec<_>>();
        // Sort the handles so we know abc is first and def is second.
        handles.sort_by_key(|handle| handle.path().unwrap().path().to_path_buf());

        let abc_handle = handles[0].clone();
        let def_handle = handles[1].clone();

        let cool_texts = app.world().resource::<Assets<CoolText>>();
        assert_eq!(cool_texts.get(&abc_handle).unwrap().text, "abc");
        assert_eq!(cool_texts.get(&def_handle).unwrap().text, "def");

        // Before doing any hot reloading stuff, clear out any AssetEvent messages.
        app.world_mut()
            .resource_mut::<Messages<AssetEvent<LoadedFolder>>>()
            .clear();

        // Add a new asset to the folder, and send an event to trigger hot-reloading.
        let ghi_path = Path::new("dir/ghi.cool.ron");
        dir.insert_asset_text(ghi_path, &serialize_as_cool_text("ghi"));
        event_sender
            .send_blocking(AssetSourceEvent::AddedAsset(ghi_path.to_path_buf()))
            .unwrap();

        run_app_until(&mut app, |world| {
            for event in world
                .resource_mut::<Messages<AssetEvent<LoadedFolder>>>()
                .drain()
            {
                if let AssetEvent::LoadedWithDependencies { id } = event
                    && id == folder_handle.id()
                {
                    return Some(());
                }
            }
            None
        });

        let folder = app
            .world()
            .resource::<Assets<LoadedFolder>>()
            .get(&folder_handle)
            .unwrap();
        assert_eq!(folder.handles.len(), 3);
        let mut handles = folder
            .handles
            .iter()
            .cloned()
            .map(UntypedHandle::typed::<CoolText>)
            .collect::<Vec<_>>();
        // Sort the handles so we know the order is abc, def, and ghi.
        handles.sort_by_key(|handle| handle.path().unwrap().path().to_path_buf());

        let new_abc_handle = handles[0].clone();
        let new_def_handle = handles[1].clone();
        let new_ghi_handle = handles[2].clone();

        assert_eq!(new_abc_handle, abc_handle);
        assert_eq!(new_def_handle, def_handle);

        let cool_texts = app.world().resource::<Assets<CoolText>>();
        assert_eq!(cool_texts.get(&new_abc_handle).unwrap().text, "abc");
        assert_eq!(cool_texts.get(&new_def_handle).unwrap().text, "def");
        assert_eq!(cool_texts.get(&new_ghi_handle).unwrap().text, "ghi");
    }

    #[test]
    fn add_asset_with_path() {
        let mut app = create_app().0;

        app.init_asset::<TestAsset>();

        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle = asset_server.add_with_path("this_is_a_file_path", TestAsset);

        assert_eq!(
            handle.path().cloned(),
            Some(AssetPath::from("this_is_a_file_path"))
        );

        app.update();

        // The asset made it to the world.
        assert!(app
            .world()
            .resource::<Assets<TestAsset>>()
            .get(&handle)
            .is_some());

        let loaded_handle = asset_server.load::<TestAsset>("this_is_a_file_path");
        assert_eq!(handle, loaded_handle);
    }

    #[test]
    fn loader_dependencies_triggers_reload() {
        let (mut app, dir, sender) = create_app_with_source_event_sender();

        #[derive(TypePath)]
        struct LoaderWithImmediateLoad(Mutex<u8>);

        impl AssetLoader for LoaderWithImmediateLoad {
            type Asset = U8Asset;
            type Settings = ();
            type Error = BevyError;

            async fn load(
                &self,
                _reader: &mut dyn Reader,
                _settings: &Self::Settings,
                load_context: &mut LoadContext<'_>,
            ) -> Result<Self::Asset, Self::Error> {
                let value = {
                    let mut value = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                    *value += 1;
                    U8Asset(*value)
                };

                // This load is now considered a loader dependency, since we could have used it to
                // decide on the value of this asset.
                load_context
                    .load_builder()
                    .load_value::<TestAsset>("blah.txt")
                    .await
                    .unwrap();
                Ok(value)
            }

            fn extensions(&self) -> &[&str] {
                &["root"]
            }
        }

        // Insert some dummy text so there's something for the loader to load even though we don't
        // read the bytes.
        dir.insert_asset_text(Path::new("hi.root"), "");
        dir.insert_asset_text(Path::new("blah.txt"), "");

        app.init_asset::<TestAsset>()
            .init_asset::<U8Asset>()
            .register_asset_loader(TrivialLoader)
            .register_asset_loader(LoaderWithImmediateLoad(Default::default()));
        let asset_server = app.world().resource::<AssetServer>().clone();

        let handle = asset_server.load::<U8Asset>("hi.root");
        run_app_until(&mut app, |_| asset_server.is_loaded(&handle).then_some(()));

        assert_eq!(get(app.world(), handle.id()).unwrap().0, 1);

        // Clear out any messages so we only pay attention to new messages.
        app.world_mut()
            .resource_mut::<Messages<AssetEvent<U8Asset>>>()
            .clear();

        // Send an event that the blah.txt asset changed. This should trigger our hi.root loader to
        // load, since it's a loader dependency.
        sender
            .send_blocking(AssetSourceEvent::ModifiedAsset(PathBuf::from("blah.txt")))
            .unwrap();

        run_app_until(&mut app, |world| {
            for event in world
                .resource_mut::<Messages<AssetEvent<U8Asset>>>()
                .drain()
            {
                if let AssetEvent::Modified { id } = event
                    && id == handle.id()
                {
                    return Some(());
                }
            }
            None
        });

        assert_eq!(get(app.world(), handle.id()).unwrap().0, 2);
    }

    #[test]
    fn assets_that_read_each_other_are_reloaded() {
        let (mut app, dir, sender) = create_app_with_source_event_sender();

        /// Reads the file whose path is the text of the asset.
        #[derive(TypePath)]
        struct LoaderThatReadsAnother;

        impl AssetLoader for LoaderThatReadsAnother {
            type Asset = TestAsset;
            type Settings = ();
            type Error = BevyError;

            async fn load(
                &self,
                reader: &mut dyn Reader,
                _settings: &Self::Settings,
                load_context: &mut LoadContext<'_>,
            ) -> Result<Self::Asset, Self::Error> {
                let mut path = String::new();
                reader.read_to_string(&mut path).await?;
                assert!(load_context
                    .read_asset(AssetPath::parse(&path))
                    .await
                    .is_ok());
                Ok(TestAsset)
            }

            fn extensions(&self) -> &[&str] {
                &["txt"]
            }
        }

        dir.insert_asset_text(Path::new("a.txt"), "b.txt");
        dir.insert_asset_text(Path::new("b.txt"), "a.txt");

        app.init_asset::<TestAsset>()
            .register_asset_loader(LoaderThatReadsAnother);
        let asset_server = app.world().resource::<AssetServer>().clone();

        let handles = ["a.txt", "b.txt"].map(|path| asset_server.load::<TestAsset>(path));
        run_app_until(&mut app, |_| {
            let mut handles = handles.iter();
            handles.all(|it| asset_server.is_loaded(it)).then_some(())
        });
        app.world_mut()
            .resource_mut::<Messages<AssetEvent<TestAsset>>>()
            .clear();

        sender
            .send_blocking(AssetSourceEvent::ModifiedAsset(PathBuf::from("a.txt")))
            .unwrap();

        let mut reloaded = HashSet::new();
        run_app_until(&mut app, |world| {
            let mut events = world.resource_mut::<Messages<AssetEvent<TestAsset>>>();
            for event in events.drain() {
                if let AssetEvent::Modified { id } = event {
                    reloaded.insert(id);
                }
            }
            (reloaded.len() == 2).then_some(())
        });
    }

    #[test]
    fn subasset_context_loader_dependencies_are_respected() {
        let (mut app, dir, sender) = create_app_with_source_event_sender();

        #[derive(TypePath)]
        struct LoaderWithSubassetLoad(Mutex<u8>);

        impl AssetLoader for LoaderWithSubassetLoad {
            type Asset = U8Asset;
            type Settings = ();
            type Error = BevyError;

            async fn load(
                &self,
                _reader: &mut dyn Reader,
                _settings: &Self::Settings,
                load_context: &mut LoadContext<'_>,
            ) -> Result<Self::Asset, Self::Error> {
                let value = {
                    let mut value = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                    *value += 1;
                    U8Asset(*value)
                };

                let mut inner_context = load_context.begin_labeled_asset();
                let inner_value = inner_context
                    .load_builder()
                    .load_value::<TestAsset>("blah.txt")
                    .await
                    .unwrap();
                // Finish the context since all inner contexts should be marked finished and added.
                let inner_value = inner_context.finish(inner_value.take());
                load_context.add_loaded_labeled_asset("Blah", inner_value);

                Ok(value)
            }

            fn extensions(&self) -> &[&str] {
                &["root"]
            }
        }

        // Insert some dummy text so there's something for the loader to load even though we don't
        // read the bytes.
        dir.insert_asset_text(Path::new("hi.root"), "");
        dir.insert_asset_text(Path::new("blah.txt"), "");

        app.init_asset::<TestAsset>()
            .init_asset::<U8Asset>()
            .register_asset_loader(TrivialLoader)
            .register_asset_loader(LoaderWithSubassetLoad(Default::default()));
        let asset_server = app.world().resource::<AssetServer>().clone();

        let handle = asset_server.load::<U8Asset>("hi.root");
        run_app_until(&mut app, |_| asset_server.is_loaded(&handle).then_some(()));

        assert_eq!(get(app.world(), handle.id()).unwrap().0, 1);

        // Clear out any messages so we only pay attention to new messages.
        app.world_mut()
            .resource_mut::<Messages<AssetEvent<U8Asset>>>()
            .clear();

        // Send an event that the blah.txt asset changed. This should trigger our hi.root loader to
        // load, since it's a loader dependency.
        sender
            .send_blocking(AssetSourceEvent::ModifiedAsset(PathBuf::from("blah.txt")))
            .unwrap();

        // Due to https://github.com/bevyengine/bevy/issues/27179, this test currently fails. Once
        // the issue is fixed, here is the correct assertion. For now, we use an incorrect assertion
        // so we are notified if the behavior changes (i.e., gets fixed).

        // run_app_until(&mut app, |world| {
        //     for event in world
        //         .resource_mut::<Messages<AssetEvent<U8Asset>>>()
        //         .drain()
        //     {
        //         if let AssetEvent::Modified { id } = event
        //             && id == handle.id()
        //         {
        //             return Some(());
        //         }
        //     }
        //     None
        // });
        // assert_eq!(get(app.world(), handle.id()).unwrap().0, 2);

        for _ in 0..10000 {
            app.update();
            for event in app
                .world_mut()
                .resource_mut::<Messages<AssetEvent<U8Asset>>>()
                .drain()
            {
                if let AssetEvent::Modified { id } = event
                    && id == handle.id()
                {
                    panic!("the issue is fixed! See the comment above");
                }
            }
        }
    }

    #[test]
    fn cannot_load_unapproved_through_load_value() {
        let (mut app, dir) = create_app();

        dir.insert_asset_text(
            Path::new("parent.cool.ron"),
            r#"(
                text: "parent",
                dependencies: [],
                embedded_dependencies: ["../child.cool.ron"],
                sub_texts: [],
            )"#,
        );
        dir.insert_asset_text(
            Path::new("../child.cool.ron"),
            r#"(
                text: "child",
                dependencies: [],
                embedded_dependencies: [],
                sub_texts: [],
            )"#,
        );

        app.init_asset::<CoolText>()
            .init_asset::<SubText>()
            // The CoolTextLoader uses load_value for its embedded_dependencies.
            .register_asset_loader(CoolTextLoader);

        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle = asset_server.load::<CoolText>("parent.cool.ron");

        run_app_until(&mut app, |_| {
            asset_server.load_state(&handle).is_failed().then_some(())
        });

        let LoadState::Failed(error) = asset_server.load_state(&handle) else {
            unreachable!()
        };

        // We could try downcasting the error, but it's much easier (and more readable) to just
        // print it and make sure the message is what we expect.
        assert!(format!("{error}").contains("Asset path \"../child.cool.ron\" is unapproved."));
    }

    #[test]
    fn cannot_load_unapproved_through_read_asset() {
        #[derive(TypePath)]
        struct ReadAssetLoader;

        impl AssetLoader for ReadAssetLoader {
            type Asset = SubText;
            type Settings = ();
            type Error = BevyError;

            async fn load(
                &self,
                _reader: &mut dyn Reader,
                _settings: &Self::Settings,
                load_context: &mut LoadContext<'_>,
            ) -> Result<Self::Asset, Self::Error> {
                let path = AssetPath::from("../child.txt");
                let mut reader = load_context.read_asset(path).await?;
                let mut str = String::new();
                reader.read_to_string(&mut str).await?;
                Ok(SubText { text: str })
            }

            fn extensions(&self) -> &[&str] {
                &["txt.ref"]
            }
        }

        let (mut app, dir) = create_app();

        dir.insert_asset_text(Path::new("parent.txt.ref"), "");
        dir.insert_asset_text(Path::new("../child.txt"), "hi mom");

        app.init_asset::<SubText>()
            .register_asset_loader(ReadAssetLoader);

        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle = asset_server.load::<SubText>("parent.txt.ref");

        run_app_until(&mut app, |_| {
            asset_server.load_state(&handle).is_failed().then_some(())
        });

        let LoadState::Failed(error) = asset_server.load_state(&handle) else {
            unreachable!()
        };

        // We could try downcasting the error, but it's much easier (and more readable) to just
        // print it and make sure the message is what we expect.
        assert!(format!("{error}").contains("Asset path \"../child.txt\" is unapproved."));
    }

    #[test]
    fn subasset_hot_reload_is_broken() {
        let (mut app, dir) = create_app();

        #[derive(Asset, TypePath)]
        struct MyAsset {
            value: u8,
            subasset: Handle<U8Asset>,
        }

        #[derive(TypePath)]
        struct MySettingsLoader;

        #[derive(Default, Serialize, Deserialize)]
        struct MySettings(u8);

        impl AssetLoader for MySettingsLoader {
            type Asset = MyAsset;
            type Settings = MySettings;
            type Error = BevyError;

            async fn load(
                &self,
                _reader: &mut dyn Reader,
                settings: &Self::Settings,
                load_context: &mut LoadContext<'_>,
            ) -> Result<Self::Asset, Self::Error> {
                let subasset = load_context.add_labeled_asset("Blah", U8Asset(settings.0));
                Ok(MyAsset {
                    value: settings.0,
                    subasset,
                })
            }

            fn extensions(&self) -> &[&str] {
                &["world"]
            }
        }

        app.init_asset::<MyAsset>()
            .init_asset::<U8Asset>()
            .register_asset_loader(MySettingsLoader);

        dir.insert_asset_text(Path::new("hello.world"), "");

        let asset_server = app.world().resource::<AssetServer>().clone();
        // Load the root asset.
        let root_handle = asset_server
            .load_builder()
            .with_settings(|settings: &mut MySettings| {
                settings.0 = 10;
            })
            .load::<MyAsset>("hello.world");
        run_app_until(&mut app, |_| {
            asset_server.is_loaded(&root_handle).then_some(())
        });

        let root_asset = app
            .world()
            .resource::<Assets<MyAsset>>()
            .get(&root_handle)
            .unwrap();
        assert_eq!(root_asset.value, 10);
        let subasset_handle = root_asset.subasset.clone();
        let subasset = app
            .world()
            .resource::<Assets<U8Asset>>()
            .get(&subasset_handle)
            .unwrap();
        assert_eq!(subasset.0, 10);

        // Now stop keeping the root asset alive. The root asset is gone.
        drop(root_handle);

        // Clear all the messages so we only look for new messages.
        app.world_mut()
            .resource_mut::<Messages<AssetEvent<U8Asset>>>()
            .clear();

        asset_server.reload("hello.world");
        let modified = 'modified: {
            for _ in 0..10000 {
                app.update();
                for message in app
                    .world()
                    .resource::<Messages<AssetEvent<U8Asset>>>()
                    .iter_current_update_messages()
                {
                    if let AssetEvent::Modified { .. } = message {
                        break 'modified true;
                    }
                }
            }
            false
        };

        // Due to https://github.com/bevyengine/bevy/issues/27102, this test fails. Here is the
        // current assertion for when that bug is fixed.

        // assert!(modified);
        // let subasset = app
        //     .world()
        //     .resource::<Assets<U8Asset>>()
        //     .get(&subasset_handle)
        //     .unwrap();
        // // This could also be 10 if we want the behavior to be that with_settings persists even
        // // if the root handle is dropped.
        // assert_eq!(subasset.0, 0);

        assert!(!modified);
    }
}
