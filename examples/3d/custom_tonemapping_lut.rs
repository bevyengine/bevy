//! Tonemaps a camera through a lookup table built in code, next to a camera
//! that uses a built-in tonemapping method.

use bevy::{
    asset::RenderAssetUsages,
    camera::Viewport,
    core_pipeline::tonemapping::{CustomTonemappingLut, Tonemapping},
    image::ImageSampler,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    window::WindowResized,
};

/// The number of texels along each axis of the lookup table.
const LUT_SIZE: u32 = 33;

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_systems(Startup, setup)
        .add_systems(Update, set_camera_viewports)
        .run();
}

/// The half of the window a camera draws to, 0 for the left and 1 for the right.
#[derive(Component)]
struct Side(u32);

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
) {
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(12.0, 12.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.4, 0.4, 0.4))),
    ));

    let sphere = meshes.add(Sphere::new(0.3));
    let colors = [
        LinearRgba::rgb(1.0, 0.1, 0.05),
        LinearRgba::rgb(0.1, 1.0, 0.1),
        LinearRgba::rgb(0.1, 0.2, 1.0),
        LinearRgba::rgb(1.0, 0.8, 0.2),
        LinearRgba::WHITE,
    ];
    for (i, color) in colors.into_iter().enumerate() {
        commands.spawn((
            Mesh3d(sphere.clone()),
            MeshMaterial3d(materials.add(StandardMaterial {
                base_color: color.into(),
                emissive: color * (ops::exp2(i as f32) - 1.0),
                ..default()
            })),
            Transform::from_xyz((i as f32 - 2.0) * 0.8, 0.3, 0.0),
        ));
    }

    commands.spawn((
        DirectionalLight::default(),
        Transform::from_xyz(2.0, 4.0, 3.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    let lut = images.add(warm_lut());
    let transform =
        Transform::from_xyz(0.0, 2.5, 7.0).looking_at(Vec3::new(0.0, 0.3, 0.0), Vec3::Y);
    for (side, tonemapping, label) in [
        (0, Tonemapping::TonyMcMapface, "Tonemapping::TonyMcMapface"),
        (1, Tonemapping::CustomLut, "Tonemapping::CustomLut"),
    ] {
        let mut camera = commands.spawn((
            Camera3d::default(),
            Camera {
                order: side as isize,
                ..default()
            },
            tonemapping,
            transform,
            Side(side),
        ));
        if tonemapping == Tonemapping::CustomLut {
            camera.insert(CustomTonemappingLut { image: lut.clone() });
        }
        let camera = camera.id();

        commands.spawn((
            UiTargetCamera(camera),
            Text::new(label),
            Node {
                margin: px(12).all(),
                ..default()
            },
        ));
    }
}

/// Builds a lookup table that compresses highlights and warms the image.
fn warm_lut() -> Image {
    let size = Extent3d {
        width: LUT_SIZE,
        height: LUT_SIZE,
        depth_or_array_layers: LUT_SIZE,
    };
    let mut image = Image::new_fill(
        size,
        TextureDimension::D3,
        &[0; 8],
        TextureFormat::Rgba16Float,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::linear();

    let input = |texel| CustomTonemappingLut::texel_input(texel, LUT_SIZE);
    let tint = Vec3::new(1.0, 0.85, 0.65);
    for z in 0..LUT_SIZE {
        for y in 0..LUT_SIZE {
            for x in 0..LUT_SIZE {
                let scene = Vec3::new(input(x), input(y), input(z));
                let display = scene / (scene + 1.0) * tint;
                image
                    .set_color_at_3d(x, y, z, Color::linear_rgb(display.x, display.y, display.z))
                    .unwrap();
            }
        }
    }
    image
}

fn set_camera_viewports(
    windows: Query<&Window>,
    mut window_resized_reader: MessageReader<WindowResized>,
    mut cameras: Query<(&Side, &mut Camera)>,
) {
    for window_resized in window_resized_reader.read() {
        let Ok(window) = windows.get(window_resized.window) else {
            continue;
        };
        let size = UVec2::new(window.physical_width() / 2, window.physical_height());
        for (side, mut camera) in &mut cameras {
            camera.viewport = Some(Viewport {
                physical_position: UVec2::new(side.0 * size.x, 0),
                physical_size: size,
                ..default()
            });
        }
    }
}
