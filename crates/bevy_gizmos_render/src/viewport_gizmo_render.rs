//! Viewport orientation gizmo (Godot-style corner widget).
//!
//! Spawns a small 3D axis widget in the top-right of each camera marked with
//! [`ViewportGizmo`], matching that camera's orientation.

use bevy_app::{App, Plugin, PostUpdate, Update};
use bevy_asset::{Assets, Handle};
use bevy_camera::{
    visibility::{RenderLayers, Visibility},
    Camera, Camera3d, ClearColorConfig, RenderTarget,
};
use bevy_color::Color;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    hierarchy::ChildOf,
    query::{With, Without},
    schedule::IntoScheduleConfigs,
    system::{Commands, Query, ResMut},
};
use bevy_gizmos::viewport_gizmo::ViewportGizmo;
use bevy_image::Image;
use bevy_math::{Quat, Vec3};
use bevy_mesh::{Mesh, Mesh3d, MeshBuilder, Meshable};
use bevy_pbr::{MeshMaterial3d, StandardMaterial};
use bevy_render::render_resource::TextureFormat;
use bevy_shape::{Cone, Cylinder};
use bevy_transform::{
    components::{GlobalTransform, Transform},
    TransformSystems,
};
use bevy_ui::{px, widget::ViewportNode, Node, PositionType, UiTargetCamera};

/// Render layer used only by viewport orientation gizmo meshes / cameras.
const VIEWPORT_GIZMO_LAYER: usize = 16;

const GIZMO_UI_SIZE: f32 = 96.0;
/// Distance of the widget camera from the origin (world axes center).
const GIZMO_CAMERA_DISTANCE: f32 = 2.75;

/// Spawns a top-right orientation gizmo for each camera with [`ViewportGizmo`].
pub struct ViewportGizmoRenderPlugin;

impl Plugin for ViewportGizmoRenderPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                spawn_viewport_gizmo_ui_for_new_cameras,
                cleanup_orphaned_viewport_gizmos,
            ),
        )
        .add_systems(
            PostUpdate,
            sync_viewport_gizmo_cameras.after(TransformSystems::Propagate),
        );
    }
}

/// Marks that a view camera already has its viewport gizmo UI spawned.
#[derive(Component)]
struct ViewportGizmoUi;

/// Axis mesh root belonging to a view camera's orientation widget.
#[derive(Component)]
struct ViewportGizmoAxesRoot {
    view_camera: Entity,
}

/// Camera that renders the orientation widget into a [`ViewportNode`].
///
/// `view_camera` is the main camera whose corner this widget belongs to.
#[derive(Component)]
pub struct ViewportGizmoWidgetCamera {
    /// The view camera this widget is attached to.
    pub view_camera: Entity,
}

fn spawn_viewport_gizmo_ui_for_new_cameras(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    cameras: Query<Entity, (With<ViewportGizmo>, Without<ViewportGizmoUi>)>,
) {
    let layer = RenderLayers::layer(VIEWPORT_GIZMO_LAYER);

    for view_camera in &cameras {
        let image = images.add(Image::new_target_texture(
            1,
            1,
            TextureFormat::Bgra8UnormSrgb,
            None,
        ));

        let shaft = meshes.add(Cylinder::new(0.035, 0.55).mesh().build());
        let tip = meshes.add(Cone::new(0.08, 0.18).mesh().build());

        let root = commands
            .spawn((
                Transform::IDENTITY,
                Visibility::default(),
                layer.clone(),
                ViewportGizmoAxesRoot { view_camera },
            ))
            .id();

        spawn_axis(
            &mut commands,
            root,
            &mut materials,
            shaft.clone(),
            tip.clone(),
            layer.clone(),
            Color::srgb(1.0, 0.2, 0.2),
            Quat::from_rotation_z(-core::f32::consts::FRAC_PI_2),
        );
        spawn_axis(
            &mut commands,
            root,
            &mut materials,
            shaft.clone(),
            tip.clone(),
            layer.clone(),
            Color::srgb(0.2, 1.0, 0.2),
            Quat::IDENTITY,
        );
        spawn_axis(
            &mut commands,
            root,
            &mut materials,
            shaft,
            tip,
            layer.clone(),
            Color::srgb(0.2, 0.45, 1.0),
            Quat::from_rotation_x(core::f32::consts::FRAC_PI_2),
        );

        let widget_camera = commands
            .spawn((
                Camera3d::default(),
                Camera {
                    order: -1,
                    // Transparent clear — `None` leaves previous frames and looks like a shadow blob.
                    clear_color: ClearColorConfig::Custom(Color::NONE),
                    ..Default::default()
                },
                RenderTarget::Image(image.into()),
                ViewportGizmoWidgetCamera { view_camera },
                layer.clone(),
                Transform::from_xyz(0.0, 0.0, GIZMO_CAMERA_DISTANCE),
            ))
            .id();

        commands.spawn((
            UiTargetCamera(view_camera),
            Node {
                position_type: PositionType::Absolute,
                top: px(12),
                right: px(12),
                width: px(GIZMO_UI_SIZE),
                height: px(GIZMO_UI_SIZE),
                ..Default::default()
            },
            ViewportNode::new(widget_camera),
        ));

        commands.entity(view_camera).insert(ViewportGizmoUi);
    }
}

