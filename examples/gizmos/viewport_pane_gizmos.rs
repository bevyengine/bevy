//! Editor pane with a viewport layout select and embedded 3D viewports.
//!
//! The pane body hosts the transform + viewport-orientation gizmo scene
//! (from `transform_viewport_gizmo`) via [`ViewportNode`]. The header select
//! switches between 1–4 viewport layouts.
//!
//! Hold right mouse on a viewport to enter flythrough ([`FreeCamera`]) for that
//! view — Unity-style. Release to exit.
//!
//! Transform modes: header buttons or `W` / `E` / `R` (disabled during flythrough).
//!
//! # Known limitations (Image / `ViewportNode` path)
//!
//! Pane cameras render to an `Image` shown by [`ViewportNode`]. The scene and the
//! orientation widget show, but **mesh transform gizmos are not visible** here:
//!
//! - `TransformGizmoRenderPlugin` draws handles with an overlay camera on a
//!   private render layer that targets the **window** by default.
//! - The pane camera targets an `Image`, so the overlay never composites into the
//!   pane texture.
//! - Retargeting that overlay to the same `Image` races `ViewportNode` resize and
//!   triggers wgpu validation (depth 1×1 vs color extent). Injecting the gizmo
//!   layer onto the view camera was also unsafe for this example.
//!
//! See `transform_viewport_gizmo` for the working window-target setup. Image-based
//! editors (e.g. Jackdaw) usually draw transform handles with immediate `Gizmos`
//! in the same camera pass instead of the mesh overlay.
//!
//! Follow-up: make the transform-gizmo overlay follow `TransformGizmoCamera`'s
//! `RenderTarget` (or a same-camera Image path) without breaking resize.

use bevy::{
    app::Propagate,
    camera::RenderTarget,
    camera_controller::free_camera::{FreeCamera, FreeCameraPlugin, FreeCameraState},
    feathers::{
        containers::*,
        controls::{
            list_rows_from_strings, ButtonVariant, FeathersSelect, FeathersToolButton, OptionIndex,
        },
        dark_theme::create_dark_theme,
        display::caption,
        theme::{SurfaceLevel, ThemeBackgroundColor, ThemeContext, UiTheme},
        tokens, FeathersPlugins,
    },
    gizmos::{
        transform_gizmo::{
            TransformGizmoCamera, TransformGizmoFocus, TransformGizmoMode, TransformGizmoPlugin,
            TransformGizmoSettings,
        },
        viewport_gizmo::ViewportGizmo,
    },
    gizmos_render::viewport_gizmo_render::ViewportGizmoRenderPlugin,
    picking::{
        hover::HoverMap,
        pointer::{PointerButton, PointerId},
        Pickable,
    },
    prelude::*,
    render::render_resource::TextureFormat,
    ui::widget::ViewportNode,
    ui_widgets::{Activate, ValueChange},
};

fn main() {
    App::new()
        .add_plugins((
            DefaultPlugins,
            FreeCameraPlugin,
            MeshPickingPlugin,
            TransformGizmoPlugin,
            FeathersPlugins,
            ViewportGizmoRenderPlugin,
        ))
        .insert_resource(UiTheme(create_dark_theme()))
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (
                viewport_flythrough,
                gizmo_mode_shortcuts,
                sync_gizmo_mode_buttons,
            ),
        )
        .run();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewportLayout {
    One,
    TwoHorizontal,
    TwoVertical,
    ThreeTop,
    ThreeLeft,
    Four,
}

impl ViewportLayout {
    fn from_index(index: usize) -> Self {
        match index {
            1 => Self::TwoHorizontal,
            2 => Self::TwoVertical,
            3 => Self::ThreeTop,
            4 => Self::ThreeLeft,
            5 => Self::Four,
            _ => Self::One,
        }
    }

    fn camera_count(self) -> usize {
        match self {
            Self::One => 1,
            Self::TwoHorizontal | Self::TwoVertical => 2,
            Self::ThreeTop | Self::ThreeLeft => 3,
            Self::Four => 4,
        }
    }
}

/// Pane body that holds the current viewport grid.
#[derive(Component)]
struct ViewportGridRoot;

/// Scene camera owned by the pane grid (despawned on layout change).
#[derive(Component)]
struct PaneViewCamera;

/// Links a [`ViewportNode`] UI entity to its scene camera.
#[derive(Component)]
struct PaneViewport {
    camera: Entity,
}

/// Header tool button bound to a [`TransformGizmoMode`].
#[derive(Component, Clone, Copy, Default)]
struct GizmoModeButton(TransformGizmoMode);

