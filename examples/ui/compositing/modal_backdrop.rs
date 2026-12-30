//! Dims an interface behind a dialog that fades in.

use bevy::prelude::*;

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_systems(Startup, setup)
        .add_systems(Update, animate_dialog)
        .run();
}

#[derive(Component)]
struct Interface;

#[derive(Component)]
struct Dialog;

fn shadow() -> BoxShadow {
    BoxShadow(vec![ShadowStyle {
        color: Color::BLACK.with_alpha(0.7),
        x_offset: px(0),
        y_offset: px(6),
        spread_radius: px(0),
        blur_radius: px(12),
    }])
}

fn interface() -> impl Bundle {
    (
        Node {
            width: percent(100),
            height: percent(100),
            ..default()
        },
        BackgroundColor(Color::srgb(0.85, 0.87, 0.9)),
        UiCompositeNode::opacity(1.),
        Interface,
        children![
            (
                Node {
                    width: px(220),
                    padding: px(16).all(),
                    flex_direction: FlexDirection::Column,
                    row_gap: px(12),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.15, 0.2, 0.35)),
                Children::spawn(SpawnIter((0..6).map(|i| {
                    (
                        Node {
                            height: px(36),
                            border_radius: BorderRadius::all(px(6)),
                            ..default()
                        },
                        BackgroundColor(Color::srgb(0.3, 0.4, 0.6 + 0.05 * i as f32)),
                    )
                }))),
            ),
            (
                Node {
                    flex_grow: 1.,
                    padding: px(24).all(),
                    column_gap: px(24),
                    row_gap: px(24),
                    flex_wrap: FlexWrap::Wrap,
                    align_content: AlignContent::Start,
                    ..default()
                },
                Children::spawn(SpawnIter((0..8).map(|i| {
                    (
                        Node {
                            width: px(200),
                            height: px(140),
                            padding: px(12).all(),
                            border_radius: BorderRadius::all(px(10)),
                            ..default()
                        },
                        BackgroundColor(Color::hsl(i as f32 * 45., 0.7, 0.6)),
                        shadow(),
                        children![(Text::new(format!("Card {i}")), TextColor(Color::BLACK))],
                    )
                }))),
            ),
        ],
    )
}

fn dialog() -> impl Bundle {
    (
        Node {
            position_type: PositionType::Absolute,
            width: percent(100),
            height: percent(100),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            ..default()
        },
        children![(
            Node {
                width: px(420),
                padding: px(24).all(),
                flex_direction: FlexDirection::Column,
                row_gap: px(20),
                border: px(2).all(),
                border_radius: BorderRadius::all(px(14)),
                ..default()
            },
            BackgroundColor(Color::WHITE),
            BorderColor::all(Color::srgb(0.15, 0.2, 0.35)),
            shadow(),
            UiCompositeNode::opacity(0.),
            UiTransform::default(),
            Dialog,
            children![
                (
                    Text::new("Discard changes?"),
                    TextFont::from_font_size(28.),
                    TextColor(Color::BLACK),
                ),
                (
                    Text::new("Your unsaved changes will be lost."),
                    TextColor(Color::srgb(0.3, 0.3, 0.3)),
                ),
                (
                    Node {
                        align_self: AlignSelf::End,
                        padding: UiRect::axes(px(24), px(10)),
                        border_radius: BorderRadius::all(px(8)),
                        ..default()
                    },
                    BackgroundColor(Color::srgb(0.8, 0.2, 0.2)),
                    children![Text::new("Discard")],
                ),
            ],
        )],
    )
}

fn setup(mut commands: Commands) {
    commands.spawn(Camera2d);
    commands.spawn(interface());
    commands.spawn(dialog());
}

fn animate_dialog(
    time: Res<Time>,
    mut interface: Single<&mut UiCompositeNode, (With<Interface>, Without<Dialog>)>,
    dialog: Single<(&mut UiCompositeNode, &mut UiTransform, &mut Visibility), With<Dialog>>,
) {
    // The dialog opens and closes every four seconds.
    let t = time.elapsed_secs().rem_euclid(4.);
    let open = ((t - 1.) / 0.4).min((3.4 - t) / 0.4).clamp(0., 1.);
    let eased = open * open * (3. - 2. * open);

    // The whole interface fades towards the clear color and loses its color as one image.
    if let Some(color_filter) = interface.get_mut() {
        color_filter.opacity = 1. - 0.7 * eased;
        color_filter.saturation = 1. - eased;
    }

    let (mut group, mut transform, mut visibility) = dialog.into_inner();
    if let Some(color_filter) = group.get_mut() {
        color_filter.opacity = eased;
    }
    transform.scale = Vec2::splat(0.85 + 0.15 * eased);
    visibility.set_if_neq(if eased > 0. {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    });
}
