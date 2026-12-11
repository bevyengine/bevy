//! A controller for 2D cameras that supports panning, zooming, and rotation.
//!
//! To use this controller, add [`PanCameraPlugin`] to your app,
//! and insert a [`PanCamera`] component into your camera entity.
//!
//! To configure the settings of this controller, modify the fields of the [`PanCamera`] component.

use bevy_app::{App, Plugin, RunFixedMainLoop, RunFixedMainLoopSystems};
use bevy_camera::{Camera, RenderTarget};
use bevy_ecs::prelude::*;
use bevy_input::keyboard::KeyCode;
use bevy_input::mouse::{AccumulatedMouseScroll, MouseScrollPixelsPerLine};
use bevy_input::ButtonInput;
use bevy_math::{Vec2, Vec3};
use bevy_picking::{
    events::{PointerDrag, PointerDragEnd, PointerDragStart},
    pointer::PointerButton,
};
use bevy_time::{Real, Time};
use bevy_transform::components::GlobalTransform;
use bevy_transform::prelude::Transform;
use bevy_window::{PrimaryWindow, Window, WindowRef};
use core::{f32::consts::*, fmt};

/// A plugin that enables 2D camera panning and zooming controls.
///
/// Add this plugin to your [`App`] to enable [`PanCamera`] behavior
/// on any camera entity that has the [`PanCamera`] component.
pub struct PanCameraPlugin;

impl Plugin for PanCameraPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            RunFixedMainLoop,
            (run_pancamera_controller, run_pan_to_cursor_on_zoom)
                .chain()
                .in_set(RunFixedMainLoopSystems::BeforeFixedMainLoop),
        )
        .add_message::<ZoomEvent>()
        .add_observer(add_window_observer)
        .add_observer(remove_window_observer);
    }
}

/// Configuration and state for a 2D panning camera controller.
///
/// Add this component to a [`Camera`] entity to enable keyboard and mouse controls
/// for panning, zooming, and optional rotation. Requires the [`PanCameraPlugin`].
#[derive(Component, Clone)]
pub struct PanCamera {
    /// Enables this [`PanCamera`] when `true`.
    pub enabled: bool,
    /// Current zoom level (factor applied to camera scale).
    pub zoom_factor: f32,
    /// Minimum allowed zoom level.
    pub min_zoom: f32,
    /// Maximum allowed zoom level.
    pub max_zoom: f32,
    /// Translation speed for panning movement.
    pub zoom_speed: f32,
    /// The focal point for zooming
    pub zoom_target: ZoomTarget,
    /// [`KeyCode`] to zoom in.
    pub key_zoom_in: Option<KeyCode>,
    /// [`KeyCode`] to zoom out.
    pub key_zoom_out: Option<KeyCode>,
    /// This [`PanCamera`]'s translation speed.
    pub pan_speed: f32,
    /// [`KeyCode`] for upward translation.
    pub key_up: Option<KeyCode>,
    /// [`KeyCode`] for downward translation.
    pub key_down: Option<KeyCode>,
    /// [`KeyCode`] for leftward translation.
    pub key_left: Option<KeyCode>,
    /// [`KeyCode`] for rightward translation.
    pub key_right: Option<KeyCode>,
    /// Rotation speed multiplier (in radians per second).
    pub rotation_speed: f32,
    /// [`KeyCode`] for counter-clockwise rotation.
    pub key_rotate_ccw: Option<KeyCode>,
    /// [`KeyCode`] for clockwise rotation.
    pub key_rotate_cw: Option<KeyCode>,
    /// Mouse pan settings.
    pub mouse_pan_settings: MousePanSettings,
}

/// Settings for mouse panning for the [`PanCamera`] controller.
#[derive(Clone)]
pub struct MousePanSettings {
    /// Whether the mouse panning is enabled.
    pub enabled: bool,
    /// The mouse button to use for panning.
    pub button: PointerButton,
}

#[derive(Clone, Eq, PartialEq)]
/// Target focal point for zooming using the [`PanCamera`] controller
pub enum ZoomTarget {
    /// Zoom to / from the center of the window
    Center,
    /// Zoom to / from the position of the cursor if the cursor is over the window
    Cursor,
}

/// Message for communicating how much the camera's scale has changed this frame
#[derive(Message)]
pub struct ZoomEvent(f32);

