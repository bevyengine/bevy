//! Viewport orientation gizmo (corner axis widget).
//!
//! For each camera marked with [`ViewportGizmo`], spawns a retained [`Gizmo`]
//! for the positive axis shafts and labels, plus camera-facing disc buttons,
//! and keeps the widget pinned in the view's top-right corner.
//!
//! Axis tips are projected orthographically onto the camera plane, so an axis
//! pointing at the camera collapses to the center of the widget.
//!
//! Left-clicking an axis handle aligns that camera to look along the clicked axis.
//! Clicking the same axis again while the camera is already aligned to it flips
//! to the opposite side.
//!
//! Hovering a positive handle turns its label white. Hovering a negative handle
//! shows a white `-X`, `-Y`, or `-Z` label; those handles stay unlabeled otherwise.

use bevy_app::{App, Plugin, PostUpdate, Startup, TransformGizmoRenderStep, Update};
use bevy_asset::{Assets, Handle};
use bevy_camera::{visibility::RenderLayers, Camera, Projection, RenderTarget};
use bevy_color::Color;
use bevy_ecs::{
    bundle::Bundle,
    component::Component,
    entity::{ContainsEntity, Entity},
    hierarchy::Children,
    query::{With, Without},
    resource::Resource,
    schedule::IntoScheduleConfigs,
    system::{Commands, Query, Res, ResMut},
};
use bevy_gizmos::{
    config::GizmoLineConfig,
    retained::Gizmo,
    transform_gizmo::{COLOR_X, COLOR_Y, COLOR_Z},
    viewport_gizmo::ViewportGizmo,
    GizmoAsset,
};
use bevy_input::{mouse::MouseButton, ButtonInput};
use bevy_material::AlphaMode;
use bevy_math::{ops, Isometry3d, Quat, Vec2, Vec3};
use bevy_mesh::{Mesh, Mesh3d, MeshBuilder, Meshable};
use bevy_pbr::{MeshMaterial3d, StandardMaterial};
use bevy_shape::{Annulus, Circle};
use bevy_transform::{
    components::{GlobalTransform, Transform},
    systems::propagate_transforms_for,
    TransformSystems,
};
use bevy_window::{PrimaryWindow, Window};

/// First private layer reserved for per-camera viewport orientation gizmos.
/// Layers 15–16 are used by the transform-gizmo overlay path.
const VIEWPORT_GIZMO_LAYER_BASE: usize = 20;

/// NDC-style offset within the view frustum (right / up as fractions of half extents).
const AXIS_INDICATOR_NDC: Vec2 = Vec2::new(0.85, 0.80);

/// Distance in front of the camera used for perspective placement.
const AXIS_INDICATOR_DEPTH: f32 = 0.5;

/// Fraction of half-frustum height used as the indicator scale.
const AXIS_INDICATOR_SIZE_FACTOR: f32 = 0.11;

/// Local radius of each axis button.
const AXIS_HANDLE_RADIUS: f32 = 0.28;

/// Local inner radius of a negative-axis button fill.
const AXIS_HANDLE_FILL_RADIUS: f32 = 0.20;

/// Local size of a positive-axis label.
const AXIS_LABEL_SIZE: f32 = 0.28;

/// Local size of a hovered negative-axis label. Two characters need a tighter fit.
const AXIS_NEGATIVE_LABEL_SIZE: f32 = 0.22;

/// Keeps every button disc in front of the axis shafts.
const AXIS_BUTTON_DEPTH_BIAS: f32 = 0.03;

/// Local depth span that separates axis tips facing toward or away from the camera.
/// Kept small so perspective does not pull the flat axis layout off the camera plane.
const AXIS_BUTTON_DEPTH_STEP: f32 = 0.025;

/// Extra local depth for a negative-axis fill, in front of its border ring.
const AXIS_HANDLE_CAMERA_BIAS: f32 = 0.02;

