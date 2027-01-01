use crate::{
    ResolvedSceneRoot, Scene, SceneList, SceneListPatch, ScenePatch, ScenePatchInstance,
    SpawnSceneError,
};
use alloc::sync::Arc;
use bevy_asset::{AssetEvent, AssetServer, Assets, Handle, UntypedAssetLoadFailedEvent};
use bevy_ecs::{
    bundle::BundleScratch, message::MessageCursor, prelude::*, relationship::Relationship,
};
use bevy_platform::collections::HashMap;
use tracing::error;

/// Adds scene spawning functionality to [`World`].
pub trait WorldSceneExt {
    /// Spawns the given [`Scene`] immediately. This will resolve the Scene (using [`Scene::resolve`]). If that fails (for example, if there are dependencies that have not been
    /// loaded yet), it will return a [`SpawnSceneError`]. If resolving the [`Scene`] is successful, the scene will be spawned.
    ///
    /// If resolving and spawning is successful, it will return a new [`EntityWorldMut`] containing the full contents of the spawned scene.
    ///
    /// See [`Scene`] for the features of the scene system (and how to use it).
    ///
    /// If your scene has a dependency that might not be loaded yet (for example, it includes a `.bsn` asset file), consider using [`World::queue_spawn_scene`].
    /// Note that the `.bsn` file format is not yet released.
    ///
    /// ```
    /// # use bevy_app::App;
    /// # use bevy_scene::{prelude::*, ScenePlugin};
    /// # use bevy_ecs::prelude::*;
    /// # use bevy_asset::AssetPlugin;
    /// # use bevy_app::TaskPoolPlugin;
    /// # let mut app = App::new();
    /// # app.add_plugins((
    /// #     TaskPoolPlugin::default(),
    /// #     AssetPlugin::default(),
    /// #     ScenePlugin::default(),
    /// # ));
    /// # let world = app.world_mut();
    /// #[derive(Component, Default, Clone)]
    /// struct Score(usize);
    ///
    /// #[derive(Component, Default, Clone)]
    /// struct Sword;
    ///
    /// #[derive(Component, Default, Clone)]
    /// struct Shield;
    ///
    /// world.spawn_scene(bsn! {
    ///     #Player
    ///     Score(0)
    ///     Children [
    ///         Sword,
    ///         Shield,
    ///     ]
    /// }).unwrap();
    /// ```
    fn spawn_scene<S: Scene>(&mut self, scene: S) -> Result<EntityWorldMut<'_>, SpawnSceneError>;

    /// Queues the `scene` to be spawned. This will evaluate the `scene`'s dependencies (via [`Scene::register_dependencies`]) and queue it to be resolved and spawned
    /// after all of the dependencies have been loaded. If a [`SpawnSceneError`] occurs, it will be logged as an error.
    ///
    /// If the dependencies are already loaded (or there are no dependencies), then the scene will be spawned this frame.
    ///
    /// See [`Scene`] for the features of the scene system (and how to use it).
    ///
    /// ```
    /// # use bevy_app::App;
    /// # use bevy_scene::{prelude::*, ScenePlugin};
    /// # use bevy_ecs::prelude::*;
    /// # use bevy_asset::AssetPlugin;
    /// # use bevy_app::TaskPoolPlugin;
    /// # let mut app = App::new();
    /// # app.add_plugins((
    /// #     TaskPoolPlugin::default(),
    /// #     AssetPlugin::default(),
    /// #     ScenePlugin::default(),
    /// # ));
    /// # let world = app.world_mut();
    /// #[derive(Component, Default, Clone)]
    /// struct Score(usize);
    ///
    /// #[derive(Component, Default, Clone)]
    /// struct Sword;
    ///
    /// #[derive(Component, Default, Clone)]
    /// struct Shield;
    ///
    /// // This scene includes the "player.bsn" asset (note that the `.bsn` file format is not yet released). It will be spawned on the frame that "player.bsn"
    /// // is fully loaded.
    /// world.queue_spawn_scene(bsn! {
    ///     :"player.bsn"
    ///     #Player
    ///     Score(0)
    ///     Children [
    ///         Sword,
    ///         Shield,
    ///     ]
    /// });
    /// ```
    fn queue_spawn_scene<S: Scene>(&mut self, scene: S) -> EntityWorldMut<'_>;

    /// Spawns the given [`SceneList`] immediately. This will resolve the scene list (using [`SceneList::resolve_list`]). If that fails (for example, if there are dependencies that have not been
    /// loaded yet), it will return a [`SpawnSceneError`]. If resolving the [`SceneList`] is successful, the scene list will be spawned.
    ///
    /// If resolving and spawning is successful, it will return a [`Vec<Entity>`] containing each entity described in the [`SceneList`].
    ///
    /// See [`Scene`] for the features of the scene system (and how to use it).
    ///
    /// If your scene list has a dependency that might not be loaded yet (for example, it includes a `.bsn` asset file), consider using [`World::queue_spawn_scene_list`].
    /// Note that the `.bsn` file format is not yet released.
    ///
    /// ```
    /// # use bevy_app::App;
    /// # use bevy_scene::{prelude::*, ScenePlugin};
    /// # use bevy_ecs::prelude::*;
    /// # use bevy_asset::AssetPlugin;
    /// # use bevy_app::TaskPoolPlugin;
    /// # let mut app = App::new();
    /// # app.add_plugins((
    /// #     TaskPoolPlugin::default(),
    /// #     AssetPlugin::default(),
    /// #     ScenePlugin::default(),
    /// # ));
    /// # let world = app.world_mut();
    /// #[derive(Component, Default, Clone)]
    /// enum Team {
    ///     #[default]
    ///     Red,
    ///     Blue,
    /// }
    ///
    /// world.spawn_scene_list(bsn_list! {
    ///     #Player1
    ///     Team::Red
    ///     --
    ///     #Player2
    ///     Team::Blue
    /// }).unwrap();
    /// ```
    // PERF: ideally this is an iterator
    fn spawn_scene_list<L: SceneList>(&mut self, scenes: L)
        -> Result<Vec<Entity>, SpawnSceneError>;

