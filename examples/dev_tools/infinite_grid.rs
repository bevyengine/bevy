//! A simple example to show how to spawn an infinite grid.
//!
//! Infinite grids are useful as the ground plane in editor-like applications,
//! as they provide a consistent reference for the orientation of objects
//! and an evenly spaced grid to judge relative scale.

use bevy::{
    camera_controller::free_camera::{FreeCamera, FreeCameraPlugin},
    dev_tools::infinite_grid::{InfiniteGrid, InfiniteGridPlugin, InfiniteGridSettings},
    prelude::*,
};

fn main() {
    App::new()
        .add_plugins((
            DefaultPlugins,
            FreeCameraPlugin,
            // Make sure to add the plugin
            InfiniteGridPlugin,
        ))
        .init_resource::<GlobalAmbientLight>()
        .add_systems(Startup, setup_system)
        .add_systems(Update, toggle_visibility)
        .run();
}

fn setup_system(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut standard_materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        // You need to spawn an entity with this component
        InfiniteGrid,
        // Optional component you can use to configure the grid
        InfiniteGridSettings::default(),
    ));

    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(-12.5, 5.0, 10.0).looking_at(Vec3::ZERO, Vec3::Y),
        FreeCamera::default(),
    ));

    commands.spawn((
        DirectionalLight { ..default() },
        Transform::from_translation(Vec3::X * 15. + Vec3::Y * 20.).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    // cube
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(1.0, 1.0, 1.0))),
        MeshMaterial3d(
            standard_materials.add(StandardMaterial::from_color(Color::srgba(
                1.0, 1.0, 1.0, 0.5,
            ))),
        ),
        Transform::from_xyz(0.0, 2.0, 0.0),
    ));

    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(1.0, 1.0, 1.0))),
        MeshMaterial3d(
            standard_materials.add(StandardMaterial::from_color(Color::srgba(
                1.0, 1.0, 1.0, 0.5,
            ))),
        ),
        Transform::from_xyz(0.0, -2.0, 0.0),
    ));
}

fn toggle_visibility(
    query: Single<(&mut Visibility, &InheritedVisibility), With<InfiniteGrid>>,
    input: Res<ButtonInput<KeyCode>>,
) {
    let (mut visibility, inherited_visibility) = query.into_inner();

    // Toggle infinite plane visibility by pressing 'P'
    if input.just_pressed(KeyCode::KeyP) {
        match inherited_visibility.get() {
            true => {
                *visibility = Visibility::Hidden;
            }
            false => {
                *visibility = Visibility::Visible;
            }
        }
    }
}
