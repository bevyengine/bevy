use alloc::{format, vec::Vec};
use core::ops::Deref;

use accesskit::Role;
use bevy_a11y::AccessibilityNode;
use bevy_app::{App, Plugin, PostUpdate};
use bevy_curve::CubicBezierEasing;
use bevy_ecs::{
    change_detection::DetectChangesMut,
    component::Component,
    entity::Entity,
    lifecycle::{Add, Insert, Remove},
    observer::On,
    query::{Added, Changed, Has, Or, With, Without},
    reflect::ReflectComponent,
    schedule::{IntoScheduleConfigs, SystemSet},
    system::{Commands, Local, Query, Res, ResMut},
};
use bevy_input::{
    keyboard::{KeyCode, KeyboardInput},
    ButtonInput, ButtonState,
};
use bevy_input_focus::{FocusLost, Focusable, FocusedInput};
use bevy_math::Vec2;
use bevy_picking::{
    backend::HitData,
    events::{PointerCancel, PointerDrag, PointerDragEnd, PointerDragStart, PointerPress},
    hover::PointerCaptureMap,
    pointer::{PointerButton, PointerId},
};
use bevy_reflect::{prelude::ReflectDefault, Reflect};
#[cfg(feature = "serialize")]
use bevy_reflect::{ReflectDeserialize, ReflectSerialize};
use bevy_ui::{
    ComputedNode, ComputedUiRenderTargetInfo, InteractionDisabled, UiGlobalTransform, UiScale,
    UiSystems,
};

use crate::{
    curve::{flatten_bezier, CurvePath, CurvePlot, CurveView, CurveViewport, FLATNESS},
    ScrollbarThumb, ValueChange,
};

/// Default hit-test radius around each handle center.
const DEFAULT_HIT_RADIUS: f32 = 12.0;

/// Default keyboard arrow-key nudge in graph units.
const DEFAULT_NUDGE_STEP: f32 = 0.01;

/// Multiplier applied to [`BezierCurve::step`] when holding `Shift` during nudging.
const SHIFT_NUDGE_MULTIPLIER: f32 = 10.0;

/// System sets for [`BezierCurvePlugin`].
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BezierCurveSystems {
    /// Flattens [`BezierCurveValue`] into [`CurvePath`] in plot-local logical pixel coordinates
    /// after [`UiSystems::Layout`].
    FlattenPath,
}

/// One of two editable control-point handles of a [`BezierCurve`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Reflect)]
#[reflect(Debug, Clone, PartialEq, Hash)]
#[cfg_attr(
    feature = "serialize",
    derive(serde::Serialize, serde::Deserialize),
    reflect(Serialize, Deserialize)
)]
pub enum BezierHandle {
    /// First interior control point (`p1`), controlling the outgoing tangent from `(0, 0)`.
    P1,
    /// Second interior control point (`p2`), controlling the incoming tangent to `(1, 1)`.
    P2,
}

impl BezierHandle {
    /// Returns the other handle (`P1 <-> P2`).
    #[inline]
    pub const fn other(self) -> Self {
        match self {
            Self::P1 => Self::P2,
            Self::P2 => Self::P1,
        }
    }
}

/// Component storing the [`CubicBezierEasing`] edited by a [`BezierCurve`] widget.
///
/// Derefs to [`CubicBezierEasing`], so all [`CubicBezierEasing`] methods and
/// [`bevy_curve::Curve<f32>`] sampling operations are available on [`BezierCurveValue`].
#[derive(Component, Debug, Default, Clone, Copy, PartialEq, Reflect)]
#[component(immutable)]
#[reflect(Component, Default, Clone, PartialEq)]
#[cfg_attr(
    feature = "serialize",
    derive(serde::Serialize, serde::Deserialize),
    reflect(Serialize, Deserialize)
)]
pub struct BezierCurveValue(pub CubicBezierEasing);

impl BezierCurveValue {
    /// Creates a new [`BezierCurveValue`], clamping `p1.x` and `p2.x` to `0.0..=1.0` while
    /// preserving `y` values (including outside `0.0..=1.0`).
    #[inline]
    pub fn new(p1: impl Into<Vec2>, p2: impl Into<Vec2>) -> Self {
        Self(CubicBezierEasing::new(p1, p2))
    }

    /// Returns the position of the specified control-point `handle`.
    #[inline]
    pub const fn handle(&self, handle: BezierHandle) -> Vec2 {
        match handle {
            BezierHandle::P1 => self.0.p1(),
            BezierHandle::P2 => self.0.p2(),
        }
    }

    /// Returns a copy with `handle` moved to `position`, clamping `position.x` to `0.0..=1.0`.
    #[inline]
    pub fn with_handle(self, handle: BezierHandle, position: Vec2) -> Self {
        Self(match handle {
            BezierHandle::P1 => self.0.with_p1(position),
            BezierHandle::P2 => self.0.with_p2(position),
        })
    }
}

impl Deref for BezierCurveValue {
    type Target = CubicBezierEasing;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<CubicBezierEasing> for BezierCurveValue {
    #[inline]
    fn from(value: CubicBezierEasing) -> Self {
        Self(value)
    }
}

impl From<BezierCurveValue> for CubicBezierEasing {
    #[inline]
    fn from(value: BezierCurveValue) -> Self {
        value.0
    }
}

/// A headless 0–1 cubic Bézier curve editor widget.
///
/// The curve spans fixed endpoints `(0, 0)` and `(1, 1)` with two editable control-point handles
/// stored in [`BezierCurveValue`].
///
/// User interaction emits [`ValueChange<BezierCurveValue>`] from this entity (`is_final: false`
/// while dragging, `is_final: true` on release, cancellation, or keyboard nudge) and does not
/// mutate [`BezierCurveValue`] unless [`bezier_curve_self_update`] is attached as an observer.
///
/// During interactive dragging and keyboard nudging, handle `x` is clamped to `0.0..=1.0` and
/// handle `y` is clamped to the vertical bounds of [`CurveViewport`]. Set a [`CurveViewport`] with
/// vertical headroom (for example `y` in `-0.5..=1.5`) to allow interactive overshoot editing.
///
/// Keyboard interactions when focused:
/// - `Tab` / `Shift+Tab` cycles active handle focus (`P1` / `P2`) and allows focus to leave the
///   widget at either end.
/// - Arrow keys nudge the focused handle by [`BezierCurve::step`] (or 10× with `Shift`).
/// - `Escape` cancels an active handle drag and restores the pre-drag value.
#[derive(Component, Debug, Clone, Copy, PartialEq, Reflect)]
#[require(
    AccessibilityNode(accesskit::Node::new(Role::Group)),
    BezierCurveValue,
    BezierCurveFocus,
    CurvePlot,
    CurveViewport,
    CurvePath,
    Focusable
)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct BezierCurve {
    /// Hit-test radius around each handle center, in logical pixels.
    pub hit_radius: f32,
    /// Keyboard arrow-key nudge increment in graph units (`Shift` multiplies by 10).
    pub step: f32,
}

impl Default for BezierCurve {
    fn default() -> Self {
        Self {
            hit_radius: DEFAULT_HIT_RADIUS,
            step: DEFAULT_NUDGE_STEP,
        }
    }
}

impl BezierCurve {
    /// Returns the handle closest to `local_pixel` within [`Self::hit_radius`], if any.
    ///
    /// When both handles are equidistant, `preferred` wins if provided; otherwise [`BezierHandle::P1`] wins.
    pub fn hit_test(
        &self,
        view: &CurveView,
        value: &BezierCurveValue,
        local_pixel: Vec2,
        preferred: Option<BezierHandle>,
    ) -> Option<BezierHandle> {
        let radius = self.hit_radius.max(0.0);
        let r_sq = radius * radius;
        let d1 = view.to_pixels(value.p1()).distance_squared(local_pixel);
        let d2 = view.to_pixels(value.p2()).distance_squared(local_pixel);
        match (d1 <= r_sq, d2 <= r_sq) {
            (true, true) => {
                if (d1 - d2).abs() <= 1e-4
                    && let Some(preferred) = preferred
                {
                    return Some(preferred);
                }
                Some(if d1 <= d2 {
                    BezierHandle::P1
                } else {
                    BezierHandle::P2
                })
            }
            (true, false) => Some(BezierHandle::P1),
            (false, true) => Some(BezierHandle::P2),
            (false, false) => None,
        }
    }
}

