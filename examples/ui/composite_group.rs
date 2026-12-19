//! Compares fading a panel node by node with fading it as a group using [`UiOpacityMaterial`].

use bevy::prelude::*;

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_systems(Startup, setup)
        .run();
}

fn panel(label: &str, alpha: f32) -> impl Bundle {
    (
        Node {
            width: px(220),
            height: px(260),
            border: px(8).all(),
            padding: px(12).all(),
            ..default()
        },
        BackgroundColor(Color::srgba(0.1, 0.2, 0.8, alpha)),
        BorderColor::all(Color::srgba(1., 1., 1., alpha)),
        children![
            (Text::new(label), TextColor(Color::srgba(1., 1., 1., alpha))),
            (
                Node {
                    position_type: PositionType::Absolute,
                    left: px(30),
                    top: px(70),
                    width: px(130),
                    height: px(130),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.9, 0.1, 0.1, alpha)),
            ),
            (
                Node {
                    position_type: PositionType::Absolute,
                    left: px(90),
                    top: px(110),
                    width: px(130),
                    height: px(130),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.1, 0.8, 0.1, alpha)),
            ),
        ],
    )
}

fn setup(mut commands: Commands, mut materials: ResMut<Assets<UiOpacityMaterial>>) {
    commands.spawn(Camera2d);

    let half_opacity = materials.add(UiOpacityMaterial { opacity: 0.5 });

    commands.spawn((
        Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            ..default()
        },
        Children::spawn(SpawnIter((0..12).map(|i| {
            (
                Node {
                    flex_grow: 1.,
                    ..default()
                },
                BackgroundColor(if i % 2 == 0 {
                    Color::BLACK
                } else {
                    Color::srgb(0.9, 0.8, 0.2)
                }),
            )
        }))),
    ));

    commands.spawn((
        Node {
            width: percent(100),
            height: percent(100),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceEvenly,
            ..default()
        },
        children![
            panel("per node alpha 0.5", 0.5),
            (
                panel("group opacity 0.5", 1.),
                UiCompositeMaterialNode(half_opacity.clone())
            ),
            (
                Node::default(),
                UiCompositeMaterialNode(half_opacity.clone()),
                children![(
                    panel("nested groups 0.5 x 0.5", 1.),
                    UiCompositeMaterialNode(half_opacity.clone())
                )],
            ),
            (
                Node::default(),
                UiCompositeMaterialNode(half_opacity.clone()),
                UiTransform::from_rotation(Rot2::degrees(20.)),
                children![
                    (
                        panel("rotated, with overflow", 1.),
                        Outline::new(px(6), px(4), Color::WHITE),
                    ),
                    (
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(170),
                            top: px(-60),
                            width: px(120),
                            height: px(120),
                            ..default()
                        },
                        BackgroundColor(Color::srgb(0.8, 0.1, 0.8)),
                    ),
                ],
            ),
        ],
    ));
}