/// Places a label just in front of its own disc, without reaching a nearer button.
const AXIS_LABEL_DEPTH_BIAS: f32 = 0.01;

/// Extra screen-space padding around a projected button, in logical pixels.
const AXIS_HANDLE_HIT_PADDING_PX: f32 = 4.0;

/// Forward alignment treated as an exact axis view when flipping to the opposite side.
const AXIS_VIEW_ALIGN_DOT: f32 = 0.999;

/// Circle mesh tessellation for the axis buttons.
const AXIS_HANDLE_RESOLUTION: u32 = 32;

/// Negative-axis outer ring as a fraction of the axis color.
const NEGATIVE_OUTER_SHADE: f32 = 0.80;

/// Negative-axis inner fill as a fraction of the axis color.
const NEGATIVE_INNER_SHADE: f32 = 0.62;

/// Clickable axis tips. `axis` is the world-space tip direction.
const AXIS_HANDLES: [AxisHandle; 6] = [
    AxisHandle::positive(Vec3::X, "X"),
    AxisHandle::negative(Vec3::NEG_X, "-X"),
    AxisHandle::positive(Vec3::Y, "Y"),
    AxisHandle::negative(Vec3::NEG_Y, "-Y"),
    AxisHandle::positive(Vec3::Z, "Z"),
    AxisHandle::negative(Vec3::NEG_Z, "-Z"),
];

/// Spawns and syncs a top-right orientation gizmo for each [`ViewportGizmo`] camera.
pub struct ViewportGizmoRenderPlugin;

impl Plugin for ViewportGizmoRenderPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ViewportGizmoLayerAllocator>()
            .add_systems(Startup, init_viewport_gizmo_visuals)
            .add_systems(
                Update,
                (
                    spawn_viewport_gizmos_for_new_cameras,
                    cleanup_orphaned_viewport_gizmos,
                    align_viewport_gizmo_camera_on_axis_click,
                ),
            )
            .add_systems(
                PostUpdate,
                (
                    sync_viewport_gizmos,
                    propagate_transforms_for::<With<ViewportGizmoPart>>.ambiguous_with_all(),
                )
                    .chain()
                    .after(TransformSystems::Propagate)
                    .after(bevy_render::camera::camera_system)
                    .before(TransformGizmoRenderStep),
            )
            .add_systems(PostUpdate, viewport_gizmo_hover_system());
    }
}

fn viewport_gizmo_hover_system() -> impl IntoScheduleConfigs<bevy_ecs::system::ScheduleSystem, ()> {
    let system = update_viewport_gizmo_hover
        .after(propagate_transforms_for::<With<ViewportGizmoPart>>)
        .after(TransformSystems::Propagate)
        .after(bevy_render::camera::camera_system)
        .before(TransformGizmoRenderStep);

    // Hover reads `Window` and, with UI picking, `ViewportNode`.
    // Those are written in `UiSystems::PostLayout` by IME placement and viewport sizing.
    #[cfg(feature = "bevy_ui")]
    let system = system.after(bevy_ui::UiSystems::PostLayout);

    system
}

/// Shared meshes and unlit materials for the camera-facing axis buttons.
#[derive(Resource)]
struct ViewportGizmoVisuals {
    positive_mesh: Handle<Mesh>,
    negative_fill_mesh: Handle<Mesh>,
    negative_border_mesh: Handle<Mesh>,
    positive_materials: [Handle<StandardMaterial>; 3],
    negative_fill_materials: [Handle<StandardMaterial>; 3],
    border_materials: [Handle<StandardMaterial>; 3],
}

/// Allocates a unique [`RenderLayers`] bit per viewport orientation gizmo.
#[derive(Resource)]
struct ViewportGizmoLayerAllocator {
    next: usize,
}

impl Default for ViewportGizmoLayerAllocator {
    fn default() -> Self {
        Self {
            next: VIEWPORT_GIZMO_LAYER_BASE,
        }
    }
}