/// Which control-point handle is currently active for keyboard nudging on a [`BezierCurve`].
#[derive(Component, Debug, Default, Clone, Copy, PartialEq, Eq, Reflect)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct BezierCurveFocus(pub Option<BezierHandle>);

/// Active handle-drag state attached to a [`BezierCurve`] while a pointer drags a handle.
///
/// Inserted on drag start and removed on drag end, pointer cancel, `Escape`, or disabling.
/// Removing this component releases pointer capture automatically.
#[derive(Component, Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(Component, Debug, Clone, PartialEq)]
pub struct BezierCurveDrag {
    /// The control-point handle being dragged.
    pub handle: BezierHandle,
    /// The pointer controlling the drag.
    pub pointer_id: PointerId,
    /// The curve value when the drag started, used for relative deltas and cancellation revert.
    pub initial_value: BezierCurveValue,
}

/// Observer function that updates [`BezierCurveValue`] in response to
/// [`ValueChange<BezierCurveValue>`].
pub fn bezier_curve_self_update(
    value_change: On<ValueChange<BezierCurveValue>>,
    mut commands: Commands,
) {
    commands
        .entity(value_change.source)
        .insert(value_change.value);
}

#[inline]
fn clamp_handle_to_viewport(pos: Vec2, viewport: CurveViewport) -> Vec2 {
    let y_a = if viewport.min.y.is_finite() {
        viewport.min.y
    } else {
        0.0
    };
    let y_b = if viewport.max.y.is_finite() {
        viewport.max.y
    } else {
        1.0
    };
    let min = Vec2::new(0.0, y_a.min(y_b));
    let max = Vec2::new(1.0, y_a.max(y_b));
    pos.clamp(min, max)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal coordinate helper avoids allocating an intermediate context struct."
)]
fn pointer_local_pixel(
    hit: &HitData,
    original_target: Entity,
    target_entity: Entity,
    pointer_position: Vec2,
    computed: &ComputedNode,
    transform: Option<&UiGlobalTransform>,
    target_info: Option<&ComputedUiRenderTargetInfo>,
    q_node: &Query<(&ComputedNode, &UiGlobalTransform)>,
    ui_scale: f32,
) -> Option<Vec2> {
    let logical_size = computed.size() * computed.inverse_scale_factor();
    let normalized = if original_target == target_entity
        && let Some(pos) = hit.position
    {
        pos.truncate()
    } else if let Some(pos) = hit.position
        && let Ok((child_computed, child_transform)) = q_node.get(original_target)
    {
        let press_physical =
            child_transform.transform_point2(pos.truncate() * child_computed.size());
        computed.normalize_point(transform.copied().unwrap_or_default(), press_physical)?
    } else {
        let scale_factor = target_info.map_or(1.0, ComputedUiRenderTargetInfo::scale_factor);
        let transform = transform.copied().unwrap_or_default();
        computed.normalize_point(transform, pointer_position * scale_factor / ui_scale)?
    };
    Some((normalized + Vec2::splat(0.5)) * logical_size)
}

fn proposed_drag_value(
    drag: &BezierCurveDrag,
    distance: Vec2,
    view: &CurveView,
    transform: Option<&UiGlobalTransform>,
    ui_scale: f32,
) -> BezierCurveValue {
    let mut pixel_delta = distance / ui_scale.max(f32::EPSILON);
    if let Some(transform) = transform {
        let mat = transform.affine().matrix2;
        if mat.determinant().abs() > f32::EPSILON {
            pixel_delta = mat.inverse() * pixel_delta;
        }
    }
    let graph_delta = view.delta_to_graph(pixel_delta);
    let target = drag.initial_value.handle(drag.handle) + graph_delta;
    let clamped = clamp_handle_to_viewport(target, view.viewport);
    drag.initial_value.with_handle(drag.handle, clamped)
}

fn bezier_curve_on_pointer_press(
    mut press: On<PointerPress>,
    mut q_curve: Query<(
        &BezierCurve,
        &BezierCurveValue,
        &CurvePlot,
        &CurveViewport,
        &ComputedNode,
        Option<&UiGlobalTransform>,
        Option<&ComputedUiRenderTargetInfo>,
        &mut BezierCurveFocus,
        Has<BezierCurveDrag>,
        Has<InteractionDisabled>,
    )>,
    q_node: Query<(&ComputedNode, &UiGlobalTransform)>,
    ui_scale: Option<Res<UiScale>>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok((
        curve,
        value,
        plot,
        viewport,
        computed,
        transform,
        target_info,
        mut focus,
        has_drag,
        disabled,
    )) = q_curve.get_mut(press.entity)
    else {
        return;
    };
    if disabled || has_drag {
        return;
    }
    let scale = ui_scale.map_or(1.0, |s| s.0).max(f32::EPSILON);
    let Some(local_pixel) = pointer_local_pixel(
        &press.hit,
        press.original_event_target(),
        press.entity,
        press.pointer.position,
        computed,
        transform,
        target_info,
        &q_node,
        scale,
    ) else {
        return;
    };
    let view = CurveView::from_computed(computed, plot, *viewport);
    if let Some(handle) = curve.hit_test(&view, value, local_pixel, focus.0) {
        press.propagate(false);
        focus.set_if_neq(BezierCurveFocus(Some(handle)));
    }
}

fn bezier_curve_on_drag_start(
    mut drag_start: On<PointerDragStart>,
    mut q_curve: Query<(
        &BezierCurve,
        &BezierCurveValue,
        &CurvePlot,
        &CurveViewport,
        &ComputedNode,
        Option<&UiGlobalTransform>,
        Option<&ComputedUiRenderTargetInfo>,
        &mut BezierCurveFocus,
        Has<BezierCurveDrag>,
        Has<InteractionDisabled>,
    )>,
    q_node: Query<(&ComputedNode, &UiGlobalTransform)>,
    ui_scale: Option<Res<UiScale>>,
    capture_map: Option<ResMut<PointerCaptureMap>>,
    mut commands: Commands,
) {
    if drag_start.button != PointerButton::Primary {
        return;
    }
    let Ok((
        curve,
        value,
        plot,
        viewport,
        computed,
        transform,
        target_info,
        mut focus,
        has_drag,
        disabled,
    )) = q_curve.get_mut(drag_start.entity)
    else {
        return;
    };
    if disabled || has_drag {
        return;
    }
    let scale = ui_scale.map_or(1.0, |s| s.0).max(f32::EPSILON);
    let Some(local_pixel) = pointer_local_pixel(
        &drag_start.hit,
        drag_start.original_event_target(),
        drag_start.entity,
        drag_start.pointer.position,
        computed,
        transform,
        target_info,
        &q_node,
        scale,
    ) else {
        return;
    };
    let view = CurveView::from_computed(computed, plot, *viewport);
    let Some(handle) = curve.hit_test(&view, value, local_pixel, focus.0) else {
        return;
    };

    drag_start.propagate(false);
    focus.set_if_neq(BezierCurveFocus(Some(handle)));
    commands.entity(drag_start.entity).insert(BezierCurveDrag {
        handle,
        pointer_id: drag_start.pointer.id,
        initial_value: *value,
    });
    if let Some(mut capture_map) = capture_map {
        capture_map.capture(
            drag_start.pointer.id,
            drag_start.entity,
            drag_start.hit.clone(),
        );
    }
}

fn bezier_curve_on_drag(
    mut drag: On<PointerDrag>,
    q_curve: Query<
        (
            &BezierCurveDrag,
            &CurvePlot,
            &CurveViewport,
            &ComputedNode,
            Option<&UiGlobalTransform>,
            Has<InteractionDisabled>,
        ),
        With<BezierCurve>,
    >,
    ui_scale: Option<Res<UiScale>>,
    mut commands: Commands,
) {
    if drag.button != PointerButton::Primary {
        return;
    }
    let Ok((drag_state, plot, viewport, computed, transform, disabled)) = q_curve.get(drag.entity)
    else {
        return;
    };
    if drag_state.pointer_id != drag.pointer.id {
        return;
    }
    drag.propagate(false);
    if disabled {
        commands.entity(drag.entity).remove::<BezierCurveDrag>();
        commands.trigger(ValueChange {
            source: drag.entity,
            value: drag_state.initial_value,
            is_final: true,
        });
        return;
    }
    let view = CurveView::from_computed(computed, plot, *viewport);
    let scale = ui_scale.map_or(1.0, |s| s.0);
    let proposed = proposed_drag_value(drag_state, drag.distance, &view, transform, scale);
    commands.trigger(ValueChange {
        source: drag.entity,
        value: proposed,
        is_final: false,
    });
}

