//! Compare a centered radial gradient with a movable focal point.
//! Drag either shape in the right column. Press R to restore the centered highlights.

use bevy::prelude::*;

#[derive(Component)]
struct Interactive;

fn main() {
    App::new()
        .insert_resource(ClearColor(Color::srgb_u8(15, 20, 34)))
        .add_plugins(DefaultPlugins)
        .add_systems(Startup, setup)
        .add_systems(Update, follow_pointer)
        .run();
}

fn setup(mut commands: Commands) {
    commands.spawn(Camera2d);

    commands
        .spawn(Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            row_gap: px(18),
            ..default()
        })
        .with_children(|root| {
            root.spawn((
                Text::new("Radial gradients"),
                TextFont {
                    font_size: FontSize::Px(32.),
                    ..default()
                },
            ));
            root.spawn((
                Text::new(
                    "Drag either shape on the right to move its highlight. Press R to reset.",
                ),
                TextColor(Color::srgb_u8(185, 200, 225)),
            ));
            root.spawn(Node {
                column_gap: px(64),
                ..default()
            })
            .with_children(|row| {
                for interactive in [false, true] {
                    row.spawn(Node {
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Center,
                        row_gap: px(28),
                        ..default()
                    })
                    .with_children(|column| {
                        column.spawn((
                            Text::new(if interactive {
                                "Interactive"
                            } else {
                                "Centered"
                            }),
                            TextFont {
                                font_size: FontSize::Px(20.),
                                ..default()
                            },
                        ));
                        for (width, height, shape, accent, rim) in [
                            (
                                224,
                                224,
                                RadialGradientShape::Circle(percent(50)),
                                Color::srgb_u8(22, 196, 211),
                                Color::srgb_u8(21, 48, 136),
                            ),
                            (
                                352,
                                160,
                                RadialGradientShape::Ellipse(percent(50), percent(50)),
                                Color::srgb_u8(255, 144, 65),
                                Color::srgb_u8(142, 31, 86),
                            ),
                        ] {
                            let mut node = column.spawn((
                                Node {
                                    width: px(width),
                                    height: px(height),
                                    border_radius: BorderRadius::MAX_ELLIPTICAL,
                                    ..default()
                                },
                                BackgroundGradient::from(RadialGradient {
                                    shape,
                                    stops: vec![Color::WHITE.into(), accent.into(), rim.into()],
                                    ..default()
                                }),
                            ));
                            if interactive {
                                node.insert(Interactive);
                            }
                        }
                    });
                }
            });
        });
}

fn follow_pointer(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    window: Single<&Window>,
    mut gradients: Query<
        (&ComputedNode, &UiGlobalTransform, &mut BackgroundGradient),
        With<Interactive>,
    >,
) {
    let reset = keys.just_pressed(KeyCode::KeyR);
    if !reset && !mouse.pressed(MouseButton::Left) {
        return;
    }
    let cursor = window.physical_cursor_position();
    for (node, transform, mut background) in &mut gradients {
        let position = cursor
            .filter(|&point| node.contains_point(*transform, point))
            .and_then(|point| node.normalize_point(*transform, point));
        if reset || position.is_some() {
            if let Gradient::Radial(gradient) = &mut background.0[0] {
                update_focus(gradient, position, reset);
            }
        }
    }
}

fn update_focus(gradient: &mut RadialGradient, cursor: Option<Vec2>, reset: bool) {
    if reset {
        gradient.focal_offset = default();
    } else if let Some(position) = cursor {
        // The normalized point is measured in node fractions from the center.
        gradient.focal_offset = UiPosition::CENTER.at_percent(100. * position.x, 100. * position.y);
    }
}
#[test]
fn pointer_offset() {
    let mut g = RadialGradient::default();
    update_focus(&mut g, Some(Vec2::new(-0.25, 0.125)), false);
    assert_eq!(g.focal_offset, UiPosition::CENTER.at_percent(-25., 12.5));
    update_focus(&mut g, None, false);
    assert_eq!(g.focal_offset, UiPosition::CENTER.at_percent(-25., 12.5));
    assert_eq!(g.position, UiPosition::CENTER);
}

#[test]
fn reset_takes_priority() {
    let mut g = RadialGradient {
        focal_offset: UiPosition::LEFT,
        ..default()
    };
    update_focus(&mut g, Some(Vec2::X), true);
    assert_eq!(g, RadialGradient::default());
}