impl ViewportGizmoLayerAllocator {
    fn next_layer(&mut self) -> usize {
        let layer = self.next;
        self.next += 1;
        layer
    }
}

/// Marks the retained gizmo root and its button meshes for transform propagation.
#[derive(Component)]
struct ViewportGizmoPart;

/// Retained axis indicator belonging to a view camera.
#[derive(Component)]
struct ViewportGizmoIndicator {
    view_camera: Entity,
    layer: usize,
    lines: Handle<GizmoAsset>,
    labels: Handle<GizmoAsset>,
}

/// Camera-facing button disc belonging to an orientation gizmo.
#[derive(Component)]
struct ViewportGizmoButton {
    /// World-space axis this button represents.
    axis: Vec3,
    toward_camera: f32,
}

/// Marks that a view camera already has its orientation gizmo spawned.
#[derive(Component)]
struct ViewportGizmoSpawned {
    indicator: Entity,
}

/// One of the six axis tips that can be clicked.
#[derive(Clone, Copy)]
struct AxisHandle {
    axis: Vec3,
    label: &'static str,
    positive: bool,
}

impl AxisHandle {
    const fn positive(axis: Vec3, label: &'static str) -> Self {
        Self {
            axis,
            label,
            positive: true,
        }
    }

    const fn negative(axis: Vec3, label: &'static str) -> Self {
        Self {
            axis,
            label,
            positive: false,
        }
    }

    fn color_index(self) -> usize {
        if self.axis.x.abs() > 0.5 {
            0
        } else if self.axis.y.abs() > 0.5 {
            1
        } else {
            2
        }
    }

    /// Camera forward after this handle is clicked.
    ///
    /// The clicked handle ends up facing the camera. If the camera already looks
    /// along that axis view, the opposite side is chosen instead.
    fn view_direction(self, current_forward: Vec3) -> Vec3 {
        let direction = -self.axis;
        if current_forward.dot(direction) >= AXIS_VIEW_ALIGN_DOT {
            -direction
        } else {
            direction
        }
    }
}

fn init_viewport_gizmo_visuals(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let colors = [COLOR_X, COLOR_Y, COLOR_Z];
    commands.insert_resource(ViewportGizmoVisuals {
        positive_mesh: meshes.add(
            Circle::new(AXIS_HANDLE_RADIUS)
                .mesh()
                .resolution(AXIS_HANDLE_RESOLUTION)
                .build(),
        ),
        negative_fill_mesh: meshes.add(
            Circle::new(AXIS_HANDLE_FILL_RADIUS)
                .mesh()
                .resolution(AXIS_HANDLE_RESOLUTION)
                .build(),
        ),
        negative_border_mesh: meshes.add(
            Annulus::new(AXIS_HANDLE_FILL_RADIUS, AXIS_HANDLE_RADIUS)
                .mesh()
                .resolution(AXIS_HANDLE_RESOLUTION)
                .build(),
        ),
        positive_materials: colors.map(|color| materials.add(button_material(color))),
        negative_fill_materials: colors
            .map(|color| materials.add(button_material(shade(color, NEGATIVE_INNER_SHADE)))),
        border_materials: colors
            .map(|color| materials.add(button_material(shade(color, NEGATIVE_OUTER_SHADE)))),
    });
}

/// Scales an axis color by a percentage while keeping its hue.
fn shade(color: Color, factor: f32) -> Color {
    let srgba = color.to_srgba();
    Color::srgba(
        srgba.red * factor,
        srgba.green * factor,
        srgba.blue * factor,
        1.0,
    )
}

fn button_material(color: Color) -> StandardMaterial {
    StandardMaterial {
        base_color: color.with_alpha(1.0),
        alpha_mode: AlphaMode::Opaque,
        unlit: true,
        cull_mode: None,
        ..Default::default()
    }
}