    /// Queues the `scene_list` to be spawned. This will evaluate the `scene_list`'s dependencies (via [`Scene::register_dependencies`]) and queue it to be resolved
    /// and spawned after all of the dependencies have been loaded. If a [`SpawnSceneError`] occurs, it will be logged as an error.
    ///
    /// If the dependencies are already loaded (or there are no dependencies), then the scene list will be spawned this frame.
    /// ```
    /// # use bevy_app::App;
    /// # use bevy_scene::{prelude::*, ScenePlugin};
    /// # use bevy_ecs::prelude::*;
    /// # use bevy_asset::AssetPlugin;
    /// # use bevy_app::TaskPoolPlugin;
    /// # let mut app = App::new();
    /// # app.add_plugins((
    /// #     TaskPoolPlugin::default(),
    /// #     AssetPlugin::default(),
    /// #     ScenePlugin::default(),
    /// # ));
    /// # let world = app.world_mut();
    /// #[derive(Component, Default, Clone)]
    /// enum Team {
    ///     #[default]
    ///     Red,
    ///     Blue,
    /// }
    /// // This scene list includes the "player.bsn" asset (note that the `.bsn` file format is not yet released). It will be spawned on the frame that "player.bsn"
    /// // is loaded.
    /// world.queue_spawn_scene_list(bsn_list! {
    ///     :"player.bsn"
    ///     #Player1
    ///     Team::Red
    ///     --
    ///     :"player.bsn"
    ///     #Player2
    ///     Team::Blue
    /// });
    /// ```
    fn queue_spawn_scene_list<L: SceneList>(&mut self, scenes: L);
}

impl WorldSceneExt for World {
    fn spawn_scene<S: Scene>(&mut self, scene: S) -> Result<EntityWorldMut<'_>, SpawnSceneError> {
        let assets = self.resource::<AssetServer>();
        let mut patch = ScenePatch::load(assets, scene);
        patch.resolve(assets, self.resource::<Assets<ScenePatch>>())?;
        patch.spawn(self)
    }

    fn queue_spawn_scene<S: Scene>(&mut self, scene: S) -> EntityWorldMut<'_> {
        let assets = self.resource::<AssetServer>();
        let patch = ScenePatch::load(assets, scene);
        let handle = assets.add(patch);
        let mut entity = self.spawn_empty();
        let id = entity.id();
        entity
            .resource_mut::<QueuedScenes>()
            .new_scene_entities
            .push((id, handle));
        entity
    }

    fn spawn_scene_list<L: SceneList>(
        &mut self,
        scenes: L,
    ) -> Result<Vec<Entity>, SpawnSceneError> {
        let assets = self.resource::<AssetServer>();
        let mut patch = SceneListPatch::load(assets, scenes);
        patch.resolve(assets, self.resource::<Assets<ScenePatch>>())?;
        patch.spawn(self)
    }

    fn queue_spawn_scene_list<L: SceneList>(&mut self, scenes: L) {
        let assets = self.resource::<AssetServer>();
        let patch = SceneListPatch::load(assets, scenes);
        let handle = assets.add(patch);
        self.resource_mut::<QueuedScenes>()
            .scene_list_spawns
            .push(handle);
    }
}

/// Adds scene spawning functionality to [`Commands`].
pub trait CommandsSceneExt {
    /// Spawns the given [`Scene`] as soon as [`Commands`] are applied. This will resolve the Scene (using [`Scene::resolve`]). If that fails (for example, if there are dependencies that have not been
    /// loaded yet), it will log a [`SpawnSceneError`] as an error. If resolving the [`Scene`] is successful, the scene will be spawned.
    ///
    /// This is essentially a [`Command`] that runs [`World::spawn_scene`].
    ///
    /// See [`Scene`] for the features of the scene system (and how to use it).
    ///
    /// If your scene has a dependency that might not be loaded yet (for example, it includes a `.bsn` asset file), consider using [`Commands::queue_spawn_scene`].
    /// Note that the `.bsn` file format is not yet released.
    ///
    /// ```
    /// # use bevy_scene::prelude::*;
    /// # use bevy_ecs::prelude::*;
    /// # let mut world = World::new();
    /// # let mut commands = world.commands();
    /// #[derive(Component, Default, Clone)]
    /// struct Score(usize);
    ///
    /// #[derive(Component, Default, Clone)]
    /// struct Sword;
    ///
    /// #[derive(Component, Default, Clone)]
    /// struct Shield;
    ///
    /// commands.spawn_scene(bsn! {
    ///     #Player
    ///     Score(0)
    ///     Children [
    ///         Sword,
    ///         Shield,
    ///     ]
    /// });
    /// ```
    fn spawn_scene<S: Scene>(&mut self, scene: S) -> EntityCommands<'_>;

