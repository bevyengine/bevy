//! Shows fog volumes dimming the light that reaches surfaces through them.
//!
//! A spot light shines diagonally through a box of fog onto a floor and two
//! cubes. The farther its light travels through the fog, the dimmer the floor.
//! Press space to toggle `FogVolume::surface_shadows`.

use bevy::{
    light::{FogVolume, VolumetricFog, VolumetricLight},
    prelude::*,
};

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .insert_resource(GlobalAmbientLight {
            brightness: 50.0,
            ..default()
        })
        .add_systems(Startup, setup)
        .add_systems(Update, toggle_surface_shadows)
        .run();
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(1.0, 8.0, 9.0).looking_at(Vec3::new(1.0, 0.0, 0.0), Vec3::Y),
        VolumetricFog {
            ambient_intensity: 0.0,
            ..default()
        },
    ));

    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(30.0, 30.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.5, 0.5, 0.5))),
    ));

    let cube = meshes.add(Cuboid::from_length(0.6));
    let cube_material = materials.add(Color::srgb(0.7, 0.45, 0.25));
    for x in [-1.0, 3.0] {
        commands.spawn((
            Mesh3d(cube.clone()),
            MeshMaterial3d(cube_material.clone()),
            Transform::from_xyz(x, 0.3, 0.0),
        ));
    }

    commands.spawn((
        SpotLight {
            intensity: 2_000_000.0,
            range: 40.0,
            outer_angle: 0.45,
            inner_angle: 0.35,
            shadow_maps_enabled: true,
            ..default()
        },
        VolumetricLight,
        Transform::from_xyz(-5.0, 4.5, 0.0).looking_at(Vec3::new(2.0, 0.0, 0.0), Vec3::Y),
    ));

    // A fog that absorbs more than it scatters, so its glow doesn't hide the floor.
    let fog_volume = FogVolume {
        density_factor: 0.35,
        absorption: 0.4,
        scattering: 0.05,
        surface_shadows: 1.0,
        ..default()
    };
    commands.spawn((
        Text::new(help_text(&fog_volume)),
        Node {
            position_type: PositionType::Absolute,
            top: px(12),
            left: px(12),
            ..default()
        },
    ));
    commands.spawn((
        fog_volume,
        Transform::from_xyz(0.0, 2.5, 0.0).with_scale(Vec3::new(16.0, 5.0, 4.0)),
    ));
}

fn help_text(fog_volume: &FogVolume) -> String {
    format!("Space: surface_shadows ({})", fog_volume.surface_shadows)
}

fn toggle_surface_shadows(
    keyboard: Res<ButtonInput<KeyCode>>,
    mut fog_volume: Single<&mut FogVolume>,
    mut text: Single<&mut Text>,
) {
    if keyboard.just_pressed(KeyCode::Space) {
        fog_volume.surface_shadows = 1.0 - fog_volume.surface_shadows;
        text.0 = help_text(&fog_volume);
    }
}