/// World axis mapped onto the indicator's camera plane.
///
/// Local `X`/`Y` follow the view, so an axis pointing at the camera collapses
/// to the origin.
fn axis_plane_local(camera_rotation: Quat, axis: Vec3) -> Vec2 {
    let camera_axis = camera_rotation.inverse() * axis;
    Vec2::new(camera_axis.x, camera_axis.y)
}

/// Local depth of an axis tip. Positive values face the camera.
fn axis_depth(camera_rotation: Quat, axis: Vec3) -> f32 {
    (camera_rotation.inverse() * axis).z * AXIS_BUTTON_DEPTH_STEP
}

fn axis_tip_local(camera_rotation: Quat, axis: Vec3, toward_camera: f32) -> Vec3 {
    let plane = axis_plane_local(camera_rotation, axis);
    Vec3::new(
        plane.x,
        plane.y,
        AXIS_BUTTON_DEPTH_BIAS + axis_depth(camera_rotation, axis) + toward_camera,
    )
}

fn write_orientation_lines(asset: &mut GizmoAsset, camera_rotation: Quat) {
    asset.clear();

    let axis_end = 1.0 - AXIS_HANDLE_RADIUS;
    for (axis, color) in [(Vec3::X, COLOR_X), (Vec3::Y, COLOR_Y), (Vec3::Z, COLOR_Z)] {
        let plane = axis_plane_local(camera_rotation, axis);
        let length = plane.length();
        let shaft = (length - AXIS_HANDLE_RADIUS).min(axis_end);
        if shaft <= AXIS_HANDLE_CAMERA_BIAS {
            continue;
        }
        asset.line(Vec3::ZERO, (plane / length * shaft).extend(0.0), color);
    }
}

fn axis_label_toward_camera(handle: AxisHandle) -> f32 {
    let disc = if handle.positive {
        0.0
    } else {
        AXIS_HANDLE_CAMERA_BIAS
    };
    disc + AXIS_LABEL_DEPTH_BIAS
}

fn write_orientation_labels(asset: &mut GizmoAsset, camera_rotation: Quat, hovered: Option<Vec3>) {
    asset.clear();

    for handle in AXIS_HANDLES {
        let is_hovered = hovered.is_some_and(|axis| axis.dot(handle.axis) > 0.99);
        if !handle.positive && !is_hovered {
            continue;
        }

        let tip = axis_tip_local(
            camera_rotation,
            handle.axis,
            axis_label_toward_camera(handle),
        );
        asset.text(
            Isometry3d::new(tip, Quat::IDENTITY),
            handle.label,
            if handle.positive {
                AXIS_LABEL_SIZE
            } else {
                AXIS_NEGATIVE_LABEL_SIZE
            },
            Vec2::ZERO,
            if is_hovered {
                Color::WHITE
            } else {
                Color::BLACK
            },
        );
    }
}

