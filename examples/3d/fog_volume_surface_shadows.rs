//! Shows fog volumes dimming the light that reaches surfaces through them.
//!
//! Three scenes: fog boxes of different densities over cubes, boxes of the same
//! fog in different sizes, and the sun shining through a window into a room full
//! of fog, where the light on the floor fades with the fog it crossed. Press 1,
//! 2 or 3 to switch scenes, and space to toggle `FogVolume::surface_shadows`.

use bevy::{
    light::{FogVolume, VolumetricFog, VolumetricLight},
    prelude::*,
};

/// The scene on screen.
#[derive(Resource, Clone, Copy, PartialEq)]
enum ExampleScene {
    Densities,
    Sizes,
    Window,
}

/// The `surface_shadows` of every fog volume, kept across scenes.
#[derive(Resource)]
struct SurfaceShadows(f32);

/// Marks the entities of the scene on screen, despawned to show another one.
#[derive(Component)]
struct SceneEntity;

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .insert_resource(GlobalAmbientLight {
            brightness: 50.0,
            ..default()
        })
        .insert_resource(ExampleScene::Densities)
        .insert_resource(SurfaceShadows(1.0))
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (
                switch_scene,
                toggle_surface_shadows,
                spawn_scene.run_if(resource_changed::<ExampleScene>),
                update_help_text,
            )
                .chain(),
        )
        .run();
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        Camera3d::default(),
        VolumetricFog {
            ambient_intensity: 0.0,
            ..default()
        },
    ));

    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(30.0, 30.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.5, 0.5, 0.5))),
    ));

    commands.spawn((
        Text::default(),
        Node {
            position_type: PositionType::Absolute,
            top: px(12),
            left: px(12),
            ..default()
        },
    ));
}

fn spawn_scene(
    mut commands: Commands,
    scene: Res<ExampleScene>,
    surface_shadows: Res<SurfaceShadows>,
    scene_entities: Query<Entity, With<SceneEntity>>,
    mut camera: Single<&mut Transform, With<Camera3d>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for entity in &scene_entities {
        commands.entity(entity).despawn();
    }

    // A fog that scatters more than it absorbs, so its boxes and the sun's beam
    // through it show.
    let fog = FogVolume {
        absorption: 0.05,
        scattering: 0.4,
        surface_shadows: surface_shadows.0,
        ..default()
    };
    let size = Vec3::new(2.0, 1.5, 2.0);
    let (commands, meshes, materials) = (&mut commands, &mut *meshes, &mut *materials);
    match *scene {
        ExampleScene::Densities => {
            spawn_boxes(
                commands,
                meshes,
                materials,
                &fog,
                [(0.5, size), (1.0, size), (2.0, size)],
            );
        }
        ExampleScene::Sizes => {
            let taller = Vec3::new(2.0, 3.0, 2.0);
            let wider = Vec3::new(4.0, 1.5, 2.0);
            spawn_boxes(
                commands,
                meshes,
                materials,
                &fog,
                [(1.0, size), (1.0, taller), (1.0, wider)],
            );
        }
        ExampleScene::Window => spawn_window_room(commands, meshes, materials, &fog),
    }

    **camera = match *scene {
        ExampleScene::Densities | ExampleScene::Sizes => {
            Transform::from_xyz(0.0, 5.0, 11.0).looking_at(Vec3::new(0.0, 0.5, 0.0), Vec3::Y)
        }
        ExampleScene::Window => {
            Transform::from_xyz(3.1, 1.8, 6.5).looking_at(Vec3::new(3.1, 0.3, 0.0), Vec3::Y)
        }
    };
}

/// Three fog boxes in a row, each 3 m above a cube, with their density and size.
/// The sun shines straight down, so each box dims the light on the ground right
/// under it.
fn spawn_boxes(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    fog: &FogVolume,
    boxes: [(f32, Vec3); 3],
) {
    commands.spawn((
        DirectionalLight {
            illuminance: 4_000.0,
            shadow_maps_enabled: true,
            ..default()
        },
        VolumetricLight,
        Transform::default().looking_to(Vec3::NEG_Y, Vec3::Z),
        SceneEntity,
    ));

    let cube = meshes.add(Cuboid::from_length(0.8));
    let cube_material = materials.add(Color::srgb(0.7, 0.45, 0.25));
    for (x, (density_factor, size)) in [-4.0, 0.0, 4.0].into_iter().zip(boxes) {
        commands.spawn((
            Mesh3d(cube.clone()),
            MeshMaterial3d(cube_material.clone()),
            Transform::from_xyz(x, 0.4, 0.0),
            SceneEntity,
        ));
        commands.spawn((
            FogVolume {
                density_factor,
                ..fog.clone()
            },
            Transform::from_xyz(x, 3.0, 0.0).with_scale(size),
            SceneEntity,
        ));
    }
}

