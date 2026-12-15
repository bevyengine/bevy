//! Example-local line transform gizmo for `ViewportNode` / `Image` cameras.
//!
//! Bevy's mesh overlay (`TransformGizmoRenderPlugin`) still targets the window,
//! so pane textures never see those handles. This helper mirrors Jackdaw:
//! - immediate [`Gizmos`] on a shared [`RenderLayers`] bit in each pane camera
//! - window cursor remapped into that camera's viewport before hover/drag
//!
//! [`TransformGizmoPlugin`] still owns settings/state; its default window-space
//! input systems are disabled while this helper is installed.

use bevy::{
    app::{App, TransformGizmoRenderStep},
    camera::visibility::RenderLayers,
    gizmos::transform_gizmo::{
        axis_direction, effective_space, gizmo_rotation, intersect_plane, point_to_ring_screen_dist,
        point_to_segment_dist, translation_plane_normal, TransformGizmoAxis, TransformGizmoCamera,
        TransformGizmoFocus, TransformGizmoMode, TransformGizmoRoot, TransformGizmoSettings,
        TransformGizmoState, TransformGizmoSystems, AXIS_LENGTH, AXIS_START_OFFSET,
        AXIS_TIP_LENGTH, COLOR_VIEW, COLOR_X, COLOR_Y, COLOR_Z, INACTIVE_ALPHA, ROTATE_RING_RADIUS,
        SCALE_CUBE_SIZE, VIEW_CIRCLE_MAJOR, VIEW_RING_MAJOR,
    },
    picking::{
        hover::HoverMap,
        pointer::{PointerId, PointerLocation},
    },
    prelude::*,
    ui::{widget::ViewportNode, ComputedNode, UiGlobalTransform, UiScale},
    window::{CursorGrabMode, CursorOptions, PrimaryWindow},
};

const MIN_SCALE: f32 = 0.01;

/// Shared with every pane view camera so one `Gizmos` pass draws into all panes.
pub const PANE_TRANSFORM_GIZMO_LAYER: usize = 3;

#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct PaneTransformLineGizmos;

/// Wire line drawing + ViewportNode-aware input for the pane examples.
pub fn install_pane_line_transform_gizmo(app: &mut App) {
    app.init_gizmo_group::<PaneTransformLineGizmos>()
        // Default transform-gizmo input assumes a window-target camera + window
        // cursor. Pane cameras render to an `Image` shown by `ViewportNode`.
        .configure_sets(PostUpdate, TransformGizmoSystems.run_if(|| false))
        .add_systems(Startup, configure_pane_transform_line_gizmos)
        // Run in Update after UI/viewport picking has refreshed `PointerLocation`.
        // Chaining hover→drag lets a press land on the same frame as hover.
        .add_systems(
            Update,
            (
                sync_transform_gizmo_camera_to_hovered_viewport,
                pane_transform_gizmo_hover,
                pane_transform_gizmo_drag,
                draw_pane_transform_line_gizmos,
            )
                .chain(),
        )
        .add_systems(
            PostUpdate,
            hide_mesh_transform_gizmo_overlay.after(TransformGizmoRenderStep),
        );
}

pub fn configure_pane_transform_line_gizmos(
    mut config_store: ResMut<GizmoConfigStore>,
    mut settings: ResMut<TransformGizmoSettings>,
) {
    let (config, _) = config_store.config_mut::<PaneTransformLineGizmos>();
    config.depth_bias = -1.0;
    config.line.width = 3.0;
    config.render_layers = RenderLayers::layer(PANE_TRANSFORM_GIZMO_LAYER);
    // Jackdaw: confine to the window during drag; cursor is remapped from the
    // window even when it leaves the pane.
    settings.confine_cursor = true;
}

/// Default scene layer plus the pane transform line-gizmo layer.
pub fn pane_camera_render_layers() -> RenderLayers {
    RenderLayers::from_layers(&[0, PANE_TRANSFORM_GIZMO_LAYER])
}

