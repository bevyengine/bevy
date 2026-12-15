//! Renders a lot of animated sprites to allow performance testing.
//!
//! This example sets up many animated sprites in different sizes, rotations, and scales in the world.
//! It also moves the camera over them to see how well frustum culling works.
//!
//! The camera and animations step by 1/60 s each frame, so each frame does the same work whatever
//! the frame rate.
//!
//! Pass `--zoom-out` to keep every sprite on screen, and `--hues N` to tint them with N hues.
//! `--move-percent N` moves N% of them every frame, and `--y-sort` sets z from y, as top-down games do.

use std::time::Duration;

use argh::FromArgs;
use bevy::{
    diagnostic::{FrameCount, FrameTimeDiagnosticsPlugin, LogDiagnosticsPlugin},
    prelude::*,
    window::{PresentMode, WindowResolution},
    winit::WinitSettings,
};

use rand::RngExt;

const CAMERA_SPEED: f32 = 1000.0;

/// How far the camera and animations step each frame.
const STEP: Duration = Duration::from_nanos(1_000_000_000 / 60);

#[derive(FromArgs, Resource)]
/// `many_animated_sprites` stress test
struct Args {
    /// zoom out until every sprite is on screen and only rotate the camera. Stresses work that
    /// scales with visible sprites rather than culling.
    #[argh(switch)]
    zoom_out: bool,

    /// the number of hues to tint the sprites with. 0 leaves them untinted.
    #[argh(option, default = "0")]
    hues: u32,

    /// the percentage of sprites that move every frame.
    #[argh(option, default = "0")]
    move_percent: u32,

    /// set each sprite's z from its y, so moving sprites also change draw order.
    #[argh(switch)]
    y_sort: bool,
}

fn main() {
    // `from_env` panics on the web
    #[cfg(not(target_family = "wasm"))]
    let args: Args = argh::from_env();
    #[cfg(target_family = "wasm")]
    let args = Args::from_args(&[], &[]).unwrap();

    App::new()
        // Since this is also used as a benchmark, we want it to display performance data.
        .add_plugins((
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
        ))
        .insert_resource(WinitSettings::continuous())
        .insert_resource(args)
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (
                animate_sprite,
                move_sprites,
                print_sprite_count,
                move_camera.after(print_sprite_count),
            ),
        )
        .run();
}

fn setup(
    mut commands: Commands,
    assets: Res<AssetServer>,
    mut texture_atlases: ResMut<Assets<TextureAtlasLayout>>,
    args: Res<Args>,
) {
    warn!(include_str!("warning_string.txt"));

    let mut rng = rand::rng();

    let tile_size = Vec2::splat(64.0);
    let map_size = Vec2::splat(320.0);

    let half_x = (map_size.x / 2.0) as i32;
    let half_y = (map_size.y / 2.0) as i32;

    let texture_handle = assets.load("textures/rpg/chars/gabe/gabe-idle-run.png");
    let mut texture_atlas = TextureAtlasLayout::from_grid(UVec2::splat(24), 7, 1, None, None);
    // Repeat the sheet to get a longer animation.
    texture_atlas.textures = texture_atlas.textures.repeat(9);
    let frame_count = texture_atlas.len();
    let texture_atlas_handle = texture_atlases.add(texture_atlas);

    // Spawns the camera

    commands.spawn((
        Camera2d,
        Projection::Orthographic(OrthographicProjection {
            // Fits the map's diagonal in the window's height, so it stays on screen as it rotates.
            scale: if args.zoom_out {
                map_size.length() * tile_size.y / 1080.0
            } else {
                1.0
            },
            ..OrthographicProjection::default_2d()
        }),
    ));

    // Builds and spawns the sprites
    for y in -half_y..half_y {
        for x in -half_x..half_x {
            let position = Vec2::new(x as f32, y as f32);
            let mut translation = (position * tile_size).extend(rng.random::<f32>());
            if args.y_sort {
                translation.z = y_sort_z(translation.y);
            }
            let rotation = Quat::from_rotation_z(rng.random::<f32>());
            let scale = Vec3::splat(rng.random::<f32>() * 2.0);
            let mut timer = Timer::from_seconds(0.1, TimerMode::Repeating);
            timer.set_elapsed(Duration::from_secs_f32(rng.random::<f32>()));

            let sprite = (
                Sprite {
                    image: texture_handle.clone(),
                    texture_atlas: Some(TextureAtlas {
                        layout: texture_atlas_handle.clone(),
                        index: rng.random_range(0..frame_count),
                    }),
                    custom_size: Some(tile_size),
                    color: if args.hues == 0 {
                        Color::WHITE
                    } else {
                        let hue = rng.random_range(0..args.hues) as f32 / args.hues as f32;
                        Color::hsl(hue * 360.0, 0.8, 0.7)
                    },
                    ..default()
                },
                Transform {
                    translation,
                    rotation,
                    scale,
                },
                AnimationTimer(timer),
            );
            commands
                .spawn(sprite)
                .insert_if(Mover, || rng.random_range(0..100) < args.move_percent);
        }
    }
}

/// Maps y to a z in 0..1 that draws lower sprites in front.
fn y_sort_z(y: f32) -> f32 {
    0.5 - y / 100_000.0
}

#[derive(Component)]
struct Mover;

// Moves sprites a pixel up, then back down, so they stay in place over time.
fn move_sprites(
    args: Res<Args>,
    frame: Res<FrameCount>,
    mut sprites: Query<&mut Transform, With<Mover>>,
) {
    let offset = if frame.0.is_multiple_of(2) { 0.5 } else { -0.5 };
    for mut transform in &mut sprites {
        transform.translation.y += offset;
        if args.y_sort {
            transform.translation.z = y_sort_z(transform.translation.y);
        }
    }
}

// System for rotating and translating the camera
fn move_camera(args: Res<Args>, mut camera_transform: Single<&mut Transform, With<Camera>>) {
    let step = STEP.as_secs_f32();
    camera_transform.rotate(Quat::from_rotation_z(step * 0.5));
    if args.zoom_out {
        return;
    }
    **camera_transform =
        **camera_transform * Transform::from_translation(Vec3::X * CAMERA_SPEED * step);
}

#[derive(Component, Deref, DerefMut)]
struct AnimationTimer(Timer);

fn animate_sprite(
    texture_atlases: Res<Assets<TextureAtlasLayout>>,
    mut query: Query<(&mut AnimationTimer, &mut Sprite)>,
) {
    for (mut timer, mut sprite) in query.iter_mut() {
        timer.tick(STEP);
        if timer.just_finished() {
            let Some(atlas) = &mut sprite.texture_atlas else {
                continue;
            };
            let texture_atlas = texture_atlases.get(&atlas.layout).unwrap();
            atlas.index = (atlas.index + 1) % texture_atlas.textures.len();
        }
    }
}

#[derive(Deref, DerefMut)]
struct PrintingTimer(Timer);

impl Default for PrintingTimer {
    fn default() -> Self {
        Self(Timer::from_seconds(1.0, TimerMode::Repeating))
    }
}

// System for printing the number of sprites on every tick of the timer
fn print_sprite_count(time: Res<Time>, mut timer: Local<PrintingTimer>, sprites: Query<&Sprite>) {
    timer.tick(time.delta());

    if timer.just_finished() {
        info!("Sprites: {}", sprites.iter().count());
    }
}
