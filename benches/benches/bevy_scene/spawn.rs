use bevy_reflect::TypePath;
use criterion::{criterion_group, BenchmarkId, Criterion};
use glam::Mat4;
use std::{
    path::Path,
    time::{Duration, Instant},
};

use bevy_app::{App, PreUpdate, SpawnScene};
use bevy_asset::{
    asset_value,
    io::{
        memory::{Dir, MemoryAssetReader},
        AssetSourceBuilder, AssetSourceId,
    },
    Asset, AssetApp, AssetEvent, AssetLoader, AssetServer, Assets, Handle,
};
use bevy_ecs::prelude::*;
use bevy_scene::{prelude::*, SceneListPatch, ScenePatch};
use bevy_ui::prelude::*;
use bevy_ui_widgets::Button;

criterion_group!(benches, spawn, queued_scene_list);

fn spawn(c: &mut Criterion) {
    let mut group = c.benchmark_group("spawn");
    group.warm_up_time(Duration::from_millis(500));
    group.measurement_time(Duration::from_secs(4));
    group.bench_function("ui_immediate_function_scene", |b| {
        let mut app = bench_app(|_| {}, |_| {});
        b.iter(move || {
            app.world_mut().spawn_scene(ui()).unwrap();
        });
    });
    group.bench_function("named_entity_reference", |b| {
        let mut app = bench_app(|_| {}, |_| {});
        b.iter(move || {
            app.world_mut().spawn_scene(named_passing()).unwrap();
        });
    });
    group.bench_function("ui_immediate_loaded_scene", |b| {
        let dir = Dir::default();
        let mut app = bench_app(
            |app| {
                in_memory_asset_source(dir.clone(), app);
            },
            |app| {
                app.register_asset_loader(FakeSceneLoader::new(button));
            },
        );

        // Insert an asset that the fake loader can fake read.
        dir.insert_asset_text(Path::new("button.bsn"), "");

        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle = asset_server.load("button.bsn");

        run_app_until(&mut app, || asset_server.is_loaded(&handle));

        let patch = app
            .world()
            .resource::<Assets<ScenePatch>>()
            .get(&handle)
            .unwrap();
        assert!(patch.resolved.is_some());

        b.iter(move || {
            app.world_mut().spawn_scene(ui_loaded_asset()).unwrap();
        });

        drop(handle);
    });
    group.bench_function("ui_raw_bundle_no_scene", |b| {
        let mut app = bench_app(|_| {}, |_| {});

        b.iter(move || {
            app.world_mut().spawn(raw_ui());
        });
    });

    group.bench_function("handle_template_handle", |b| {
        let dir = Dir::default();
        let mut app = bench_app(
            |app| {
                in_memory_asset_source(dir.clone(), app);
            },
            |app| {
                app.init_asset::<EmptyAsset>();
                let assets = app.world().resource::<AssetServer>();
                let handles = (0..10).map(|_| assets.add(EmptyAsset)).collect::<Vec<_>>();
                app.register_asset_loader(FakeSceneLoader::new(move || {
                    asset_handle_scene(handles.clone())
                }));
            },
        );

        dir.insert_asset_text(Path::new("a.bsn"), "");

        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle = asset_server.load::<ScenePatch>("a.bsn");

        run_app_until(&mut app, || asset_server.is_loaded(&handle));

        let world = app.world_mut();
        b.iter(|| {
            for _ in 0..100 {
                world.spawn_scene(bsn! { :"a.bsn" }).unwrap();
            }
        });
    });

    group.bench_function("handle_template_value", |b| {
        let dir = Dir::default();
        let mut app = bench_app(
            |app| {
                in_memory_asset_source(dir.clone(), app);
            },
            |app| {
                app.register_asset_loader(FakeSceneLoader::new(asset_value_scene));
                app.init_asset::<EmptyAsset>();
            },
        );

        dir.insert_asset_text(Path::new("a.bsn"), "");

        let asset_server = app.world().resource::<AssetServer>().clone();
        let handle = asset_server.load::<ScenePatch>("a.bsn");

        run_app_until(&mut app, || asset_server.is_loaded(&handle));

        let world = app.world_mut();
        b.iter(|| {
            for _ in 0..100 {
                world.spawn_scene(bsn! { :"a.bsn" }).unwrap();
            }
        });
    });
    group.finish();
}