    /// Queues the `scene` to be spawned. This will evaluate the `scene`'s dependencies (via [`Scene::register_dependencies`]) and queue it to be resolved and spawned
    /// after all of the dependencies have been loaded. If a [`SpawnSceneError`] occurs, it will be logged as an error.
    ///
    /// If the dependencies are already loaded (or there are no dependencies), then the scene will be spawned this frame.
    ///
    /// See [`Scene`] for the features of the scene system (and how to use it).
    ///
    /// ```
    /// # use bevy_scene::prelude::*;
    /// # use bevy_ecs::prelude::*;
    /// # let mut world = World::new();
    /// # let mut commands = world.commands();
    /// #[derive(Component, Default, Clone)]
    /// struct Score(usize);
    ///
    /// #[derive(Component, Default, Clone)]
    /// struct Sword;
    ///
    /// #[derive(Component, Default, Clone)]
    /// struct Shield;
    ///
    /// // This scene includes the "player.bsn" asset (note that the `.bsn` file format is not yet released). It will be spawned on the frame that "player.bsn"
    /// // is fully loaded.
    /// commands.queue_spawn_scene(bsn! {
    ///     :"player.bsn"
    ///     #Player
    ///     Score(0)
    ///     Children [
    ///         Sword,
    ///         Shield,
    ///     ]
    /// });
    /// ```
    fn queue_spawn_scene<S: Scene>(&mut self, scene: S) -> EntityCommands<'_>;

    /// Spawns the given [`SceneList`] as soon as [`Commands`] are applied. This will resolve the scene list (using [`SceneList::resolve_list`]). If that fails (for example, if there are dependencies that have not been
    /// loaded yet), it will log a [`SpawnSceneError`] as an error. If resolving the [`Scene`] is successful, the scene list will be spawned.
    ///
    /// This is essentially a [`Command`] that performs [`World::spawn_scene_list`].
    ///
    /// See [`Scene`] for the features of the scene system (and how to use it).
    ///
    /// If your scene list has a dependency that might not be loaded yet (for example, it includes a `.bsn` asset file), consider using [`Commands::queue_spawn_scene_list`].
    ///
    /// ```
    /// # use bevy_scene::prelude::*;
    /// # use bevy_ecs::prelude::*;
    /// # let mut world = World::new();
    /// # let mut commands = world.commands();
    /// #[derive(Component, Default, Clone)]
    /// enum Team {
    ///     #[default]
    ///     Red,
    ///     Blue,
    /// }
    ///
    /// // Note that the .bsn file format is not yet released.
    /// commands.spawn_scene_list(bsn_list! {
    ///     :"player.bsn"
    ///     #Player1
    ///     Team::Red
    ///     --
    ///     :"player.bsn"
    ///     #Player2
    ///     Team::Blue
    /// });
    /// ```
    fn spawn_scene_list<L: SceneList>(&mut self, scenes: L);

    /// Queues the `scene_list` to be spawned. This will evaluate the `scene_list`'s dependencies (via [`Scene::register_dependencies`]) and queue it to be resolved
    /// and spawned after all of the dependencies have been loaded. If a [`SpawnSceneError`] occurs, it will be logged as an error.
    ///
    /// If the dependencies are already loaded (or there are no dependencies), then the scene will be spawned this frame.
    ///
    /// ```
    /// # use bevy_scene::prelude::*;
    /// # use bevy_ecs::prelude::*;
    /// # let mut world = World::new();
    /// # let mut commands = world.commands();
    /// #[derive(Component, Default, Clone)]
    /// enum Team {
    ///     #[default]
    ///     Red,
    ///     Blue,
    /// }
    ///
    /// // This scene list includes the "player.bsn" asset (note that the `.bsn` file format is not yet released). It will be spawned on the frame that "player.bsn"
    /// // is loaded.
    /// commands.queue_spawn_scene_list(bsn_list! {
    ///     :"player.bsn"
    ///     #Player1
    ///     Team::Red
    ///     --
    ///     :"player.bsn"
    ///     #Player2
    ///     Team::Blue
    /// });
    /// ```
    fn queue_spawn_scene_list<L: SceneList>(&mut self, scenes: L);
}

impl<'w, 's> CommandsSceneExt for Commands<'w, 's> {
    fn spawn_scene<S: Scene>(&mut self, scene: S) -> EntityCommands<'_> {
        let mut entity_commands = self.spawn_empty();
        let id = entity_commands.id();
        entity_commands.commands().queue(move |world: &mut World| {
            if let Ok(mut entity) = world.get_entity_mut(id)
                && let Err(err) = entity.apply_scene(scene)
            {
                error!("{err}");
            }
        });
        entity_commands
    }

    fn queue_spawn_scene<S: Scene>(&mut self, scene: S) -> EntityCommands<'_> {
        let mut entity_commands = self.spawn_empty();
        let id = entity_commands.id();
        entity_commands.commands().queue(move |world: &mut World| {
            if let Ok(mut entity) = world.get_entity_mut(id) {
                entity.queue_apply_scene(scene);
            }
        });
        entity_commands
    }

    fn spawn_scene_list<L: SceneList>(&mut self, scenes: L) {
        self.queue(move |world: &mut World| {
            if let Err(err) = world.spawn_scene_list(scenes) {
                error!("{err}");
            }
        });
    }

    fn queue_spawn_scene_list<L: SceneList>(&mut self, scenes: L) {
        self.queue(move |world: &mut World| {
            world.queue_spawn_scene_list(scenes);
        });
    }
}

