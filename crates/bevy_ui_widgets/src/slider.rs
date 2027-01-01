use accesskit::{Orientation, Role};
use bevy_a11y::AccessibilityNode;
use bevy_app::{App, Plugin};
use bevy_ecs::event::EntityEvent;
use bevy_ecs::hierarchy::Children;
use bevy_ecs::lifecycle::Insert;
use bevy_ecs::query::Has;
use bevy_ecs::system::{Res, ResMut};
use bevy_ecs::world::DeferredWorld;
use bevy_ecs::{
    component::Component,
    observer::On,
    query::With,
    reflect::{ReflectComponent, ReflectEvent},
    system::{Commands, Query},
};
use bevy_input::keyboard::{KeyCode, KeyboardInput};
use bevy_input::ButtonState;
use bevy_input_focus::{Focusable, FocusedInput};
use bevy_log::warn_once;
use bevy_math::ops;
use bevy_picking::{
    events::{
        PointerCancel, PointerDrag, PointerDragEnd, PointerDragStart, PointerPress, PointerRelease,
    },
    hover::PointerCaptureMap,
    pointer::PointerButton,
};

use bevy_reflect::{prelude::ReflectDefault, Reflect};
use bevy_ui::{
    ComputedNode, ComputedUiRenderTargetInfo, InteractionDisabled, Pressed, UiGlobalTransform,
    UiScale,
};
use core::ops::RangeInclusive;

use crate::ValueChange;
use bevy_ecs::entity::Entity;

/// Controls the orientation of the slider.
#[derive(Debug, Default, PartialEq, Clone, Copy, Reflect)]
#[reflect(Clone, PartialEq, Default)]
pub enum SliderOrientation {
    /// Automatically detect orientation based on the slider's dimensions.
    /// If height > width, the slider is vertical; otherwise, horizontal.
    #[default]
    Auto,
    /// Force horizontal orientation regardless of dimensions.
    Horizontal,
    /// Force vertical orientation regardless of dimensions.
    Vertical,
}

impl SliderOrientation {
    /// Resolve the orientation to a boolean indicating whether the slider is vertical,
    /// using the node dimensions for auto-detection.
    pub fn is_vertical(self, node: &ComputedNode) -> bool {
        match self {
            SliderOrientation::Auto => node.size().y > node.size().x,
            SliderOrientation::Horizontal => false,
            SliderOrientation::Vertical => true,
        }
    }
}

/// Defines how the slider should behave when you click on the track (not the thumb).
#[derive(Debug, Default, PartialEq, Clone, Copy, Reflect)]
#[reflect(Clone, PartialEq, Default)]
pub enum TrackClick {
    /// Clicking on the track lets you drag to edit the value, just like clicking on the thumb.
    #[default]
    Drag,
    /// Clicking on the track increments or decrements the slider by [`SliderStep`].
    Step,
    /// Clicking on the track snaps the value to the clicked position.
    Snap,
}

/// A headless slider widget, which can be used to build custom sliders. Sliders have a value
/// (represented by the [`SliderValue`] component) and a range (represented by [`SliderRange`]). An
/// optional step size can be specified via [`SliderStep`], and you can control the rounding
/// during dragging with [`SliderPrecision`].
///
/// The canonical way to update the slider value is to insert a new [`SliderValue`] component,
/// overwriting the old one. The value can be set during initial construction and updated later.
///
/// You can also control the slider remotely by triggering a [`SetSliderValue`] event on it. This
/// can be useful in a console environment for controlling the value gamepad inputs.
///
/// Typically a slider will contain entities representing the "track" and "thumb" elements. The core
/// slider makes no assumptions about the hierarchical structure of these elements, but expects that
/// the thumb will be marked with a [`SliderThumb`] component.
///
/// The core slider does not modify the visible position of the thumb: that is the responsibility of
/// the stylist. This can be done either in percent or pixel units as desired. To prevent overhang
/// at the ends of the slider, the positioning should take into account the thumb width, by reducing
/// the amount of travel. So for example, in a slider 100px wide, with a thumb that is 10px, the
/// amount of travel is 90px. The core slider's calculations for clicking and dragging assume this
/// is the case, and will reduce the travel by the measured size of the thumb entity, which allows
/// the movement of the thumb to be perfectly synchronized with the movement of the mouse.
///
/// In cases where overhang is desired for artistic reasons, the thumb may have additional
/// decorative child elements, absolutely positioned, which don't affect the size measurement.
///
/// **Note:** For information on how widget state is managed
/// and how to respond to state changes, see the [crate-level documentation].
/// [crate-level documentation]: crate
#[derive(Component, Debug, Default, Clone)]
#[require(
    AccessibilityNode(accesskit::Node::new(Role::Slider)),
    SliderDragState,
    SliderValue,
    SliderRange,
    SliderStep,
    Focusable
)]
#[derive(Reflect)]
#[reflect(Component)]
pub struct Slider {
    /// Set the track-clicking behavior for this slider.
    pub track_click: TrackClick,
    /// Set the slider orientation. Defaults to auto-detection based on dimensions.
    pub orientation: SliderOrientation,
}