const CAMERA_POSES: [Vec3; 4] = [
    Vec3::new(0.0, 4.0, 8.0),
    Vec3::new(8.0, 3.0, 0.0),
    Vec3::new(0.0, 12.0, 0.01),
    Vec3::new(-6.0, 3.0, -6.0),
];

fn setup(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn(Camera2d);

    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(10.0, 10.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.3, 0.3, 0.3))),
        Pickable::IGNORE,
    ));

    commands
        .spawn((
            Mesh3d(meshes.add(Cuboid::new(1.5, 0.15, 1.0))),
            MeshMaterial3d(materials.add(Color::srgb(0.8, 0.3, 0.3))),
            Transform::from_xyz(-2.0, 1.0, 0.0),
            TransformGizmoFocus,
        ))
        .observe(on_click_select)
        .with_children(|parent| {
            for (x, z) in [(-0.6, 0.4), (0.6, 0.4), (-0.6, -0.4), (0.6, -0.4)] {
                parent.spawn((
                    Mesh3d(meshes.add(Cuboid::new(0.1, 0.85, 0.1))),
                    MeshMaterial3d(materials.add(Color::srgb(0.6, 0.2, 0.2))),
                    Transform::from_xyz(x, -0.5, z),
                    Pickable::IGNORE,
                ));
            }
        });

    commands
        .spawn((
            Mesh3d(meshes.add(Cuboid::new(1.0, 1.0, 1.0))),
            MeshMaterial3d(materials.add(Color::srgb(0.3, 0.8, 0.3))),
            Transform::from_xyz(2.0, 0.5, 0.0),
        ))
        .observe(on_click_select);

    commands.spawn((
        DirectionalLight {
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_rotation(Quat::from_euler(EulerRot::XYZ, -0.8, 0.4, 0.0)),
    ));

    let root = commands
        .spawn((
            Node {
                width: percent(100),
                height: percent(100),
                padding: UiRect::all(px(16)),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                ..default()
            },
            ThemeBackgroundColor(tokens::WINDOW_BG),
        ))
        .id();

    let pane = commands
        .spawn((
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                flex_grow: 1.0,
                min_height: px(0),
                ..default()
            },
            ChildOf(root),
        ))
        .id();

    let header = commands
        .spawn_scene(bsn! {
            @pane_header()
            Children [
                // Left: transform mode tools
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @FeathersToolButton {
                        @variant: ButtonVariant::Primary,
                        @caption: bsn! { @caption("Translate") },
                    }
                    GizmoModeButton(TransformGizmoMode::Translate)
                    on(|_: On<Activate>, mut settings: ResMut<TransformGizmoSettings>| {
                        settings.mode = TransformGizmoMode::Translate;
                    })
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("Rotate") },
                    }
                    GizmoModeButton(TransformGizmoMode::Rotate)
                    on(|_: On<Activate>, mut settings: ResMut<TransformGizmoSettings>| {
                        settings.mode = TransformGizmoMode::Rotate;
                    })
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("Scale") },
                    }
                    GizmoModeButton(TransformGizmoMode::Scale)
                    on(|_: On<Activate>, mut settings: ResMut<TransformGizmoSettings>| {
                        settings.mode = TransformGizmoMode::Scale;
                    })
                ]
                --
                // Right: viewport layout select
                @FeathersSelect {
                    @options: list_rows_from_strings(
                        [
                            "1 Viewport",
                            "2 Viewports",
                            "2 Viewports (Alt)",
                            "3 Viewports",
                            "3 Viewports (Alt)",
                            "4 Viewports",
                        ],
                        Some(0),
                    ),
                    @max_visible: 6,
                }
                Node {
                    flex_grow: 0.0,
                    width: px(180),
                }
                on(|change: On<ValueChange<Entity>>,
                    q_options: Query<&OptionIndex>,
                    mut commands: Commands,
                    mut images: ResMut<Assets<Image>>,
                    grid: Query<Entity, With<ViewportGridRoot>>,
                    cameras: Query<Entity, With<PaneViewCamera>>,
                    children: Query<&Children>,
                | {
                    let Ok(option) = q_options.get(change.value) else {
                        return;
                    };
                    let Ok(grid_root) = grid.single() else {
                        return;
                    };
                    clear_viewport_grid(&mut commands, grid_root, &cameras, &children);
                    build_viewport_layout(
                        &mut commands,
                        &mut images,
                        grid_root,
                        ViewportLayout::from_index(option.0),
                    );
                })
            ]
        })
        .id();
    commands.entity(header).insert(ChildOf(pane));

    let grid_root = commands
        .spawn((
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                flex_grow: 1.0,
                min_height: px(0),
                padding: UiRect::ZERO,
                overflow: Overflow::clip(),
                row_gap: px(2),
                column_gap: px(2),
                ..default()
            },
            ThemeBackgroundColor(tokens::PANE_BODY_BG),
            Propagate(ThemeContext(SurfaceLevel::Higher)),
            ViewportGridRoot,
            ChildOf(pane),
        ))
        .id();

    build_viewport_layout(
        &mut commands,
        &mut images,
        grid_root,
        ViewportLayout::One,
    );
}