/// Adds scene functionality to [`EntityWorldMut`].
pub trait EntityWorldMutSceneExt {
    /// Spawns a [`SceneList`], where each entity is related to the current entity using [`RelationshipTarget::Relationship`].
    ///
    /// This will evaluate the `scene_list`'s dependencies (via [`SceneList::register_dependencies`]) and queue it to be resolved
    /// and spawned after all of the dependencies have been loaded. If a [`SpawnSceneError`] occurs, it will be logged as an error.
    ///
    /// If the dependencies are already loaded (or there are no dependencies), then the scene list will be spawned this frame.
    ///
    /// ```
    /// # use bevy_app::App;
    /// # use bevy_scene::{prelude::*, ScenePlugin};
    /// # use bevy_ecs::prelude::*;
    /// # use bevy_asset::AssetPlugin;
    /// # use bevy_app::TaskPoolPlugin;
    /// # let mut app = App::new();
    /// # app.add_plugins((
    /// #     TaskPoolPlugin::default(),
    /// #     AssetPlugin::default(),
    /// #     ScenePlugin::default(),
    /// # ));
    /// # let world = app.world_mut();
    /// #[derive(Component, Default, Clone)]
    /// enum Team {
    ///     #[default]
    ///     Red,
    ///     Blue,
    /// }
    ///
    /// world.spawn_empty().queue_spawn_related_scenes::<Children>(bsn_list! {
    ///     #Player1
    ///     Team::Red
    ///     --
    ///     #Player2
    ///     Team::Blue
    /// });
    /// ```
    fn queue_spawn_related_scenes<T: RelationshipTarget>(self, scenes: impl SceneList) -> Self;

    /// Spawns a [`SceneList`], where each entity is related to the current entity using [`RelationshipTarget::Relationship`]. This will resolve the scene list (using [`SceneList::resolve_list`]). If that fails (for example, if there are dependencies that have not been
    /// loaded yet), it will log a [`SpawnSceneError`] as an error. If resolving the [`SceneList`] is successful, the scene list will be spawned.
    ///
    /// See [`Scene`] for the features of the scene system (and how to use it).
    ///
    /// If your scene list has a dependency that might not be loaded yet (for example, it includes a `.bsn` asset file), consider using [`EntityWorldMutSceneExt::queue_spawn_related_scenes`].
    /// Note that the `.bsn` file format is not yet released.
    fn spawn_related_scenes<T: RelationshipTarget>(
        &mut self,
        scenes: impl SceneList,
    ) -> Result<(), SpawnSceneError>;

    /// Applies the given [`Scene`] to the current entity immediately. This will resolve the Scene (using [`Scene::resolve`]). If that fails (for example, if there are dependencies that have not been
    /// loaded yet), it will return a [`SpawnSceneError`]. If resolving the [`Scene`] is successful, the scene will be spawned.
    ///
    /// When a scene is resolved, it will replace and orphan the current entity's children.
    ///
    /// If resolving and spawning is successful, the entity will contain the full contents of the spawned scene.
    ///
    /// This will write directly on top of any existing components on the entity. [`Scene`] is generally used as a spawning mechanism, so for most things, prefer using [`World::spawn_scene`].
    ///
    /// See [`Scene`] for the features of the scene system (and how to use it).
    ///
    /// If your scene has a dependency that might not be loaded yet (for example, it includes a `.bsn` asset file), consider using [`EntityWorldMutSceneExt::queue_apply_scene`].
    /// Note that the .bsn file format is not yet released.
    fn apply_scene<S: Scene>(&mut self, scene: S) -> Result<(), SpawnSceneError>;

    /// Queues the `scene` to be applied. This will evaluate the `scene`'s dependencies (via [`Scene::register_dependencies`]) and queue it to be resolved and spawned
    /// after all of the dependencies have been loaded. If a [`SpawnSceneError`] occurs, it will be logged as an error.
    ///
    /// See [`EntityWorldMutSceneExt::apply_scene`] for more information on what happens when a scene is resolved.
    ///
    /// If the dependencies are already loaded (or there are no dependencies), then the scene will be spawned this frame.
    /// This will write directly on top of any existing components on the entity. [`Scene`] is generally used as a spawning mechanism, so for most things, prefer using [`World::queue_spawn_scene`].
    ///
    /// See [`Scene`] for the features of the scene system (and how to use it).
    fn queue_apply_scene<S: Scene>(&mut self, scene: S);
}

