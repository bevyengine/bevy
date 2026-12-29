use crate::{self as bevy_scene, prelude::*, ScenePatch, ScenePlugin};
use bevy_app::{App, TaskPoolPlugin};
use bevy_asset::{
    io::{
        memory::{Dir, MemoryAssetReader},
        AssetSourceBuilder, AssetSourceId, Reader,
    },
    AssetApp, AssetLoader, AssetPlugin, AssetServer, Assets, Handle, LoadContext,
};
use bevy_ecs::{name::Name, prelude::*};
use bevy_platform::collections::HashMap;
use bevy_reflect::TypePath;
use std::path::Path;

type SceneFn = fn() -> Box<dyn Scene>;

/// Loads scenes that are written in code, so that they can be included by their path.
#[derive(TypePath)]
struct CodeSceneLoader(HashMap<&'static str, SceneFn>);

impl AssetLoader for CodeSceneLoader {
    type Asset = ScenePatch;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(
        &self,
        _reader: &mut dyn Reader,
        _settings: &(),
        load_context: &mut LoadContext<'_>,
    ) -> Result<ScenePatch, std::io::Error> {
        let scene = self.0[load_context.path().to_string().as_str()]();
        Ok(ScenePatch::load_with(load_context, scene))
    }

    fn extensions(&self) -> &[&str] {
        &["scene"]
    }
}

/// Creates an app with the given scenes, and loads all of them.
fn test_app(scenes: &[(&'static str, SceneFn)]) -> (App, Vec<Handle<ScenePatch>>) {
    let mut app = App::new();
    let dir = Dir::default();
    for (path, _) in scenes {
        dir.insert_asset_text(Path::new(path), "");
    }
    app.register_asset_source(
        AssetSourceId::Default,
        AssetSourceBuilder::new(move || Box::new(MemoryAssetReader { root: dir.clone() })),
    )
    .add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .register_asset_loader(CodeSceneLoader(scenes.iter().copied().collect()));
    app.finish();
    app.cleanup();
    let assets = app.world().resource::<AssetServer>().clone();
    let handles = scenes
        .iter()
        .map(|(path, _)| assets.load(*path))
        .collect::<Vec<_>>();
    update(&mut app);
    (app, handles)
}

fn update(app: &mut App) {
    for _ in 0..20 {
        app.update();
        std::thread::sleep(core::time::Duration::from_millis(1));
    }
}

fn children(world: &World, entity: Entity) -> Vec<Entity> {
    world
        .get::<Children>(entity)
        .map(|children| children.to_vec())
        .unwrap_or_default()
}

#[derive(Component, Clone, Default, Debug, PartialEq)]
struct Size {
    x: u32,
    y: u32,
}

#[derive(Component, Clone, Default, Debug, PartialEq)]
struct Marker(u32);

fn base() -> Box<dyn Scene> {
    Box::new(bsn! {
        #Base
        Size { x: 1, y: 10 }
        Children [ Marker(100) ]
    })
}

#[test]
fn related_entities_do_not_share_an_included_scene() {
    let (mut app, _handles) = test_app(&[("base.scene", base)]);
    let world = app.world_mut();
    let entity = world
        .spawn_scene(bsn! {
            :"base.scene"
            Children [ Size { x: 3 } ]
        })
        .unwrap()
        .id();
    assert_eq!(world.get::<Size>(entity), Some(&Size { x: 1, y: 10 }));
    let related = children(world, entity);
    assert_eq!(world.get::<Marker>(related[0]), Some(&Marker(100)));
    assert_eq!(world.get::<Size>(related[1]), Some(&Size { x: 3, y: 0 }));

    let entity = world
        .spawn_scene(bsn! { Children [ :"base.scene" -- Size { x: 3 } ] })
        .unwrap()
        .id();
    let related = children(world, entity);
    assert_eq!(world.get::<Size>(related[0]), Some(&Size { x: 1, y: 10 }));
    assert_eq!(world.get::<Size>(related[1]), Some(&Size { x: 3, y: 0 }));
}

#[test]
fn an_included_scene_does_not_change_after_it_is_resolved() {
    let (mut app, handles) = test_app(&[("base.scene", base)]);
    let world = app.world_mut();
    let assets = world.resource::<AssetServer>();
    let mut patch = ScenePatch::load(assets, bsn! { :"base.scene" Marker(1) });
    patch
        .resolve(assets, world.resource::<Assets<ScenePatch>>())
        .unwrap();
    world
        .resource_mut::<Assets<ScenePatch>>()
        .get_mut(&handles[0])
        .unwrap()
        .resolved = None;
    let entity = patch.spawn(world).unwrap().id();
    assert_eq!(world.get::<Size>(entity), Some(&Size { x: 1, y: 10 }));
    assert_eq!(children(world, entity).len(), 1);

    let error = world
        .spawn_scene(bsn! { :"base.scene" })
        .err()
        .unwrap()
        .to_string();
    assert_eq!(error, "The cached scene base.scene has not been resolved.");
}

fn middle() -> Box<dyn Scene> {
    Box::new(bsn! {
        :"base.scene"
        Size { x: 2 }
        Marker(2)
        Children [ Marker(200) ]
    })
}

#[test]
fn scenes_included_by_an_included_scene_are_applied() {
    let (mut app, _handles) = test_app(&[("base.scene", base), ("middle.scene", middle)]);
    let world = app.world_mut();
    let entity = world
        .spawn_scene(bsn! {
            :"middle.scene"
            Marker(3)
            Children [ Marker(300) ]
        })
        .unwrap()
        .id();
    assert_eq!(world.get::<Name>(entity).unwrap().as_str(), "Base");
    assert_eq!(world.get::<Size>(entity), Some(&Size { x: 2, y: 10 }));
    assert_eq!(world.get::<Marker>(entity), Some(&Marker(3)));
    let markers = children(world, entity)
        .iter()
        .map(|child| world.get::<Marker>(*child).unwrap().0)
        .collect::<Vec<_>>();
    assert_eq!(markers, [100, 200, 300]);

    let entity = world
        .spawn_scene(bsn! { :"middle.scene" Size { y: 5 } })
        .unwrap()
        .id();
    assert_eq!(world.get::<Size>(entity), Some(&Size { x: 2, y: 5 }));
}
