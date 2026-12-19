//! Crossfades between overlapping pages using [`UiOpacityMaterial`].

use bevy::prelude::*;

const PAGES: [(&str, Color, Color); 3] = [
    (
        "Inventory",
        Color::srgb(0.12, 0.2, 0.35),
        Color::srgb(0.9, 0.7, 0.2),
    ),
    (
        "Skills",
        Color::srgb(0.3, 0.12, 0.3),
        Color::srgb(0.3, 0.8, 0.9),
    ),
    (
        "Map",
        Color::srgb(0.1, 0.3, 0.2),
        Color::srgb(0.9, 0.4, 0.3),
    ),
];

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_systems(Startup, setup)
        .add_systems(Update, crossfade_pages)
        .run();
}

#[derive(Component)]
struct Page(usize);

fn page(index: usize, material: Handle<UiOpacityMaterial>) -> impl Bundle {
    let (title, background, accent) = PAGES[index];
    (
        Node {
            position_type: PositionType::Absolute,
            width: percent(100),
            height: percent(100),
            padding: px(24).all(),
            flex_direction: FlexDirection::Column,
            row_gap: px(16),
            ..default()
        },
        BackgroundColor(background),
        UiCompositeMaterialNode(material),
        ZIndex(0),
        Page(index),
        children![
            (Text::new(title), TextFont::from_font_size(36.)),
            (
                Node {
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(16),
                    row_gap: px(16),
                    ..default()
                },
                Children::spawn(SpawnIter((0..4 + 3 * index).map(move |i| {
                    (
                        Node {
                            width: px(90 + 30 * index as i32),
                            height: px(90),
                            border: px(3).all(),
                            border_radius: BorderRadius::all(px(10 + 15 * index as i32)),
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::Center,
                            ..default()
                        },
                        BackgroundColor(accent),
                        BorderColor::all(Color::WHITE),
                        children![(Text::new(format!("{i}")), TextColor(Color::BLACK))],
                    )
                }))),
            ),
        ],
    )
}

fn setup(mut commands: Commands, mut materials: ResMut<Assets<UiOpacityMaterial>>) {
    commands.spawn(Camera2d);

    // Each page has its own material, so that each can have a different opacity.
    let mut material = || materials.add(UiOpacityMaterial { opacity: 1. });

    commands.spawn((
        Node {
            width: percent(100),
            height: percent(100),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            ..default()
        },
        BackgroundColor(Color::srgb(0.8, 0.8, 0.8)),
        children![(
            Node {
                width: px(640),
                height: px(420),
                border: px(4).all(),
                overflow: Overflow::clip(),
                ..default()
            },
            BorderColor::all(Color::BLACK),
            children![
                page(0, material()),
                page(1, material()),
                page(2, material())
            ],
        )],
    ));
}

fn crossfade_pages(
    time: Res<Time>,
    mut materials: ResMut<Assets<UiOpacityMaterial>>,
    mut pages: Query<(
        &Page,
        &UiCompositeMaterialNode<UiOpacityMaterial>,
        &mut ZIndex,
        &mut Visibility,
    )>,
) {
    let t = time.elapsed_secs() / 2.;
    let current = t as usize % PAGES.len();
    let next = (current + 1) % PAGES.len();
    let fade = ((t.fract() - 0.5) * 2.).clamp(0., 1.);

    for (page, material, mut z_index, mut visibility) in &mut pages {
        // The next page fades in on top of the current page. The current page stays opaque, so
        // the background behind the pages never shows through during the transition.
        let (opacity, z) = if page.0 == current {
            (1., 0)
        } else if page.0 == next {
            (fade, 1)
        } else {
            (0., 0)
        };
        if let Some(mut material) = materials.get_mut(&material.0) {
            material.opacity = opacity;
        }
        z_index.set_if_neq(ZIndex(z));
        visibility.set_if_neq(if opacity > 0. {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
}