/// Marker component that identifies which descendant element is the slider thumb.
#[derive(Component, Debug, Default, Clone, Reflect)]
#[reflect(Component)]
pub struct SliderThumb;

/// A component which stores the current value of the slider.
#[derive(Component, Debug, Default, PartialEq, Clone, Copy)]
#[component(immutable)]
#[derive(Reflect)]
#[reflect(Component)]
pub struct SliderValue(pub f32);

/// A component which represents the allowed range of the slider value. Defaults to 0.0..=1.0.
#[derive(Component, Debug, PartialEq, Clone, Copy)]
#[component(immutable)]
#[derive(Reflect)]
#[reflect(Component)]
pub struct SliderRange {
    /// The beginning of the allowed range for the slider value.
    start: f32,
    /// The end of the allowed range for the slider value.
    end: f32,
}

impl SliderRange {
    /// Creates a new slider range with the given start and end values.
    pub fn new(start: f32, end: f32) -> Self {
        if end < start {
            warn_once!(
                "Expected SliderRange::start ({}) <= SliderRange::end ({})",
                start,
                end
            );
        }
        Self { start, end }
    }

    /// Creates a new slider range from a Rust range.
    pub fn from_range(range: RangeInclusive<f32>) -> Self {
        let (start, end) = range.into_inner();
        Self { start, end }
    }

    /// Returns the minimum allowed value for this slider.
    pub fn start(&self) -> f32 {
        self.start
    }

    /// Return a new instance of a `SliderRange` with a new start position.
    pub fn with_start(&self, start: f32) -> Self {
        Self::new(start, self.end)
    }

    /// Returns the maximum allowed value for this slider.
    pub fn end(&self) -> f32 {
        self.end
    }

    /// Return a new instance of a `SliderRange` with a new end position.
    pub fn with_end(&self, end: f32) -> Self {
        Self::new(self.start, end)
    }

    /// Returns the full span of the range (max - min).
    pub fn span(&self) -> f32 {
        self.end - self.start
    }

    /// Returns the center value of the range.
    pub fn center(&self) -> f32 {
        (self.start + self.end) / 2.0
    }

    /// Constrain a value between the minimum and maximum allowed values for this slider.
    pub fn clamp(&self, value: f32) -> f32 {
        value.clamp(self.start, self.end)
    }

    /// Compute the position of the thumb on the slider, as a value between 0 and 1, taking
    /// into account the proportion of the value between the minimum and maximum limits.
    pub fn thumb_position(&self, value: f32) -> f32 {
        if self.end > self.start {
            (value - self.start) / (self.end - self.start)
        } else {
            0.5
        }
    }
}

impl Default for SliderRange {
    fn default() -> Self {
        Self {
            start: 0.0,
            end: 1.0,
        }
    }
}

/// Defines the amount by which to increment or decrement the slider value when using keyboard
/// shortcuts. Defaults to 1.0.
#[derive(Component, Debug, PartialEq, Clone)]
#[component(immutable)]
#[derive(Reflect)]
#[reflect(Component)]
pub struct SliderStep(pub f32);

impl Default for SliderStep {
    fn default() -> Self {
        Self(1.0)
    }
}