impl EntityWorldMutSceneExt for EntityWorldMut<'_> {
    fn queue_spawn_related_scenes<T: RelationshipTarget>(mut self, scenes: impl SceneList) -> Self {
        let assets = self.resource::<AssetServer>();
        let patch = SceneListPatch::load(assets, scenes);
        let handle = assets.add(patch);
        let entity = self.id();
        self.resource_mut::<QueuedScenes>()
            .related_scene_list_spawns
            .push((
                RelatedSceneListSpawn {
                    entity,
                    insert: |entity, target| {
                        entity.insert(
                            <<T as RelationshipTarget>::Relationship as Relationship>::from(target),
                        );
                    },
                },
                handle,
            ));
        self
    }

    fn spawn_related_scenes<T: RelationshipTarget>(
        &mut self,
        scenes: impl SceneList,
    ) -> Result<(), SpawnSceneError> {
        let assets = self.resource::<AssetServer>();
        let mut patch = SceneListPatch::load(assets, scenes);
        patch.resolve(assets, self.resource::<Assets<ScenePatch>>())?;
        let target_entity = self.id();
        self.world_scope(|world| -> Result<(), SpawnSceneError> {
            let entities = patch.spawn(world)?;
            for entity in entities.iter() {
                world.entity_mut(*entity).insert(
                    <<T as RelationshipTarget>::Relationship as Relationship>::from(target_entity),
                );
            }
            Ok(())
        })
    }

    fn apply_scene<S: Scene>(&mut self, scene: S) -> Result<(), SpawnSceneError> {
        let assets = self.resource::<AssetServer>();
        let mut patch = ScenePatch::load(assets, scene);
        patch.resolve(assets, self.resource::<Assets<ScenePatch>>())?;
        patch.apply(self)
    }

    fn queue_apply_scene<S: Scene>(&mut self, scene: S) {
        let assets = self.resource::<AssetServer>();
        let patch = ScenePatch::load(assets, scene);
        let handle = assets.add(patch);
        let id = self.id();
        self.resource_mut::<QueuedScenes>()
            .new_scene_entities
            .push((id, handle));
    }
}

/// Adds scene functionality to [`EntityWorldMut`].
pub trait EntityCommandsSceneExt {
    /// Spawns a [`SceneList`], where each entity is related to the current entity using [`RelationshipTarget::Relationship`].
    ///
    /// This will evaluate the `scene_list`'s dependencies (via [`SceneList::register_dependencies`]) and queue it to be resolved
    /// and spawned after all of the dependencies have been loaded. If a [`SpawnSceneError`] occurs, it will be logged as an error.
    ///
    /// If the dependencies are already loaded (or there are no dependencies), then the scene list will be spawned this frame.
    ///
    /// ```
    /// # use bevy_app::App;
    /// # use bevy_scene::prelude::*;
    /// # use bevy_ecs::prelude::*;
    /// # use bevy_asset::AssetPlugin;
    /// # use bevy_app::TaskPoolPlugin;
    /// # let mut app = App::new();
    /// # let mut commands = app.world_mut().commands();
    /// #[derive(Component, Default, Clone)]
    /// enum Team {
    ///     #[default]
    ///     Red,
    ///     Blue,
    /// }
    ///
    /// commands.spawn_empty().queue_spawn_related_scenes::<Children>(bsn_list! {
    ///     #Player1
    ///     Team::Red
    ///     --
    ///     #Player2
    ///     Team::Blue
    /// });
    /// ```
    fn queue_spawn_related_scenes<T: RelationshipTarget>(
        &mut self,
        scenes: impl SceneList,
    ) -> &mut Self;

    /// Spawns a [`SceneList`], where each entity is related to the current entity using [`RelationshipTarget::Relationship`]. This will resolve the scene list (using [`SceneList::resolve_list`]). If that fails (for example, if there are dependencies that have not been
    /// loaded yet), it will log a [`SpawnSceneError`] as an error. If resolving the [`SceneList`] is successful, the scene list will be spawned.
    ///
    /// See [`Scene`] for the features of the scene system (and how to use it).
    ///
    /// If your scene list has a dependency that might not be loaded yet (for example, it includes a `.bsn` asset file), consider using [`EntityCommandsSceneExt::queue_spawn_related_scenes`].
    /// Note that the `.bsn` file format is not yet released.
    fn spawn_related_scenes<T: RelationshipTarget>(&mut self, scenes: impl SceneList) -> &mut Self;

    /// Applies the given [`Scene`] to the current entity as soon as [`Commands`] are applied. This will resolve the Scene (using [`Scene::resolve`]). If that fails (for example, if there are dependencies that have not been
    /// loaded yet), it will log a [`SpawnSceneError`] as an error. If resolving the [`Scene`] is successful, the scene will be spawned.
    ///
    /// If resolving and spawning is successful, the entity will contain the full contents of the spawned scene.
    ///
    /// This will write directly on top of any existing components on the entity. [`Scene`] is generally used as a spawning mechanism, so for most things, prefer using [`Commands::spawn_scene`].
    ///
    /// See [`Scene`] for the features of the scene system (and how to use it).
    ///
    /// If your scene has a dependency that might not be loaded yet (for example, it includes a `.bsn` asset file), consider using [`Commands::spawn_scene`].
    /// Note that the .bsn file format is not yet released.
    fn apply_scene<S: Scene>(&mut self, scene: S) -> &mut Self;

    /// Queues the `scene` to be applied. This will evaluate the `scene`'s dependencies (via [`Scene::register_dependencies`]) and queue it to be resolved and spawned
    /// after all of the dependencies have been loaded. If a [`SpawnSceneError`] occurs, it will be logged as an error.
    ///
    /// If the dependencies are already loaded (or there are no dependencies), then the scene will be spawned this frame.
    /// This will write directly on top of any existing components on the entity. [`Scene`] is generally used as a spawning mechanism, so for most things, prefer using [`Commands::queue_spawn_scene`].
    ///
    /// See [`Scene`] for the features of the scene system (and how to use it).
    fn queue_apply_scene<S: Scene>(&mut self, scene: S) -> &mut Self;
}