fn clear_viewport_grid(
    commands: &mut Commands,
    grid_root: Entity,
    cameras: &Query<Entity, With<PaneViewCamera>>,
    children: &Query<&Children>,
) {
    for camera in cameras.iter() {
        commands.entity(camera).despawn();
    }
    if let Ok(kids) = children.get(grid_root) {
        for child in kids.iter() {
            commands.entity(child).despawn();
        }
    }
}

fn grid_node(direction: FlexDirection) -> Node {
    Node {
        display: Display::Flex,
        flex_direction: direction,
        flex_grow: 1.0,
        min_height: px(0),
        padding: UiRect::ZERO,
        overflow: Overflow::clip(),
        row_gap: px(2),
        column_gap: px(2),
        ..default()
    }
}

fn build_viewport_layout(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    grid_root: Entity,
    layout: ViewportLayout,
) {
    let count = layout.camera_count();
    let mut cameras = Vec::with_capacity(count);
    for i in 0..count {
        cameras.push(spawn_pane_camera(commands, images, i, i == 0));
    }
    // Transform gizmo starts on the first view; flythrough attaches on RMB.

    match layout {
        ViewportLayout::One => {
            commands
                .entity(grid_root)
                .insert(grid_node(FlexDirection::Column));
            spawn_viewport_cell(commands, grid_root, cameras[0]);
        }
        ViewportLayout::TwoHorizontal => {
            commands
                .entity(grid_root)
                .insert(grid_node(FlexDirection::Column));
            spawn_viewport_cell(commands, grid_root, cameras[0]);
            spawn_viewport_cell(commands, grid_root, cameras[1]);
        }
        ViewportLayout::TwoVertical => {
            commands
                .entity(grid_root)
                .insert(grid_node(FlexDirection::Row));
            spawn_viewport_cell(commands, grid_root, cameras[0]);
            spawn_viewport_cell(commands, grid_root, cameras[1]);
        }
        ViewportLayout::ThreeTop => {
            commands
                .entity(grid_root)
                .insert(grid_node(FlexDirection::Column));
            spawn_viewport_cell(commands, grid_root, cameras[0]);
            let bottom = commands
                .spawn((
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_grow: 1.0,
                        min_height: px(0),
                        min_width: px(0),
                        column_gap: px(2),
                        ..default()
                    },
                    ChildOf(grid_root),
                ))
                .id();
            spawn_viewport_cell(commands, bottom, cameras[1]);
            spawn_viewport_cell(commands, bottom, cameras[2]);
        }
        ViewportLayout::ThreeLeft => {
            commands
                .entity(grid_root)
                .insert(grid_node(FlexDirection::Row));
            spawn_viewport_cell(commands, grid_root, cameras[0]);
            let right = commands
                .spawn((
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        flex_grow: 1.0,
                        min_height: px(0),
                        min_width: px(0),
                        row_gap: px(2),
                        ..default()
                    },
                    ChildOf(grid_root),
                ))
                .id();
            spawn_viewport_cell(commands, right, cameras[1]);
            spawn_viewport_cell(commands, right, cameras[2]);
        }
        ViewportLayout::Four => {
            commands
                .entity(grid_root)
                .insert(grid_node(FlexDirection::Column));
            let top = commands
                .spawn((
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_grow: 1.0,
                        min_height: px(0),
                        column_gap: px(2),
                        ..default()
                    },
                    ChildOf(grid_root),
                ))
                .id();
            let bottom = commands
                .spawn((
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_grow: 1.0,
                        min_height: px(0),
                        column_gap: px(2),
                        ..default()
                    },
                    ChildOf(grid_root),
                ))
                .id();
            spawn_viewport_cell(commands, top, cameras[0]);
            spawn_viewport_cell(commands, top, cameras[1]);
            spawn_viewport_cell(commands, bottom, cameras[2]);
            spawn_viewport_cell(commands, bottom, cameras[3]);
        }
    }
}