/// A component which controls the rounding of the slider value during dragging.
///
/// Stepping is not affected, although presumably the step size will be an integer multiple of the
/// rounding factor. This also doesn't prevent the slider value from being set to non-rounded values
/// by other means, such as manually entering digits via a numeric input field.
///
/// The value in this component represents the number of decimal places of desired precision, so a
/// value of 2 would round to the nearest 1/100th. A value of -3 would round to the nearest
/// thousand.
#[derive(Component, Debug, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default)]
pub struct SliderPrecision(pub i32);

impl SliderPrecision {
    fn round(&self, value: f32) -> f32 {
        if !value.is_finite() {
            return value;
        }

        match self.0 {
            0 => ops::round(value),
            1.. => {
                let factor = ops::powf(10.0_f32, self.0 as f32);
                let scaled = value * factor;
                // Past the range where `f32` holds integers exactly, scaling and unscaling
                // loses more precision than rounding gains (e.g. 1_000_001.0 at precision 2).
                const LARGEST_EXACT_INTEGER: f32 = (1u32 << f32::MANTISSA_DIGITS) as f32;
                if !scaled.is_finite() || scaled.abs() > LARGEST_EXACT_INTEGER {
                    value
                } else {
                    ops::round(scaled) / factor
                }
            }
            ..0 => {
                let factor = ops::powf(10.0_f32, -(self.0 as f32));
                if factor.is_finite() {
                    ops::round(value / factor) * factor
                } else {
                    0.0
                }
            }
        }
    }
}

/// Component used to manage the state of a slider during dragging.
#[derive(Component, Default, Reflect)]
#[reflect(Component)]
pub struct SliderDragState {
    /// Whether the slider is currently being dragged.
    pub dragging: bool,

    /// The value of the slider when dragging started.
    offset: f32,
}

pub(crate) fn slider_on_pointer_down(
    mut press: On<PointerPress>,
    q_slider: Query<(
        Entity,
        &Slider,
        &SliderValue,
        &SliderRange,
        &SliderStep,
        Option<&SliderPrecision>,
        &ComputedNode,
        &ComputedUiRenderTargetInfo,
        &UiGlobalTransform,
        Has<InteractionDisabled>,
    )>,
    q_thumb: Query<&ComputedNode, With<SliderThumb>>,
    q_children: Query<&Children>,
    mut commands: Commands,
    ui_scale: Res<UiScale>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if q_thumb.contains(press.entity) {
        // Thumb click, stop propagation to prevent track click.
        press.propagate(false);
    } else if let Ok((
        slider_ent,
        slider,
        value,
        range,
        step,
        precision,
        node,
        node_target,
        transform,
        disabled,
    )) = q_slider.get(press.entity)
    {
        // Track click
        press.propagate(false);

        if disabled {
            return;
        }

        commands.entity(slider_ent).insert(Pressed);

        let is_vertical = slider.orientation.is_vertical(node);

        // Find thumb size by searching descendants for the first entity with SliderThumb
        let thumb_size = q_children
            .iter_descendants(press.entity)
            .find_map(|child_id| {
                q_thumb.get(child_id).ok().map(|thumb| {
                    if is_vertical {
                        thumb.size().y
                    } else {
                        thumb.size().x
                    }
                })
            })
            .unwrap_or(0.0);

        // Detect track click.
        let Some(normalized_pos) = node.normalize_point(
            *transform,
            press.pointer.position * node_target.scale_factor() / ui_scale.0,
        ) else {
            return;
        };
        let track_size = if is_vertical {
            node.size().y - thumb_size
        } else {
            node.size().x - thumb_size
        };

        // Avoid division by zero
        let click_val = if track_size > 0. {
            if is_vertical {
                // For vertical sliders: bottom-to-top (0 at bottom, max at top)
                // normalized_pos.y ranges from -0.5 (top) to +0.5 (bottom)
                let y_from_bottom = (0.5 - normalized_pos.y) * node.size().y;
                let adjusted_y = y_from_bottom - thumb_size / 2.0;
                adjusted_y * range.span() / track_size + range.start()
            } else {
                // For horizontal sliders: convert from center-origin to left-origin
                let x_from_left = (normalized_pos.x + 0.5) * node.size().x;
                let adjusted_x = x_from_left - thumb_size / 2.0;
                adjusted_x * range.span() / track_size + range.start()
            }
        } else {
            range.center()
        };

        // Compute new value from click position
        let new_value = range.clamp(match slider.track_click {
            TrackClick::Drag => {
                return;
            }
            TrackClick::Step => {
                if click_val < value.0 {
                    value.0 - step.0
                } else {
                    value.0 + step.0
                }
            }
            TrackClick::Snap => precision
                .map(|prec| prec.round(click_val))
                .unwrap_or(click_val),
        });

        commands.trigger(ValueChange {
            source: press.entity,
            value: new_value,
            is_final: false,
        });
    }
}