fn queued_scene_list(c: &mut Criterion) {
    let mut group = c.benchmark_group("queued_scene_list");
    group.warm_up_time(Duration::from_millis(500));
    group.measurement_time(Duration::from_secs(4));
    for (name, delayed) in [("ready", false), ("delayed", true)] {
        for count in [1, 100, 1_000] {
            group.bench_with_input(BenchmarkId::new(name, count), &count, |b, &count| {
                b.iter_custom(|iters| {
                    (0..iters)
                        .map(|_| measure_queued_lists(count, delayed))
                        .sum()
                });
            });
        }
    }
    group.finish();
}

fn measure_queued_lists(count: usize, delayed: bool) -> Duration {
    let dir = Dir::default();
    dir.insert_asset_text(Path::new("dependency.bsn"), "");
    let mut app = bench_app(
        |app| in_memory_asset_source(dir, app),
        |app| {
            app.preregister_asset_loader::<FakeSceneLoader>(&["bsn"]);
        },
    );
    let register_loader = |app: &mut App| {
        app.register_asset_loader(FakeSceneLoader::new(|| bsn! { Marker }));
    };
    // Initialize the schedules before timing either case.
    app.update();
    let asset_server = app.world().resource::<AssetServer>().clone();
    let dependency = asset_server.load::<ScenePatch>("dependency.bsn");
    if !delayed {
        register_loader(&mut app);
        run_app_until(&mut app, || asset_server.is_loaded(&dependency));
    }
    for _ in 0..count {
        app.world_mut()
            .queue_spawn_scene_list(bsn_list! { :"dependency.bsn" });
    }

    // Install each list patch before the queue is processed. The delayed case keeps its
    // dependency behind the preregistered loader until the queue has run once.
    app.world_mut().run_schedule(PreUpdate);
    assert_eq!(
        app.world().resource::<Assets<SceneListPatch>>().len(),
        count
    );
    if !delayed {
        wait_for_ready_lists(&mut app, count);
    }

    let mut markers = app.world_mut().query_filtered::<Entity, With<Marker>>();
    let first = Instant::now();
    app.world_mut().run_schedule(SpawnScene);
    let mut elapsed = first.elapsed();
    assert_eq!(
        markers.iter(app.world()).count(),
        if delayed { 0 } else { count }
    );

    if delayed {
        register_loader(&mut app);
        wait_for_ready_lists(&mut app, count);
    }
    let second = Instant::now();
    app.world_mut().run_schedule(SpawnScene);
    elapsed += second.elapsed();
    assert_eq!(markers.iter(app.world()).count(), count);
    elapsed
}

fn wait_for_ready_lists(app: &mut App, count: usize) {
    // Pump asset I/O without running the scene schedule that is being timed.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let events = app
            .world()
            .resource::<Messages<AssetEvent<SceneListPatch>>>();
        if events
            .iter_current_update_messages()
            .filter(|event| matches!(event, AssetEvent::LoadedWithDependencies { .. }))
            .count()
            == count
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "scene list dependencies did not load"
        );
        app.world_mut().run_schedule(PreUpdate);
        std::thread::yield_now();
    }
}

#[derive(Component, FromTemplate)]
#[expect(
    unused,
    reason = "this exists to store the Entity for benchmarking #Name references"
)]
struct Reference(Entity);

