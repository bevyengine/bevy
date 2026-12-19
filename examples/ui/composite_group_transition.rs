//! Slides and fades notifications in and out, each as a single image, using [`UiOpacityMaterial`].

use bevy::prelude::*;

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_systems(Startup, setup)
        .add_systems(Update, animate_toasts)
        .run();
}

#[derive(Component)]
struct Toast {
    delay: f32,
}

fn toast(
    title: &str,
    message: &str,
    color: Color,
    delay: f32,
    material: Handle<UiOpacityMaterial>,
) -> impl Bundle {
    (
        Node {
            width: px(380),
            padding: px(14).all(),
            column_gap: px(14),
            align_items: AlignItems::Center,
            border: px(2).all(),
            border_radius: BorderRadius::all(px(12)),
            ..default()
        },
        BackgroundColor(Color::srgb(0.15, 0.15, 0.2)),
        BorderColor::all(Color::WHITE),
        BoxShadow(vec![ShadowStyle {
            color: Color::BLACK.with_alpha(0.8),
            x_offset: px(0),
            y_offset: px(8),
            spread_radius: px(0),
            blur_radius: px(16),
        }]),
        UiCompositeMaterialNode(material),
        UiTransform::default(),
        Toast { delay },
        children![
            (
                Node {
                    width: px(48),
                    height: px(48),
                    border_radius: BorderRadius::MAX,
                    ..default()
                },
                BackgroundColor(color),
            ),
            (
                Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                    ..default()
                },
                children![
                    Text::new(title),
                    (
                        Text::new(message),
                        TextFont::from_font_size(14.),
                        TextColor(Color::srgb(0.7, 0.7, 0.7)),
                    ),
                ],
            ),
        ],
    )
}

fn setup(mut commands: Commands, mut materials: ResMut<Assets<UiOpacityMaterial>>) {
    commands.spawn(Camera2d);

    // Each notification has its own material, so that each can have a different opacity.
    let mut material = || materials.add(UiOpacityMaterial { opacity: 0. });

    // A busy background, so it is easy to see what shows through the notifications.
    commands.spawn((
        Node {
            width: percent(100),
            height: percent(100),
            ..default()
        },
        Children::spawn(SpawnIter((0..16).map(|i| {
            (
                Node {
                    flex_grow: 1.,
                    ..default()
                },
                BackgroundColor(Color::hsl(i as f32 * 22.5, 0.6, 0.5)),
            )
        }))),
    ));

    commands.spawn((
        Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::End,
            padding: px(30).all(),
            row_gap: px(20),
            ..default()
        },
        children![
            toast(
                "Download complete",
                "bevy.zip was saved",
                Color::srgb(0.2, 0.7, 0.3),
                0.,
                material(),
            ),
            toast(
                "Low battery",
                "15% remaining",
                Color::srgb(0.9, 0.6, 0.1),
                0.4,
                material(),
            ),
            toast(
                "Connection lost",
                "Trying to reconnect",
                Color::srgb(0.8, 0.2, 0.2),
                0.8,
                material(),
            ),
        ],
    ));
}

fn animate_toasts(
    time: Res<Time>,
    mut materials: ResMut<Assets<UiOpacityMaterial>>,
    mut toasts: Query<(
        &Toast,
        &UiCompositeMaterialNode<UiOpacityMaterial>,
        &mut UiTransform,
    )>,
) {
    for (toast, material, mut transform) in &mut toasts {
        // Each notification takes half a second to appear, stays for two seconds and takes half
        // a second to disappear.
        let t = (time.elapsed_secs() - toast.delay).rem_euclid(4.);
        let shown = (t / 0.5).min((3. - t) / 0.5).clamp(0., 1.);
        let eased = shown * shown * (3. - 2. * shown);

        // The opacity applies to the notification as a whole, the icon and text don't fade
        // separately from the background behind them.
        if let Some(mut material) = materials.get_mut(&material.0) {
            material.opacity = eased;
        }
        transform.translation = Val2::px(120. * (1. - eased), 0.);
        transform.scale = Vec2::splat(0.9 + 0.1 * eased);
    }
}
