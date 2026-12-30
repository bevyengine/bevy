//! Adds a custom panel to the inspector overlay. Press F12 to show the overlay. The "Spin" tab
//! below the app shows the angle of the spinning cube.
//!
//! Run with the `inspector` feature enabled:
//! ```bash
//! cargo run --example custom_inspector_panel --features="inspector"
//! ```

use bevy::{
    feathers::display::label,
    inspector::overlay::{
        InspectorPanel, InspectorPanelAppExt, InspectorPanelPlacement, InspectorPanels,
    },
    prelude::*,
    ui_widgets::DockEdge,
};

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .init_resource::<GlobalAmbientLight>()
        .register_inspector_panel(
            "example.spin",
            InspectorPanel::new(
                "Spin",
                InspectorPanelPlacement::beside(InspectorPanels::APP, DockEdge::Bottom),
                spin_panel,
            ),
        )
        .add_systems(Startup, setup)
        .add_systems(Update, (spin, show_angle))
        .run();
}

#[derive(Component)]
struct Spinner;

#[derive(Component, Default, Clone)]
struct AngleText;

fn spin_panel() -> impl Scene {
    bsn! {
        Node {
            padding: UiRect::all(px(8)),
        }
        Children [
            @label("")
            AngleText
        ]
    }
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(0.0, 2.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        DirectionalLight::default(),
        Transform::from_xyz(3.0, 6.0, 4.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        Name::new("Cube"),
        Spinner,
        Mesh3d(meshes.add(Cuboid::new(1.0, 1.0, 1.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.8, 0.5, 0.3))),
    ));
}

fn spin(time: Res<Time>, mut cubes: Query<&mut Transform, With<Spinner>>) {
    for mut transform in &mut cubes {
        transform.rotate_y(time.delta_secs());
    }
}

fn show_angle(
    cubes: Query<&Transform, With<Spinner>>,
    mut texts: Query<&mut Text, With<AngleText>>,
) {
    let Ok(cube) = cubes.single() else {
        return;
    };
    let (angle, ..) = cube.rotation.to_euler(EulerRot::YXZ);
    for mut text in &mut texts {
        text.0 = format!("Cube angle: {:.0} degrees", angle.to_degrees());
    }
}
