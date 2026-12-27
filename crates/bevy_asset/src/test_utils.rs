//! Shared helpers for `bevy_asset` tests.

use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use bevy_app::App;
use bevy_ecs::message::Messages;
use ron::ser::PrettyConfig;
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::{
    io::memory::Dir, tests::run_app_until, Asset, AssetEvent, AssetServer, DependencyLoadState,
    LoadState, RecursiveDependencyLoadState, UntypedAssetId,
};

/// Declares a unit [`AssetLoader`](crate::AssetLoader) with no settings and one extension.
macro_rules! test_loader {
    ($name:ident -> $asset:ty, $extension:literal, |$reader:pat_param, $context:pat_param| $body:block) => {
        #[derive(bevy_reflect::TypePath)]
        struct $name;

        impl $crate::AssetLoader for $name {
            type Asset = $asset;
            type Settings = ();
            type Error = bevy_ecs::error::BevyError;

            async fn load(
                &self,
                $reader: &mut dyn $crate::io::Reader,
                _: &Self::Settings,
                $context: &mut $crate::LoadContext<'_>,
            ) -> Result<Self::Asset, Self::Error> {
                $body
            }

            fn extensions(&self) -> &[&str] {
                &[$extension]
            }
        }
    };
}
pub(crate) use test_loader;

/// The on-disk form of a `CoolText`.
#[derive(Serialize, Deserialize, Default)]
pub struct CoolTextRon {
    pub text: String,
    pub dependencies: Vec<String>,
    pub embedded_dependencies: Vec<String>,
    pub sub_texts: Vec<String>,
}

impl CoolTextRon {
    /// Returns a [`CoolTextRon`] with only `text` set.
    pub(crate) fn new(text: &str) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }

    pub(crate) fn to_ron(&self) -> String {
        ron::ser::to_string_pretty(self, PrettyConfig::new().new_line("\n")).unwrap()
    }

    pub(crate) fn dependencies<const N: usize>(mut self, paths: [&str; N]) -> Self {
        self.dependencies = paths.map(ToString::to_string).into();
        self
    }

    pub(crate) fn embedded_dependencies<const N: usize>(mut self, paths: [&str; N]) -> Self {
        self.embedded_dependencies = paths.map(ToString::to_string).into();
        self
    }

    pub(crate) fn sub_texts<const N: usize>(mut self, labels: [&str; N]) -> Self {
        self.sub_texts = labels.map(ToString::to_string).into();
        self
    }
}

/// Serializes a `CoolText` with only `text` set.
pub(crate) fn serialize_as_cool_text(text: &str) -> String {
    CoolTextRon::new(text).to_ron()
}

impl Dir {
    pub(crate) fn insert_cool(&self, path: &str, file: CoolTextRon) {
        self.insert_asset_text(Path::new(path), &file.to_ron());
    }
}

/// A [`LoadState`], [`DependencyLoadState`] or [`RecursiveDependencyLoadState`] without its error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    NotLoaded,
    Loading,
    Loaded,
    Failed,
}

macro_rules! impl_from_load_state {
    ($($state:ident),*) => {$(
        impl From<$state> for State {
            fn from(state: $state) -> Self {
                match state {
                    $state::NotLoaded => Self::NotLoaded,
                    $state::Loading => Self::Loading,
                    $state::Loaded => Self::Loaded,
                    $state::Failed(_) => Self::Failed,
                }
            }
        }
    )*};
}
impl_from_load_state!(LoadState, DependencyLoadState, RecursiveDependencyLoadState);

/// Returns the load, dependency and recursive dependency states of `id`.
pub(crate) fn load_states(
    server: &AssetServer,
    id: impl Into<UntypedAssetId>,
) -> (State, State, State) {
    let (load, dependencies, recursive) = server.get_load_states(id).unwrap();
    (load.into(), dependencies.into(), recursive.into())
}

/// Updates `app` until `id` is loaded, panicking if it fails.
pub(crate) fn wait_loaded(app: &mut App, id: impl Into<UntypedAssetId>) {
    let id = id.into();
    run_app_until(app, |world| {
        match world.resource::<AssetServer>().load_state(id) {
            LoadState::Loaded => Some(()),
            LoadState::Failed(error) => panic!("asset failed to load: {error}"),
            _ => None,
        }
    });
}

/// Updates `app` until `expected` is sent, draining events of that asset type.
pub(crate) fn wait_for_event<A: Asset>(app: &mut App, expected: AssetEvent<A>) {
    run_app_until(app, |world| {
        world
            .resource_mut::<Messages<AssetEvent<A>>>()
            .drain()
            .any(|event| event == expected)
            .then_some(())
    });
}

/// Updates `app` `updates` times, asserting that `unexpected` is never sent.
pub(crate) fn assert_no_event<A: Asset>(app: &mut App, updates: usize, unexpected: AssetEvent<A>) {
    for _ in 0..updates {
        app.update();
        let mut events = app.world_mut().resource_mut::<Messages<AssetEvent<A>>>();
        assert!(events.drain().all(|event| event != unexpected));
    }
}