/// Provides the default values for the `PanCamera` controller.
///
/// The default settings are:
/// - Zoom factor: 1.0
/// - Min zoom: 0.1
/// - Max zoom: 5.0
/// - Zoom speed: 0.1
/// - Zoom target: center
/// - Zoom in/out key: +/-
/// - Pan speed: 500.0
/// - Move up/down: W/S
/// - Move left/right: A/D
/// - Rotation speed: PI (radians per second)
/// - Rotation ccw/cw: Q/E
impl Default for PanCamera {
    /// Provides the default values for the `PanCamera` controller.
    ///
    /// Users can override these values by manually creating a `PanCamera` instance
    /// or modifying the default instance.
    fn default() -> Self {
        Self {
            enabled: true,
            zoom_factor: 1.0,
            min_zoom: 0.1,
            max_zoom: 5.0,
            zoom_speed: 0.1,
            zoom_target: ZoomTarget::Center,
            key_zoom_in: Some(KeyCode::Equal),
            key_zoom_out: Some(KeyCode::Minus),
            pan_speed: 500.0,
            key_up: Some(KeyCode::KeyW),
            key_down: Some(KeyCode::KeyS),
            key_left: Some(KeyCode::KeyA),
            key_right: Some(KeyCode::KeyD),
            rotation_speed: PI,
            key_rotate_ccw: Some(KeyCode::KeyQ),
            key_rotate_cw: Some(KeyCode::KeyE),
            mouse_pan_settings: MousePanSettings {
                enabled: true,
                button: PointerButton::Primary,
            },
        }
    }
}

impl PanCamera {
    fn key_to_string(key: &Option<KeyCode>) -> String {
        key.map_or("None".to_string(), |k| format!("{:?}", k))
    }
}

impl fmt::Display for PanCamera {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "
PanCamera Controls:
  Move Up / Down    - {} / {}
  Move Left / Right - {} / {}
  Rotate CCW / CW   - {} / {}
  Zoom              - Mouse Scroll + {} / {}
",
            Self::key_to_string(&self.key_up),
            Self::key_to_string(&self.key_down),
            Self::key_to_string(&self.key_left),
            Self::key_to_string(&self.key_right),
            Self::key_to_string(&self.key_rotate_ccw),
            Self::key_to_string(&self.key_rotate_cw),
            Self::key_to_string(&self.key_zoom_in),
            Self::key_to_string(&self.key_zoom_out),
        )
    }
}

/// This system is typically added via the [`PanCameraPlugin`].
///
/// Reads [`ZoomEvent`] messages from the [`run_pancamera_controller`] system and pans the
/// camera so that the focus of the zoom is the cursor. Assumes that if a message is
/// received, then the [`PanCamera`] [`ZoomTarget`] is set to Cursor.
///
/// **Note**: Should be scheduled to run after the [`run_pancamera_controller`] system
fn run_pan_to_cursor_on_zoom(
    window: Single<&Window>,
    query: Single<(&Camera, &GlobalTransform, &mut Transform), With<PanCamera>>,
    mut reader: MessageReader<ZoomEvent>,
) {
    let (camera, global, mut transform) = query.into_inner();

    for ZoomEvent(delta_zoom) in reader.read() {
        // If a ZoomEvent message is received, assume that ZoomTarget is Cursor.
        // Translate the camera so that the pixel at the world coordinates of the cursor
        // maintains the same viewport coordinates.
        if let Some(cursor_pos) = window.cursor_position()
            && let Ok(world_pos) = camera.viewport_to_world_2d(global, cursor_pos)
        {
            let cursor_vec = world_pos - transform.translation.truncate();
            let delta_cursor_vec = (1. - delta_zoom) * cursor_vec;
            transform.translation += delta_cursor_vec.extend(0.);
        }
    }
}

/// This system is typically added via the [`PanCameraPlugin`].
///
/// Reads inputs and then moves the camera entity according
/// to the settings given in [`PanCamera`].
///
/// **Note**: The zoom applied in this controller is linear. The zoom factor is directly adjusted
/// based on the input (either from the mouse scroll or keyboard).
fn run_pancamera_controller(
    time: Res<Time<Real>>,
    key_input: Res<ButtonInput<KeyCode>>,
    accumulated_mouse_scroll: Res<AccumulatedMouseScroll>,
    mouse_scroll_conversion: Res<MouseScrollPixelsPerLine>,
    mut query: Query<(&mut Transform, &mut PanCamera), With<Camera>>,
    mut writer: MessageWriter<ZoomEvent>,
) {
    let dt = time.delta_secs();

    let Ok((mut transform, mut controller)) = query.single_mut() else {
        return;
    };

    if !controller.enabled {
        return;
    }

    // === Movement
    let mut movement = Vec2::ZERO;
    if let Some(key) = controller.key_left
        && key_input.pressed(key)
    {
        movement.x -= 1.0;
    }
    if let Some(key) = controller.key_right
        && key_input.pressed(key)
    {
        movement.x += 1.0;
    }
    if let Some(key) = controller.key_down
        && key_input.pressed(key)
    {
        movement.y -= 1.0;
    }
    if let Some(key) = controller.key_up
        && key_input.pressed(key)
    {
        movement.y += 1.0;
    }

    if movement != Vec2::ZERO {
        let right = transform.right();
        let up = transform.up();

        let delta = (right * movement.x + up * movement.y).normalize() * controller.pan_speed * dt;

        transform.translation.x += delta.x;
        transform.translation.y += delta.y;
    }

    // === Rotation
    if let Some(key) = controller.key_rotate_ccw
        && key_input.pressed(key)
    {
        transform.rotate_z(controller.rotation_speed * dt);
    }
    if let Some(key) = controller.key_rotate_cw
        && key_input.pressed(key)
    {
        transform.rotate_z(-controller.rotation_speed * dt);
    }

    // === Zoom
    let mut zoom_amount = 0.0;

    // (with keys)
    if let Some(key) = controller.key_zoom_in
        && key_input.pressed(key)
    {
        zoom_amount -= controller.zoom_speed;
    }
    if let Some(key) = controller.key_zoom_out
        && key_input.pressed(key)
    {
        zoom_amount += controller.zoom_speed;
    }

    // (with mouse wheel)
    let mouse_scroll = accumulated_mouse_scroll
        .to_lines(&mouse_scroll_conversion)
        .delta
        .y;
    zoom_amount += mouse_scroll * controller.zoom_speed;

    let prev_zoom = controller.zoom_factor;

    controller.zoom_factor =
        (controller.zoom_factor - zoom_amount).clamp(controller.min_zoom, controller.max_zoom);

    // If Zoom target is Cursor, send a message with the change in zoom so that the camera
    // can also be panned.
    if controller.zoom_target == ZoomTarget::Cursor {
        writer.write(ZoomEvent(controller.zoom_factor / prev_zoom));
    }

    transform.scale = Vec3::splat(controller.zoom_factor);
}

