//! This example illustrates how to wait for multiple assets to be loaded.

use std::f32::consts::PI;

use bevy::{gltf::Gltf, prelude::*, tasks::AsyncComputeTaskPool};
use crossbeam_channel::Receiver;

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .init_state::<LoadingState>()
        .insert_resource(GlobalAmbientLight {
            color: Color::WHITE,
            brightness: 2000.,
            ..default()
        })
        .add_systems(Startup, setup_assets)
        .add_systems(Startup, setup_scene)
        .add_systems(Startup, setup_ui)
        .add_systems(
            Update,
            wait_on_load_async.run_if(in_state(LoadingState::Loading)),
        )
        .add_systems(Update, wait_on_load_sync)
        // This showcases how to react to asynchronous world mutation synchronously.
        .add_systems(OnEnter(LoadingState::Loaded), spawn_scene_after_load)
        .run();
}

/// [`States`] of asset loading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, States, Default)]
pub enum LoadingState {
    /// Is loading.
    #[default]
    Loading,
    /// Loading completed.
    Loaded,
}

/// Holds a bunch of [`Gltf`]s that takes time to load.
#[derive(Debug, Resource, Clone)]
pub struct OneHundredThings([Handle<Gltf>; 100]);

/// This resource holds the channel that our async task will use to tell us the load finished.
#[derive(Debug, Resource, Deref)]
pub struct AsyncLoadingNotification(Receiver<()>);

/// This resource holds the handles that are still loading.
#[derive(Debug, Resource)]
pub struct SyncPendingLoads(Vec<UntypedHandle>);

/// Entities that are to be removed once loading finished
#[derive(Debug, Component)]
pub struct Loading;

/// Marker for the "Loading..." Text component.
#[derive(Debug, Component)]
pub struct LoadingText;

fn setup_assets(mut commands: Commands, asset_server: Res<AssetServer>) {
    let stuff_to_load = OneHundredThings(std::array::from_fn(|i| match i % 5 {
        0 => asset_server.load("models/GolfBall/GolfBall.glb"),
        1 => asset_server.load("models/AlienCake/alien.glb"),
        2 => asset_server.load("models/AlienCake/cakeBirthday.glb"),
        3 => asset_server.load("models/FlightHelmet/FlightHelmet.gltf"),
        4 => asset_server.load("models/torus/torus.gltf"),
        _ => unreachable!(),
    }));

    let (sender, receiver) = crossbeam_channel::bounded(1);

    // This demonstrates how we can use an async task to wait for our assets to load.
    {
        let asset_server = asset_server.clone();
        let stuff_to_load = stuff_to_load.clone();
        AsyncComputeTaskPool::get()
            .spawn(async move {
                // Wait for each asset that we loaded earlier.
                for handle in stuff_to_load.0 {
                    match asset_server.wait_for_asset(&handle).await {
                        Ok(()) => {}
                        Err(err) => error!("asset failed to load: {err}"),
                    }
                }
                sender.send(()).unwrap();
            })
            .detach();
    }

    let pending_loads = SyncPendingLoads(
        stuff_to_load
            .0
            .iter()
            .map(|handle| handle.clone().untyped())
            .collect(),
    );

    commands.insert_resource(stuff_to_load);
    commands.insert_resource(AsyncLoadingNotification(receiver));
    commands.insert_resource(pending_loads);
}

fn setup_ui(mut commands: Commands) {
    // Display the result of async loading.

    commands.spawn((
        LoadingText,
        Text::new("Loading...".to_owned()),
        Node {
            position_type: PositionType::Absolute,
            left: px(12),
            top: px(12),
            ..default()
        },
    ));
}

fn setup_scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    // Camera
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(10.0, 10.0, 15.0).looking_at(Vec3::new(0.0, 0.0, 0.0), Vec3::Y),
    ));

    // Light
    commands.spawn((
        DirectionalLight {
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_rotation(Quat::from_euler(EulerRot::ZYX, 0.0, 1.0, -PI / 4.)),
    ));

    // Plane
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(50000.0, 50000.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.7, 0.2, 0.2))),
        Loading,
    ));
}

// This demonstrates how we can use the signal we get from our async load to react in the ECS world.
fn wait_on_load_async(
    async_notif: Res<AsyncLoadingNotification>,
    mut next_state: ResMut<NextState<LoadingState>>,
) {
    if let Ok(()) = async_notif.try_recv() {
        // If we get a message, that means we loaded!
        next_state.set(LoadingState::Loaded);
    }
}

// This demonstrates how we can do the same sort of polling directly in a system.
fn wait_on_load_sync(
    pending_loads: If<ResMut<SyncPendingLoads>>,
    asset_server: Res<AssetServer>,
    mut commands: Commands,
) {
    let mut pending_loads = pending_loads.into_inner();
    pending_loads.0.retain(|handle| {
        // Keep the handles that haven't loaded yet.
        !asset_server.is_loaded(handle)
    });
    // This is the first time we emptied it! That means we should trigger what comes after the load.
    if pending_loads.0.is_empty() {
        // Remove the resource so we stop checking for pending loads.
        commands.remove_resource::<SyncPendingLoads>();
        // We can run systems directly in commands so this system doesn't need to poll every frame.
        commands.run_system_cached(update_loading_text);
    }
}

fn spawn_scene_after_load(
    mut commands: Commands,
    foxes: Res<OneHundredThings>,
    gltfs: Res<Assets<Gltf>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    // Change color of plane to green
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(50000.0, 50000.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.3, 0.5, 0.3))),
        Transform::from_translation(Vec3::Z * -0.01),
    ));

    // Spawn our scenes.
    for i in 0..10 {
        for j in 0..10 {
            let index = i * 10 + j;
            let position = Vec3::new(i as f32 - 5.0, 0.0, j as f32 - 5.0);
            // All gltfs must exist because this is guarded by the `AssetBarrier`.
            let gltf = gltfs.get(&foxes.0[index]).unwrap();
            let scene = gltf.scenes.first().unwrap().clone();
            commands.spawn((WorldAssetRoot(scene), Transform::from_translation(position)));
        }
    }
}

fn update_loading_text(mut text: Query<&mut Text, With<LoadingText>>) {
    for mut text in text.iter_mut() {
        text.0 = "Loaded!".to_string();
    }
}
