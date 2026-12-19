//! Drag the highlights on the right to move the focal points. Press R to reset.

use bevy::prelude::*;

#[derive(Component, Clone, Default)]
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

    commands.spawn_scene(bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            row_gap: px(18),
        }
        Children [
            Text::new("Radial gradients")
            TextFont { font_size: px(32) }
            --
            Text::new("Drag either shape on the right to move its highlight. Press R to reset.")
            TextColor(Color::srgb_u8(185, 200, 225))
            --
            Node { column_gap: px(64) }
            Children [
                @gradient_column(false)
                --
                @gradient_column(true)
            ]
        ]
    });
}

fn gradient_column(interactive: bool) -> impl Scene {
    let label = if interactive {
        "Interactive"
    } else {
        "Centered"
    };

    bsn! {
        Node {
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            row_gap: px(28),
        }
        Children [
            Text::new(label)
            TextFont { font_size: px(20) }
            --
            @swatch(
                interactive,
                (224, 224),
                RadialGradientShape::Circle(percent(50)),
                Color::srgb_u8(22, 196, 211),
                Color::srgb_u8(21, 48, 136),
            )
            --
            @swatch(
                interactive,
                (352, 160),
                RadialGradientShape::Ellipse(percent(50), percent(50)),
                Color::srgb_u8(255, 144, 65),
                Color::srgb_u8(142, 31, 86),
            )
        ]
    }
}

fn swatch(
    interactive: bool,
    (width, height): (i32, i32),
    shape: RadialGradientShape,
    accent: Color,
    rim: Color,
) -> impl Scene {
    bsn! {
        Node {
            width: px(width),
            height: px(height),
            border_radius: BorderRadius::MAX_ELLIPTICAL,
        }
        BackgroundGradient::from(RadialGradient {
            shape,
            stops: vec![Color::WHITE.into(), accent.into(), rim.into()],
            ..default()
        })
        @{interactive.then_some(bsn! { Interactive })}
    }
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
        if (reset || position.is_some())
            && let Some(Gradient::Radial(gradient)) = background.0.first_mut()
        {
            update_focus(gradient, position, reset);
        }
    }
}

fn update_focus(gradient: &mut RadialGradient, cursor: Option<Vec2>, reset: bool) {
    if reset {
        gradient.focal_offset = default();
    } else if let Some(position) = cursor {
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