fn spawn_viewport_gizmos_for_new_cameras(
    mut commands: Commands,
    visuals: Option<Res<ViewportGizmoVisuals>>,
    mut layers: ResMut<ViewportGizmoLayerAllocator>,
    mut gizmo_assets: ResMut<Assets<GizmoAsset>>,
    cameras: Query<
        (Entity, Option<&RenderLayers>),
        (With<ViewportGizmo>, Without<ViewportGizmoSpawned>),
    >,
) {
    let Some(visuals) = visuals else {
        return;
    };

    for (view_camera, existing_layers) in &cameras {
        let layer = layers.next_layer();
        let gizmo_layers = RenderLayers::layer(layer);

        let camera_layers = match existing_layers {
            Some(current) => current.union(&gizmo_layers),
            // Cameras without `RenderLayers` render layer 0 by default.
            None => RenderLayers::default().with(layer),
        };
        commands.entity(view_camera).insert(camera_layers);

        let mut lines = GizmoAsset::default();
        write_orientation_lines(&mut lines, Quat::IDENTITY);
        let lines = gizmo_assets.add(lines);
        let mut labels = GizmoAsset::default();
        write_orientation_labels(&mut labels, Quat::IDENTITY, None);
        let labels = gizmo_assets.add(labels);

        let indicator = commands
            .spawn((
                Gizmo {
                    handle: lines.clone(),
                    line_config: GizmoLineConfig {
                        width: 2.5,
                        ..Default::default()
                    },
                    depth_bias: 0.0,
                },
                Transform::default(),
                gizmo_layers.clone(),
                ViewportGizmoPart,
                ViewportGizmoIndicator {
                    view_camera,
                    layer,
                    lines,
                    labels: labels.clone(),
                },
            ))
            .with_children(|parent| {
                parent.spawn((
                    Gizmo {
                        handle: labels,
                        line_config: GizmoLineConfig {
                            width: 2.0,
                            ..Default::default()
                        },
                        // Depth-test letters against the button discs so a nearer
                        // handle hides the label behind it.
                        depth_bias: 0.0,
                    },
                    Transform::default(),
                    gizmo_layers.clone(),
                    ViewportGizmoPart,
                ));
                for handle in AXIS_HANDLES {
                    let index = handle.color_index();
                    if handle.positive {
                        parent.spawn(axis_button_bundle(
                            visuals.positive_mesh.clone(),
                            visuals.positive_materials[index].clone(),
                            handle,
                            gizmo_layers.clone(),
                            0.0,
                        ));
                    } else {
                        parent.spawn(axis_button_bundle(
                            visuals.negative_border_mesh.clone(),
                            visuals.border_materials[index].clone(),
                            handle,
                            gizmo_layers.clone(),
                            0.0,
                        ));
                        parent.spawn(axis_button_bundle(
                            visuals.negative_fill_mesh.clone(),
                            visuals.negative_fill_materials[index].clone(),
                            handle,
                            gizmo_layers.clone(),
                            AXIS_HANDLE_CAMERA_BIAS,
                        ));
                    }
                }
            })
            .id();

        commands
            .entity(view_camera)
            .insert(ViewportGizmoSpawned { indicator });
    }
}

fn axis_button_bundle(
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
    handle: AxisHandle,
    layers: RenderLayers,
    toward_camera: f32,
) -> impl Bundle {
    (
        Mesh3d(mesh),
        MeshMaterial3d(material),
        Transform::from_translation(handle.axis),
        layers,
        ViewportGizmoPart,
        ViewportGizmoButton {
            axis: handle.axis,
            toward_camera,
        },
    )
}

fn cleanup_orphaned_viewport_gizmos(
    mut commands: Commands,
    marked: Query<Entity, With<ViewportGizmo>>,
    spawned: Query<(Entity, &ViewportGizmoSpawned)>,
    indicators: Query<(Entity, &ViewportGizmoIndicator)>,
    layers: Query<&RenderLayers>,
) {
    // Drop indicators whose view camera lost `ViewportGizmo` or was despawned.
    for (entity, indicator) in &indicators {
        if marked.get(indicator.view_camera).is_ok() {
            continue;
        }

        if let Ok(current) = layers.get(indicator.view_camera) {
            commands
                .entity(indicator.view_camera)
                .insert(current.clone().without(indicator.layer));
        }
        if let Ok(mut entity_commands) = commands.get_entity(indicator.view_camera) {
            entity_commands.remove::<ViewportGizmoSpawned>();
        }
        commands.entity(entity).despawn();
    }

    // Drop spawn markers if the indicator entity disappeared.
    for (camera, state) in &spawned {
        if indicators.get(state.indicator).is_err() {
            commands.entity(camera).remove::<ViewportGizmoSpawned>();
        }
    }
}