fn bezier_curve_on_drag_end(
    mut drag_end: On<PointerDragEnd>,
    q_curve: Query<
        (
            &BezierCurveDrag,
            &CurvePlot,
            &CurveViewport,
            &ComputedNode,
            Option<&UiGlobalTransform>,
            Has<InteractionDisabled>,
        ),
        With<BezierCurve>,
    >,
    ui_scale: Option<Res<UiScale>>,
    mut commands: Commands,
) {
    if drag_end.button != PointerButton::Primary {
        return;
    }
    let Ok((drag_state, plot, viewport, computed, transform, disabled)) =
        q_curve.get(drag_end.entity)
    else {
        return;
    };
    if drag_state.pointer_id != drag_end.pointer.id {
        return;
    }
    drag_end.propagate(false);
    let final_value = if disabled {
        drag_state.initial_value
    } else {
        let view = CurveView::from_computed(computed, plot, *viewport);
        let scale = ui_scale.map_or(1.0, |s| s.0);
        proposed_drag_value(drag_state, drag_end.distance, &view, transform, scale)
    };
    commands.entity(drag_end.entity).remove::<BezierCurveDrag>();
    commands.trigger(ValueChange {
        source: drag_end.entity,
        value: final_value,
        is_final: true,
    });
}

fn bezier_curve_on_pointer_cancel(
    mut cancel: On<PointerCancel>,
    q_curve: Query<&BezierCurveDrag, With<BezierCurve>>,
    mut commands: Commands,
) {
    let Ok(drag_state) = q_curve.get(cancel.entity) else {
        return;
    };
    if drag_state.pointer_id != cancel.pointer.id {
        return;
    }
    cancel.propagate(false);
    let initial_value = drag_state.initial_value;
    commands.entity(cancel.entity).remove::<BezierCurveDrag>();
    commands.trigger(ValueChange {
        source: cancel.entity,
        value: initial_value,
        is_final: true,
    });
}

fn bezier_curve_on_disable(
    add: On<Add<InteractionDisabled>>,
    q_curve: Query<&BezierCurveDrag, With<BezierCurve>>,
    mut commands: Commands,
) {
    let Ok(drag_state) = q_curve.get(add.entity) else {
        return;
    };
    let initial_value = drag_state.initial_value;
    commands.entity(add.entity).remove::<BezierCurveDrag>();
    commands.trigger(ValueChange {
        source: add.entity,
        value: initial_value,
        is_final: true,
    });
}

fn bezier_curve_on_remove_drag(
    remove: On<Remove<BezierCurveDrag>>,
    q_drag: Query<&BezierCurveDrag>,
    capture_map: Option<ResMut<PointerCaptureMap>>,
) {
    let Ok(drag_state) = q_drag.get(remove.entity) else {
        return;
    };
    if let Some(mut capture_map) = capture_map
        && capture_map
            .get(&drag_state.pointer_id)
            .is_some_and(|(entity, _)| entity == remove.entity)
    {
        capture_map.release(drag_state.pointer_id);
    }
}

fn bezier_curve_on_key_input(
    mut focused_input: On<FocusedInput<KeyboardInput>>,
    mut q_curve: Query<(
        &BezierCurve,
        &BezierCurveValue,
        &CurveViewport,
        &mut BezierCurveFocus,
        Option<&BezierCurveDrag>,
        Has<InteractionDisabled>,
    )>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut commands: Commands,
) {
    let input = &focused_input.input;
    if input.state != ButtonState::Pressed {
        return;
    }

    let entity = focused_input.focused_entity;
    if focused_input.original_event_target() != entity {
        return;
    }
    let Ok((curve, value, viewport, mut focus, drag_state, disabled)) = q_curve.get_mut(entity)
    else {
        return;
    };

    if input.key_code == KeyCode::Escape
        && !input.repeat
        && let Some(drag_state) = drag_state
    {
        focused_input.propagate(false);
        let initial_value = drag_state.initial_value;
        commands.entity(entity).remove::<BezierCurveDrag>();
        commands.trigger(ValueChange {
            source: entity,
            value: initial_value,
            is_final: true,
        });
        return;
    }

    if disabled {
        return;
    }
    if drag_state.is_some() {
        if matches!(
            input.key_code,
            KeyCode::Tab
                | KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown
        ) {
            focused_input.propagate(false);
        }
        return;
    }

    let shift = keys.is_some_and(|k| k.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]));

    if input.key_code == KeyCode::Tab && !input.repeat {
        let next = match (focus.0, shift) {
            (None, false) | (Some(BezierHandle::P2), true) => Some(BezierHandle::P1),
            (Some(BezierHandle::P1), false) | (None, true) => Some(BezierHandle::P2),
            (Some(BezierHandle::P2), false) | (Some(BezierHandle::P1), true) => None,
        };
        focus.set_if_neq(BezierCurveFocus(next));
        if next.is_some() {
            focused_input.propagate(false);
        }
        return;
    }

    let dir = match input.key_code {
        KeyCode::ArrowLeft => Vec2::NEG_X,
        KeyCode::ArrowRight => Vec2::X,
        KeyCode::ArrowUp => Vec2::Y,
        KeyCode::ArrowDown => Vec2::NEG_Y,
        _ => return,
    };

    let handle = match focus.0 {
        Some(handle) => handle,
        None => {
            focus.0 = Some(BezierHandle::P1);
            BezierHandle::P1
        }
    };

    let step = curve.step.max(0.0) * if shift { SHIFT_NUDGE_MULTIPLIER } else { 1.0 };
    let target = value.handle(handle) + dir * step;
    let clamped = clamp_handle_to_viewport(target, *viewport);
    let proposed = value.with_handle(handle, clamped);

    focused_input.propagate(false);
    if proposed != *value {
        commands.trigger(ValueChange {
            source: entity,
            value: proposed,
            is_final: true,
        });
    }
}

fn bezier_curve_on_focus_lost(
    focus_lost: On<FocusLost>,
    mut q_curve: Query<(&mut BezierCurveFocus, Option<&BezierCurveDrag>), With<BezierCurve>>,
    mut commands: Commands,
) {
    if focus_lost.original_event_target() != focus_lost.entity {
        return;
    }
    let Ok((mut focus, drag_state)) = q_curve.get_mut(focus_lost.entity) else {
        return;
    };
    focus.set_if_neq(BezierCurveFocus(None));
    if let Some(drag_state) = drag_state {
        let initial_value = drag_state.initial_value;
        commands
            .entity(focus_lost.entity)
            .remove::<BezierCurveDrag>();
        commands.trigger(ValueChange {
            source: focus_lost.entity,
            value: initial_value,
            is_final: true,
        });
    }
}

fn bezier_curve_on_insert_value(
    insert: On<Insert<BezierCurveValue>>,
    mut q_curve: Query<(&BezierCurveValue, &mut AccessibilityNode), With<BezierCurve>>,
) {
    let Ok((value, mut accessibility)) = q_curve.get_mut(insert.entity) else {
        return;
    };
    let (p1, p2) = (value.p1(), value.p2());
    accessibility.set_value(format!(
        "cubic-bezier({:.2}, {:.2}, {:.2}, {:.2})",
        p1.x, p1.y, p2.x, p2.y
    ));
}