pub(crate) fn slider_on_drag_start(
    mut drag_start: On<PointerDragStart>,
    mut q_slider: Query<
        (&SliderValue, &mut SliderDragState, Has<InteractionDisabled>),
        With<Slider>,
    >,
    mut capture_map: ResMut<PointerCaptureMap>,
) {
    if drag_start.button != PointerButton::Primary {
        return;
    }
    if let Ok((value, mut drag, disabled)) = q_slider.get_mut(drag_start.entity) {
        drag_start.propagate(false);
        if !disabled {
            drag.dragging = true;
            drag.offset = value.0;
            capture_map.capture(
                drag_start.pointer.id,
                drag_start.entity,
                drag_start.hit.clone(),
            );
        }
    }
}

pub(crate) fn slider_on_drag(
    mut event: On<PointerDrag>,
    q_slider: Query<
        (
            &Slider,
            &ComputedNode,
            &SliderRange,
            Option<&SliderPrecision>,
            &UiGlobalTransform,
            &SliderDragState,
            Has<InteractionDisabled>,
        ),
        With<Slider>,
    >,
    q_thumb: Query<&ComputedNode, With<SliderThumb>>,
    q_children: Query<&Children>,
    mut commands: Commands,
    ui_scale: Res<UiScale>,
) {
    if let Ok((slider, node, range, precision, transform, drag, disabled)) =
        q_slider.get(event.entity)
    {
        event.propagate(false);
        if drag.dragging && !disabled {
            emit_slider_drag_value_change(
                &mut commands,
                event.entity,
                slider,
                node,
                range,
                precision,
                transform,
                drag,
                &q_thumb,
                &q_children,
                &ui_scale,
                event.distance,
                false,
            );
        }
    }
}

pub(crate) fn slider_on_drag_end(
    mut drag_end: On<PointerDragEnd>,
    mut capture_map: ResMut<PointerCaptureMap>,
    mut q_slider: Query<
        (
            Entity,
            &Slider,
            &ComputedNode,
            &SliderRange,
            Option<&SliderPrecision>,
            &UiGlobalTransform,
            &mut SliderDragState,
            Has<InteractionDisabled>,
        ),
        With<Slider>,
    >,
    q_thumb: Query<&ComputedNode, With<SliderThumb>>,
    q_children: Query<&Children>,
    mut commands: Commands,
    ui_scale: Res<UiScale>,
) {
    if let Ok((slider_ent, slider, node, range, precision, transform, mut drag, disabled)) =
        q_slider.get_mut(drag_end.entity)
    {
        drag_end.propagate(false);
        if drag.dragging {
            if !disabled {
                emit_slider_drag_value_change(
                    &mut commands,
                    drag_end.entity,
                    slider,
                    node,
                    range,
                    precision,
                    transform,
                    &drag,
                    &q_thumb,
                    &q_children,
                    &ui_scale,
                    drag_end.distance,
                    true,
                );
            }
            commands.entity(slider_ent).remove::<Pressed>();
            drag.dragging = false;
            capture_map.release(drag_end.pointer.id);
        }
    }
}