fn sync_viewport_gizmos(
    cameras: Query<(&GlobalTransform, &Projection, &Camera), With<ViewportGizmo>>,
    mut indicators: Query<(&ViewportGizmoIndicator, &mut Transform, &Children)>,
    mut buttons: Query<(&ViewportGizmoButton, &mut Transform), Without<ViewportGizmoIndicator>>,
    mut gizmo_assets: ResMut<Assets<GizmoAsset>>,
) {
    for (indicator, mut transform, children) in &mut indicators {
        let Ok((cam_tf, projection, camera)) = cameras.get(indicator.view_camera) else {
            continue;
        };
        let Some(pose) = orientation_gizmo_pose(cam_tf, projection, camera) else {
            continue;
        };
        *transform = pose;

        let camera_rotation = cam_tf.rotation();
        for child in children.iter() {
            let Ok((button, mut button_transform)) = buttons.get_mut(*child) else {
                continue;
            };
            *button_transform = Transform {
                translation: axis_tip_local(camera_rotation, button.axis, button.toward_camera),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            };
        }

        if let Some(mut asset) = gizmo_assets.get_mut(&indicator.lines) {
            write_orientation_lines(&mut asset, camera_rotation);
        }
    }
}

fn orientation_gizmo_pose(
    cam_tf: &GlobalTransform,
    projection: &Projection,
    camera: &Camera,
) -> Option<Transform> {
    // Prefer the live viewport aspect (correct for `ViewportNode` / Image targets)
    // over the possibly stale value stored on the projection.
    let viewport_aspect = camera
        .logical_viewport_size()
        .filter(|size| size.y > f32::EPSILON)
        .map(|size| size.x / size.y);

    let (half_width, half_height) = match projection {
        Projection::Perspective(proj) => {
            let half_height = AXIS_INDICATOR_DEPTH * ops::tan(proj.fov * 0.5);
            let aspect = viewport_aspect.unwrap_or(proj.aspect_ratio);
            (half_height * aspect, half_height)
        }
        Projection::Orthographic(proj) => {
            let half_height = proj.area.height() * 0.5;
            let half_width = viewport_aspect
                .map(|aspect| half_height * aspect)
                .unwrap_or_else(|| proj.area.width() * 0.5);
            (half_width, half_height)
        }
        Projection::Custom(_) => return None,
    };

    let translation = cam_tf.translation()
        + cam_tf.forward().as_vec3() * AXIS_INDICATOR_DEPTH
        + cam_tf.right().as_vec3() * (AXIS_INDICATOR_NDC.x * half_width)
        + cam_tf.up().as_vec3() * (AXIS_INDICATOR_NDC.y * half_height);
    let scale = Vec3::splat(half_height * AXIS_INDICATOR_SIZE_FACTOR);

    Some(Transform {
        translation,
        rotation: cam_tf.rotation(),
        scale,
    })
}

fn update_viewport_gizmo_hover(
    windows: Query<&Window>,
    primary_window: Query<Entity, With<PrimaryWindow>>,
    cameras: Query<
        (Entity, &Camera, &RenderTarget, &GlobalTransform),
        (With<ViewportGizmo>, Without<ViewportGizmoIndicator>),
    >,
    indicators: Query<(&ViewportGizmoIndicator, &GlobalTransform)>,
    mut gizmo_assets: ResMut<Assets<GizmoAsset>>,
    #[cfg(all(feature = "bevy_ui", feature = "bevy_picking"))] viewports: Query<(
        &bevy_ui::widget::ViewportNode,
        &bevy_picking::pointer::PointerLocation,
    )>,
) {
    let primary = primary_window.iter().next();

    for (indicator, gizmo_tf) in &indicators {
        let hovered = cameras.get(indicator.view_camera).ok().and_then(
            |(camera_entity, camera, render_target, cam_tf)| {
                if !camera.is_active {
                    return None;
                }
                let pointer = pointer_in_camera_target(
                    camera_entity,
                    camera,
                    render_target,
                    primary,
                    &windows,
                    #[cfg(all(feature = "bevy_ui", feature = "bevy_picking"))]
                    &viewports,
                )?;
                hit_axis_handle(camera, cam_tf, gizmo_tf, pointer).map(|hit| hit.handle.axis)
            },
        );

        let camera_rotation = cameras
            .get(indicator.view_camera)
            .map(|(_, _, _, cam_tf)| cam_tf.rotation())
            .unwrap_or(Quat::IDENTITY);
        if let Some(mut asset) = gizmo_assets.get_mut(&indicator.labels) {
            write_orientation_labels(&mut asset, camera_rotation, hovered);
        }
    }
}