fn spawn_pane_camera(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    index: usize,
    gizmo_camera: bool,
) -> Entity {
    let image = images.add(Image::new_target_texture(
        1,
        1,
        TextureFormat::Bgra8UnormSrgb,
        None,
    ));
    let pose = CAMERA_POSES[index % CAMERA_POSES.len()];
    let mut entity = commands.spawn((
        Camera3d::default(),
        Camera {
            order: -1 - index as isize,
            ..default()
        },
        RenderTarget::Image(image.into()),
        Transform::from_translation(pose).looking_at(Vec3::ZERO, Vec3::Y),
        ViewportGizmo,
        PaneViewCamera,
    ));
    if gizmo_camera {
        entity.insert(TransformGizmoCamera);
    }
    entity.id()
}

fn spawn_viewport_cell(commands: &mut Commands, parent: Entity, camera: Entity) {
    commands.spawn((
        Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            min_width: px(0),
            min_height: px(0),
            position_type: PositionType::Relative,
            overflow: Overflow::clip(),
            ..default()
        },
        ChildOf(parent),
        Children::spawn(Spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                right: px(0),
                top: px(0),
                bottom: px(0),
                ..default()
            },
            ViewportNode::new(camera),
            PaneViewport { camera },
        ))),
    ));
}

/// Unity-style flythrough: hold RMB over a pane viewport to drive that camera.
fn viewport_flythrough(
    mut commands: Commands,
    mouse: Res<ButtonInput<MouseButton>>,
    hover_map: Res<HoverMap>,
    viewports: Query<&PaneViewport>,
    transforms: Query<&Transform>,
    free_cameras: Query<Entity, (With<FreeCamera>, With<PaneViewCamera>)>,
    gizmo_cameras: Query<Entity, (With<TransformGizmoCamera>, With<PaneViewCamera>)>,
) {
    let hovered_viewport = hover_map
        .iter()
        .filter(|(pointer_id, _)| matches!(pointer_id, PointerId::Mouse))
        .flat_map(|(_, hits)| hits.keys())
        .find_map(|entity| viewports.get(*entity).ok());

    if mouse.just_pressed(MouseButton::Right) {
        let Some(pane) = hovered_viewport else {
            return;
        };
        // FreeCameraPlugin only drives a single FreeCamera (`single_mut`).
        for existing in &free_cameras {
            commands
                .entity(existing)
                .remove::<(FreeCamera, FreeCameraState)>();
        }
        for existing in &gizmo_cameras {
            if existing != pane.camera {
                commands.entity(existing).remove::<TransformGizmoCamera>();
            }
        }
        let (yaw, pitch) = transforms
            .get(pane.camera)
            .map(|tf| {
                let (y, p, _) = tf.rotation.to_euler(EulerRot::YXZ);
                (y, p)
            })
            .unwrap_or_default();
        commands.entity(pane.camera).insert((
            FreeCamera::default(),
            FreeCameraState {
                enabled: true,
                initialized: true,
                yaw,
                pitch,
                ..Default::default()
            },
            TransformGizmoCamera,
        ));
    }

    if mouse.just_released(MouseButton::Right) {
        for existing in &free_cameras {
            commands
                .entity(existing)
                .remove::<(FreeCamera, FreeCameraState)>();
        }
    }
}

fn on_click_select(
    click: On<PointerClick>,
    mut commands: Commands,
    existing: Query<Entity, With<TransformGizmoFocus>>,
) {
    if click.button != PointerButton::Primary {
        return;
    }
    for e in &existing {
        commands.entity(e).remove::<TransformGizmoFocus>();
    }
    commands.entity(click.entity).insert(TransformGizmoFocus);
}

/// `W` / `E` / `R` switch gizmo mode (skipped while flythrough owns those keys).
fn gizmo_mode_shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    free_cameras: Query<(), (With<FreeCamera>, With<PaneViewCamera>)>,
    mut settings: ResMut<TransformGizmoSettings>,
) {
    if !free_cameras.is_empty() {
        return;
    }
    if keys.just_pressed(KeyCode::KeyW) {
        settings.mode = TransformGizmoMode::Translate;
    } else if keys.just_pressed(KeyCode::KeyE) {
        settings.mode = TransformGizmoMode::Rotate;
    } else if keys.just_pressed(KeyCode::KeyR) {
        settings.mode = TransformGizmoMode::Scale;
    }
}

fn sync_gizmo_mode_buttons(
    settings: Res<TransformGizmoSettings>,
    mut buttons: Query<(&GizmoModeButton, &mut ButtonVariant)>,
) {
    if !settings.is_changed() {
        return;
    }
    for (button, mut variant) in &mut buttons {
        *variant = ButtonVariant::selected(button.0 == settings.mode);
    }
}
