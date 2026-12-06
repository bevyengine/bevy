//! Stress test for many overlapping, long-range point lights packed into a small area.
//!
//! Usage: `cargo run --release --example many_lampposts -- [count] [spacing] [range]`,
//! with spacing and range in tiles of 32 world units (defaults: 600, 0.5, 48).

use bevy::{
    camera::Exposure,
    diagnostic::{FrameTimeDiagnosticsPlugin, LogDiagnosticsPlugin},
    prelude::*,
    window::{PresentMode, WindowResolution},
    winit::WinitSettings,
};

const TILE: f32 = 32.0;
const POST_HEIGHT: f32 = TILE * 1.5;
const LIGHT_HEIGHT: f32 = TILE * 1.68;

fn main() {
    App::new()
        .add_plugins((
            DefaultPlugins.set(WindowPlugin {
                primary_window: Some(Window {
                    resolution: WindowResolution::new(1920, 1080).with_scale_factor_override(1.0),
                    title: "many_lampposts".into(),
                    present_mode: PresentMode::AutoNoVsync,
                    ..default()
                }),
                ..default()
            }),
            FrameTimeDiagnosticsPlugin::default(),
            LogDiagnosticsPlugin::default(),
        ))
        .insert_resource(WinitSettings::continuous())
        .add_systems(Startup, setup)
        .run();
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    warn!(include_str!("warning_string.txt"));

    let mut args = std::env::args().skip(1);
    let count: usize = args.next().and_then(|arg| arg.parse().ok()).unwrap_or(600);
    let spacing: f32 = args.next().and_then(|arg| arg.parse().ok()).unwrap_or(0.5);
    let range: f32 = args.next().and_then(|arg| arg.parse().ok()).unwrap_or(48.0);

    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(TILE * 200.0, TILE * 200.0))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.25, 0.35, 0.2),
            perceptual_roughness: 0.9,
            ..default()
        })),
    ));

    commands.spawn((
        Camera3d::default(),
        Projection::Perspective(PerspectiveProjection {
            fov: 0.6,
            near: TILE * 0.5,
            far: TILE * 600.0,
            ..default()
        }),
        Exposure::BLENDER,
        Transform::from_xyz(0.0, TILE * 28.0, TILE * 36.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    let post = meshes.add(Cylinder::new(TILE * 0.05, POST_HEIGHT));
    let lantern = meshes.add(Cuboid::from_length(TILE * 0.25));
    let iron = materials.add(Color::srgb(0.15, 0.19, 0.16));
    let glass = materials.add(StandardMaterial {
        base_color: Color::BLACK,
        emissive: LinearRgba::rgb(2000.0, 1300.0, 500.0),
        ..default()
    });

    // A grid of lampposts centered on the origin.
    let columns = ((count as f32).sqrt().ceil() as usize).max(1);
    let rows = count.div_ceil(columns).max(1);
    let step = spacing * TILE;
    let corner = -Vec2::new((columns - 1) as f32, (rows - 1) as f32) * step * 0.5;
    for i in 0..count {
        let at = corner + Vec2::new((i % columns) as f32, (i / columns) as f32) * step;
        commands.spawn((
            Transform::from_xyz(at.x, 0.0, at.y),
            Visibility::default(),
            children![
                (
                    Mesh3d(post.clone()),
                    MeshMaterial3d(iron.clone()),
                    Transform::from_xyz(0.0, POST_HEIGHT * 0.5, 0.0),
                ),
                (
                    Mesh3d(lantern.clone()),
                    MeshMaterial3d(glass.clone()),
                    Transform::from_xyz(0.0, LIGHT_HEIGHT, 0.0),
                ),
                (
                    PointLight {
                        color: Color::srgb(1.0, 0.74, 0.42),
                        intensity: 3.5e8,
                        range: range * TILE,
                        radius: TILE * 0.1,
                        shadow_maps_enabled: false,
                        ..default()
                    },
                    Transform::from_xyz(0.0, LIGHT_HEIGHT, 0.0),
                ),
            ],
        ));
    }
}