fn hide_mesh_transform_gizmo_overlay(mut roots: Query<&mut Visibility, With<TransformGizmoRoot>>) {
    for mut visibility in &mut roots {
        *visibility = Visibility::Hidden;
    }
}

/// Move [`TransformGizmoCamera`] to the hovered `ViewportNode` camera.
///
/// Matches Jackdaw: gizmo input follows the viewport under the cursor, without
/// requiring an RMB "activate viewport" click first.
pub fn sync_transform_gizmo_camera_to_hovered_viewport(
    mut commands: Commands,
    hover_map: Res<HoverMap>,
    mouse: Res<ButtonInput<MouseButton>>,
    state: Res<TransformGizmoState>,
    viewports: Query<&ViewportNode>,
    gizmo_cameras: Query<Entity, With<TransformGizmoCamera>>,
) {
    // Keep the camera stable while dragging handles or flying (RMB).
    if state.active || mouse.pressed(MouseButton::Right) {
        return;
    }

    let hovered_camera = hover_map
        .iter()
        .filter(|(pointer_id, _)| matches!(pointer_id, PointerId::Mouse))
        .flat_map(|(_, hits)| hits.keys())
        .find_map(|entity| {
            viewports
                .get(*entity)
                .ok()
                .and_then(|node| node.camera)
        });

    let Some(camera) = hovered_camera else {
        return;
    };

    if gizmo_cameras.iter().any(|existing| existing == camera) {
        return;
    }

    for existing in &gizmo_cameras {
        commands.entity(existing).remove::<TransformGizmoCamera>();
    }
    commands.entity(camera).insert(TransformGizmoCamera);
}

/// UI-logical cursor (Jackdaw `UiCursorPos`): window logical / [`UiScale`].
fn ui_cursor_pos(window: &Window, ui_scale: f32) -> Option<Vec2> {
    Some(window.cursor_position()? / ui_scale)
}

/// Jackdaw `ViewportRemap`: window UI-logical → camera viewport.
/// Outside the pane is fine — used for captured-viewport drag.
fn window_to_viewport_cursor(
    ui_cursor: Vec2,
    camera: &Camera,
    computed: &ComputedNode,
    ui_tf: &UiGlobalTransform,
) -> Option<Vec2> {
    let scale = computed.inverse_scale_factor();
    let vp_size = computed.size() * scale;
    if vp_size.x <= f32::EPSILON || vp_size.y <= f32::EPSILON {
        return None;
    }
    let top_left = ui_tf.translation * scale - vp_size * 0.5;
    let target = camera.logical_viewport_size().unwrap_or(vp_size);
    Some((ui_cursor - top_left) * (target / vp_size))
}

/// Hover: prefer [`PointerLocation`] on the pane; else Jackdaw window remap.
fn hover_viewport_cursor(
    camera_entity: Entity,
    camera: &Camera,
    ui_cursor: Vec2,
    viewports: &Query<(
        &ViewportNode,
        &PointerLocation,
        &ComputedNode,
        &UiGlobalTransform,
    )>,
) -> Option<Vec2> {
    for (node, pointer, computed, ui_tf) in viewports {
        if node.camera != Some(camera_entity) {
            continue;
        }
        if let Some(location) = &pointer.location {
            return Some(location.position);
        }
        return window_to_viewport_cursor(ui_cursor, camera, computed, ui_tf);
    }
    None
}