fn align_viewport_gizmo_camera_on_axis_click(
    mouse: Res<ButtonInput<MouseButton>>,
    windows: Query<&Window>,
    primary_window: Query<Entity, With<PrimaryWindow>>,
    mut cameras: Query<
        (
            Entity,
            &Camera,
            &RenderTarget,
            &mut GlobalTransform,
            &mut Transform,
            &ViewportGizmoSpawned,
        ),
        (With<ViewportGizmo>, Without<ViewportGizmoIndicator>),
    >,
    indicators: Query<&GlobalTransform, (With<ViewportGizmoIndicator>, Without<ViewportGizmo>)>,
    #[cfg(all(feature = "bevy_ui", feature = "bevy_picking"))] viewports: Query<(
        &bevy_ui::widget::ViewportNode,
        &bevy_picking::pointer::PointerLocation,
    )>,
) {
    if !mouse.just_pressed(MouseButton::Left) {
        return;
    }

    let primary = primary_window.iter().next();
    let mut best: Option<AxisClick> = None;

    for (camera_entity, camera, render_target, cam_tf, _, spawned) in &cameras {
        if !camera.is_active {
            continue;
        }
        let Ok(gizmo_tf) = indicators.get(spawned.indicator) else {
            continue;
        };
        let Some(pointer) = pointer_in_camera_target(
            camera_entity,
            camera,
            render_target,
            primary,
            &windows,
            #[cfg(all(feature = "bevy_ui", feature = "bevy_picking"))]
            &viewports,
        ) else {
            continue;
        };
        let Some(hit) = hit_axis_handle(camera, cam_tf, gizmo_tf, pointer) else {
            continue;
        };

        let candidate = AxisClick {
            camera: camera_entity,
            camera_order: camera.order,
            handle: hit.handle,
            depth: hit.depth,
            distance: hit.distance,
        };
        if best
            .as_ref()
            .is_none_or(|current| candidate.is_better_than(current))
        {
            best = Some(candidate);
        }
    }

    let Some(click) = best else {
        return;
    };
    let Ok((_, _, _, mut global_transform, mut transform, _)) = cameras.get_mut(click.camera)
    else {
        return;
    };

    // Orbit around the current view pivot so an off-axis camera still frames the scene.
    let direction = click.handle.view_direction(transform.forward().as_vec3());
    let (pivot, distance) = axis_view_pivot(&transform);
    transform.translation = pivot - direction * distance;
    transform.look_to(direction, axis_view_up(direction));
    *global_transform = GlobalTransform::from(*transform);
}

/// Pivot and distance used to place the camera on an axis view.
///
/// If the camera is facing the world origin, the origin is the pivot.
/// Otherwise the pivot stays on the current view ray.
fn axis_view_pivot(transform: &Transform) -> (Vec3, f32) {
    let forward = transform.forward().as_vec3();
    let distance = if (-transform.translation).dot(forward) > 0.1 {
        transform.translation.length().max(1.0)
    } else {
        8.0
    };
    (transform.translation + forward * distance, distance)
}

/// Stable up vector for an axis-aligned view. Looking along `Y` cannot use `Y` as up.
fn axis_view_up(direction: Vec3) -> Vec3 {
    if direction.y.abs() > 0.5 {
        if direction.y < 0.0 {
            Vec3::NEG_Z
        } else {
            Vec3::Z
        }
    } else {
        Vec3::Y
    }
}

struct AxisClick {
    camera: Entity,
    camera_order: isize,
    handle: AxisHandle,
    depth: f32,
    distance: f32,
}

