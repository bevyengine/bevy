//! Shows the color filters that a [`UiCompositeNode`] can apply to a group of UI nodes.

use bevy::prelude::*;

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_systems(Startup, setup)
        .run();
}

fn panel(label: &str, color_filter: UiColorFilterMaterial) -> impl Bundle {
    (
        Node {
            width: px(280),
            padding: px(14).all(),
            flex_direction: FlexDirection::Column,
            row_gap: px(10),
            border: px(3).all(),
            border_radius: BorderRadius::all(px(10)),
            ..default()
        },
        BackgroundColor(Color::srgb(0.1, 0.15, 0.4)),
        BorderColor::all(Color::WHITE),
        UiCompositeNode::from(color_filter),
        children![
            Text::new(label),
            (
                Node {
                    column_gap: px(6),
                    ..default()
                },
                Children::spawn(SpawnIter((0..6).map(|i| {
                    (
                        Node {
                            flex_grow: 1.,
                            height: px(50),
                            border_radius: BorderRadius::all(px(6)),
                            ..default()
                        },
                        BackgroundColor(Color::hsl(i as f32 * 60., 0.9, 0.5)),
                    )
                }))),
            ),
            (
                Node::default(),
                Children::spawn(SpawnIter((0..8).map(|i| {
                    (
                        Node {
                            flex_grow: 1.,
                            height: px(30),
                            ..default()
                        },
                        BackgroundColor(Color::srgb_from_array([i as f32 / 7.; 3])),
                    )
                }))),
            ),
        ],
    )
}

fn setup(mut commands: Commands) {
    commands.spawn(Camera2d);

    commands.spawn((
        Node {
            width: percent(100),
            height: percent(100),
            flex_wrap: FlexWrap::Wrap,
            align_content: AlignContent::Center,
            justify_content: JustifyContent::Center,
            column_gap: px(24),
            row_gap: px(24),
            padding: px(24).all(),
            ..default()
        },
        BackgroundColor(Color::srgb(0.5, 0.5, 0.5)),
        children![
            panel("no filter", UiColorFilterMaterial::default()),
            panel(
                "tint",
                UiColorFilterMaterial {
                    tint: Color::srgb(1., 0.6, 0.2),
                    ..default()
                }
            ),
            panel(
                "brightness 1.6",
                UiColorFilterMaterial {
                    brightness: 1.6,
                    ..default()
                }
            ),
            panel(
                "brightness 0.4",
                UiColorFilterMaterial {
                    brightness: 0.4,
                    ..default()
                }
            ),
            panel(
                "contrast 1.8",
                UiColorFilterMaterial {
                    contrast: 1.8,
                    ..default()
                }
            ),
            panel(
                "contrast 0.4",
                UiColorFilterMaterial {
                    contrast: 0.4,
                    ..default()
                }
            ),
            panel(
                "saturation 0",
                UiColorFilterMaterial {
                    saturation: 0.,
                    ..default()
                }
            ),
            panel(
                "saturation 2",
                UiColorFilterMaterial {
                    saturation: 2.,
                    ..default()
                }
            ),
            panel(
                "hue rotation 120 degrees",
                UiColorFilterMaterial {
                    hue_rotation: 120f32.to_radians(),
                    ..default()
                }
            ),
            panel(
                "opacity 0.5",
                UiColorFilterMaterial {
                    opacity: 0.5,
                    ..default()
                }
            ),
            panel(
                "combined",
                UiColorFilterMaterial {
                    opacity: 0.8,
                    tint: Color::srgb(0.7, 0.9, 1.),
                    contrast: 1.3,
                    saturation: 0.3,
                    ..default()
                }
            ),
        ],
    ));
}