/// A component attached to window entities that holds the id of an active `handle_mouse_pan`
/// observer.
#[derive(Component)]
struct HandleMousePanObserver {
    /// The observer watching the window entity for drag events.
    observer: Entity,
    /// The number of drags that have started for this window entity. This is the number of drags
    /// that must complete before the observer is removed.
    drags_started: usize,
}

fn add_window_observer(
    drag_start: On<PointerDragStart>,
    mut commands: Commands,
    pan_cameras: Query<&RenderTarget, With<PanCamera>>,
    windows: Query<Has<PrimaryWindow>, With<Window>>,
    mut handle_mouse_pan_observers: Query<&mut HandleMousePanObserver>,
) {
    let Ok(is_primary) = windows.get(drag_start.entity) else {
        // Bail out immediately if this entity isn't a window.
        return;
    };
    let interested = 'interested: {
        for render_target in pan_cameras.iter() {
            let RenderTarget::Window(window) = render_target else {
                continue;
            };
            match window {
                WindowRef::Primary => {
                    if is_primary {
                        break 'interested true;
                    }
                }
                WindowRef::Entity(entity) => {
                    if *entity == drag_start.entity {
                        break 'interested true;
                    }
                }
            }
        }
        false
    };

    if !interested {
        // There's no PanCamera looking at this window. Don't add the observer.
        return;
    }

    if let Ok(mut existing_observer) = handle_mouse_pan_observers.get_mut(drag_start.entity) {
        // There is already a drag observer for this window. Just track that there's an extra
        // drag.
        existing_observer.drags_started += 1;
        return;
    }
    let observer = commands
        .spawn(Observer::new(handle_mouse_pan).with_entity(drag_start.entity))
        .id();
    commands
        .entity(drag_start.entity)
        .insert(HandleMousePanObserver {
            observer,
            drags_started: 1,
        });
}

fn remove_window_observer(
    drag_end: On<PointerDragEnd>,
    mut commands: Commands,
    mut handle_mouse_pan_observer: Query<&mut HandleMousePanObserver>,
) {
    let Ok(mut handle_mouse_pan_observer) = handle_mouse_pan_observer.get_mut(drag_end.entity)
    else {
        // Bail out immediately if this entity doesn't have an observer we need to remove.
        return;
    };
    if handle_mouse_pan_observer.drags_started != 1 {
        // There's still a drag keeping this observer alive.
        handle_mouse_pan_observer.drags_started -= 1;
        return;
    }

    commands
        .entity(drag_end.entity)
        .try_remove::<HandleMousePanObserver>();
    commands
        .entity(handle_mouse_pan_observer.observer)
        .try_despawn();
}

fn handle_mouse_pan(
    drag: On<PointerDrag>,
    mut pan_cameras: Query<(&Camera, &GlobalTransform, &mut Transform, &PanCamera)>,
) {
    for (camera, global_transform, mut transform, pan_camera_controller) in pan_cameras.iter_mut() {
        if !pan_camera_controller.enabled
            || !pan_camera_controller.mouse_pan_settings.enabled
            || drag.button != pan_camera_controller.mouse_pan_settings.button
        {
            return;
        }

        let Ok(camera_screen_position) =
            camera.world_to_viewport(global_transform, transform.translation)
        else {
            continue;
        };

        let offset_camera_screen_position = camera_screen_position + drag.delta * -1.; // inverted feels more natural

        let Ok(new_camera_position) =
            camera.viewport_to_world_2d(global_transform, offset_camera_screen_position)
        else {
            continue;
        };

        transform.translation = new_camera_position.extend(transform.translation.z);
    }
}
