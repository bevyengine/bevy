//! Draws a group of UI nodes using a custom [`UiCompositeMaterial`].

use bevy::{prelude::*, reflect::TypePath, render::render_resource::*, shader::ShaderRef};

/// This example uses a shader source file from the assets subdirectory
const SHADER_ASSET_PATH: &str = "shaders/custom_ui_composite_material.wesl";

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_plugins(UiCompositeMaterialPlugin::<CustomCompositeMaterial>::default())
        .add_systems(Startup, setup)
        .add_systems(Update, animate)
        .run();
}

#[derive(AsBindGroup, Asset, TypePath, Debug, Clone)]
struct CustomCompositeMaterial {
    /// x: the strength of the effect, y: time in seconds
    #[uniform(0)]
    settings: Vec4,
}

impl UiCompositeMaterial for CustomCompositeMaterial {
    fn fragment_shader() -> ShaderRef {
        SHADER_ASSET_PATH.into()
    }
}

fn setup(mut commands: Commands, mut materials: ResMut<Assets<CustomCompositeMaterial>>) {
    commands.spawn(Camera2d);

    commands.spawn((
        Node {
            width: percent(100),
            height: percent(100),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceEvenly,
            ..default()
        },
        BackgroundColor(Color::srgb(0.6, 0.6, 0.6)),
        children![(
            UiCompositeNode::from_handle(materials.add(CustomCompositeMaterial {
                settings: Vec4::new(1., 0., 0., 0.),
            })),
            Node {
                width: px(420),
                padding: px(20).all(),
                flex_direction: FlexDirection::Column,
                row_gap: px(16),
                border: px(4).all(),
                border_radius: BorderRadius::all(px(16)),
                ..default()
            },
            BackgroundColor(Color::srgb(0.1, 0.15, 0.4)),
            BorderColor::all(Color::WHITE),
            children![
                (
                    Text::new("Custom Composite Material"),
                    TextFont::from_font_size(30.)
                ),
                (
                    Node {
                        column_gap: px(12),
                        ..default()
                    },
                    Children::spawn(SpawnIter((0..5).map(|i| {
                        (
                            Node {
                                width: px(64),
                                height: px(64),
                                border_radius: BorderRadius::all(px(8)),
                                ..default()
                            },
                            BackgroundColor(Color::hsl(i as f32 * 72., 0.9, 0.55)),
                        )
                    }))),
                ),
                Text::new(
                    "This panel is drawn to a texture, which is then drawn using the material."
                ),
            ],
        )],
    ));
}

fn animate(
    time: Res<Time>,
    mut materials: ResMut<Assets<CustomCompositeMaterial>>,
    material_nodes: Query<&UiCompositeNode<CustomCompositeMaterial>>,
) {
    for material_node in &material_nodes {
        if let Some(mut material) = material_node
            .handle()
            .and_then(|handle| materials.get_mut(handle))
        {
            material.settings.y = time.elapsed_secs();
        }
    }
}