fn pane_transform_gizmo_hover(
    focus: Option<Single<&GlobalTransform, With<TransformGizmoFocus>>>,
    marked_cameras: Query<(Entity, &Camera, &GlobalTransform), With<TransformGizmoCamera>>,
    window: Single<&Window, With<PrimaryWindow>>,
    ui_scale: Res<UiScale>,
    settings: Res<TransformGizmoSettings>,
    mut state: ResMut<TransformGizmoState>,
    viewports: Query<(
        &ViewportNode,
        &PointerLocation,
        &ComputedNode,
        &UiGlobalTransform,
    )>,
) {
    state.hovered_axis = None;

    if state.active {
        return;
    }

    let Some(global_tf) = focus else {
        return;
    };
    let Ok((camera_entity, camera, cam_tf)) = marked_cameras.single() else {
        return;
    };
    let Some(ui_cursor) = ui_cursor_pos(&window, ui_scale.0) else {
        return;
    };
    let Some(cursor_pos) =
        hover_viewport_cursor(camera_entity, camera, ui_cursor, &viewports)
    else {
        return;
    };

    let gizmo_pos = global_tf.translation();
    let space = effective_space(&settings);
    let rotation = gizmo_rotation(&global_tf, space);

    let scale = if settings.screen_scale_factor > 0.0 {
        (cam_tf.translation() - gizmo_pos).length() * settings.screen_scale_factor
    } else {
        1.0
    };

    let axes = [
        (TransformGizmoAxis::X, rotation * Vec3::X),
        (TransformGizmoAxis::Y, rotation * Vec3::Y),
        (TransformGizmoAxis::Z, rotation * Vec3::Z),
    ];

    let mut best_axis = None;
    let mut best_dist = f32::MAX;
    let threshold = settings.axis_hit_distance;

    for (axis, dir) in &axes {
        let dist = match settings.mode {
            TransformGizmoMode::Translate | TransformGizmoMode::Scale => {
                let start = gizmo_pos + *dir * (AXIS_START_OFFSET * scale);
                let endpoint = gizmo_pos + *dir * (settings.axis_length * scale);
                let Some(start_screen) = camera.world_to_viewport(cam_tf, start).ok() else {
                    continue;
                };
                let Some(end_screen) = camera.world_to_viewport(cam_tf, endpoint).ok() else {
                    continue;
                };
                point_to_segment_dist(cursor_pos, start_screen, end_screen)
            }
            TransformGizmoMode::Rotate => point_to_ring_screen_dist(
                cursor_pos,
                camera,
                cam_tf,
                gizmo_pos,
                *dir,
                settings.rotate_ring_radius * scale,
            ),
        };
        if dist < threshold && dist < best_dist {
            best_dist = dist;
            best_axis = Some(*axis);
        }
    }

    let view_dist = match settings.mode {
        TransformGizmoMode::Translate => {
            if let Ok(center_screen) = camera.world_to_viewport(cam_tf, gizmo_pos) {
                let screen_radius = VIEW_CIRCLE_MAJOR * scale;
                let edge_world = gizmo_pos + cam_tf.right() * screen_radius;
                if let Ok(edge_screen) = camera.world_to_viewport(cam_tf, edge_world) {
                    let r = (edge_screen - center_screen).length();
                    let d = (cursor_pos - center_screen).length();
                    (d - r).abs()
                } else {
                    f32::MAX
                }
            } else {
                f32::MAX
            }
        }
        TransformGizmoMode::Rotate => {
            let cam_forward = cam_tf.forward().as_vec3();
            point_to_ring_screen_dist(
                cursor_pos,
                camera,
                cam_tf,
                gizmo_pos,
                cam_forward,
                VIEW_RING_MAJOR * scale,
            )
        }
        TransformGizmoMode::Scale => {
            if let Ok(center_screen) = camera.world_to_viewport(cam_tf, gizmo_pos) {
                (cursor_pos - center_screen).length()
            } else {
                f32::MAX
            }
        }
    };

    if view_dist < threshold && view_dist < best_dist {
        best_axis = Some(TransformGizmoAxis::View);
    }

    state.hovered_axis = best_axis;
}