impl EntityCommandsSceneExt for EntityCommands<'_> {
    fn queue_spawn_related_scenes<T: RelationshipTarget>(
        &mut self,
        scenes: impl SceneList,
    ) -> &mut Self {
        self.queue(move |entity: EntityWorldMut| {
            entity.queue_spawn_related_scenes::<T>(scenes);
        });
        self
    }

    fn spawn_related_scenes<T: RelationshipTarget>(&mut self, scenes: impl SceneList) -> &mut Self {
        self.queue(move |mut entity: EntityWorldMut| entity.spawn_related_scenes::<T>(scenes));
        self
    }

    fn apply_scene<S: Scene>(&mut self, scene: S) -> &mut Self {
        self.queue(move |mut entity: EntityWorldMut| entity.apply_scene(scene));
        self
    }

    fn queue_apply_scene<S: Scene>(&mut self, scene: S) -> &mut Self {
        self.queue(move |mut entity: EntityWorldMut| entity.queue_apply_scene(scene));
        self
    }
}

/// A [`System`] that resolves [`ScenePatch`] and [`SceneListPatch`] assets whose dependencies have been fully loaded.
pub fn resolve_scene_patches(
    mut events: MessageReader<AssetEvent<ScenePatch>>,
    mut list_events: MessageReader<AssetEvent<SceneListPatch>>,
    assets: Res<AssetServer>,
    mut patches: ResMut<Assets<ScenePatch>>,
    mut list_patches: ResMut<Assets<SceneListPatch>>,
    mut waiting: ResMut<WaitingScenes>,
) {
    for event in events.read() {
        match *event {
            AssetEvent::LoadedWithDependencies { id } => {
                if let Some(scene) = patches.get_mut(id).and_then(|mut p| p.scene.take()) {
                    match ResolvedSceneRoot::resolve(scene, &assets, &patches) {
                        Ok(resolved) => {
                            let mut patch = patches.get_mut(id).unwrap();
                            patch.resolved = Some(Arc::new(resolved));
                        }
                        Err(err) => {
                            error!("Failed to resolve scene {id}: {err}");
                        }
                    }
                }
            }
            AssetEvent::Removed { id } => {
                if let Some(waiting_entities) = waiting.scene_entities.remove(&id)
                    && !waiting_entities.is_empty()
                {
                    error!(
                        "Failed to spawn entities waiting for scene {id:?} because it was removed: {waiting_entities:?}"
                    );
                }
            }
            _ => {}
        }
    }
    for event in list_events.read() {
        match *event {
            AssetEvent::LoadedWithDependencies { id } => {
                if let Some(mut list_patch) = list_patches.get_mut(id)
                    && let Err(err) = list_patch.resolve(&assets, &patches)
                {
                    error!("Failed to resolve scene list {id}: {err}");
                }
            }
            AssetEvent::Removed { id } => {
                if let Some(waiting_scene_lists) = waiting.scene_list_spawns.remove(&id)
                    && waiting_scene_lists > 0
                {
                    error!(
                        "Failed to spawn scene list {id:?} {waiting_scene_lists} times because it was removed."
                    );
                }

                if let Some(waiting_related) = waiting.related_list_entities.remove(&id)
                    && !waiting_related.is_empty()
                {
                    let waiting_entities =
                        waiting_related.iter().map(|r| r.entity).collect::<Vec<_>>();
                    error!(
                        "Failed to spawn related entities for scene list {id:?} because it was removed: {waiting_entities:?}"
                    );
                }
            }
            _ => {}
        }
    }
}

/// A [`Resource`] that tracks entities / scenes that have been queued to spawn.
#[derive(Resource, Default)]
pub struct QueuedScenes {
    new_scene_entities: Vec<(Entity, Handle<ScenePatch>)>,
    related_scene_list_spawns: Vec<(RelatedSceneListSpawn, Handle<SceneListPatch>)>,
    scene_list_spawns: Vec<Handle<SceneListPatch>>,
}

/// A [`Resource`] that tracks entities / scenes that are waiting for an asset to load
#[derive(Resource, Default)]
pub struct WaitingScenes {
    scene_entities: HashMap<Handle<ScenePatch>, Vec<Entity>>,
    related_list_entities: HashMap<Handle<SceneListPatch>, Vec<RelatedSceneListSpawn>>,
    scene_list_spawns: HashMap<Handle<SceneListPatch>, usize>,
}

pub(crate) struct RelatedSceneListSpawn {
    entity: Entity,
    insert: fn(&mut EntityWorldMut, target: Entity),
}

impl RelatedSceneListSpawn {
    fn spawn(&self, list: &SceneListPatch, world: &mut World) -> Result<(), SpawnSceneError> {
        if world.get_entity(self.entity).is_ok() {
            list.spawn_with(world, |entity| (self.insert)(entity, self.entity))?;
        }
        Ok(())
    }
}

