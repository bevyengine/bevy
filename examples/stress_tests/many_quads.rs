//! Renders a lot of moving quads to allow performance testing.
//!
//! Every quad moves and rotates each frame, by 1/60 s, so each frame does the same work whatever
//! the frame rate.
//!
//! `--mode sprite` (the default) spawns one [`Sprite`] per quad.
//! `--mode batch` draws them all with one entity: a mesh of quads whose positions, sizes, rotations
//! and colors live in a [`ShaderBuffer`] that its material binds.

use std::str::FromStr;

use argh::FromArgs;
use bevy::{
    asset::RenderAssetUsages,
    camera::visibility::NoFrustumCulling,
    diagnostic::{FrameTimeDiagnosticsPlugin, LogDiagnosticsPlugin},
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
    render::{render_resource::AsBindGroup, storage::ShaderBuffer},
    shader::ShaderRef,
    sprite_render::{Material2d, Material2dPlugin},
    window::{PresentMode, WindowResolution},
    winit::WinitSettings,
};
use bytemuck::{Pod, Zeroable};

/// This example uses a shader source file from the assets subdirectory
const SHADER_ASSET_PATH: &str = "shaders/instanced_quads.wesl";

/// How far the quads move each frame.
const STEP: f32 = 1.0 / 60.0;
const HALF_SIZE: Vec2 = Vec2::new(960.0, 540.0);
const QUAD_SIZE: f32 = 6.0;

#[derive(FromArgs, Resource)]
/// `many_quads` stress test
struct Args {
    /// the number of quads.
    #[argh(option, default = "102_400")]
    count: usize,

    /// whether to draw each quad as a `sprite` or all of them as one `batch`
    #[argh(option, default = "Mode::Sprite")]
    mode: Mode,
}

#[derive(Default, Clone, Copy)]
enum Mode {
    #[default]
    Sprite,
    Batch,
}

impl FromStr for Mode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "sprite" => Ok(Self::Sprite),
            "batch" => Ok(Self::Batch),
            _ => Err(format!(
                "Unknown mode: '{s}', valid modes: 'sprite', 'batch'"
            )),
        }
    }
}

fn main() {
    // `from_env` panics on the web
    #[cfg(not(target_family = "wasm"))]
    let args: Args = argh::from_env();
    #[cfg(target_family = "wasm")]
    let args = Args::from_args(&[], &[]).unwrap();

    let mut app = App::new();
    // Since this is also used as a benchmark, we want it to display performance data.
    app.add_plugins((
        LogDiagnosticsPlugin::default(),
        FrameTimeDiagnosticsPlugin::default(),
        DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                present_mode: PresentMode::AutoNoVsync,
                resolution: WindowResolution::new(1920, 1080).with_scale_factor_override(1.0),
                ..default()
            }),
            ..default()
        }),
        Material2dPlugin::<QuadMaterial>::default(),
    ))
    .insert_resource(WinitSettings::continuous());

    match args.mode {
        Mode::Sprite => app
            .add_systems(Startup, setup_sprites)
            .add_systems(Update, move_sprites),
        Mode::Batch => app
            .add_systems(Startup, setup_batch)
            .add_systems(Update, move_batch),
    };
    app.insert_resource(args).run();
}

#[derive(Clone, Copy, Default, Pod, Zeroable)]
#[repr(C)]
struct Quad {
    position: Vec2,
    size: f32,
    rotation: f32,
    color: [f32; 4],
}

#[derive(Asset, TypePath, AsBindGroup, Clone)]
struct QuadMaterial {
    #[storage(0, read_only)]
    quads: Handle<ShaderBuffer>,
}

impl Material2d for QuadMaterial {
    fn vertex_shader() -> ShaderRef {
        SHADER_ASSET_PATH.into()
    }

    fn fragment_shader() -> ShaderRef {
        SHADER_ASSET_PATH.into()
    }
}

#[derive(Resource)]
struct QuadBatch {
    quads: Handle<ShaderBuffer>,
    velocities: Vec<Vec2>,
}

#[derive(Component)]
struct Velocity(Vec2);

/// Returns quad `i` at the origin and its velocity.
fn new_quad(i: usize) -> (Quad, Vec2) {
    let angle = i as f32 * 2.4;
    let quad = Quad {
        position: Vec2::ZERO,
        size: QUAD_SIZE,
        rotation: angle,
        color: LinearRgba::from(Color::hsl((i % 360) as f32, 0.8, 0.6)).to_f32_array(),
    };
    (quad, Vec2::from_angle(angle) * (50.0 + (i % 200) as f32))
}

/// Moves one quad by a step, bouncing off the window edges.
fn step(position: &mut Vec2, velocity: &mut Vec2) {
    *position += *velocity * STEP;
    if position.x.abs() > HALF_SIZE.x {
        velocity.x = -velocity.x;
    }
    if position.y.abs() > HALF_SIZE.y {
        velocity.y = -velocity.y;
    }
}

fn setup_batch(
    mut commands: Commands,
    args: Res<Args>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<QuadMaterial>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
) {
    warn!(include_str!("warning_string.txt"));
    commands.spawn(Camera2d);

    let (quads, velocities): (Vec<_>, Vec<_>) = (0..args.count).map(new_quad).unzip();
    let quads = buffers.add(ShaderBuffer::new(quads, RenderAssetUsages::default()));

    // Position xy is the corner and z the quad's index; `vertex_index` can't be used because it
    // includes the mesh's offset in the shared vertex buffer.
    let corners = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
    let count = args.count as u32;
    let mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(
        Mesh::ATTRIBUTE_POSITION,
        (0..count)
            .flat_map(|i| corners.map(|[x, y]| [x, y, i as f32]))
            .collect::<Vec<_>>(),
    )
    .with_inserted_indices(Indices::U32(
        (0..count)
            .flat_map(|i| [0, 1, 2, 0, 2, 3].map(|v| i * 4 + v))
            .collect(),
    ));

    commands.spawn((
        Mesh2d(meshes.add(mesh)),
        MeshMaterial2d(materials.add(QuadMaterial {
            quads: quads.clone(),
        })),
        NoFrustumCulling,
    ));
    commands.insert_resource(QuadBatch { quads, velocities });
}

fn move_batch(mut batch: ResMut<QuadBatch>, mut buffers: ResMut<Assets<ShaderBuffer>>) {
    let batch = &mut *batch;
    let mut buffer = buffers.get_mut(&batch.quads).unwrap();
    let quads = buffer.cast_slice_mut::<Quad>().unwrap();
    for (quad, velocity) in quads.iter_mut().zip(&mut batch.velocities) {
        step(&mut quad.position, velocity);
        quad.rotation += STEP;
    }
}

fn setup_sprites(mut commands: Commands, args: Res<Args>) {
    warn!(include_str!("warning_string.txt"));
    commands.spawn(Camera2d);

    commands.spawn_batch((0..args.count).map(|i| {
        let (quad, velocity) = new_quad(i);
        (
            Sprite::from_color(
                LinearRgba::from_f32_array(quad.color),
                Vec2::splat(quad.size),
            ),
            Transform::from_rotation(Quat::from_rotation_z(quad.rotation)),
            Velocity(velocity),
        )
    }));
}

fn move_sprites(mut sprites: Query<(&mut Transform, &mut Velocity)>) {
    for (mut transform, mut velocity) in &mut sprites {
        let mut position = transform.translation.xy();
        step(&mut position, &mut velocity.0);
        transform.translation = position.extend(0.0);
        transform.rotate_z(STEP);
    }
}