fn emit_slider_drag_value_change(
    commands: &mut Commands,
    entity: Entity,
    slider: &Slider,
    node: &ComputedNode,
    range: &SliderRange,
    precision: Option<&SliderPrecision>,
    transform: &UiGlobalTransform,
    drag: &SliderDragState,
    q_thumb: &Query<&ComputedNode, With<SliderThumb>>,
    q_children: &Query<&Children>,
    ui_scale: &UiScale,
    distance: bevy_math::Vec2,
    is_final: bool,
) {
    let is_vertical = slider.orientation.is_vertical(node);

    let mut distance = distance / ui_scale.0;
    distance.y *= -1.;
    let distance = transform.transform_vector2(distance);

    // Find thumb size by searching descendants for the first entity with SliderThumb
    let thumb_size = q_children
        .iter_descendants(entity)
        .find_map(|child_id| {
            q_thumb.get(child_id).ok().map(|thumb| {
                if is_vertical {
                    thumb.size().y
                } else {
                    thumb.size().x
                }
            })
        })
        .unwrap_or(0.0);

    let slider_size = if is_vertical {
        ((node.size().y - thumb_size) * node.inverse_scale_factor).max(1.0)
    } else {
        ((node.size().x - thumb_size) * node.inverse_scale_factor).max(1.0)
    };

    let drag_distance = if is_vertical { distance.y } else { distance.x };

    let span = range.span();
    let new_value = if span > 0. {
        drag.offset + (drag_distance * span) / slider_size
    } else {
        range.start() + span * 0.5
    };
    let rounded_value = range.clamp(
        precision
            .map(|prec| prec.round(new_value))
            .unwrap_or(new_value),
    );

    commands.trigger(ValueChange {
        source: entity,
        value: rounded_value,
        is_final,
    });
}

fn slider_on_pointer_up(
    mut release: On<PointerRelease>,
    mut q_slider: Query<(Entity, Has<InteractionDisabled>, Has<Pressed>), With<Slider>>,
    mut commands: Commands,
) {
    if release.button != PointerButton::Primary {
        return;
    }
    if let Ok((slider, disabled, pressed)) = q_slider.get_mut(release.entity) {
        release.propagate(false);
        if !disabled && pressed {
            commands.entity(slider).remove::<Pressed>();
        }
    }
}

fn slider_on_pointer_cancel(
    mut release: On<PointerCancel>,
    mut q_slider: Query<(Entity, Has<InteractionDisabled>, Has<Pressed>), With<Slider>>,
    mut commands: Commands,
) {
    if let Ok((slider, disabled, pressed)) = q_slider.get_mut(release.entity) {
        release.propagate(false);
        if !disabled && pressed {
            commands.entity(slider).remove::<Pressed>();
        }
    }
}

fn slider_on_key_input(
    mut focused_input: On<FocusedInput<KeyboardInput>>,
    q_slider: Query<
        (
            &SliderValue,
            &SliderRange,
            &SliderStep,
            Has<InteractionDisabled>,
        ),
        With<Slider>,
    >,
    mut commands: Commands,
) {
    if let Ok((value, range, step, disabled)) = q_slider.get(focused_input.focused_entity) {
        let input_event = &focused_input.input;
        if !disabled && input_event.state == ButtonState::Pressed {
            let new_value = match input_event.key_code {
                KeyCode::ArrowLeft => range.clamp(value.0 - step.0),
                KeyCode::ArrowRight => range.clamp(value.0 + step.0),
                KeyCode::Home => range.start(),
                KeyCode::End => range.end(),
                _ => {
                    return;
                }
            };
            focused_input.propagate(false);
            commands.trigger(ValueChange {
                source: focused_input.focused_entity,
                value: new_value,
                is_final: true,
            });
        }
    }
}

pub(crate) fn slider_on_insert(insert: On<Insert<Slider>>, mut world: DeferredWorld) {
    let mut entity = world.entity_mut(insert.entity);
    let orientation = entity
        .get::<Slider>()
        .map(|s| s.orientation)
        .unwrap_or_default();
    if let Some(mut accessibility) = entity.get_mut::<AccessibilityNode>() {
        let a11y_orientation = match orientation {
            SliderOrientation::Vertical => Orientation::Vertical,
            _ => Orientation::Horizontal,
        };
        accessibility.set_orientation(a11y_orientation);
    }
}

pub(crate) fn slider_on_insert_value(insert: On<Insert<SliderValue>>, mut world: DeferredWorld) {
    let mut entity = world.entity_mut(insert.entity);
    let value = entity.get::<SliderValue>().unwrap().0;
    if let Some(mut accessibility) = entity.get_mut::<AccessibilityNode>() {
        accessibility.set_numeric_value(value.into());
    }
}