pub(crate) fn discard_failed_scene_lists(
    assets: Res<AssetServer>,
    mut waiting: ResMut<WaitingScenes>,
    mut list_events: MessageReader<AssetEvent<SceneListPatch>>,
    mut failures: MessageReader<UntypedAssetLoadFailedEvent>,
) {
    if waiting.scene_list_spawns.is_empty() && waiting.related_list_entities.is_empty() {
        list_events.clear();
        failures.clear();
        return;
    }

    let failed = |id| assets.recursive_dependency_load_state(id).is_failed();
    let log_failed_list = |id: bevy_asset::AssetId<SceneListPatch>, count: usize| {
        if count > 0 {
            error!(
                "Failed to spawn scene list {id:?} {count} times because a dependency failed to load."
            );
        }
    };
    let log_failed_related = |id: bevy_asset::AssetId<SceneListPatch>,
                              related: &[RelatedSceneListSpawn]| {
        if !related.is_empty() {
            let waiting_entities = related.iter().map(|r| r.entity).collect::<Vec<_>>();
            error!(
                    "Failed to spawn related entities for scene list {id:?} because a dependency failed to load: {waiting_entities:?}"
                );
        }
    };
    if !failures.is_empty() {
        // Only the failing dependency sends a failure event, even when several lists depend on it.
        failures.clear();
        list_events.clear();
        waiting.scene_list_spawns.retain(|handle, count| {
            if failed(handle.id()) {
                log_failed_list(handle.id(), *count);
                false
            } else {
                true
            }
        });
        waiting.related_list_entities.retain(|handle, related| {
            if failed(handle.id()) {
                log_failed_related(handle.id(), related);
                false
            } else {
                true
            }
        });
    } else {
        // A newly added list can inherit an earlier failure without another failure event.
        for event in list_events.read() {
            if let AssetEvent::Added { id } = event
                && (waiting.scene_list_spawns.contains_key(id)
                    || waiting.related_list_entities.contains_key(id))
                && failed(*id)
            {
                if let Some(count) = waiting.scene_list_spawns.remove(id) {
                    log_failed_list(*id, count);
                }
                if let Some(related) = waiting.related_list_entities.remove(id) {
                    log_failed_related(*id, &related);
                }
            }
        }
    }
}

/// An [`Observer`] system that queues newly added [`ScenePatchInstance`] entities.
pub fn on_add_scene_patch_instance(
    add: On<Add<ScenePatchInstance>>,
    mut queued_scenes: ResMut<QueuedScenes>,
    instances: Query<&ScenePatchInstance>,
) {
    if let Ok(instance) = instances.get(add.entity) {
        queued_scenes
            .new_scene_entities
            .push((add.entity, instance.0.clone()));
    }
}

/// A system that spawns queued scenes when they are loaded.
pub fn spawn_queued(
    world: &mut World,
    scene_patch_instances: &mut QueryState<&ScenePatchInstance>,
    mut queued: Local<QueuedScenes>,
    mut bundle_scratch: Local<BundleScratch>,
    mut reader: Local<MessageCursor<AssetEvent<ScenePatch>>>,
    mut list_reader: Local<MessageCursor<AssetEvent<SceneListPatch>>>,
) {
    world.resource_scope(|world, mut list_patches: Mut<Assets<SceneListPatch>>| {
        world.resource_scope(|world, mut waiting: Mut<WaitingScenes>| {
            world.resource_scope(|world, events: Mut<Messages<AssetEvent<ScenePatch>>>| {
                for event in reader.read(&events) {
                    let patches = world.resource::<Assets<ScenePatch>>();
                    if let AssetEvent::LoadedWithDependencies { id } = event
                        && let Some(resolved) = patches.get(*id).and_then(|p| p.resolved.clone())
                        && let Some(entities) = waiting.scene_entities.remove(id)
                    {
                        for entity in entities {
                            if let Ok(mut entity_mut) = world.get_entity_mut(entity)
                                && let Err(err) =
                                    resolved.apply(&mut entity_mut, &mut bundle_scratch)
                            {
                                error!(
                                    "Failed to apply scene (id: {}) to entity {entity}: {}",
                                    id, err
                                );
                            }
                        }
                    }
                }
            });
            world.resource_scope(
                |world, list_events: Mut<Messages<AssetEvent<SceneListPatch>>>| {
                    for event in list_reader.read(&list_events) {
                        if let AssetEvent::LoadedWithDependencies { id } = event
                            && let Some(list_patch) = list_patches.get_mut(*id)
                        {
                            if let Some(scene_list_spawns) =
                                waiting.related_list_entities.remove(id)
                            {
                                for scene_list_spawn in scene_list_spawns {
                                    if let Err(err) = scene_list_spawn.spawn(&list_patch, world) {
                                        error!("Failed to spawn scene list (id: {id}): {err}");
                                    }
                                }
                            }

                            if let Some(waiting_list_spawns) = waiting.scene_list_spawns.remove(id)
                            {
                                for _ in 0..waiting_list_spawns {
                                    let result = list_patch.spawn(world);
                                    if let Err(err) = result {
                                        error!("Failed to spawn scene list (id: {id}): {err}");
                                    }
                                }
                            }
                        }
                    }
                },
            );

            loop {
                core::mem::swap(&mut *world.resource_mut::<QueuedScenes>(), &mut queued);
                if queued.is_empty() {
                    break;
                }
                queued.spawn_queued(
                    world,
                    &mut waiting,
                    scene_patch_instances,
                    &mut bundle_scratch,
                    &list_patches,
                );
            }
        });
    });
}