impl AxisClick {
    fn is_better_than(&self, other: &Self) -> bool {
        self.camera_order > other.camera_order
            || (self.camera_order == other.camera_order
                && hit_is_closer(self.depth, self.distance, other.depth, other.distance))
    }
}

struct AxisHit {
    handle: AxisHandle,
    depth: f32,
    distance: f32,
}

fn hit_is_closer(depth: f32, distance: f32, other_depth: f32, other_distance: f32) -> bool {
    depth < other_depth
        || ((depth - other_depth).abs() <= f32::EPSILON && distance < other_distance)
}

fn hit_axis_handle(
    camera: &Camera,
    cam_tf: &GlobalTransform,
    gizmo_tf: &GlobalTransform,
    pointer: Vec2,
) -> Option<AxisHit> {
    let mut best: Option<AxisHit> = None;
    let camera_rotation = cam_tf.rotation();
    for handle in AXIS_HANDLES {
        let world = gizmo_tf.transform_point(axis_tip_local(camera_rotation, handle.axis, 0.0));
        let Ok(projected) = camera.world_to_viewport_with_depth(cam_tf, world) else {
            continue;
        };
        let edge = world + cam_tf.right().as_vec3() * (AXIS_HANDLE_RADIUS * gizmo_tf.scale().x);
        let radius = camera
            .world_to_viewport(cam_tf, edge)
            .map(|edge| projected.truncate().distance(edge))
            .unwrap_or(0.0)
            + AXIS_HANDLE_HIT_PADDING_PX;
        let distance = pointer.distance(projected.truncate());
        if distance > radius {
            continue;
        }
        let hit = AxisHit {
            handle,
            depth: projected.z,
            distance,
        };
        if best.as_ref().is_none_or(|current| {
            hit_is_closer(hit.depth, hit.distance, current.depth, current.distance)
        }) {
            best = Some(hit);
        }
    }
    best
}

fn pointer_in_camera_target(
    camera_entity: Entity,
    camera: &Camera,
    render_target: &RenderTarget,
    primary_window: Option<Entity>,
    windows: &Query<&Window>,
    #[cfg(all(feature = "bevy_ui", feature = "bevy_picking"))] viewports: &Query<(
        &bevy_ui::widget::ViewportNode,
        &bevy_picking::pointer::PointerLocation,
    )>,
) -> Option<Vec2> {
    match render_target {
        RenderTarget::Window(window_ref) => {
            let window_entity = window_ref.normalize(primary_window)?.entity();
            let window = windows.get(window_entity).ok()?;
            let cursor = window.cursor_position()?;
            let viewport = camera.logical_viewport_rect()?;
            viewport.contains(cursor).then_some(cursor)
        }
        RenderTarget::Image(_) => {
            #[cfg(all(feature = "bevy_ui", feature = "bevy_picking"))]
            {
                viewport_node_pointer(camera_entity, camera, viewports)
            }
            #[cfg(not(all(feature = "bevy_ui", feature = "bevy_picking")))]
            {
                let _ = (camera_entity, camera);
                None
            }
        }
        RenderTarget::TextureView(_) | RenderTarget::None { .. } => None,
    }
}

#[cfg(all(feature = "bevy_ui", feature = "bevy_picking"))]
fn viewport_node_pointer(
    camera_entity: Entity,
    camera: &Camera,
    viewports: &Query<(
        &bevy_ui::widget::ViewportNode,
        &bevy_picking::pointer::PointerLocation,
    )>,
) -> Option<Vec2> {
    for (viewport, location) in viewports {
        if viewport.camera != Some(camera_entity) {
            continue;
        }
        let Some(location) = location.location() else {
            continue;
        };
        // `ViewportNode` remaps the pointer into camera-viewport space.
        // `world_to_viewport` uses render-target logical space, so add the viewport origin.
        let mut position = location.position;
        if let Some(rect) = camera.logical_viewport_rect() {
            position += rect.min;
        }
        return Some(position);
    }
    None
}