fn named_passing() -> impl Scene {
    bsn! {
        #Name
        Children [
            #Name0 Reference(#Name) Reference(#Name0)
            --
            #Name1 Reference(#Name) Reference(#Name1)
            --
            #Name2 Reference(#Name) Reference(#Name2)
            --
            #Name3 Reference(#Name) Reference(#Name3)
            --
            #Name4 Reference(#Name) Reference(#Name4)
            --
            #Name5 Reference(#Name) Reference(#Name5)
            --
            #Name6 Reference(#Name) Reference(#Name6)
            --
            #Name7 Reference(#Name) Reference(#Name7)
            --
            #Name8 Reference(#Name) Reference(#Name8)
            --
            #Name9 Reference(#Name) Reference(#Name9)
        ]
    }
}

#[derive(Asset, TypePath)]
struct EmptyAsset;

#[derive(Component, FromTemplate)]
#[expect(unused, reason = "this is just used for init")]
struct AssetReference(Handle<EmptyAsset>);

fn asset_value_scene() -> impl Scene {
    let children = (0..10)
        .map(|_| {
            bsn! {AssetReference(asset_value(EmptyAsset))}
        })
        .collect::<Vec<_>>();
    bsn! {
        Children [{children}]
    }
}

fn asset_handle_scene(mut handles: Vec<Handle<EmptyAsset>>) -> impl Scene {
    let children = handles
        .drain(..)
        .map(|handle| {
            bsn! {AssetReference({handle.clone()})}
        })
        .collect::<Vec<_>>();
    bsn! {
        Children [{children}]
    }
}

fn ui() -> impl Scene {
    bsn! {
        Node
        Children [
            @button() Node { width: Val::Px(200.) }
            --
            @button() Node { width: Val::Px(200.) }
            --
            @button() Node { width: Val::Px(200.) }
            --
            @button() Node { width: Val::Px(200.) }
            --
            @button() Node { width: Val::Px(200.) }
            --
            @button() Node { width: Val::Px(200.) }
            --
            @button() Node { width: Val::Px(200.) }
            --
            @button() Node { width: Val::Px(200.) }
            --
            @button() Node { width: Val::Px(200.) }
            --
            @button() Node { width: Val::Px(200.) }
        ]
    }
}

fn ui_loaded_asset() -> impl Scene {
    bsn! {
        Node
        Children [
            :"button.bsn" Node { width: Val::Px(200.) }
            --
            :"button.bsn" Node { width: Val::Px(200.) }
            --
            :"button.bsn" Node { width: Val::Px(200.) }
            --
            :"button.bsn" Node { width: Val::Px(200.) }
            --
            :"button.bsn" Node { width: Val::Px(200.) }
            --
            :"button.bsn" Node { width: Val::Px(200.) }
            --
            :"button.bsn" Node { width: Val::Px(200.) }
            --
            :"button.bsn" Node { width: Val::Px(200.) }
            --
            :"button.bsn" Node { width: Val::Px(200.) }
            --
            :"button.bsn" Node { width: Val::Px(200.) }
        ]
    }
}

// A non-Node component that we add to force archetype moves, inflating their cost if/when they happen
#[derive(Component, Default, Clone)]
struct Marker;

#[derive(Component, Default, Clone)]
#[expect(unused, reason = "this exists to take up space")]
struct Marker1(Mat4);
#[derive(Component, Default, Clone)]
#[expect(unused, reason = "this exists to take up space")]
struct Marker2(Mat4);
#[derive(Component, Default, Clone)]
#[expect(unused, reason = "this exists to take up space")]
struct Marker3(Mat4);

fn button() -> impl Scene {
    bsn! {
        Button
        Node {
            width: Val::Px(150.0),
            height: Val::Px(65.0),
            border: UiRect::all(Val::Px(5.0)),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
        }
        Children [
            Text("Text") Marker Marker1 Marker2 Marker3
            --
            Text("Text") Marker Marker1 Marker2 Marker3
            --
            Text("Text") Marker Marker1 Marker2 Marker3
            --
            Text("Text") Marker Marker1 Marker2 Marker3
            --
            Text("Text") Marker Marker1 Marker2 Marker3
            --
            Text("Text") Marker Marker1 Marker2 Marker3
            --
            Text("Text") Marker Marker1 Marker2 Marker3
            --
            Text("Text") Marker Marker1 Marker2 Marker3
            --
            Text("Text") Marker Marker1 Marker2 Marker3
            --
            Text("Text") Marker Marker1 Marker2 Marker3
        ]
    }
}