impl QueuedScenes {
    fn is_empty(&self) -> bool {
        self.new_scene_entities.is_empty()
            && self.related_scene_list_spawns.is_empty()
            && self.scene_list_spawns.is_empty()
    }

    fn spawn_queued(
        &mut self,
        world: &mut World,
        waiting_scenes: &mut WaitingScenes,
        scene_patch_instances: &mut QueryState<&ScenePatchInstance>,
        bundle_scratch: &mut BundleScratch,
        list_patches: &Assets<SceneListPatch>,
    ) {
        for (entity, handle) in core::mem::take(&mut self.new_scene_entities) {
            let patches = world.resource::<Assets<ScenePatch>>();
            if let Some(resolved) = patches.get(&handle).and_then(|p| p.resolved.clone()) {
                let mut entity_mut = world.get_entity_mut(entity).unwrap();
                if let Err(err) = resolved.apply(&mut entity_mut, bundle_scratch) {
                    let scene_patch_instance = scene_patch_instances.get(world, entity).unwrap();
                    let handle = &scene_patch_instance.0;
                    let id = handle.id();
                    let path = handle.path();
                    error!(
                        "Failed to apply scene (id: {id}, path: {path:?}) to \
                                    entity {entity}: {err}",
                    );
                }
            } else {
                let entities = waiting_scenes
                    .scene_entities
                    .entry(handle.clone())
                    .or_default();
                entities.push(entity);
            }
        }

        // Resolution consumes `scene_list` even on error. Keep pending lists in the waiting
        // queue, and let spawning report an error for lists that already failed to resolve.
        let get_list_after_resolution = |handle: &Handle<SceneListPatch>| {
            list_patches
                .get(handle)
                .filter(|patch| patch.scene_list.is_none())
        };

        for (scene_list_spawn, handle) in core::mem::take(&mut self.related_scene_list_spawns) {
            if let Some(list_patch) = get_list_after_resolution(&handle) {
                if let Err(err) = scene_list_spawn.spawn(list_patch, world) {
                    error!(
                        "Failed to spawn scene list (id: {}, path: {:?}): {err}",
                        handle.id(),
                        handle.path()
                    );
                }
            } else {
                let entities = waiting_scenes
                    .related_list_entities
                    .entry(handle)
                    .or_default();
                entities.push(scene_list_spawn);
            }
        }

        for handle in core::mem::take(&mut self.scene_list_spawns) {
            if let Some(list_patch) = get_list_after_resolution(&handle) {
                let result = list_patch.spawn(world);
                if let Err(err) = result {
                    error!(
                        "Failed to spawn scene list (id: {}, path: {:?}): {err}",
                        handle.id(),
                        handle.path()
                    );
                }
            } else {
                let count = waiting_scenes.scene_list_spawns.entry(handle).or_default();
                *count += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{EntityWorldMutSceneExt, WorldSceneExt};
    use crate::{
        self as bevy_scene, bsn, EntityScene, ResolveContext, ResolveSceneError, ResolvedScene,
        Scene, SceneListPatch, ScenePlugin,
    };
    use bevy_app::{App, TaskPoolPlugin};
    use bevy_asset::{AssetPlugin, Assets};
    use bevy_ecs::{name::Name, prelude::*, template::FromTemplate};

    fn test_app() -> App {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ));
        app
    }

    #[derive(Component, Default, FromTemplate)]
    struct SceneChild;

    #[derive(Component)]
    struct PreExistingChild;

    #[test]
    fn queued_scene_list_is_released_after_resolution_fails() {
        struct InvalidScene;

        impl Scene for InvalidScene {
            fn resolve(
                self,
                _: &mut ResolveContext,
                _: &mut ResolvedScene,
            ) -> Result<(), ResolveSceneError> {
                Err(ResolveSceneError::MissingScene)
            }
        }

        let mut app = test_app();
        app.world_mut()
            .queue_spawn_scene_list(EntityScene(InvalidScene));
        app.update();

        let patches = app.world().resource::<Assets<SceneListPatch>>();
        let (_, patch) = patches.iter().next().unwrap();
        assert!(patch.scene_list.is_none() && patch.resolved.is_none());

        // Asset tracking observes the queue dropping its handle on the next update.
        app.update();
        assert!(app.world().resource::<Assets<SceneListPatch>>().is_empty());
    }

    /// Tests that documented behavior of [`EntityWorldMutSceneExt::apply_scene`] is correct.
    #[test]
    fn apply_scene_replaces_and_orphans_children() {
        let mut app = test_app();
        let world = app.world_mut();

        let pre_existing = world.spawn(PreExistingChild).id();
        let root = world.spawn(Name::new("root")).add_child(pre_existing).id();

        assert_eq!(
            world.entity(root).get::<Children>().map(Children::len),
            Some(1)
        );

        let scene = bsn! {
            Children [ #SceneChild SceneChild ]
        };
        world.entity_mut(root).apply_scene(scene).unwrap();

        let children: Vec<Entity> = world
            .entity(root)
            .get::<Children>()
            .map(|c| c.iter().collect())
            .unwrap_or_default();

        // Scene child is spawned and linked.
        assert_eq!(children.len(), 1);
        assert!(world.entity(children[0]).contains::<SceneChild>());

        // Pre-existing child entity still exists, but is no longer listed under root.
        assert!(world.get_entity(pre_existing).is_ok());
        assert!(!children.contains(&pre_existing));
    }
}
