//! Viewport orientation gizmo (corner axis widget for a camera view).

use bevy_ecs::{component::Component, reflect::ReflectComponent};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};

/// Marker for a camera that should show a viewport orientation gizmo.
///
/// Add this to each [`bevy_camera::Camera3d`] that should get a corner widget.
/// In split-screen setups, mark every view camera.
///
/// The render plugin draws a retained axis gizmo (shared [`crate::GizmoAsset`])
/// in the same camera pass, pinned to the top-right of that view.
#[derive(Component, Debug, Default, Clone, Copy, Reflect)]
#[component(storage = "SparseSet")]
#[reflect(Component, Default)]
pub struct ViewportGizmo;