fn raw_button() -> impl Bundle {
    (
        Button,
        Node {
            width: Val::Px(200.0),
            height: Val::Px(65.0),
            border: UiRect::all(Val::Px(5.0)),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            ..Default::default()
        },
        children![
            (
                Text("Text".into()),
                Marker,
                Marker1::default(),
                Marker2::default(),
                Marker3::default()
            ),
            (
                Text("Text".into()),
                Marker,
                Marker1::default(),
                Marker2::default(),
                Marker3::default()
            ),
            (
                Text("Text".into()),
                Marker,
                Marker1::default(),
                Marker2::default(),
                Marker3::default()
            ),
            (
                Text("Text".into()),
                Marker,
                Marker1::default(),
                Marker2::default(),
                Marker3::default()
            ),
            (
                Text("Text".into()),
                Marker,
                Marker1::default(),
                Marker2::default(),
                Marker3::default()
            ),
            (
                Text("Text".into()),
                Marker,
                Marker1::default(),
                Marker2::default(),
                Marker3::default()
            ),
            (
                Text("Text".into()),
                Marker,
                Marker1::default(),
                Marker2::default(),
                Marker3::default()
            ),
            (
                Text("Text".into()),
                Marker,
                Marker1::default(),
                Marker2::default(),
                Marker3::default()
            ),
            (
                Text("Text".into()),
                Marker,
                Marker1::default(),
                Marker2::default(),
                Marker3::default()
            ),
            (
                Text("Text".into()),
                Marker,
                Marker1::default(),
                Marker2::default(),
                Marker3::default()
            ),
        ],
    )
}

fn raw_ui() -> impl Bundle {
    (
        Node::default(),
        children![
            raw_button(),
            raw_button(),
            raw_button(),
            raw_button(),
            raw_button(),
            raw_button(),
            raw_button(),
            raw_button(),
            raw_button(),
            raw_button(),
        ],
    )
}

/// Fork of `bevy_asset::tests::run_app_until`.
fn run_app_until(app: &mut App, mut predicate: impl FnMut() -> bool) {
    const LARGE_ITERATION_COUNT: usize = 10000;
    for _ in 0..LARGE_ITERATION_COUNT {
        app.update();
        if predicate() {
            return;
        }
    }

    panic!("Ran out of loops to return `Some` from `predicate`");
}

fn bench_app(before: impl FnOnce(&mut App), after: impl FnOnce(&mut App)) -> App {
    let mut app = App::new();
    before(&mut app);
    app.add_plugins((
        bevy_app::TaskPoolPlugin::default(),
        bevy_asset::AssetPlugin::default(),
        bevy_scene::ScenePlugin,
    ));
    after(&mut app);
    app.finish();
    app.cleanup();
    app
}

fn in_memory_asset_source(dir: Dir, app: &mut App) {
    app.register_asset_source(
        AssetSourceId::Default,
        AssetSourceBuilder::new(move || Box::new(MemoryAssetReader { root: dir.clone() })),
    );
}

#[derive(TypePath)]
struct FakeSceneLoader(Box<dyn Fn() -> Box<dyn Scene> + Send + Sync>);

impl FakeSceneLoader {
    pub fn new<S: Scene>(scene_fn: impl (Fn() -> S) + Send + Sync + 'static) -> Self {
        Self(Box::new(move || Box::new(scene_fn())))
    }
}

impl AssetLoader for FakeSceneLoader {
    type Asset = ScenePatch;
    type Error = std::io::Error;
    type Settings = ();

    async fn load(
        &self,
        _reader: &mut dyn bevy_asset::io::Reader,
        _settings: &Self::Settings,
        load_context: &mut bevy_asset::LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        Ok(ScenePatch::load_with(load_context, (self.0)()))
    }

    fn extensions(&self) -> &[&str] {
        &["bsn"]
    }
}
