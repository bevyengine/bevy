//! Shows the glare and ghosts that a camera's lens makes around the sun by day and lamps by night.

use crate::{
    radio::{feathers_option_buttons, main_ui_node_scene, RadioButtonOptionValue},
    theme::basic_example_theme,
};
use bevy::{
    camera::Exposure,
    core_pipeline::tonemapping::Tonemapping,
    feathers::{theme::UiTheme, FeathersPlugins},
    light::{
        atmosphere::ScatteringMedium, light_consts::lux, Atmosphere, AtmosphereEnvironmentMapLight,
        NotShadowCaster, SunDisk,
    },
    math::{ops, FloatPow},
    pbr::AtmosphereSettings,
    post_process::lens_flare::{Aperture, LensDesign, LensFlare},
    prelude::*,
    ui_widgets::{radio_self_update, ValueChange},
};

#[path = "../helpers/radio.rs"]
mod radio;

#[path = "../helpers/theme.rs"]
mod theme;

fn main() {
    App::new()
        .add_plugins((DefaultPlugins, FeathersPlugins))
        .insert_resource(UiTheme(basic_example_theme(Color::WHITE)))
        .add_systems(Startup, (setup, setup_ui))
        .add_systems(Update, (move_camera, (move_sun, fade_lamps).chain()))
        .add_observer(change_setting)
        .add_observer(radio_self_update)
        .run();
}

fn setup(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut scattering_mediums: ResMut<Assets<ScatteringMedium>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        Camera3d::default(),
        LensFlare {
            // The shape of the aperture gives the glare its streaks.
            aperture: Aperture::iris(6),
            // The glass in the lens places the ghosts, which are off by default.
            lens: LensDesign::wide_angle_24mm(),
            ghost_intensity: 2.0,
            // Finer than the default, for crisp streaks.
            resolution: 2048,
            ..default()
        },
        AtmosphereSettings::default(),
        AtmosphereEnvironmentMapLight::default(),
        Exposure { ev100: 12.0 },
        Tonemapping::AgX,
    ));

    commands.spawn(Atmosphere::earth(
        scattering_mediums.add(ScatteringMedium::earth(256, 256)),
    ));
    commands.spawn((
        DirectionalLight {
            illuminance: lux::RAW_SUNLIGHT,
            shadow_maps_enabled: true,
            ..default()
        },
        SunDisk::EARTH,
    ));

    commands.spawn((
        WorldAssetRoot(
            asset_server
                .load(GltfAssetLabel::Scene(0).from_asset("models/FlightHelmet/FlightHelmet.gltf")),
        ),
        Transform::from_rotation(Quat::from_rotation_y(-0.4)),
    ));

    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(500.0, 500.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.2, 0.2, 0.22))),
    ));

    // Small lights make the sharpest streaks.
    let bulb = meshes.add(Sphere::new(0.01));
    for (x, color) in [
        (-0.6, Color::srgb(0.4, 0.7, 1.0)),
        (0.6, Color::srgb(1.0, 0.7, 0.4)),
    ] {
        commands.spawn((
            Mesh3d(bulb.clone()),
            MeshMaterial3d(materials.add(StandardMaterial::default())),
            PointLight {
                color,
                shadow_maps_enabled: true,
                ..default()
            },
            NotShadowCaster,
            Transform::from_xyz(x, 0.7, -0.5),
        ));
    }
}

/// Drifts the camera slowly in and out, and from side to side.
fn move_camera(time: Res<Time>, mut camera: Single<&mut Transform, With<Camera3d>>) {
    let (sin, cos) = ops::sin_cos(0.2 * time.elapsed_secs());
    **camera = Transform::from_xyz(0.35 * sin, 0.42, 1.05 + 0.25 * cos)
        .looking_at(Vec3::new(0.0, 0.44, 0.0), Vec3::Y);
}

/// Circles the sun behind the helmet, so that it rises and sets.
fn move_sun(time: Res<Time>, mut sun: Single<&mut Transform, With<DirectionalLight>>) {
    let (sin, cos) = ops::sin_cos(0.3 * time.elapsed_secs());
    **sun = Transform::from_xyz(0.5 * sin, 0.3 * cos, -1.0).looking_at(Vec3::ZERO, Vec3::Y);
}

/// Turns the lamps up as the sun sinks below the horizon, so that their flares grow.
fn fade_lamps(
    sun: Single<&Transform, With<DirectionalLight>>,
    mut lamps: Query<(&mut PointLight, &MeshMaterial3d<StandardMaterial>)>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let brightness = (-4.0 * sun.translation.y).clamp(0.0, 1.0).squared();
    for (mut light, material) in &mut lamps {
        light.intensity = 1_000_000.0 * brightness;
        // Only light far brighter than the rest of the image makes a visible flare.
        materials.get_mut(material).unwrap().emissive =
            light.color.to_linear() * 60_000.0 * brightness;
    }
}

/// What a button in the UI changes.
#[derive(Clone)]
struct Change(fn(&mut LensFlare));

impl Default for Change {
    fn default() -> Self {
        Self(|_| {})
    }
}

fn setup_ui(mut commands: Commands) {
    commands.spawn_scene(bsn! {
        @main_ui_node_scene()
        Children [
            @feathers_option_buttons(
                "Aperture",
                &[
                    (Change(|flare| flare.aperture = Aperture::iris(6)), "Camera"),
                    (Change(|flare| flare.aperture = Aperture::reflector()), "Telescope"),
                    (Change(|flare| flare.aperture = Aperture::human_pupil()), "Eye"),
                ],
                0,
            )
            --
            @feathers_option_buttons(
                "Lens",
                &[
                    (Change(|flare| flare.lens = LensDesign::wide_angle_24mm()), "Wide angle"),
                    (Change(|flare| flare.lens = LensDesign::double_gauss()), "Standard"),
                    (Change(|flare| flare.lens = LensDesign::telephoto_180mm()), "Telephoto"),
                ],
                0,
            )
            --
            @feathers_option_buttons(
                "Ghosts",
                &[
                    (Change(|flare| flare.ghost_intensity = 2.0), "On"),
                    (Change(|flare| flare.ghost_intensity = 0.0), "Off"),
                ],
                0,
            )
        ]
    });
}

fn change_setting(
    event: On<ValueChange<Entity>>,
    options: Query<&RadioButtonOptionValue<Change>>,
    mut flare: Single<&mut LensFlare>,
) {
    if let Ok(RadioButtonOptionValue(Change(change))) = options.get(event.value) {
        change(&mut flare);
    }
}
