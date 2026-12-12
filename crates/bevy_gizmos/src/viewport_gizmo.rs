//! Viewport orientation gizmo (Godot-style widget for a camera view).

use bevy_ecs::{component::Component, reflect::ReflectComponent};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};

/// Marker for a camera that should show a viewport orientation gizmo.
///
/// Add this to each [`bevy_camera::Camera3d`] that should get a corner widget.
/// In split-screen setups, mark every view camera.
#[derive(Component, Debug, Default, Clone, Copy, Reflect)]
#[component(storage = "SparseSet")]
#[reflect(Component, Default)]
pub struct ViewportGizmo;
