//! Demonstrates CSS Grid named template areas and named grid lines.

use bevy::{color::palettes::tailwind::*, prelude::*};

fn main() {
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                resolution: (900, 600).into(),
                title: "Bevy Named CSS Grid Example".to_string(),
                ..default()
            }),
            ..default()
        }))
        .add_systems(Startup, spawn_layout)
        .run();
}

fn spawn_layout(mut commands: Commands) {
    commands.spawn(Camera2d);

    let areas = GridTemplateAreas::parse(&[
        "header  header header",
        "sidebar main   inspector",
        "footer  footer footer",
    ])
    .expect("valid grid template areas");

    commands
        .spawn((
            Node {
                display: Display::Grid,
                width: percent(100),
                height: percent(100),
                padding: UiRect::all(px(12)),
                row_gap: px(12),
                column_gap: px(12),
                grid_template_columns: vec![
                    GridTrack::px(180.0),
                    GridTrack::flex(1.0),
                    GridTrack::px(200.0),
                ],
                grid_template_rows: vec![
                    GridTrack::px(64.0),
                    GridTrack::flex(1.0),
                    GridTrack::px(48.0),
                ],
                grid_template_areas: Some(areas),
                ..default()
            },
            BackgroundColor(SLATE_950.into()),
        ))
        .with_children(|parent| {
            // Header placed by named area
            spawn_panel(parent, "header", "Header (area: header)", SKY_700.into());

            // Sidebar placed by named area
            spawn_panel(
                parent,
                "sidebar",
                "Sidebar\n(area: sidebar)",
                INDIGO_700.into(),
            );

            // Main area containing a nested grid with named lines
            parent
                .spawn((
                    Node {
                        display: Display::Grid,
                        grid_row: GridPlacement::area("main"),
                        grid_column: GridPlacement::area("main"),
                        padding: UiRect::all(px(12)),
                        row_gap: px(8),
                        column_gap: px(8),
                        grid_template_columns: vec![
                            GridTrack::px(80.0),
                            GridTrack::flex(1.0),
                            GridTrack::px(80.0),
                        ],
                        grid_template_rows: vec![GridTrack::px(40.0), GridTrack::flex(1.0)],
                        grid_template_column_names: vec![
                            vec!["outer-start".into()],
                            vec!["content-start".into()],
                            vec!["content-end".into()],
                            vec!["outer-end".into()],
                        ],
                        grid_template_row_names: vec![
                            vec!["top".into()],
                            vec!["body-start".into()],
                            vec!["body-end".into()],
                        ],
                        ..default()
                    },
                    BackgroundColor(SLATE_800.into()),
                ))
                .with_children(|main| {
                    // Banner spanning from `outer-start` to `outer-end`
                    main.spawn((
                        Node {
                            grid_column: GridPlacement::named_start_end("outer-start", "outer-end"),
                            grid_row: GridPlacement::named_start("top"),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            ..default()
                        },
                        BackgroundColor(TEAL_700.into()),
                    ))
                    .with_child(Text::new("Main Banner (outer-start / outer-end)"));

                    // Center card spanning `content-start` to `content-end`
                    main.spawn((
                        Node {
                            grid_column: GridPlacement::named_start_end(
                                "content-start",
                                "content-end",
                            ),
                            grid_row: GridPlacement::named_start_end("body-start", "body-end"),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            ..default()
                        },
                        BackgroundColor(EMERALD_700.into()),
                    ))
                    .with_child(Text::new("Center Card\n(content-start / content-end)"));
                });

            // Inspector placed by named area
            spawn_panel(
                parent,
                "inspector",
                "Inspector\n(area: inspector)",
                VIOLET_700.into(),
            );

            // Footer placed by named area
            spawn_panel(parent, "footer", "Footer (area: footer)", SLATE_700.into());
        });
}

fn spawn_panel(parent: &mut ChildSpawnerCommands, area: &'static str, label: &str, color: Color) {
    parent
        .spawn((
            Node {
                grid_row: GridPlacement::area(area),
                grid_column: GridPlacement::area(area),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                padding: UiRect::all(px(8)),
                ..default()
            },
            BackgroundColor(color),
        ))
        .with_child(Text::new(label));
}