fn cleanup_orphaned_viewport_gizmos(
    mut commands: Commands,
    view_cameras: Query<Entity, With<ViewportGizmo>>,
    widget_cameras: Query<(Entity, &ViewportGizmoWidgetCamera)>,
    axes_roots: Query<(Entity, &ViewportGizmoAxesRoot)>,
    gizmo_ui: Query<(Entity, &UiTargetCamera), With<ViewportNode>>,
) {
    for (entity, widget) in &widget_cameras {
        if view_cameras.get(widget.view_camera).is_err() {
            commands.entity(entity).despawn();
        }
    }
    for (entity, axes) in &axes_roots {
        if view_cameras.get(axes.view_camera).is_err() {
            commands.entity(entity).despawn();
        }
    }
    for (entity, UiTargetCamera(target)) in &gizmo_ui {
        if view_cameras.get(*target).is_err() {
            commands.entity(entity).despawn();
        }
    }
}

fn sync_viewport_gizmo_cameras(
    view_cameras: Query<&GlobalTransform, With<ViewportGizmo>>,
    mut widget_cameras: Query<(&ViewportGizmoWidgetCamera, &mut Transform)>,
) {
    for (widget, mut transform) in &mut widget_cameras {
        let Ok(view_gt) = view_cameras.get(widget.view_camera) else {
            continue;
        };
        let rotation = view_gt.rotation();
        // Same orientation as the view camera, looking at the world-axes origin.
        *transform = Transform {
            translation: rotation * Vec3::Z * GIZMO_CAMERA_DISTANCE,
            rotation,
            scale: Vec3::ONE,
        };
    }
}

fn spawn_axis(
    commands: &mut Commands,
    root: Entity,
    materials: &mut Assets<StandardMaterial>,
    shaft: Handle<Mesh>,
    tip: Handle<Mesh>,
    layer: RenderLayers,
    color: Color,
    rotation: Quat,
) {
    let material = materials.add(StandardMaterial {
        base_color: color,
        unlit: true,
        cull_mode: None,
        ..Default::default()
    });

    let shaft_tf = Transform::from_rotation(rotation).with_translation(rotation * Vec3::Y * 0.275);
    let tip_tf = Transform::from_rotation(rotation).with_translation(rotation * Vec3::Y * 0.64);

    let shaft_e = commands
        .spawn((
            Mesh3d(shaft),
            MeshMaterial3d(material.clone()),
            shaft_tf,
            layer.clone(),
        ))
        .id();
    let tip_e = commands
        .spawn((Mesh3d(tip), MeshMaterial3d(material), tip_tf, layer))
        .id();
    commands.entity(shaft_e).insert(ChildOf(root));
    commands.entity(tip_e).insert(ChildOf(root));
}