fn pane_transform_gizmo_drag(
    mut focus_query: Query<(Entity, &GlobalTransform, &mut Transform), With<TransformGizmoFocus>>,
    marked_cameras: Query<(Entity, &Camera, &GlobalTransform), With<TransformGizmoCamera>>,
    primary_window: Single<(&Window, &mut CursorOptions), With<PrimaryWindow>>,
    mouse: Res<ButtonInput<MouseButton>>,
    ui_scale: Res<UiScale>,
    settings: Res<TransformGizmoSettings>,
    mut state: ResMut<TransformGizmoState>,
    mut saved_grab_mode: Local<CursorGrabMode>,
    // Viewport UI node captured at drag start (Jackdaw).
    mut drag_viewport: Local<Option<Entity>>,
    viewports: Query<(Entity, &ViewportNode, &ComputedNode, &UiGlobalTransform)>,
) {
    let Ok((camera_entity, camera, cam_tf)) = marked_cameras.single() else {
        return;
    };
    let (window, mut cursor_opts) = primary_window.into_inner();

    if state.active && !mouse.pressed(MouseButton::Left) {
        state.active = false;
        state.axis = None;
        state.entity = None;
        *drag_viewport = None;
        if settings.confine_cursor {
            cursor_opts.grab_mode = *saved_grab_mode;
        }
        return;
    }

    let Some(ui_cursor) = ui_cursor_pos(&window, ui_scale.0) else {
        return;
    };

    // Drag always remaps from the window cursor against the captured pane —
    // never PointerLocation (Jackdaw).
    let cursor_pos = if state.active {
        let Some(viewport_entity) = *drag_viewport else {
            return;
        };
        let Ok((_, _, computed, ui_tf)) = viewports.get(viewport_entity) else {
            return;
        };
        let Some(pos) = window_to_viewport_cursor(ui_cursor, camera, computed, ui_tf) else {
            return;
        };
        pos
    } else {
        let Some((_, _, computed, ui_tf)) = viewports
            .iter()
            .find(|(_, node, _, _)| node.camera == Some(camera_entity))
        else {
            return;
        };
        let Some(pos) = window_to_viewport_cursor(ui_cursor, camera, computed, ui_tf) else {
            return;
        };
        pos
    };

    if mouse.just_pressed(MouseButton::Left) && !state.active {
        if let Some(axis) = state.hovered_axis
            && let Some((entity, global_tf, transform)) = focus_query.iter().next()
        {
            let space = effective_space(&settings);
            let rotation = gizmo_rotation(global_tf, space);
            let axis_dir = axis_direction(axis, rotation, cam_tf);
            let gizmo_pos = global_tf.translation();

            let Ok(ray) = camera.viewport_to_world(cam_tf, cursor_pos) else {
                return;
            };

            let drag_start_world = match settings.mode {
                TransformGizmoMode::Translate | TransformGizmoMode::Scale => {
                    if axis == TransformGizmoAxis::View {
                        let plane_normal = cam_tf.forward().as_vec3();
                        let Some(intersection) = intersect_plane(ray, plane_normal, gizmo_pos)
                        else {
                            return;
                        };
                        intersection
                    } else {
                        let plane_normal = translation_plane_normal(ray, axis_dir);
                        let Some(intersection) = intersect_plane(ray, plane_normal, gizmo_pos)
                        else {
                            return;
                        };
                        let cursor_vec = intersection - gizmo_pos;
                        cursor_vec.dot(axis_dir.normalize()) * axis_dir.normalize() + gizmo_pos
                    }
                }
                TransformGizmoMode::Rotate => {
                    let rot_axis = if axis == TransformGizmoAxis::View {
                        cam_tf.forward().as_vec3()
                    } else {
                        axis_dir.normalize()
                    };
                    let Some(intersection) = intersect_plane(ray, rot_axis, gizmo_pos) else {
                        return;
                    };
                    (intersection - gizmo_pos).normalize()
                }
            };

            let Some((viewport_entity, _, _, _)) = viewports
                .iter()
                .find(|(_, node, _, _)| node.camera == Some(camera_entity))
            else {
                return;
            };

            state.active = true;
            state.axis = Some(axis);
            state.start_transform = *transform;
            state.entity = Some(entity);
            state.drag_start_world = drag_start_world;
            state.gizmo_origin = gizmo_pos;
            *drag_viewport = Some(viewport_entity);

            if settings.confine_cursor {
                *saved_grab_mode = cursor_opts.grab_mode;
                cursor_opts.grab_mode = CursorGrabMode::Confined;
            }
        }
        return;
    }

    if state.active && mouse.pressed(MouseButton::Left) {
        let Some(drag_entity) = state.entity else {
            return;
        };
        let Some(axis) = state.axis else {
            return;
        };
        let Ok((_, global_tf, mut transform)) = focus_query.get_mut(drag_entity) else {
            return;
        };

        let space = effective_space(&settings);
        let rotation = gizmo_rotation(global_tf, space);
        let axis_dir = axis_direction(axis, rotation, cam_tf);
        let gizmo_origin = state.gizmo_origin;

        let Ok(ray) = camera.viewport_to_world(cam_tf, cursor_pos) else {
            return;
        };

        match settings.mode {
            TransformGizmoMode::Translate => {
                if axis == TransformGizmoAxis::View {
                    let plane_normal = cam_tf.forward().as_vec3();
                    let Some(intersection) = intersect_plane(ray, plane_normal, gizmo_origin)
                    else {
                        return;
                    };
                    let delta = intersection - state.drag_start_world;
                    let new_pos = state.start_transform.translation + delta;
                    transform.translation = match settings.snap_translate {
                        Some(inc) => Vec3::new(
                            snap_value(new_pos.x, inc),
                            snap_value(new_pos.y, inc),
                            snap_value(new_pos.z, inc),
                        ),
                        None => new_pos,
                    };
                } else {
                    let plane_normal = translation_plane_normal(ray, axis_dir);
                    let Some(intersection) = intersect_plane(ray, plane_normal, gizmo_origin)
                    else {
                        return;
                    };
                    let cursor_vec = intersection - gizmo_origin;
                    let axis_norm = axis_dir.normalize();
                    let new_projected = cursor_vec.dot(axis_norm) * axis_norm + gizmo_origin;
                    let delta = new_projected - state.drag_start_world;

                    transform.translation = match settings.snap_translate {
                        Some(inc) => {
                            state.start_transform.translation
                                + axis_norm * snap_value(delta.dot(axis_norm), inc)
                        }
                        None => state.start_transform.translation + delta,
                    };
                }
            }
            TransformGizmoMode::Rotate => {
                let rot_axis = if axis == TransformGizmoAxis::View {
                    cam_tf.forward().as_vec3()
                } else {
                    axis_dir.normalize()
                };
                let Some(intersection) = intersect_plane(ray, rot_axis, gizmo_origin) else {
                    return;
                };
                let cursor_vector = (intersection - gizmo_origin).normalize();
                let drag_start = state.drag_start_world;

                let dot = drag_start.dot(cursor_vector);
                let det = rot_axis.dot(drag_start.cross(cursor_vector));
                let raw_angle = ops::atan2(det, dot);
                let angle = match settings.snap_rotate {
                    Some(inc) => snap_value(raw_angle, inc),
                    None => raw_angle,
                };
                let rotation_delta = Quat::from_axis_angle(rot_axis, angle);
                transform.rotation = rotation_delta * state.start_transform.rotation;
            }
            TransformGizmoMode::Scale => {
                let (plane_normal, projection_dir) = if axis == TransformGizmoAxis::View {
                    let start_vec = state.drag_start_world - gizmo_origin;
                    let len = start_vec.length();
                    if len <= f32::EPSILON {
                        return;
                    }
                    (cam_tf.forward().as_vec3(), start_vec / len)
                } else {
                    (
                        translation_plane_normal(ray, axis_dir),
                        axis_dir.normalize(),
                    )
                };
                let Some(intersection) = intersect_plane(ray, plane_normal, gizmo_origin) else {
                    return;
                };
                let cursor_projected = (intersection - gizmo_origin).dot(projection_dir);
                let start_projected = (state.drag_start_world - gizmo_origin).dot(projection_dir);

                let scale_factor = match axis {
                    TransformGizmoAxis::X | TransformGizmoAxis::Y | TransformGizmoAxis::Z => {
                        if start_projected.abs() > f32::EPSILON {
                            let ratio = cursor_projected / start_projected;
                            1.0 + (ratio - 1.0) * settings.scale_sensitivity
                        } else {
                            1.0
                        }
                    }
                    TransformGizmoAxis::View => {
                        let delta = cursor_projected - start_projected;
                        ops::exp(delta * settings.scale_sensitivity)
                    }
                };

                let mut new_scale = state.start_transform.scale;
                match axis {
                    TransformGizmoAxis::X => {
                        new_scale.x = (new_scale.x * scale_factor).max(MIN_SCALE);
                    }
                    TransformGizmoAxis::Y => {
                        new_scale.y = (new_scale.y * scale_factor).max(MIN_SCALE);
                    }
                    TransformGizmoAxis::Z => {
                        new_scale.z = (new_scale.z * scale_factor).max(MIN_SCALE);
                    }
                    TransformGizmoAxis::View => {
                        new_scale = new_scale.max(Vec3::splat(MIN_SCALE));
                        new_scale *= scale_factor;
                        new_scale = new_scale.max(Vec3::splat(MIN_SCALE));
                    }
                }
                transform.scale = match settings.snap_scale {
                    Some(inc) => {
                        let mut snapped = state.start_transform.scale;
                        match axis {
                            TransformGizmoAxis::X => {
                                snapped.x = snap_value(new_scale.x, inc).max(inc);
                            }
                            TransformGizmoAxis::Y => {
                                snapped.y = snap_value(new_scale.y, inc).max(inc);
                            }
                            TransformGizmoAxis::Z => {
                                snapped.z = snap_value(new_scale.z, inc).max(inc);
                            }
                            TransformGizmoAxis::View => {
                                snapped = Vec3::splat(snap_value(new_scale.x, inc));
                                snapped = snapped.max(Vec3::splat(inc));
                            }
                        }
                        snapped
                    }
                    None => new_scale,
                };
            }
        }
    }
}