pub(crate) fn slider_on_insert_range(insert: On<Insert<SliderRange>>, mut world: DeferredWorld) {
    let mut entity = world.entity_mut(insert.entity);
    let range = *entity.get::<SliderRange>().unwrap();
    if let Some(mut accessibility) = entity.get_mut::<AccessibilityNode>() {
        accessibility.set_min_numeric_value(range.start().into());
        accessibility.set_max_numeric_value(range.end().into());
    }
}

pub(crate) fn slider_on_insert_step(insert: On<Insert<SliderStep>>, mut world: DeferredWorld) {
    let mut entity = world.entity_mut(insert.entity);
    let step = entity.get::<SliderStep>().unwrap().0;
    if let Some(mut accessibility) = entity.get_mut::<AccessibilityNode>() {
        accessibility.set_numeric_value_step(step.into());
    }
}

/// An [`EntityEvent`] that can be triggered on a slider to modify its value (it will actually trigger
/// a [`ValueChange`] event, hooking up a corresponding change to [`SliderValue`] is still the app's responsibility,
/// see [`slider_self_update`]).
/// This can be used to control the slider via gamepad buttons or other inputs. The value will be
/// clamped when the event is processed.
///
/// # Example:
///
/// ```
/// # use bevy_ecs::system::Commands;
/// # use bevy_ui_widgets::{Slider, SliderRange, SliderValue, SetSliderValue, SliderValueChange};
/// fn setup(mut commands: Commands) {
///     // Create a slider
///     let entity = commands.spawn((
///         Slider::default(),
///         SliderValue(0.5),
///         SliderRange::new(0.0, 1.0),
///     )).id();
///
///     // Set to an absolute value
///     commands.trigger(SetSliderValue {
///         entity,
///         change: SliderValueChange::Absolute(0.75),
///     });
///
///     // Adjust relatively
///     commands.trigger(SetSliderValue {
///         entity,
///         change: SliderValueChange::Relative(-0.25),
///     });
/// }
/// ```
#[derive(EntityEvent, Clone, Reflect)]
#[reflect(Event)]
pub struct SetSliderValue {
    /// The slider entity to change.
    pub entity: Entity,
    /// The change to apply to the slider entity.
    pub change: SliderValueChange,
}

/// The type of slider value change to apply in [`SetSliderValue`].
#[derive(Clone, Reflect)]
pub enum SliderValueChange {
    /// Set the slider value to a specific value.
    Absolute(f32),
    /// Add a delta to the slider value.
    Relative(f32),
    /// Add a delta to the slider value, multiplied by the step size.
    RelativeStep(f32),
}

fn slider_on_set_value(
    set_slider_value: On<SetSliderValue>,
    q_slider: Query<(&SliderValue, &SliderRange, Option<&SliderStep>), With<Slider>>,
    mut commands: Commands,
) {
    if let Ok((value, range, step)) = q_slider.get(set_slider_value.entity) {
        let new_value = match set_slider_value.change {
            SliderValueChange::Absolute(new_value) => range.clamp(new_value),
            SliderValueChange::Relative(delta) => range.clamp(value.0 + delta),
            SliderValueChange::RelativeStep(delta) => {
                range.clamp(value.0 + delta * step.map(|s| s.0).unwrap_or_default())
            }
        };
        if new_value != value.0 {
            commands.trigger(ValueChange {
                source: set_slider_value.entity,
                value: new_value,
                is_final: true,
            });
        }
    }
}

/// Observer function which updates the slider value in response to a [`ValueChange`] event.
/// This can be used to make the slider automatically update its own state when dragged,
/// as opposed to managing the slider state externally.
pub fn slider_self_update(value_change: On<ValueChange<f32>>, mut commands: Commands) {
    commands
        .entity(value_change.source)
        .insert(SliderValue(value_change.value));
}

/// Plugin that adds the observers for the [`Slider`] widget.
pub struct SliderPlugin;