#[expect(
    clippy::type_complexity,
    reason = "Query filter tracks all components that affect the flattened curve path."
)]
fn flatten_bezier_paths(
    mut q_curves: Query<
        (
            &BezierCurveValue,
            &CurvePlot,
            &CurveViewport,
            &ComputedNode,
            &mut CurvePath,
        ),
        (
            With<BezierCurve>,
            // Disjoint from `update_scrollbar_thumb`'s `&mut ComputedNode, With<ScrollbarThumb>`
            // query to avoid a `PostUpdate` schedule ambiguity.
            Without<ScrollbarThumb>,
            Or<(
                Changed<BezierCurveValue>,
                Changed<CurvePlot>,
                Changed<CurveViewport>,
                Changed<ComputedNode>,
                Added<CurvePath>,
            )>,
        ),
    >,
    mut scratch: Local<Vec<Vec2>>,
) {
    for (value, plot, viewport, computed, mut path) in &mut q_curves {
        let view = CurveView::from_computed(computed, plot, *viewport);
        if !(view.size.x > 0.0 && view.size.y > 0.0 && view.size.is_finite()) {
            if !path.0.is_empty() {
                path.0.clear();
            }
            continue;
        }
        let [p0, p1, p2, p3] =
            [Vec2::ZERO, value.p1(), value.p2(), Vec2::ONE].map(|p| view.to_pixels(p));

        scratch.clear();
        flatten_bezier(p0, p1, p2, p3, FLATNESS, &mut scratch);
        if path.0 != *scratch {
            path.0.clone_from(&scratch);
        }
    }
}

/// Plugin that adds the observers and path-flattening system for [`BezierCurve`] widgets.
pub struct BezierCurvePlugin;