fn snap_value(value: f32, increment: f32) -> f32 {
    (value / increment).round() * increment
}

pub fn draw_pane_transform_line_gizmos(
    mut gizmos: Gizmos<PaneTransformLineGizmos>,
    focus: Query<&GlobalTransform, With<TransformGizmoFocus>>,
    settings: Res<TransformGizmoSettings>,
    state: Res<TransformGizmoState>,
    cameras: Query<(&GlobalTransform, &Projection), With<TransformGizmoCamera>>,
) {
    let Ok(global_tf) = focus.single() else {
        return;
    };
    let Ok((cam_tf, _projection)) = cameras.single() else {
        return;
    };

    let gizmo_pos = global_tf.translation();
    let space = effective_space(&settings);
    let rotation = gizmo_rotation(global_tf, space);
    let scale = if settings.screen_scale_factor > 0.0 {
        (cam_tf.translation() - gizmo_pos).length() * settings.screen_scale_factor
    } else {
        1.0
    };

    let right = rotation * Vec3::X;
    let up = rotation * Vec3::Y;
    let forward = rotation * Vec3::Z;

    let active_axis = if state.active {
        state.axis
    } else {
        state.hovered_axis
    };
    let dragging = state.active;

    let x_color = axis_color(TransformGizmoAxis::X, active_axis, dragging);
    let y_color = axis_color(TransformGizmoAxis::Y, active_axis, dragging);
    let z_color = axis_color(TransformGizmoAxis::Z, active_axis, dragging);
    let view_color = axis_color(TransformGizmoAxis::View, active_axis, dragging);

    match settings.mode {
        TransformGizmoMode::Translate => {
            gizmos
                .arrow(
                    gizmo_pos + right * (AXIS_START_OFFSET * scale),
                    gizmo_pos + right * (AXIS_LENGTH * scale),
                    x_color,
                )
                .with_tip_length(AXIS_TIP_LENGTH * scale);
            gizmos
                .arrow(
                    gizmo_pos + up * (AXIS_START_OFFSET * scale),
                    gizmo_pos + up * (AXIS_LENGTH * scale),
                    y_color,
                )
                .with_tip_length(AXIS_TIP_LENGTH * scale);
            gizmos
                .arrow(
                    gizmo_pos + forward * (AXIS_START_OFFSET * scale),
                    gizmo_pos + forward * (AXIS_LENGTH * scale),
                    z_color,
                )
                .with_tip_length(AXIS_TIP_LENGTH * scale);
            gizmos.circle(
                Isometry3d::new(
                    gizmo_pos,
                    Quat::from_rotation_arc(Vec3::Z, cam_tf.forward().as_vec3()),
                ),
                VIEW_CIRCLE_MAJOR * scale,
                view_color,
            );
        }
        TransformGizmoMode::Rotate => {
            gizmos.circle(
                Isometry3d::new(gizmo_pos, Quat::from_rotation_arc(Vec3::Z, right)),
                ROTATE_RING_RADIUS * scale,
                x_color,
            );
            gizmos.circle(
                Isometry3d::new(gizmo_pos, Quat::from_rotation_arc(Vec3::Z, up)),
                ROTATE_RING_RADIUS * scale,
                y_color,
            );
            gizmos.circle(
                Isometry3d::new(gizmo_pos, Quat::from_rotation_arc(Vec3::Z, forward)),
                ROTATE_RING_RADIUS * scale,
                z_color,
            );
        }
        TransformGizmoMode::Scale => {
            let cube_half = SCALE_CUBE_SIZE * scale;
            for (dir, color) in [(right, x_color), (up, y_color), (forward, z_color)] {
                let end = gizmo_pos + dir * (AXIS_LENGTH * scale);
                gizmos.line(gizmo_pos + dir * (AXIS_START_OFFSET * scale), end, color);
                draw_wire_cube(&mut gizmos, end, cube_half, color);
            }
            draw_wire_cube(&mut gizmos, gizmo_pos, cube_half * 1.5, view_color);
        }
    }
}