/// A room lit by the sun through a window in its wall at x = 0, open toward the
/// camera, with fog from the wall to 8 m in. The farther a spot on the floor is
/// from the window, the more fog the sun crosses to reach it.
fn spawn_window_room(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    fog: &FogVolume,
) {
    commands.spawn((
        DirectionalLight {
            illuminance: 15_000.0,
            shadow_maps_enabled: true,
            ..default()
        },
        VolumetricLight,
        // The sun, 30° above the horizon, outside the window.
        Transform::from_xyz(-0.87, 0.5, 0.0).looking_at(Vec3::ZERO, Vec3::Y),
        SceneEntity,
    ));

    // The wall around a window 1.6 m wide and 2 m tall, the ceiling and the back
    // wall.
    let wall = materials.add(Color::srgb(0.6, 0.6, 0.6));
    for (min, max) in [
        (Vec3::new(-0.2, 0.0, -5.0), Vec3::new(0.0, 0.8, 5.0)),
        (Vec3::new(-0.2, 2.8, -5.0), Vec3::new(0.0, 3.5, 5.0)),
        (Vec3::new(-0.2, 0.8, -5.0), Vec3::new(0.0, 2.8, -0.8)),
        (Vec3::new(-0.2, 0.8, 0.8), Vec3::new(0.0, 2.8, 5.0)),
        (Vec3::new(-0.2, 3.5, -5.0), Vec3::new(14.0, 3.7, 5.0)),
        (Vec3::new(-0.2, 0.0, -5.2), Vec3::new(14.0, 3.5, -5.0)),
    ] {
        commands.spawn((
            Mesh3d(meshes.add(Cuboid::from_corners(min, max))),
            MeshMaterial3d(wall.clone()),
            Transform::from_translation((min + max) / 2.0),
            SceneEntity,
        ));
    }

    commands.spawn((
        FogVolume {
            density_factor: 0.8,
            ..fog.clone()
        },
        Transform::from_xyz(4.0, 1.75, 0.0).with_scale(Vec3::new(8.0, 3.5, 5.0)),
        SceneEntity,
    ));
}

fn switch_scene(keyboard: Res<ButtonInput<KeyCode>>, mut scene: ResMut<ExampleScene>) {
    for (key, choice) in [
        (KeyCode::Digit1, ExampleScene::Densities),
        (KeyCode::Digit2, ExampleScene::Sizes),
        (KeyCode::Digit3, ExampleScene::Window),
    ] {
        if keyboard.just_pressed(key) {
            scene.set_if_neq(choice);
        }
    }
}

fn toggle_surface_shadows(
    keyboard: Res<ButtonInput<KeyCode>>,
    mut surface_shadows: ResMut<SurfaceShadows>,
    mut fog_volumes: Query<&mut FogVolume>,
) {
    if keyboard.just_pressed(KeyCode::Space) {
        surface_shadows.0 = 1.0 - surface_shadows.0;
        for mut fog_volume in &mut fog_volumes {
            fog_volume.surface_shadows = surface_shadows.0;
        }
    }
}

fn update_help_text(
    scene: Res<ExampleScene>,
    surface_shadows: Res<SurfaceShadows>,
    mut text: Single<&mut Text>,
) {
    if !scene.is_changed() && !surface_shadows.is_changed() {
        return;
    }
    let scene_name = match *scene {
        ExampleScene::Densities => "fog densities 0.5, 1 and 2",
        ExampleScene::Sizes => "one fog, as is, twice as tall and twice as wide",
        ExampleScene::Window => "the sun through a window",
    };
    text.0 = format!(
        "1, 2, 3: scene ({scene_name})\nSpace: surface_shadows ({})",
        surface_shadows.0
    );
}