impl Plugin for BezierCurvePlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<ValueChange<BezierCurveValue>>()
            .init_resource::<UiScale>()
            .add_observer(bezier_curve_on_pointer_press)
            .add_observer(bezier_curve_on_drag_start)
            .add_observer(bezier_curve_on_drag)
            .add_observer(bezier_curve_on_drag_end)
            .add_observer(bezier_curve_on_pointer_cancel)
            .add_observer(bezier_curve_on_disable)
            .add_observer(bezier_curve_on_remove_drag)
            .add_observer(bezier_curve_on_key_input)
            .add_observer(bezier_curve_on_focus_lost)
            .add_observer(bezier_curve_on_insert_value)
            .add_systems(
                PostUpdate,
                flatten_bezier_paths
                    .in_set(BezierCurveSystems::FlattenPath)
                    .in_set(UiSystems::PostLayout)
                    .after(UiSystems::Layout),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_camera::NormalizedRenderTarget;
    use bevy_curve::{Curve, Interval};
    use bevy_ecs::{entity::Entity, hierarchy::ChildOf, resource::Resource};
    use bevy_input::{keyboard::Key, InputPlugin};
    use bevy_input_focus::{
        tab_navigation::{TabGroup, TabIndex, TabNavigationPlugin},
        FocusCause, InputDispatchPlugin, InputFocus, InputFocusPlugin,
    };
    use bevy_math::vec2;
    use bevy_picking::{
        events::Pointer,
        pointer::{Location, PointerButton, PointerId},
    };
    use bevy_window::{PrimaryWindow, Window};

    #[derive(Resource, Default)]
    struct RecordedChanges(Vec<(BezierCurveValue, bool)>);

    fn record_change(change: On<ValueChange<BezierCurveValue>>, mut log: ResMut<RecordedChanges>) {
        log.0.push((change.value, change.is_final));
    }

    fn bezier_app() -> (App, Entity, Entity) {
        let mut app = App::new();
        app.add_plugins((
            InputPlugin,
            InputFocusPlugin,
            InputDispatchPlugin,
            TabNavigationPlugin,
            BezierCurvePlugin,
        ));
        app.init_resource::<PointerCaptureMap>();
        app.init_resource::<RecordedChanges>();
        app.add_observer(bezier_curve_self_update);
        app.add_observer(record_change);

        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        let camera = app.world_mut().spawn_empty().id();
        app.update();
        (app, window, camera)
    }

    fn spawn_curve(
        app: &mut App,
        parent: Entity,
        value: BezierCurveValue,
        size: Vec2,
        inset: f32,
        viewport: CurveViewport,
    ) -> Entity {
        let entity = app
            .world_mut()
            .spawn((
                BezierCurve::default(),
                value,
                CurvePlot::new(inset),
                viewport,
                ComputedNode {
                    size,
                    inverse_scale_factor: 1.0,
                    ..ComputedNode::DEFAULT
                },
                TabIndex(0),
                ChildOf(parent),
            ))
            .id();
        app.update();
        entity
    }

    fn pointer_at(position: Vec2) -> Pointer {
        Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 0,
                    height: 0,
                },
                position,
            },
        )
    }

    fn hit_at_local_pixel(camera: Entity, local_pixel: Vec2, size: Vec2) -> HitData {
        let normalized = local_pixel / size - Vec2::splat(0.5);
        HitData {
            camera,
            depth: 0.0,
            position: Some(normalized.extend(0.0)),
            normal: None,
            extra: None,
        }
    }

    fn press_key(app: &mut App, key_code: KeyCode, logical_key: Key, window: Entity) {
        app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window,
        });
        app.update();
    }

    fn curve_value(app: &App, entity: Entity) -> BezierCurveValue {
        *app.world()
            .entity(entity)
            .get::<BezierCurveValue>()
            .unwrap()
    }

    fn trigger_event<E: bevy_ecs::event::Event>(app: &mut App, event: E)
    where
        bevy_ecs::event::EventTriggerState<'static, E>: Default,
    {
        app.world_mut().trigger(event);
        app.world_mut().flush();
    }

    #[test]
    fn bezier_curve_value_clamps_x_and_preserves_y_overshoot() {
        let value = BezierCurveValue::new(vec2(-0.4, -0.75), vec2(1.8, 1.65));
        assert_eq!(value.p1(), vec2(0.0, -0.75));
        assert_eq!(value.p2(), vec2(1.0, 1.65));

        let updated = value.with_handle(BezierHandle::P1, vec2(1.5, 2.25));
        assert_eq!(updated.p1(), vec2(1.0, 2.25));
        assert_eq!(updated.p2(), vec2(1.0, 1.65));

        let nan_clamped = BezierCurveValue::new(vec2(f32::NAN, 0.5), vec2(0.5, 0.5));
        assert_eq!(nan_clamped.p1().x, 0.0);
    }

    #[test]
    fn bezier_curve_value_sampling_and_overshoot() {
        // Linear curve maps x -> x.
        let linear = BezierCurveValue(CubicBezierEasing::LINEAR);
        for i in 0..=10 {
            let x = i as f32 / 10.0;
            let y = linear.ease(x);
            assert!((y - x).abs() < 1e-4, "linear({x}) = {y}");
        }

        // Standard ease endpoints and Curve<f32> trait implementation via Deref.
        let ease = BezierCurveValue(CubicBezierEasing::EASE);
        assert_eq!(ease.domain(), Interval::UNIT);
        assert_eq!(ease.ease(0.0), 0.0);
        assert_eq!(ease.ease(1.0), 1.0);
        assert_eq!(ease.sample(-0.1), None);
        assert!(ease.sample(0.5).is_some());

        // Overshoot above 1.0.
        let overshoot = BezierCurveValue::new(vec2(0.0, 2.0), vec2(1.0, 2.0));
        assert_eq!(overshoot.ease(0.0), 0.0);
        assert!(overshoot.ease(0.5) > 1.5);
        assert_eq!(overshoot.ease(1.0), 1.0);

        // Undershoot below 0.0.
        let undershoot = BezierCurveValue::new(vec2(0.0, -2.0), vec2(1.0, -2.0));
        assert!(undershoot.ease(0.5) < -0.5);

        // Steep / zero-slope curve converges cleanly.
        let inflection = BezierCurveValue::new(vec2(1.0, 0.0), vec2(0.0, 1.0));
        let y = inflection.ease(0.501);
        assert!(y.is_finite() && y > 0.5 && y < 0.65);
    }

    #[test]
    fn both_handles_draggable_without_preselection() {
        let (mut app, window, camera) = bezier_app();
        let size = vec2(220.0, 220.0);
        let inset = 10.0;
        let viewport = CurveViewport::UNIT;
        let initial = BezierCurveValue::new(vec2(0.25, 0.25), vec2(0.75, 0.75));
        let curve = spawn_curve(&mut app, window, initial, size, inset, viewport);
        let view = CurveView::new(size, inset, viewport);

        // Drag P2 immediately without prior click or focus.
        let p2_px = view.to_pixels(initial.p2());
        trigger_event(
            &mut app,
            PointerDragStart {
                entity: curve,
                pointer: pointer_at(p2_px),
                button: PointerButton::Primary,
                hit: hit_at_local_pixel(camera, p2_px, size),
            },
        );
        assert_eq!(
            app.world()
                .entity(curve)
                .get::<BezierCurveDrag>()
                .map(|d| d.handle),
            Some(BezierHandle::P2)
        );
        assert!(app
            .world()
            .resource::<PointerCaptureMap>()
            .get(&PointerId::Mouse)
            .is_some_and(|(e, _)| e == curve));

        // Move 20px left (-0.1 in x) and 40px up (+0.2 in y) across 200px inner span.
        let distance = vec2(-20.0, -40.0);
        trigger_event(
            &mut app,
            PointerDrag {
                entity: curve,
                pointer: pointer_at(p2_px + distance),
                button: PointerButton::Primary,
                distance,
                delta: distance,
            },
        );
        let mid = curve_value(&app, curve);
        assert!((mid.p2().x - 0.65).abs() < 1e-5);
        assert!((mid.p2().y - 0.95).abs() < 1e-5);
        assert_eq!(mid.p1(), initial.p1());
        assert!(
            !app.world()
                .resource::<RecordedChanges>()
                .0
                .last()
                .unwrap()
                .1
        );

        trigger_event(
            &mut app,
            PointerDragEnd {
                entity: curve,
                pointer: pointer_at(p2_px + distance),
                button: PointerButton::Primary,
                distance,
            },
        );
        assert!(app.world().entity(curve).get::<BezierCurveDrag>().is_none());
        assert!(app
            .world()
            .resource::<PointerCaptureMap>()
            .get(&PointerId::Mouse)
            .is_none());
        assert!(
            app.world()
                .resource::<RecordedChanges>()
                .0
                .last()
                .unwrap()
                .1
        );

        // Immediately drag P1 as well, testing X clamping at 0.0.
        let p1_px = view.to_pixels(initial.p1());
        trigger_event(
            &mut app,
            PointerDragStart {
                entity: curve,
                pointer: pointer_at(p1_px),
                button: PointerButton::Primary,
                hit: hit_at_local_pixel(camera, p1_px, size),
            },
        );
        assert_eq!(
            app.world()
                .entity(curve)
                .get::<BezierCurveDrag>()
                .map(|d| d.handle),
            Some(BezierHandle::P1)
        );
        let far_left = vec2(-200.0, 0.0);
        trigger_event(
            &mut app,
            PointerDragEnd {
                entity: curve,
                pointer: pointer_at(p1_px + far_left),
                button: PointerButton::Primary,
                distance: far_left,
            },
        );
        assert_eq!(curve_value(&app, curve).p1().x, 0.0);
    }

    #[test]
    fn drag_on_empty_plot_area_does_not_start_drag() {
        let (mut app, window, camera) = bezier_app();
        let size = vec2(200.0, 200.0);
        let initial = BezierCurveValue::new(vec2(0.1, 0.1), vec2(0.9, 0.9));
        let curve = spawn_curve(&mut app, window, initial, size, 0.0, CurveViewport::UNIT);

        let center = vec2(100.0, 100.0);
        trigger_event(
            &mut app,
            PointerDragStart {
                entity: curve,
                pointer: pointer_at(center),
                button: PointerButton::Primary,
                hit: hit_at_local_pixel(camera, center, size),
            },
        );
        assert!(app.world().entity(curve).get::<BezierCurveDrag>().is_none());
        assert!(app.world().resource::<PointerCaptureMap>().0.is_empty());
    }

    #[test]
    fn escape_cancels_active_drag_and_reverts_value() {
        let (mut app, window, camera) = bezier_app();
        let size = vec2(200.0, 200.0);
        let initial = BezierCurveValue::new(vec2(0.25, 0.25), vec2(0.75, 0.75));
        let curve = spawn_curve(&mut app, window, initial, size, 0.0, CurveViewport::UNIT);
        let view = CurveView::new(size, 0.0, CurveViewport::UNIT);

        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(curve, FocusCause::Navigated);
        app.update();

        let p1_px = view.to_pixels(initial.p1());
        trigger_event(
            &mut app,
            PointerDragStart {
                entity: curve,
                pointer: pointer_at(p1_px),
                button: PointerButton::Primary,
                hit: hit_at_local_pixel(camera, p1_px, size),
            },
        );
        trigger_event(
            &mut app,
            PointerDrag {
                entity: curve,
                pointer: pointer_at(p1_px + vec2(40.0, -40.0)),
                button: PointerButton::Primary,
                distance: vec2(40.0, -40.0),
                delta: vec2(40.0, -40.0),
            },
        );
        assert_ne!(curve_value(&app, curve), initial);

        // Press Escape to cancel.
        press_key(&mut app, KeyCode::Escape, Key::Escape, window);

        assert_eq!(curve_value(&app, curve), initial);
        assert!(app.world().entity(curve).get::<BezierCurveDrag>().is_none());
        assert!(app.world().resource::<PointerCaptureMap>().0.is_empty());
        assert_eq!(
            app.world().resource::<RecordedChanges>().0.last(),
            Some(&(initial, true))
        );

        // Subsequent drag-end event after cancel is ignored.
        trigger_event(
            &mut app,
            PointerDragEnd {
                entity: curve,
                pointer: pointer_at(p1_px + vec2(80.0, -80.0)),
                button: PointerButton::Primary,
                distance: vec2(80.0, -80.0),
            },
        );
        assert_eq!(curve_value(&app, curve), initial);
    }

    #[test]
    fn pointer_cancel_reverts_drag_and_releases_capture() {
        let (mut app, window, camera) = bezier_app();
        let size = vec2(200.0, 200.0);
        let initial = BezierCurveValue(CubicBezierEasing::LINEAR);
        let curve = spawn_curve(&mut app, window, initial, size, 0.0, CurveViewport::UNIT);
        let view = CurveView::new(size, 0.0, CurveViewport::UNIT);

        let p1_px = view.to_pixels(initial.p1());
        trigger_event(
            &mut app,
            PointerDragStart {
                entity: curve,
                pointer: pointer_at(p1_px),
                button: PointerButton::Primary,
                hit: hit_at_local_pixel(camera, p1_px, size),
            },
        );
        trigger_event(
            &mut app,
            PointerDrag {
                entity: curve,
                pointer: pointer_at(p1_px + vec2(30.0, -30.0)),
                button: PointerButton::Primary,
                distance: vec2(30.0, -30.0),
                delta: vec2(30.0, -30.0),
            },
        );
        assert_ne!(curve_value(&app, curve), initial);

        trigger_event(
            &mut app,
            PointerCancel {
                entity: curve,
                pointer: pointer_at(p1_px + vec2(30.0, -30.0)),
                hit: hit_at_local_pixel(camera, p1_px + vec2(30.0, -30.0), size),
            },
        );
        assert_eq!(curve_value(&app, curve), initial);
        assert!(app.world().entity(curve).get::<BezierCurveDrag>().is_none());
        assert!(app.world().resource::<PointerCaptureMap>().0.is_empty());
        assert_eq!(
            app.world().resource::<RecordedChanges>().0.last(),
            Some(&(initial, true))
        );
    }

    #[test]
    fn remove_drag_component_and_despawn_clean_up_pointer_capture() {
        let (mut app, window, camera) = bezier_app();
        let size = vec2(200.0, 200.0);
        let initial = BezierCurveValue(CubicBezierEasing::LINEAR);
        let curve = spawn_curve(&mut app, window, initial, size, 0.0, CurveViewport::UNIT);
        let view = CurveView::new(size, 0.0, CurveViewport::UNIT);

        let p1_px = view.to_pixels(initial.p1());
        trigger_event(
            &mut app,
            PointerDragStart {
                entity: curve,
                pointer: pointer_at(p1_px),
                button: PointerButton::Primary,
                hit: hit_at_local_pixel(camera, p1_px, size),
            },
        );
        assert!(app
            .world()
            .resource::<PointerCaptureMap>()
            .is_captured(&PointerId::Mouse));

        // Removing `BezierCurveDrag` directly must release capture.
        app.world_mut()
            .entity_mut(curve)
            .remove::<BezierCurveDrag>();
        assert!(app.world().resource::<PointerCaptureMap>().0.is_empty());

        // Despawning mid-drag must also release capture.
        trigger_event(
            &mut app,
            PointerDragStart {
                entity: curve,
                pointer: pointer_at(p1_px),
                button: PointerButton::Primary,
                hit: hit_at_local_pixel(camera, p1_px, size),
            },
        );
        assert!(app
            .world()
            .resource::<PointerCaptureMap>()
            .is_captured(&PointerId::Mouse));
        app.world_mut().despawn(curve);
        assert!(app.world().resource::<PointerCaptureMap>().0.is_empty());
    }

    #[test]
    fn tab_and_shift_tab_cycle_handle_focus_and_exit() {
        let (mut app, window, _camera) = bezier_app();
        let group = app
            .world_mut()
            .spawn((TabGroup::default(), ChildOf(window)))
            .id();
        let before = app.world_mut().spawn((TabIndex(0), ChildOf(group))).id();
        let curve = spawn_curve(
            &mut app,
            group,
            BezierCurveValue(CubicBezierEasing::LINEAR),
            vec2(200.0, 200.0),
            0.0,
            CurveViewport::UNIT,
        );
        app.world_mut().entity_mut(curve).insert(TabIndex(1));
        let after = app.world_mut().spawn((TabIndex(2), ChildOf(group))).id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(curve, FocusCause::Navigated);
        app.update();

        let focused_handle = |app: &App| {
            app.world()
                .entity(curve)
                .get::<BezierCurveFocus>()
                .unwrap()
                .0
        };
        assert_eq!(focused_handle(&app), None);

        // Tab: None -> P1 -> P2 -> exits to `after`.
        press_key(&mut app, KeyCode::Tab, Key::Tab, window);
        assert_eq!(focused_handle(&app), Some(BezierHandle::P1));
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(curve));

        press_key(&mut app, KeyCode::Tab, Key::Tab, window);
        assert_eq!(focused_handle(&app), Some(BezierHandle::P2));
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(curve));

        press_key(&mut app, KeyCode::Tab, Key::Tab, window);
        assert_eq!(focused_handle(&app), None);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(after));

        // Refocus curve and Shift+Tab: None -> P2 -> P1 -> exits to `before`.
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(curve, FocusCause::Navigated);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::ShiftLeft);

        press_key(&mut app, KeyCode::Tab, Key::Tab, window);
        assert_eq!(focused_handle(&app), Some(BezierHandle::P2));
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(curve));

        press_key(&mut app, KeyCode::Tab, Key::Tab, window);
        assert_eq!(focused_handle(&app), Some(BezierHandle::P1));
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(curve));

        press_key(&mut app, KeyCode::Tab, Key::Tab, window);
        assert_eq!(focused_handle(&app), None);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(before));
    }

    #[test]
    fn arrow_and_shift_arrow_nudge_focused_handle() {
        let (mut app, window, _camera) = bezier_app();
        let initial = BezierCurveValue::new(vec2(0.5, 0.5), vec2(0.8, 0.8));
        let viewport = CurveViewport::new(vec2(0.0, -0.5), vec2(1.0, 1.5));
        let curve = spawn_curve(&mut app, window, initial, vec2(200.0, 200.0), 0.0, viewport);
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(curve, FocusCause::Navigated);
        app.update();

        // ArrowRight from `None` activates P1 and nudges +0.01 in x.
        press_key(&mut app, KeyCode::ArrowRight, Key::ArrowRight, window);
        let v = curve_value(&app, curve);
        assert!((v.p1().x - 0.51).abs() < 1e-5);
        assert!((v.p1().y - 0.5).abs() < 1e-5);
        assert_eq!(
            app.world()
                .entity(curve)
                .get::<BezierCurveFocus>()
                .unwrap()
                .0,
            Some(BezierHandle::P1)
        );

        // Shift + ArrowUp nudges +0.10 in y.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::ShiftLeft);
        press_key(&mut app, KeyCode::ArrowUp, Key::ArrowUp, window);
        let v = curve_value(&app, curve);
        assert!((v.p1().y - 0.6).abs() < 1e-5);

        // Release Shift, Tab to P2, then Shift + ArrowUp into overshoot region (y > 1.0) and
        // Shift + ArrowRight clamped to x = 1.0.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(KeyCode::ShiftLeft);
        press_key(&mut app, KeyCode::Tab, Key::Tab, window);
        assert_eq!(
            app.world()
                .entity(curve)
                .get::<BezierCurveFocus>()
                .unwrap()
                .0,
            Some(BezierHandle::P2)
        );

        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::ShiftRight);
        for _ in 0..4 {
            press_key(&mut app, KeyCode::ArrowUp, Key::ArrowUp, window);
            press_key(&mut app, KeyCode::ArrowRight, Key::ArrowRight, window);
        }
        let v = curve_value(&app, curve);
        assert_eq!(v.p2().x, 1.0, "x must clamp to 1.0");
        assert!(
            (v.p2().y - 1.2).abs() < 1e-4,
            "y should allow overshoot within viewport: {}",
            v.p2().y
        );

        // Disabled curve ignores arrow nudging.
        app.world_mut()
            .entity_mut(curve)
            .insert(InteractionDisabled);
        app.update();
        let before_disabled = curve_value(&app, curve);
        press_key(&mut app, KeyCode::ArrowLeft, Key::ArrowLeft, window);
        assert_eq!(curve_value(&app, curve), before_disabled);
    }

    #[test]
    fn post_update_flattens_curve_path() {
        let (mut app, window, _camera) = bezier_app();
        let size = vec2(220.0, 120.0);
        let inset = 10.0;
        let curve = spawn_curve(
            &mut app,
            window,
            BezierCurveValue(CubicBezierEasing::EASE),
            size,
            inset,
            CurveViewport::UNIT,
        );

        let path = app.world().entity(curve).get::<CurvePath>().unwrap();
        assert!(path.0.len() > 2);
        assert_eq!(path.0.first().copied(), Some(vec2(10.0, 110.0)));
        assert_eq!(path.0.last().copied(), Some(vec2(210.0, 10.0)));

        // Switching to a straight line collapses the path to 2 points.
        app.world_mut()
            .entity_mut(curve)
            .insert(BezierCurveValue(CubicBezierEasing::LINEAR));
        app.update();
        let path = app.world().entity(curve).get::<CurvePath>().unwrap();
        assert_eq!(path.0, vec![vec2(10.0, 110.0), vec2(210.0, 10.0)]);
    }

    #[test]
    fn bubbled_press_from_pickable_child_uses_plot_coordinates() {
        let (mut app, window, camera) = bezier_app();
        let size = vec2(200.0, 200.0);
        let initial = BezierCurveValue::new(vec2(0.2, 0.2), vec2(0.8, 0.8));
        let curve = spawn_curve(&mut app, window, initial, size, 0.0, CurveViewport::UNIT);
        // Place the plot centered at (300, 250) in window coordinates (top-left at (200, 150)).
        let center = vec2(300.0, 250.0);
        app.world_mut()
            .entity_mut(curve)
            .insert(UiGlobalTransform::from(
                bevy_math::Affine2::from_translation(center),
            ));
        let child = app.world_mut().spawn(ChildOf(curve)).id();
        app.update();

        let view = CurveView::new(size, 0.0, CurveViewport::UNIT);
        let p2_local = view.to_pixels(initial.p2());
        let p2_window = (center - size * 0.5) + p2_local;

        // `hit.position` is (0, 0) in child-local normalized coordinates (the center of the child),
        // which would map to the center of the plot (and miss P2) if mistakenly treated as
        // plot-local.
        let child_hit = HitData {
            camera,
            depth: 0.0,
            position: Some(bevy_math::Vec3::ZERO),
            normal: None,
            extra: None,
        };
        trigger_event(
            &mut app,
            PointerPress {
                entity: child,
                pointer: pointer_at(p2_window),
                button: PointerButton::Primary,
                count: 1,
                hit: child_hit,
            },
        );

        assert_eq!(
            app.world()
                .entity(curve)
                .get::<BezierCurveFocus>()
                .unwrap()
                .0,
            Some(BezierHandle::P2)
        );
    }

    #[test]
    fn focus_lost_resets_handle_focus_for_subsequent_tab() {
        let (mut app, window, _camera) = bezier_app();
        let other = app
            .world_mut()
            .spawn((Focusable, TabIndex(0), ChildOf(window)))
            .id();
        let curve = spawn_curve(
            &mut app,
            window,
            BezierCurveValue(CubicBezierEasing::EASE),
            vec2(200.0, 200.0),
            0.0,
            CurveViewport::UNIT,
        );
        app.world_mut().entity_mut(curve).insert(TabIndex(1));
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(curve, FocusCause::Pressed);
        app.world_mut()
            .entity_mut(curve)
            .insert(BezierCurveFocus(Some(BezierHandle::P2)));
        app.update();

        // Moving focus away fires `FocusLost` and clears `BezierCurveFocus`.
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(other, FocusCause::Pressed);
        app.update();
        assert_eq!(
            app.world()
                .entity(curve)
                .get::<BezierCurveFocus>()
                .unwrap()
                .0,
            None
        );

        // Returning focus to `curve` and pressing `Tab` starts cleanly at P1 rather than exiting.
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(curve, FocusCause::Navigated);
        app.update();
        press_key(&mut app, KeyCode::Tab, Key::Tab, window);
        assert_eq!(
            app.world()
                .entity(curve)
                .get::<BezierCurveFocus>()
                .unwrap()
                .0,
            Some(BezierHandle::P1)
        );
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(curve));
    }

    #[test]
    fn coincident_handles_prefer_focused_handle() {
        let curve = BezierCurve::default();
        let view = CurveView::new(vec2(200.0, 200.0), 0.0, CurveViewport::UNIT);
        let value = BezierCurveValue::new(vec2(0.5, 0.5), vec2(0.5, 0.5));
        let pt = view.to_pixels(vec2(0.5, 0.5));

        assert_eq!(
            curve.hit_test(&view, &value, pt, None),
            Some(BezierHandle::P1)
        );
        assert_eq!(
            curve.hit_test(&view, &value, pt, Some(BezierHandle::P1)),
            Some(BezierHandle::P1)
        );
        assert_eq!(
            curve.hit_test(&view, &value, pt, Some(BezierHandle::P2)),
            Some(BezierHandle::P2)
        );
    }

    #[test]
    fn accessibility_value_updates_on_insert_and_nudge() {
        let (mut app, window, _camera) = bezier_app();
        let initial = BezierCurveValue::new(vec2(0.25, 0.10), vec2(0.25, 1.00));
        let curve = spawn_curve(
            &mut app,
            window,
            initial,
            vec2(200.0, 200.0),
            0.0,
            CurveViewport::UNIT,
        );

        let a11y = app
            .world()
            .entity(curve)
            .get::<AccessibilityNode>()
            .unwrap();
        assert_eq!(a11y.value(), Some("cubic-bezier(0.25, 0.10, 0.25, 1.00)"));

        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(curve, FocusCause::Navigated);
        app.update();
        press_key(&mut app, KeyCode::ArrowRight, Key::ArrowRight, window);

        let a11y = app
            .world()
            .entity(curve)
            .get::<AccessibilityNode>()
            .unwrap();
        assert_eq!(a11y.value(), Some("cubic-bezier(0.26, 0.10, 0.25, 1.00)"));
    }

    #[test]
    fn negative_step_clamps_to_zero() {
        let (mut app, window, _camera) = bezier_app();
        let initial = BezierCurveValue::new(vec2(0.5, 0.5), vec2(0.8, 0.8));
        let curve = spawn_curve(
            &mut app,
            window,
            initial,
            vec2(200.0, 200.0),
            0.0,
            CurveViewport::UNIT,
        );
        app.world_mut().entity_mut(curve).insert(BezierCurve {
            step: -0.1,
            ..BezierCurve::default()
        });
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(curve, FocusCause::Navigated);
        app.update();

        press_key(&mut app, KeyCode::ArrowRight, Key::ArrowRight, window);
        assert_eq!(curve_value(&app, curve), initial);
    }

    #[test]
    fn bubbled_drag_start_from_pickable_child_uses_press_position_after_fast_flick() {
        let (mut app, window, camera) = bezier_app();
        let size = vec2(200.0, 200.0);
        let initial = BezierCurveValue::new(vec2(0.2, 0.2), vec2(0.8, 0.8));
        let curve = spawn_curve(&mut app, window, initial, size, 0.0, CurveViewport::UNIT);
        let plot_center = vec2(300.0, 250.0);
        app.world_mut()
            .entity_mut(curve)
            .insert(UiGlobalTransform::from(
                bevy_math::Affine2::from_translation(plot_center),
            ));

        let view = CurveView::new(size, 0.0, CurveViewport::UNIT);
        let p2_local = view.to_pixels(initial.p2());
        let p2_window = (plot_center - size * 0.5) + p2_local;
        let child = app
            .world_mut()
            .spawn((
                ComputedNode {
                    size: vec2(16.0, 16.0),
                    inverse_scale_factor: 1.0,
                    ..ComputedNode::DEFAULT
                },
                UiGlobalTransform::from(bevy_math::Affine2::from_translation(p2_window)),
                ChildOf(curve),
            ))
            .id();
        app.update();

        // Simulate a fast flick where `pointer.position` has already moved 60px away from P2
        // while `hit.position` still points at the center of the pressed child handle.
        trigger_event(
            &mut app,
            PointerDragStart {
                entity: child,
                pointer: pointer_at(p2_window + vec2(60.0, -60.0)),
                button: PointerButton::Primary,
                hit: HitData {
                    camera,
                    depth: 0.0,
                    position: Some(bevy_math::Vec3::ZERO),
                    normal: None,
                    extra: None,
                },
            },
        );

        assert_eq!(
            app.world()
                .entity(curve)
                .get::<BezierCurveDrag>()
                .map(|d| d.handle),
            Some(BezierHandle::P2)
        );
        assert!(app
            .world()
            .resource::<PointerCaptureMap>()
            .get(&PointerId::Mouse)
            .is_some_and(|(e, _)| e == curve));
    }

    #[test]
    fn tab_during_drag_does_not_steal_focus_and_escape_still_cancels() {
        let (mut app, window, camera) = bezier_app();
        let group = app
            .world_mut()
            .spawn((TabGroup::default(), ChildOf(window)))
            .id();
        let size = vec2(200.0, 200.0);
        let initial = BezierCurveValue::new(vec2(0.25, 0.25), vec2(0.75, 0.75));
        let curve = spawn_curve(&mut app, group, initial, size, 0.0, CurveViewport::UNIT);
        app.world_mut().entity_mut(curve).insert(TabIndex(0));
        let _after = app.world_mut().spawn((TabIndex(1), ChildOf(group))).id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(curve, FocusCause::Navigated);
        app.update();

        let view = CurveView::new(size, 0.0, CurveViewport::UNIT);
        let p1_px = view.to_pixels(initial.p1());
        trigger_event(
            &mut app,
            PointerDragStart {
                entity: curve,
                pointer: pointer_at(p1_px),
                button: PointerButton::Primary,
                hit: hit_at_local_pixel(camera, p1_px, size),
            },
        );
        trigger_event(
            &mut app,
            PointerDrag {
                entity: curve,
                pointer: pointer_at(p1_px + vec2(40.0, -40.0)),
                button: PointerButton::Primary,
                distance: vec2(40.0, -40.0),
                delta: vec2(40.0, -40.0),
            },
        );
        assert_ne!(curve_value(&app, curve), initial);

        press_key(&mut app, KeyCode::Tab, Key::Tab, window);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(curve));
        assert!(app.world().entity(curve).get::<BezierCurveDrag>().is_some());

        press_key(&mut app, KeyCode::Escape, Key::Escape, window);
        assert_eq!(curve_value(&app, curve), initial);
        assert!(app.world().entity(curve).get::<BezierCurveDrag>().is_none());
        assert!(app.world().resource::<PointerCaptureMap>().0.is_empty());
    }

    #[test]
    fn focus_lost_mid_drag_cancels_drag_and_reverts_value() {
        let (mut app, window, camera) = bezier_app();
        let other = app
            .world_mut()
            .spawn((Focusable, TabIndex(0), ChildOf(window)))
            .id();
        let size = vec2(200.0, 200.0);
        let initial = BezierCurveValue::new(vec2(0.25, 0.25), vec2(0.75, 0.75));
        let curve = spawn_curve(&mut app, window, initial, size, 0.0, CurveViewport::UNIT);
        let view = CurveView::new(size, 0.0, CurveViewport::UNIT);

        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(curve, FocusCause::Pressed);
        app.update();

        let p1_px = view.to_pixels(initial.p1());
        trigger_event(
            &mut app,
            PointerDragStart {
                entity: curve,
                pointer: pointer_at(p1_px),
                button: PointerButton::Primary,
                hit: hit_at_local_pixel(camera, p1_px, size),
            },
        );
        trigger_event(
            &mut app,
            PointerDrag {
                entity: curve,
                pointer: pointer_at(p1_px + vec2(30.0, -30.0)),
                button: PointerButton::Primary,
                distance: vec2(30.0, -30.0),
                delta: vec2(30.0, -30.0),
            },
        );
        assert_ne!(curve_value(&app, curve), initial);

        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(other, FocusCause::Pressed);
        app.update();

        assert_eq!(curve_value(&app, curve), initial);
        assert!(app.world().entity(curve).get::<BezierCurveDrag>().is_none());
        assert!(app.world().resource::<PointerCaptureMap>().0.is_empty());
        assert_eq!(
            app.world()
                .entity(curve)
                .get::<BezierCurveFocus>()
                .unwrap()
                .0,
            None
        );
        assert_eq!(
            app.world().resource::<RecordedChanges>().0.last(),
            Some(&(initial, true))
        );
    }

    #[test]
    fn focused_descendant_keeps_tab_and_arrow_keys() {
        let (mut app, window, _camera) = bezier_app();
        let group = app
            .world_mut()
            .spawn((TabGroup::default(), ChildOf(window)))
            .id();
        let initial = BezierCurveValue::new(vec2(0.3, 0.3), vec2(0.7, 0.7));
        let curve = spawn_curve(
            &mut app,
            group,
            initial,
            vec2(200.0, 200.0),
            0.0,
            CurveViewport::UNIT,
        );
        app.world_mut().entity_mut(curve).insert(TabIndex(0));
        let child = app
            .world_mut()
            .spawn((Focusable, TabIndex(1), ChildOf(curve)))
            .id();
        let sibling = app
            .world_mut()
            .spawn((Focusable, TabIndex(2), ChildOf(group)))
            .id();

        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(child, FocusCause::Navigated);
        app.update();

        press_key(&mut app, KeyCode::ArrowRight, Key::ArrowRight, window);
        assert_eq!(curve_value(&app, curve), initial);
        assert_eq!(
            app.world()
                .entity(curve)
                .get::<BezierCurveFocus>()
                .unwrap()
                .0,
            None
        );

        press_key(&mut app, KeyCode::Tab, Key::Tab, window);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sibling));
        assert_eq!(
            app.world()
                .entity(curve)
                .get::<BezierCurveFocus>()
                .unwrap()
                .0,
            None
        );
    }

    #[test]
    fn non_finite_value_size_and_viewport_do_not_panic_or_loop() {
        #[derive(Resource, Default)]
        struct PathChangedCount(usize);

        fn count_path_changes(
            q: Query<(), (With<BezierCurve>, Changed<CurvePath>)>,
            mut count: ResMut<PathChangedCount>,
        ) {
            count.0 += q.iter().count();
        }

        let (mut app, window, _camera) = bezier_app();
        app.init_resource::<PathChangedCount>();
        app.add_systems(
            PostUpdate,
            count_path_changes.after(BezierCurveSystems::FlattenPath),
        );

        let initial = BezierCurveValue::new(vec2(0.5, f32::NAN), vec2(0.5, 0.5));
        let curve = spawn_curve(
            &mut app,
            window,
            initial,
            vec2(200.0, 200.0),
            0.0,
            CurveViewport::UNIT,
        );
        assert!(app
            .world()
            .entity(curve)
            .get::<CurvePath>()
            .unwrap()
            .0
            .is_empty());

        let count_after_spawn = app.world().resource::<PathChangedCount>().0;
        app.update();
        assert_eq!(
            app.world().resource::<PathChangedCount>().0,
            count_after_spawn,
            "idle frame with NaN control point must not keep marking CurvePath changed"
        );

        // NaN viewport bounds must not panic during flattening or clamping on nudge.
        app.world_mut()
            .entity_mut(curve)
            .insert(CurveViewport::new(vec2(0.0, f32::NAN), vec2(1.0, f32::NAN)));
        app.update();

        app.world_mut().entity_mut(curve).insert(ComputedNode {
            size: vec2(f32::NAN, 200.0),
            inverse_scale_factor: 1.0,
            ..ComputedNode::DEFAULT
        });
        app.update();
        assert!(app
            .world()
            .entity(curve)
            .get::<CurvePath>()
            .unwrap()
            .0
            .is_empty());

        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(curve, FocusCause::Navigated);
        app.update();
        press_key(&mut app, KeyCode::ArrowUp, Key::ArrowUp, window);
    }

    #[test]
    fn rotated_and_scaled_plot_drag_maps_screen_delta_into_local_axes() {
        let (mut app, window, camera) = bezier_app();
        let size = vec2(200.0, 200.0);
        let initial = BezierCurveValue::new(vec2(0.5, 0.5), vec2(0.8, 0.8));
        let curve = spawn_curve(&mut app, window, initial, size, 0.0, CurveViewport::UNIT);

        // Rotate +90 degrees and scale 2x: screen +Y maps to local +X (halved by scale).
        let affine = bevy_math::Affine2::from_scale_angle_translation(
            Vec2::splat(2.0),
            core::f32::consts::FRAC_PI_2,
            Vec2::ZERO,
        );
        app.world_mut()
            .entity_mut(curve)
            .insert(UiGlobalTransform::from(affine));
        app.update();

        let view = CurveView::new(size, 0.0, CurveViewport::UNIT);
        let p1_px = view.to_pixels(initial.p1());
        trigger_event(
            &mut app,
            PointerDragStart {
                entity: curve,
                pointer: pointer_at(p1_px),
                button: PointerButton::Primary,
                hit: hit_at_local_pixel(camera, p1_px, size),
            },
        );

        // Moving +40px along screen +Y corresponds to +20px along local +X -> +0.10 in graph X.
        let distance = vec2(0.0, 40.0);
        trigger_event(
            &mut app,
            PointerDrag {
                entity: curve,
                pointer: pointer_at(p1_px + distance),
                button: PointerButton::Primary,
                distance,
                delta: distance,
            },
        );

        let moved = curve_value(&app, curve);
        assert!(
            (moved.p1().x - 0.6).abs() < 1e-4,
            "expected x ~= 0.6, got {}",
            moved.p1().x
        );
        assert!(
            (moved.p1().y - 0.5).abs() < 1e-4,
            "expected y ~= 0.5, got {}",
            moved.p1().y
        );
    }

    #[test]
    fn secondary_pointer_press_mid_drag_does_not_clobber_focus() {
        let (mut app, window, camera) = bezier_app();
        let size = vec2(200.0, 200.0);
        let initial = BezierCurveValue::new(vec2(0.25, 0.25), vec2(0.75, 0.75));
        let curve = spawn_curve(&mut app, window, initial, size, 0.0, CurveViewport::UNIT);
        let view = CurveView::new(size, 0.0, CurveViewport::UNIT);

        let p1_px = view.to_pixels(initial.p1());
        trigger_event(
            &mut app,
            PointerDragStart {
                entity: curve,
                pointer: pointer_at(p1_px),
                button: PointerButton::Primary,
                hit: hit_at_local_pixel(camera, p1_px, size),
            },
        );
        assert_eq!(
            app.world()
                .entity(curve)
                .get::<BezierCurveFocus>()
                .unwrap()
                .0,
            Some(BezierHandle::P1)
        );

        let p2_px = view.to_pixels(initial.p2());
        trigger_event(
            &mut app,
            PointerPress {
                entity: curve,
                pointer: Pointer::new(
                    PointerId::Touch(1),
                    Location {
                        target: NormalizedRenderTarget::None {
                            width: 0,
                            height: 0,
                        },
                        position: p2_px,
                    },
                ),
                button: PointerButton::Primary,
                count: 1,
                hit: hit_at_local_pixel(camera, p2_px, size),
            },
        );
        assert_eq!(
            app.world()
                .entity(curve)
                .get::<BezierCurveFocus>()
                .unwrap()
                .0,
            Some(BezierHandle::P1)
        );
    }
}