impl Plugin for SliderPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<ValueChange<f32>>()
            .add_observer(slider_on_pointer_down)
            .add_observer(slider_on_pointer_up)
            .add_observer(slider_on_pointer_cancel)
            .add_observer(slider_on_drag_start)
            .add_observer(slider_on_drag_end)
            .add_observer(slider_on_drag)
            .add_observer(slider_on_key_input)
            .add_observer(slider_on_insert)
            .add_observer(slider_on_insert_value)
            .add_observer(slider_on_insert_range)
            .add_observer(slider_on_insert_step)
            .add_observer(slider_on_set_value);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use bevy_camera::NormalizedRenderTarget;
    use bevy_ecs::hierarchy::ChildOf;
    use bevy_input::keyboard::Key;
    use bevy_input::InputPlugin;
    use bevy_input_focus::{
        tab_navigation::{TabIndex, TabNavigationPlugin},
        FocusCause, InputDispatchPlugin, InputFocus, InputFocusPlugin,
    };
    use bevy_math::Vec2;
    use bevy_picking::{
        backend::HitData,
        events::Pointer,
        pointer::{Location, PointerButton, PointerId},
    };
    use bevy_window::{PrimaryWindow, Window};

    /// Builds a headless app with the slider observers plus [`slider_self_update`] (so a
    /// `ValueChange` is written back into [`SliderValue`]) and [`InputDispatchPlugin`] (so raw
    /// [`KeyboardInput`] reaches the focused slider as `FocusedInput<KeyboardInput>`).
    fn slider_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((
            InputPlugin,
            InputFocusPlugin,
            InputDispatchPlugin,
            TabNavigationPlugin,
            SliderPlugin,
        ));
        app.add_observer(slider_self_update);
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        app.update();
        (app, window)
    }

    /// Spawns a focused slider with value 50 in range [0, 100] and a step of 10.
    fn spawn_focused_slider(app: &mut App, window: Entity) -> Entity {
        let slider = app
            .world_mut()
            .spawn((
                Slider::default(),
                SliderValue(50.0),
                SliderRange::new(0.0, 100.0),
                SliderStep(10.0),
                TabIndex(0),
                ChildOf(window),
            ))
            .id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(slider, FocusCause::Navigated);
        app.update();
        slider
    }

    #[test]
    fn slider_captures_pointer_on_drag_start() {
        let (mut app, window) = slider_app();
        let slider = spawn_focused_slider(&mut app, window);
        let camera = app.world_mut().spawn_empty().id();
        app.init_resource::<PointerCaptureMap>();

        let hit = HitData {
            camera,
            depth: 0.0,
            position: None,
            normal: None,
            extra: None,
        };

        let pointer = Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 0,
                    height: 0,
                },
                position: Vec2::ZERO,
            },
        );

        app.world_mut().trigger(PointerDragStart {
            entity: slider,
            pointer,
            button: PointerButton::Primary,
            hit,
        });

        let capture_map = app.world().resource::<PointerCaptureMap>();

        let (captured_entity, _) = capture_map
            .get(&PointerId::Mouse)
            .expect("slider should capture the pointer on drag start");

        assert_eq!(captured_entity, slider);
    }

    fn press_key(app: &mut App, key_code: KeyCode, logical_key: Key, window: Entity) {
        app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window,
            timestamp: Duration::default(),
        });
        app.update();
    }

    fn slider_value(app: &App, slider: Entity) -> f32 {
        app.world().entity(slider).get::<SliderValue>().unwrap().0
    }

    /// Arrow keys change a focused slider's value by its step, clamped to the range.
    #[test]
    fn arrow_keys_change_focused_slider_value() {
        let (mut app, window) = slider_app();
        let slider = spawn_focused_slider(&mut app, window);

        press_key(&mut app, KeyCode::ArrowRight, Key::ArrowRight, window);
        assert_eq!(
            slider_value(&app, slider),
            60.0,
            "Right arrow adds one step"
        );

        press_key(&mut app, KeyCode::ArrowLeft, Key::ArrowLeft, window);
        press_key(&mut app, KeyCode::ArrowLeft, Key::ArrowLeft, window);
        assert_eq!(
            slider_value(&app, slider),
            40.0,
            "Left arrow subtracts one step each press"
        );
    }

    /// Home / End jump a focused slider to the range extremes.
    #[test]
    fn home_end_keys_jump_slider_to_extremes() {
        let (mut app, window) = slider_app();
        let slider = spawn_focused_slider(&mut app, window);

        press_key(&mut app, KeyCode::Home, Key::Home, window);
        assert_eq!(slider_value(&app, slider), 0.0, "Home jumps to range start");

        press_key(&mut app, KeyCode::End, Key::End, window);
        assert_eq!(slider_value(&app, slider), 100.0, "End jumps to range end");
    }

    /// Arrow keys clamp at the range boundaries rather than overshooting.
    #[test]
    fn arrow_keys_clamp_at_slider_bounds() {
        let (mut app, window) = slider_app();
        let slider = spawn_focused_slider(&mut app, window);

        press_key(&mut app, KeyCode::End, Key::End, window); // 100
        press_key(&mut app, KeyCode::ArrowRight, Key::ArrowRight, window); // still 100
        assert_eq!(slider_value(&app, slider), 100.0, "cannot exceed range end");
    }

    /// A key press with no slider focused leaves the value untouched.
    #[test]
    fn arrow_keys_do_nothing_without_focus() {
        let (mut app, window) = slider_app();
        let slider = spawn_focused_slider(&mut app, window);
        app.world_mut().resource_mut::<InputFocus>().clear();

        press_key(&mut app, KeyCode::ArrowRight, Key::ArrowRight, window);
        assert_eq!(
            slider_value(&app, slider),
            50.0,
            "an unfocused slider must not respond to arrow keys"
        );
    }

    /// A disabled slider ignores arrow keys.
    #[test]
    fn disabled_slider_ignores_arrow_keys() {
        let (mut app, window) = slider_app();
        let slider = app
            .world_mut()
            .spawn((
                Slider::default(),
                SliderValue(50.0),
                SliderRange::new(0.0, 100.0),
                SliderStep(10.0),
                InteractionDisabled,
                TabIndex(0),
                ChildOf(window),
            ))
            .id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(slider, FocusCause::Navigated);
        app.update();

        press_key(&mut app, KeyCode::ArrowRight, Key::ArrowRight, window);
        assert_eq!(
            slider_value(&app, slider),
            50.0,
            "a disabled slider must not respond to arrow keys"
        );
    }

    #[test]
    fn test_slider_precision_rounding() {
        // Test positive precision values (decimal places)
        let precision_2dp = SliderPrecision(2);
        assert_eq!(precision_2dp.round(1.234567), 1.23);
        assert_eq!(precision_2dp.round(1.235), 1.24);
        assert_eq!(precision_2dp.round(5.32), 5.32);
        assert_eq!(precision_2dp.round(-5.324), -5.32);

        // Test zero precision (rounds to integers)
        let precision_0dp = SliderPrecision(0);
        assert_eq!(precision_0dp.round(1.4), 1.0);
        assert_eq!(precision_0dp.round(1.5), 2.0);
        assert_eq!(precision_0dp.round(-1.5), -2.0);

        // Test negative precision (rounds to tens, hundreds, thousands, etc.)
        let precision_neg1 = SliderPrecision(-1);
        assert_eq!(precision_neg1.round(14.0), 10.0);
        assert_eq!(precision_neg1.round(15.0), 20.0);

        let precision_neg2 = SliderPrecision(-2);
        assert_eq!(precision_neg2.round(400.0), 400.0);

        // Regression cases for negative exponents (#20921)
        let precision_neg3 = SliderPrecision(-3);
        assert_eq!(precision_neg3.round(1000.0), 1000.0);
        assert_eq!(precision_neg3.round(3500.0_f32.next_down()), 3000.0);
        assert_eq!(precision_neg3.round(3600.0), 4000.0);
        assert_eq!(precision_neg3.round(4000.0), 4000.0);
        assert_eq!(precision_neg3.round(-4000.0), -4000.0);

        // Extreme precision and non-finite edge cases
        assert_eq!(SliderPrecision(2).round(1_000_001.0), 1_000_001.0);
        assert_eq!(SliderPrecision(1).round(16_777_215.0), 16_777_215.0);
        assert_eq!(SliderPrecision(40).round(1.23), 1.23);
        assert_eq!(SliderPrecision(40).round(0.0), 0.0);
        assert_eq!(SliderPrecision(-40).round(4000.0), 0.0);
        assert_eq!(SliderPrecision(i32::MIN).round(4000.0), 0.0);
        assert_eq!(SliderPrecision(2).round(f32::INFINITY), f32::INFINITY);
        assert!(SliderPrecision(2).round(f32::NAN).is_nan());
    }
}