fn axis_color(
    axis: TransformGizmoAxis,
    active: Option<TransformGizmoAxis>,
    dragging: bool,
) -> Color {
    let base = match axis {
        TransformGizmoAxis::X => COLOR_X,
        TransformGizmoAxis::Y => COLOR_Y,
        TransformGizmoAxis::Z => COLOR_Z,
        TransformGizmoAxis::View => COLOR_VIEW,
    };
    let is_active = active == Some(axis);
    if dragging && !is_active {
        base.with_alpha(INACTIVE_ALPHA)
    } else {
        base
    }
}

fn draw_wire_cube(
    gizmos: &mut Gizmos<PaneTransformLineGizmos>,
    center: Vec3,
    half: f32,
    color: Color,
) {
    let x = Vec3::X * half;
    let y = Vec3::Y * half;
    let z = Vec3::Z * half;
    let corners = [
        center - x - y - z,
        center + x - y - z,
        center + x + y - z,
        center - x + y - z,
        center - x - y + z,
        center + x - y + z,
        center + x + y + z,
        center - x + y + z,
    ];
    gizmos.line(corners[0], corners[1], color);
    gizmos.line(corners[1], corners[2], color);
    gizmos.line(corners[2], corners[3], color);
    gizmos.line(corners[3], corners[0], color);
    gizmos.line(corners[4], corners[5], color);
    gizmos.line(corners[5], corners[6], color);
    gizmos.line(corners[6], corners[7], color);
    gizmos.line(corners[7], corners[4], color);
    gizmos.line(corners[0], corners[4], color);
    gizmos.line(corners[1], corners[5], color);
    gizmos.line(corners[2], corners[6], color);
    gizmos.line(corners[3], corners[7], color);
}
