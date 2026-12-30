use std::{f32::consts::PI, ops::RangeInclusive};

use bevy_app::{Plugin, PostUpdate, PreUpdate, PropagateOver};
use bevy_color::Color;
use bevy_ecs::{
    change_detection::{DetectChanges, Ref},
    component::Component,
    entity::Entity,
    event::EntityEvent,
    hierarchy::{ChildOf, Children},
    lifecycle::{Add, Insert, Remove},
    observer::On,
    query::{Changed, Has, Or, With, Without},
    reflect::ReflectComponent,
    resource::Resource,
    schedule::IntoScheduleConfigs,
    system::{Commands, Query, Res, ResMut},
};
use bevy_input::{
    keyboard::{Key, KeyCode, KeyboardInput},
    ButtonInput,
};
use bevy_input_focus::{
    AcquireFocus, FocusGained, FocusLost, FocusedInput, InputFocus, InputFocusSystems,
};
use bevy_log::{warn, warn_once};
use bevy_math::Rot2;
use bevy_picking::{
    cursor::EntityCursor,
    events::{
        PointerCancel, PointerDrag, PointerDragEnd, PointerDragStart, PointerPress, PointerRelease,
    },
    hover::{Hovered, PointerCaptureMap},
    pointer::PointerButton,
    Pickable, PickingSystems,
};
use bevy_platform::collections::HashMap;
use bevy_reflect::std_traits::ReflectDefault;
use bevy_reflect::Reflect;
use bevy_scene::prelude::*;
use bevy_text::{
    EditableText, EditableTextSystems, FontCx, FontSourceTemplate, Justify, LayoutCx, LineHeight,
    TextEdit, TextFont, TextLayout, TextReadWriteMode,
};
use bevy_ui::{
    percent, px, widget::Text, AlignItems, AlignSelf, BackgroundGradient, ColorStop, ComputedNode,
    ComputedUiRenderTargetInfo, Display, Gradient, InteractionDisabled, InterpolationColorSpace,
    JustifyContent, LinearGradient, Node, PositionType, UiGlobalTransform, UiRect, UiScale,
    UiTransform,
};
use bevy_ui_widgets::{NumericFormat, NumericRange, NumericValue, ValueChange};
use smol_str::SmolStr;

use crate::{
    constants::{fonts, icons, size},
    controls::{FeathersSlider, FeathersTextInput, FeathersTextInputContainer},
    display::icon,
    rounded_corners::RoundedCorners,
    theme::{
        InheritableThemeTextColor, SurfaceLevel, ThemeBackgroundColor, ThemeBorderColor,
        ThemeContext, ThemeTextColor, ThemeToken, ThemedText, UiTheme,
    },
    tokens,
};

/// Threshold used to distinguish between a "click" and a "drag" gesture.
const DRAG_THRESHOLD_DISTANCE: f32 = 0.5;

const BASE_DRAG_SPEED: f64 = 0.01f64;

/// Pixels of drag needed to move the value by one [`NumberInputStep`].
const PIXELS_PER_STEP: f64 = 10.0;

/// Widget that permits text entry of floating-point numbers. This widget implements two-way
/// synchronization:
/// * it emits values (via a [`ValueChange<T>`]) event as the user types or drags.
///   The type of ``T`` will be ``f32``, ``f64``, ``i32``, or ``i64`` depending on the
///   [`NumericValue`] component variant.
/// * it listens for the insertion of the [`NumericValue`] component, and replaces
///   the contents of the text buffer based on the value in that event.
///
/// This is spawnable by inheriting it as a "scene component" with optional [`FeathersNumberInputProps`].
///
/// To avoid excessive updating, you should only update the number value when there is an actual
/// change, that is, when the new value is different from the current value.
///
/// In most cases, the actual source of truth for the numeric value will be external, that is,
/// some property in an app-specific data structure. It's the responsibility of the app to
/// synchronize this value with the [`FeathersNumberInput`] widget in both directions:
/// * When a [`ValueChange`] event is received, update the app-specific property.
/// * When the app-specific property changes - either in response to a [`ValueChange`] event, or
///   because of some other action, insert a [`NumericValue`] component to update the
///   displayed value.
///
/// The `is_final` boolean in [`ValueChange`] is set to false while dragging, however you should
/// still update the widget in response to these events, as otherwise the user won't be able to
/// see the updated value.
///
/// Additional components can be inserted into this widget to customize the behavior: see
/// [`SoftLimit`], [`HardLimit`], [`NumberInputPrecision`], and [`NumberInputStep`].
///
/// The format used to display the value is determined by the [`NumericValue`] component.
/// Keep it in sync (ensuring that e.g. an `f32` property is edited by a [`NumericValue::F32`]);
/// if it is misconfigured incrementing values may break,
/// causing the chevrons and arrow keys to appear stuck at certain values.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(FeathersNumberInputProps)]
#[reflect(Component, Default, Clone)]
#[require(NumericValue)]
pub struct FeathersNumberInput;

/// Props used to construct a [`FeathersNumberInput`] scene.
pub struct FeathersNumberInputProps {
    /// The "sigil" is a colored strip along the left edge of the input, which is used to
    /// distinguish between different axes. The default is transparent (no sigil).
    pub sigil_color: ThemeToken,
    /// A caption to be placed on the left side of the input, next to the colored stripe.
    /// Usually one of "X", "Y" or "Z".
    pub label_text: Option<&'static str>,
    /// A caption to be placed inside the input, left-justified, with the value right-justified.
    /// The caption is hidden while the value is being edited.
    ///
    /// This saves space in dense, compact layouts where there's no room for a separate label
    /// next to each input, such as the property fields in Blender's node graph editor.
    pub interior_label_text: Option<&'static str>,
}

impl Default for FeathersNumberInputProps {
    fn default() -> Self {
        Self {
            sigil_color: tokens::TEXT_INPUT_LABEL_BG,
            label_text: None,
            interior_label_text: None,
        }
    }
}

/// Width of the clickable strip for each step chevron.
const CHEVRON_WIDTH: f32 = 16.0;

/// Horizontal inset of the interior label and value, which leaves room for the chevrons.
const INTERIOR_LABEL_INSET: f32 = CHEVRON_WIDTH + 4.0;

/// Marks the interior label of a number input.
#[derive(Component, Clone, Default, Reflect)]
#[reflect(Component)]
struct NumberInputInteriorLabel;

/// Marks the decrement (left-end) chevron of a number input.
#[derive(Component, Clone, Default, Reflect)]
#[reflect(Component)]
struct NumberInputDecrement;

/// Marks the increment (right-end) chevron of a number input.
#[derive(Component, Clone, Default, Reflect)]
#[reflect(Component)]
struct NumberInputIncrement;

impl FeathersNumberInput {
    fn scene(props: FeathersNumberInputProps) -> impl Scene {
        bsn! {
            @FeathersTextInputContainer
            Node {
                column_gap: px(0),
                border: UiRect {
                    left: px(if props.label_text.is_some() { 4.0 } else { 0.0 }),
                },
                padding: UiRect {
                    left: px(0.0),
                    right: px(0.0),
                },
            }
            ThemeBorderColor({props.sigil_color})
            FeathersNumberInput
            on(number_input_on_insert_value)
            on(number_input_on_insert_disabled)
            on(number_input_on_remove_disabled)
            Children [
                {
                    // Label section
                    props.label_text.map(|text| {
                        bsn! {
                            Node {
                                display: Display::Flex,
                                align_items: AlignItems::Center,
                                align_self: AlignSelf::Stretch,
                                justify_content: JustifyContent::Center,
                                padding: UiRect::axes(px(6), px(0)),
                            }
                            ThemeBackgroundColor(tokens::TEXT_INPUT_LABEL_BG)
                            Children [
                                Text(text)
                                TextFont {
                                    font: FontSourceTemplate::Families(fonts::SANS),
                                    font_size: size::COMPACT_FONT,
                                }
                                PropagateOver<TextFont>
                                ThemeTextColor(tokens::TEXT_INPUT_TEXT)
                            ]
                        }
                    })
                }
                --
                // The editable text entity
                @FeathersTextInput {
                    @max_characters: 30usize, // 20 digits + units
                }
                DragState
                NumberInputDisplayText
                Node {
                    flex_grow: 1.0,
                    align_items: AlignItems::Center,
                    align_self: AlignSelf::Stretch,
                    border_radius: {
                        if props.label_text.is_some() {
                            RoundedCorners::Right.to_border_radius(4.0)
                        } else {
                            RoundedCorners::All.to_border_radius(4.0)
                        }
                    },
                    padding: {
                        if props.interior_label_text.is_some() {
                            UiRect::horizontal(px(INTERIOR_LABEL_INSET))
                        } else {
                            UiRect::DEFAULT
                        }
                    },
                }
                Hovered
                LineHeight::Px(24.0) // TODO: Make const for this
                TextLayout {
                    justify: {
                        if props.interior_label_text.is_some() {
                            Justify::Right
                        } else {
                            Justify::Center
                        }
                    },
                }
                ThemeTextColor(tokens::TEXT_INPUT_TEXT)
                InheritableThemeTextColor(tokens::TEXT_INPUT_TEXT)
                // Use a gradient to draw the moving bar, this lets us round corners
                BackgroundGradient(vec![Gradient::Linear(LinearGradient {
                    angle: PI * 0.5,
                    stops: vec![
                        ColorStop::new(Color::NONE, percent(0)),
                        ColorStop::new(Color::NONE, percent(50)),
                        ColorStop::new(Color::NONE, percent(50)),
                        ColorStop::new(Color::NONE, percent(100)),
                    ],
                    color_space: InterpolationColorSpace::Srgba,
                })])
                EntityCursor::System(bevy_window::SystemCursorIcon::ColResize)
                on(number_input_init)
                on(number_input_on_enter_key)
                on(number_input_on_focus_gained)
                on(number_input_on_focus_lost)
                on(number_input_hovered)
                on(number_input_on_arrow_keys)
                on(update_chevron_visibility)
                Children [
                    {
                        // Interior label, overlaid on the left of the editable text and hidden
                        // while editing.
                        props.interior_label_text.map(|text| {
                            bsn! {
                                Text(text)
                                Node {
                                    position_type: PositionType::Absolute,
                                    left: px(INTERIOR_LABEL_INSET),
                                }
                                TextFont {
                                    font: FontSourceTemplate::Families(fonts::SANS),
                                    font_size: size::COMPACT_FONT,
                                }
                                ThemedText
                                NumberInputInteriorLabel
                                Pickable::IGNORE
                            }
                        })
                    }
                    --
                    // Invisible child on top of input field which intercepts drag
                    // events (conditionally) and handles scrubbing gestures.
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        top: px(0),
                        bottom: px(0),
                        right: px(0),
                    }
                    on(scrubber_on_press)
                    on(scrubber_on_release)
                    on(scrubber_on_drag_start)
                    on(scrubber_on_drag)
                    on(scrubber_on_drag_end)
                    on(scrubber_on_drag_cancel)
                    --
                    // The decrement chevron of a number input
                    @number_input_chevron(if props.label_text.is_some() {
                        RoundedCorners::None
                    } else {
                        RoundedCorners::Left
                    })
                    Node {
                        left: px(0),
                    }
                    NumberInputDecrement
                    Children [
                        @icon(icons::CHEVRON_DOWN)
                        UiTransform {
                            rotation: Rot2::radians(std::f32::consts::FRAC_PI_2)
                        }
                    ]
                    --
                    // The increment chevron of a number input
                    @number_input_chevron(RoundedCorners::Right)
                    Node {
                        right: px(0),
                    }
                    NumberInputIncrement
                    Children [
                        @icon(icons::CHEVRON_RIGHT)
                    ]
                ]
            ]
        }
    }
}

/// Common parts of the increment and decrement chevrons: a full-height clickable strip at one end
/// of the input, hidden until the input is hovered.
fn number_input_chevron(corners: RoundedCorners) -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            display: Display::None,
            top: px(0),
            bottom: px(0),
            width: px(CHEVRON_WIDTH),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            border_radius: {corners.to_border_radius(4.0)},
        }
        Hovered
        ThemeBackgroundColor(tokens::BUTTON_PLAIN_BG)
        EntityCursor::System(bevy_window::SystemCursorIcon::Pointer)
        on(chevron_on_press)
        on(chevron_on_acquire_focus)
        on(chevron_on_hover)
    }
}

/// A soft limit represents the range of values that can be reached via dragging. Values outside
/// this range can still be entered by typing.
#[derive(Component, Default, Clone, Reflect)]
pub struct SoftLimit(pub NumericRange);

impl SoftLimit {
    /// Create a [`SoftLimit`] for `f32` values.
    pub fn f32(range: RangeInclusive<f32>) -> Self {
        Self(NumericRange::F32(range))
    }

    /// Create a [`SoftLimit`] for `f64` values.
    pub fn f64(range: RangeInclusive<f64>) -> Self {
        Self(NumericRange::F64(range))
    }

    /// Create a [`SoftLimit`] for `i32` values.
    pub fn i32(range: RangeInclusive<i32>) -> Self {
        Self(NumericRange::I32(range))
    }

    /// Create a [`SoftLimit`] for `i64` values.
    pub fn i64(range: RangeInclusive<i64>) -> Self {
        Self(NumericRange::I64(range))
    }
}

/// A hard limit represents an absolute constraint on the value. Values outside this range will
/// be clamped within the range.
// Note: Similar in concept to `SliderRange`, but the latter only handles f32s.
#[derive(Component, Default, Clone, Reflect)]
pub struct HardLimit(pub NumericRange);

impl HardLimit {
    /// Create a [`HardLimit`] for `f32` values.
    pub fn f32(range: RangeInclusive<f32>) -> Self {
        Self(NumericRange::F32(range))
    }

    /// Create a [`HardLimit`] for `f64` values.
    pub fn f64(range: RangeInclusive<f64>) -> Self {
        Self(NumericRange::F64(range))
    }

    /// Create a [`HardLimit`] for `i32` values.
    pub fn i32(range: RangeInclusive<i32>) -> Self {
        Self(NumericRange::I32(range))
    }

    /// Create a [`HardLimit`] for `i64` values.
    pub fn i64(range: RangeInclusive<i64>) -> Self {
        Self(NumericRange::I64(range))
    }
}

/// A component which controls the rounding of the number value during dragging. This is also used
/// as a heuristic to determine drag speed when there is no soft limit or step size specified.
///
/// The value in this component represents the number of decimal places of desired precision, so a
/// value of 2 would round to the nearest 1/100th. A value of -3 would round to the nearest
/// thousand.
///
/// Values entered by typing are never rounded. Dragged values are rounded as follows:
///
/// - With this component, they are rounded to its precision.
/// - Without it, the precision is inferred from the [`NumberInputStep`], if there is one.
/// - A float input with no precision, step or [`SoftLimit`] rounds to the resolution of the drag,
///   which becomes one decimal place finer for the rest of the drag once Shift is pressed.
///
/// With [`NumberInputSnapToStep`], dragged values and the chevron buttons snap to the step first.
/// The result is then rounded to remove floating point noise, and a precision too coarse to show
/// the step is raised to fit it.
///
/// Precision is measured in display units (see [`UnitsFormat`]), so for an angle displayed in
/// degrees, a precision of 1 rounds to the nearest tenth of a degree.
#[derive(Component, Debug, Clone, Copy, Reflect)]
#[reflect(Component, Default)]
pub struct NumberInputPrecision(pub i32);

impl NumberInputPrecision {
    fn round_f64(&self, value: f64) -> f64 {
        // Powers of ten are exact in `f64` up to 10^22.
        let places = self.0.clamp(-22, 22);
        let factor = 10f64.powi(places.abs());
        if places < 0 {
            return (value / factor).round() * factor;
        }
        let scaled = value * factor;
        // Past the range where `f64` holds integers exactly, scaling and unscaling the value loses
        // more precision than the rounding gains.
        let largest_exact_integer = 2f64.powi(53);
        if scaled.abs() > largest_exact_integer {
            return value;
        }
        scaled.round() / factor
    }
}

impl Default for NumberInputPrecision {
    fn default() -> Self {
        Self(2)
    }
}

/// A component which controls the step size when incrementing or decrementing the value.
/// This also is used as a heuristic to determine drag speed when there is no soft limit present,
/// and dragged values snap to the step when [`NumberInputSnapToStep`] is present.
///
/// The step is measured in display units (see [`UnitsFormat`]), so for an angle displayed in
/// degrees, a step of 1 is one degree.
#[derive(Component, Debug, Clone, Copy, Reflect)]
#[reflect(Component, Default)]
pub struct NumberInputStep(pub f64);

impl NumberInputStep {
    /// Snap a value in display units to the nearest multiple of the step. Steps that are not
    /// positive and finite leave the value unchanged.
    fn snap_f64(&self, display: f64) -> f64 {
        if !self.is_valid() {
            return display;
        }
        (display / self.0).round() * self.0
    }

    /// The coarsest precision that leaves the step unchanged, or `None` if the step is invalid or
    /// is not a decimal of at most 15 places.
    fn decimal_places(&self) -> Option<i32> {
        if !self.is_valid() {
            return None;
        }
        (-15..=15).find(|&places| NumberInputPrecision(places).round_f64(self.0) == self.0)
    }

    fn is_valid(&self) -> bool {
        self.0.is_finite() && self.0 > 0.0
    }
}

impl Default for NumberInputStep {
    fn default() -> Self {
        Self(1.0f64)
    }
}

/// Marker component which makes dragged values snap to the nearest multiple of the
/// [`NumberInputStep`], and chevron buttons step to the next multiple. Without it, dragging is only
/// rounded by [`NumberInputPrecision`]. If there is no [`NumberInputPrecision`], values are rounded
/// to the decimal places of the step. Values can still land off the step at a limit that is not a
/// multiple of the step.
#[derive(Component, Default, Debug, Clone, Copy, Reflect)]
#[reflect(Component, Default)]
pub struct NumberInputSnapToStep;

/// Indicates whether the number input should wrap around the min/max value.
/// This component only applies to [`HardLimit`].
#[derive(Component, Default, Debug, PartialEq, Clone, Copy, Reflect)]
#[reflect(Component, Default)]
pub enum NumberInputWrap {
    /// The number input will not wrap around the min/max value.
    #[default]
    NoWrap,
    /// The number input will wrap around the min/max value.
    Wrap,
}

/// Indicates the type of quantity (length, angle, time, etc.) being edited, as
/// well as the preferred unit (meters, degrees, seconds, etc.).
///
/// The enclosed string should be the id of a [`UnitsFormat`] that has previously been registered,
/// such as ``length_meters`` or ``angle_degrees``.
///
/// Note on serialization: it is intended that this component, like most feathers-related
/// components be serializable via reflection, so that it can be edited in the planned Bevy scene
/// editor. The objects pointed to by this id, however, are static and not meant to be serialized.
#[derive(Component, Default, Debug, Clone, Reflect)]
#[reflect(Component, Default)]
pub struct NumberInputUnits(pub SmolStr);

impl NumberInputUnits {
    /// Construct a [`NumberInputUnits`] instance from a static string slice. The string should
    /// be the id of a previously-registered [`UnitsFormat`].
    pub fn new_static(text: &'static str) -> Self {
        Self(SmolStr::new_static(text))
    }

    /// Construct a [`NumberInputUnits`] instance from a string slice. The string should
    /// be the id of a previously-registered [`UnitsFormat`].
    pub fn new_inline(text: &str) -> Self {
        Self(SmolStr::new_inline(text))
    }

    /// Construct a [`NumberInputUnits`] given a [`UnitsFormat`] reference, which must have been
    /// previously registered.
    pub fn new(format: &dyn UnitsFormat) -> Self {
        Self(SmolStr::new_static(format.id()))
    }
}

/// Manage state transitions between scrubbing and dragging modes
#[derive(Default, Clone, Reflect, PartialEq, Debug)]
enum EditMode {
    /// Neither scrubbing nor dragging (unfocused)
    #[default]
    Idle,
    /// Drag value via scrubbing
    Scrubbing,
    /// Edit value by typing
    Editing,
}

/// Component used to manage the state of a number during dragging ("scrubbing"). This component
/// lives on the text edit entity, not the widget root.
///
/// State transitions:
///
/// if not editing, then a click puts us into "dragging" mode. Once the drag is finished
/// we check max movement, if it's less than the threshold, we transition to "editing" mode.
///
/// Loss of focus, or hitting the return key, cancels "editing" mode.
///
/// Changing [`EditMode`] affects:
/// * Cursor shape
/// * [`TextReadWriteMode`]
/// * How drag events are handled
/// * Background and text color (not yet implemented).
#[derive(Component, Default, Clone, Reflect)]
#[reflect(Component)]
struct DragState {
    /// Whether the input is currently being dragged.
    mode: EditMode,

    /// Conversion factor from pixels dragged to value
    drag_speed: f64,

    /// Precision for dragged values that no other component rounds. It is raised to the fine drag
    /// resolution (one additional decimal point) if Shift is held during the drag.
    drag_precision: Option<NumberInputPrecision>,

    /// Similar to drag distance in the drag event, but includes scaling caused by modifier keys.
    value_offset: f64,

    /// The maximum absolute distance during the drag - used to detect click vs drag gesture.
    max_distance: f32,

    /// The value of the input when dragging started.
    base_value: NumericValue,
}

/// The text a number input displays for its value, shortened when the full text is wider than
/// the field.
///
/// Shortening only affects what is displayed. The stored value keeps its digits, and the full text
/// is restored when the field is edited or becomes wide enough.
#[derive(Component, Default, Clone, Reflect)]
#[reflect(Component)]
struct NumberInputDisplayText {
    /// The complete text of the value.
    full: String,
    /// The field width that `shown` was fitted to.
    width: f32,
    /// The text placed in the field, equal to `full` when it fits.
    shown: String,
}

impl NumberInputDisplayText {
    /// Whether `text` is the shortened form of the value and not its full text.
    fn is_shortened(&self, text: &str) -> bool {
        self.shown != self.full && text == self.shown
    }
}

/// Observer which sets the text content of the field when the number value component changes.
fn number_input_on_insert_value(
    update: On<Insert<NumericValue>>,
    q_children: Query<&Children>,
    q_number_input: Query<
        (
            &NumericValue,
            Option<&SoftLimit>,
            Option<&HardLimit>,
            Option<&NumberInputUnits>,
        ),
        With<FeathersNumberInput>,
    >,
    mut q_text_input: Query<(
        &mut EditableText,
        &mut BackgroundGradient,
        &DragState,
        Option<&NumberInputDisplayText>,
    )>,
    units_registry: Res<UnitsRegistry>,
) {
    let text_input_id = q_children
        .iter_descendants(update.event_target())
        .find(|e| q_text_input.contains(*e));

    if let Ok((&input_value, soft_limit, hard_limit, units)) =
        q_number_input.get(update.event_target())
        && let Some(text_id) = text_input_id
    {
        let clamped_value = match hard_limit {
            Some(limit) => limit.0.clamp(input_value),
            None => input_value,
        };
        let (mut editable_text, mut gradient, drag_state, fit) =
            q_text_input.get_mut(text_id).unwrap();
        let editing = drag_state.mode == EditMode::Editing;
        let new_digits = format_value(units_registry.resolve(units), clamped_value, editing);
        let already_shown = {
            let shown = editable_text.value();
            shown == new_digits
                || (!editing
                    && fit.is_some_and(|fit| fit.full == new_digits && fit.is_shortened(&shown)))
        };
        // Skip the rewrite if the field already shows the new value. But `value()`
        // doesn't include queued edits, which are applied later in the frame.
        // When leaving edit mode, the handler queues a rewrite back to the old value.
        // Depending on the timing of this event, the typed text could already match the
        // new value while this old rewrite is still queued. To prevent the old rewrite
        // from landing, we force a rewrite to the new value outside of edit mode if
        // there are any pending edits. While editing, the pending edits are the user's
        // keystrokes and must not be overwritten.
        if !already_shown || (!editing && !editable_text.pending_edits.is_empty()) {
            editable_text.queue_edit(TextEdit::SelectAll);
            editable_text.queue_edit(TextEdit::Insert(new_digits.into()));
            if !editing {
                editable_text.queue_edit(TextEdit::TextStart(false));
            }
        }

        update_slider_pos(&clamped_value, soft_limit, &mut gradient);
    }
}

/// Observer changes the colors based on disabled status.
fn number_input_on_insert_disabled(
    insert: On<Insert<InteractionDisabled>>,
    q_children: Query<&Children>,
    q_number_input: Query<Option<&ThemeContext>, With<FeathersNumberInput>>,
    mut q_text_input: Query<(&Hovered, &mut BackgroundGradient)>,
    theme: Res<UiTheme>,
    input_focus: Res<InputFocus>,
    mut commands: Commands,
) {
    let text_input_id = q_children
        .iter_descendants(insert.event_target())
        .find(|e| q_text_input.contains(*e));

    if let Some(text_id) = text_input_id
        && let Ok((&Hovered(hovered), mut gradient)) = q_text_input.get_mut(text_id)
        && let Ok(theme_context) = q_number_input.get(insert.event_target())
    {
        set_slidebar_styles(
            text_id,
            &theme,
            theme_context.map(|tc| tc.0).unwrap_or(SurfaceLevel::Base),
            true,
            false,
            hovered,
            input_focus.get() == Some(text_id),
            &mut gradient,
            &mut commands,
        );
        commands
            .entity(text_id)
            .try_insert(TextReadWriteMode::ReadOnly);
    }
}

/// Observer changes the colors based on disabled status.
fn number_input_on_remove_disabled(
    remove: On<Remove<InteractionDisabled>>,
    q_children: Query<&Children>,
    q_number_input: Query<Option<&ThemeContext>, With<FeathersNumberInput>>,
    mut q_text_input: Query<(&Hovered, &mut BackgroundGradient)>,
    theme: Res<UiTheme>,
    input_focus: Res<InputFocus>,
    mut commands: Commands,
) {
    let text_input_id = q_children
        .iter_descendants(remove.event_target())
        .find(|e| q_text_input.contains(*e));

    if let Some(text_id) = text_input_id
        && let Ok((&Hovered(hovered), mut gradient)) = q_text_input.get_mut(text_id)
        && let Ok(theme_context) = q_number_input.get(remove.event_target())
    {
        set_slidebar_styles(
            text_id,
            &theme,
            theme_context.map(|tc| tc.0).unwrap_or(SurfaceLevel::Base),
            false,
            false,
            hovered,
            input_focus.get() == Some(text_id),
            &mut gradient,
            &mut commands,
        );
        commands
            .entity(text_id)
            .try_insert(TextReadWriteMode::Editable);
    }
}

/// Observer which initializes the text edit once it has completed spawning.
fn number_input_init(
    insert: On<Add<EditableText>>,
    q_parent: Query<&ChildOf>,
    q_number_input: Query<
        (
            &NumericValue,
            Option<&SoftLimit>,
            Has<InteractionDisabled>,
            Option<&ThemeContext>,
            Option<&NumberInputUnits>,
        ),
        With<FeathersNumberInput>,
    >,
    mut q_text_input: Query<(
        &mut EditableText,
        &Hovered,
        &mut BackgroundGradient,
        &DragState,
    )>,
    theme: Res<UiTheme>,
    units_registry: Res<UnitsRegistry>,
    input_focus: Res<InputFocus>,
    mut commands: Commands,
) {
    let text_id = insert.event_target();
    if let Ok((mut editable_text, &Hovered(hovered), mut gradient, drag_state)) =
        q_text_input.get_mut(text_id)
        && let Ok(&ChildOf(root_id)) = q_parent.get(text_id)
        && let Ok((input_value, limit, is_disabled, theme_context, units)) =
            q_number_input.get(root_id)
    {
        let editing = drag_state.mode == EditMode::Editing;
        let new_digits = format_value(units_registry.resolve(units), *input_value, editing);
        if editable_text.value() != new_digits {
            editable_text.queue_edit(TextEdit::SelectAll);
            editable_text.queue_edit(TextEdit::Insert(new_digits.into()));
            if !editing {
                editable_text.queue_edit(TextEdit::TextStart(false));
            }
        }

        update_slider_pos(input_value, limit, &mut gradient);
        set_slidebar_styles(
            text_id,
            &theme,
            theme_context.map(|tc| tc.0).unwrap_or(SurfaceLevel::Base),
            is_disabled,
            false,
            hovered,
            input_focus.get() == Some(text_id),
            &mut gradient,
            &mut commands,
        );
        if is_disabled {
            commands.entity(text_id).insert(TextReadWriteMode::ReadOnly);
        }
    }
}

/// Observer which looks for changes in the hover state.
fn number_input_hovered(
    insert: On<Insert<Hovered>>,
    q_parent: Query<&ChildOf>,
    q_number_input: Query<
        (Has<InteractionDisabled>, Option<&ThemeContext>),
        With<FeathersNumberInput>,
    >,
    mut q_text_input: Query<(&Hovered, &mut BackgroundGradient, &DragState)>,
    theme: Res<UiTheme>,
    input_focus: Res<InputFocus>,
    mut commands: Commands,
) {
    let text_id = insert.event_target();
    if let Ok((&Hovered(hovered), mut gradient, drag_state)) = q_text_input.get_mut(text_id)
        && let Ok(&ChildOf(root_id)) = q_parent.get(text_id)
        && let Ok((is_disabled, theme_context)) = q_number_input.get(root_id)
    {
        set_slidebar_styles(
            text_id,
            &theme,
            theme_context.map(|tc| tc.0).unwrap_or(SurfaceLevel::Base),
            is_disabled,
            drag_state.mode == EditMode::Scrubbing,
            hovered,
            input_focus.get() == Some(text_id),
            &mut gradient,
            &mut commands,
        );
    }
}

fn number_input_on_enter_key(
    key_input: On<FocusedInput<KeyboardInput>>,
    q_parent: Query<&ChildOf>,
    q_number_input: Query<
        (
            &NumericValue,
            Option<&HardLimit>,
            Option<&NumberInputWrap>,
            Option<&NumberInputUnits>,
        ),
        With<FeathersNumberInput>,
    >,
    mut q_text_input: Query<(
        &mut EditableText,
        &mut DragState,
        Option<&NumberInputDisplayText>,
    )>,
    q_children: Query<&Children>,
    mut q_label: Query<&mut Node, With<NumberInputInteriorLabel>>,
    units_registry: Res<UnitsRegistry>,
    mut commands: Commands,
) {
    if !(key_input.input.state.is_pressed()
        && matches!(
            key_input.input.key_code,
            KeyCode::Enter | KeyCode::NumpadEnter
        ))
    {
        return;
    }

    let text_id = key_input.event_target();
    if let Ok(&ChildOf(root)) = q_parent.get(text_id)
        && let Ok((input_value, hard_limit, wrap, units)) = q_number_input.get(root)
        && let Ok((mut editable_text, mut drag_state, fit)) = q_text_input.get_mut(text_id)
    {
        let text_value = editable_text.value().into_owned();
        let shortened = is_shortened_display(&text_value, &drag_state, fit);
        drag_state.mode = EditMode::Idle; // Boot us out of editing mode
        show_interior_label(text_id, true, &q_children, &mut q_label);
        commands
            .entity(text_id)
            .insert(TextReadWriteMode::Static) // Hide selection
            .insert(EntityCursor::System(
                bevy_window::SystemCursorIcon::ColResize,
            ));
        let units = units_registry.resolve(units);
        if !shortened {
            emit_value_change(
                text_value,
                input_value.format(),
                units,
                root,
                hard_limit,
                wrap,
                &mut commands,
                true,
            );
        }
        // The value observer only rewrites the field when NumericValue changes.
        // Leaving edit mode without a change must still restore the display form.
        write_display_text(&mut editable_text, units, *input_value);
    }
}

/// Shows or hides the interior label, if there is one. It is hidden while editing.
fn show_interior_label(
    text_id: Entity,
    visible: bool,
    q_children: &Query<&Children>,
    q_label: &mut Query<&mut Node, With<NumberInputInteriorLabel>>,
) {
    for child in q_children.iter_descendants(text_id) {
        if let Ok(mut node) = q_label.get_mut(child) {
            node.display = if visible {
                Display::Flex
            } else {
                Display::None
            };
        }
    }
}

fn number_input_on_focus_gained(
    focus_gained: On<FocusGained>,
    q_parent: Query<&ChildOf>,
    q_number_input: Query<
        (
            &NumericValue,
            Has<InteractionDisabled>,
            Option<&NumberInputUnits>,
        ),
        With<FeathersNumberInput>,
    >,
    mut q_text_input: Query<(&mut EditableText, &mut DragState)>,
    q_children: Query<&Children>,
    mut q_label: Query<&mut Node, With<NumberInputInteriorLabel>>,
    units_registry: Res<UnitsRegistry>,
    mut commands: Commands,
) {
    let text_id = focus_gained.event_target();
    commands
        .entity(text_id)
        .insert(EntityCursor::System(bevy_window::SystemCursorIcon::Text));

    if focus_gained.original_event_target() != text_id {
        return;
    }
    let Ok(&ChildOf(root)) = q_parent.get(text_id) else {
        return;
    };
    let Ok((&value, disabled, units)) = q_number_input.get(root) else {
        return;
    };
    let Ok((mut editable_text, mut drag_state)) = q_text_input.get_mut(text_id) else {
        return;
    };
    if drag_state.mode != EditMode::Idle {
        return;
    }
    let units = units_registry.resolve(units);
    if disabled {
        write_display_text(&mut editable_text, units, value);
        return;
    }

    drag_state.mode = EditMode::Editing;
    show_interior_label(text_id, false, &q_children, &mut q_label);
    commands.entity(text_id).insert(TextReadWriteMode::Editable);
    let editable_digits = format_value(units, value, true);
    if editable_text.value() != editable_digits {
        editable_text.queue_edit(TextEdit::SelectAll);
        editable_text.queue_edit(TextEdit::Insert(editable_digits.into()));
    }
    editable_text.queue_edit(TextEdit::SelectAll);
}

fn number_input_on_focus_lost(
    focus_lost: On<FocusLost>,
    q_parent: Query<&ChildOf>,
    q_number_input: Query<
        (
            &NumericValue,
            Has<InteractionDisabled>,
            Option<&HardLimit>,
            Option<&NumberInputWrap>,
            Option<&NumberInputUnits>,
        ),
        With<FeathersNumberInput>,
    >,
    mut q_text_input: Query<(
        &mut EditableText,
        &mut DragState,
        Option<&NumberInputDisplayText>,
    )>,
    q_children: Query<&Children>,
    mut q_label: Query<&mut Node, With<NumberInputInteriorLabel>>,
    units_registry: Res<UnitsRegistry>,
    mut commands: Commands,
) {
    let editable_text_id = focus_lost.event_target();

    if let Ok(&ChildOf(root)) = q_parent.get(editable_text_id)
        && let Ok((input_value, disabled, hard_limit, wrap, units)) = q_number_input.get(root)
        && let Ok((mut editable_text, mut drag_state, fit)) = q_text_input.get_mut(editable_text_id)
    {
        let text_value = editable_text.value().into_owned();
        let units = units_registry.resolve(units);
        if !is_shortened_display(&text_value, &drag_state, fit) {
            emit_value_change(
                text_value,
                input_value.format(),
                units,
                root,
                hard_limit,
                wrap,
                &mut commands,
                true,
            );
        }

        drag_state.mode = EditMode::Idle;
        write_display_text(&mut editable_text, units, *input_value);
        show_interior_label(editable_text_id, true, &q_children, &mut q_label);

        // Restore cursor and rwmode back to normal.
        commands
            .entity(editable_text_id)
            .insert(EntityCursor::System(
                bevy_window::SystemCursorIcon::ColResize,
            ))
            .insert(if disabled {
                TextReadWriteMode::ReadOnly
            } else {
                TextReadWriteMode::Static
            });
    }
}

fn scrubber_on_press(
    mut press: On<PointerPress>,
    mut q_text_input: Query<&mut DragState>,
    q_number_input: Query<Has<InteractionDisabled>, With<FeathersNumberInput>>,
    q_parent: Query<&ChildOf>,
    mut commands: Commands,
) {
    if let Ok(&ChildOf(text_id)) = q_parent.get(press.event_target())
        && let Ok(&ChildOf(root_id)) = q_parent.get(text_id)
        && let Ok(disabled) = q_number_input.get(root_id)
        && let Ok(mut drag_state) = q_text_input.get_mut(text_id)
    {
        drag_state.max_distance = 0.0;
        if disabled {
            drag_state.mode = EditMode::Idle;
            commands.entity(text_id).insert(TextReadWriteMode::ReadOnly);
            press.propagate(false);
        } else if drag_state.mode == EditMode::Editing {
            // Let events propagate to text edit if editing mode.
            commands.entity(text_id).insert(TextReadWriteMode::Editable);
        } else {
            drag_state.mode = EditMode::Scrubbing;
            commands.entity(text_id).insert(TextReadWriteMode::Static);
            press.propagate(false);
        }
    }
}

fn scrubber_on_release(
    mut release: On<PointerRelease>,
    mut q_text: Query<(
        &mut EditableText,
        &mut DragState,
        &ComputedNode,
        &ComputedUiRenderTargetInfo,
        &UiGlobalTransform,
    )>,
    q_parent: Query<&ChildOf>,
    q_units: Query<(&NumericValue, Option<&NumberInputUnits>), Without<InteractionDisabled>>,
    q_children: Query<&Children>,
    mut q_label: Query<&mut Node, With<NumberInputInteriorLabel>>,
    ui_scale: Res<UiScale>,
    units_registry: Res<UnitsRegistry>,
    mut commands: Commands,
) {
    if let Ok(&ChildOf(text_id)) = q_parent.get(release.event_target())
        && let Ok((mut editable_text, mut drag_state, node, target, transform)) =
            q_text.get_mut(text_id)
        && let Ok(&ChildOf(root_id)) = q_parent.get(text_id)
        && let Ok((value, units)) = q_units.get(root_id)
    {
        // If we're in editing mode, let event propagate so that text input can handle it.
        if drag_state.mode == EditMode::Editing {
            return;
        }

        release.propagate(false);

        // Copy of logic from EditableText / text_input, but done on pointer up instead of down.
        if drag_state.max_distance <= DRAG_THRESHOLD_DISTANCE {
            if release.button != PointerButton::Primary {
                return;
            }

            if editable_text.is_composing() {
                // The IME is active; all input needs to be routed there, including pointer presses.
                return;
            }

            let Some(local_pos) = transform.try_inverse().map(|inverse| {
                inverse
                    .transform_point2(release.pointer.position * target.scale_factor() / ui_scale.0)
                    - node.content_box().min
                    + editable_text.viewport.offset
            }) else {
                return;
            };

            drag_state.mode = EditMode::Editing;
            show_interior_label(text_id, false, &q_children, &mut q_label);
            commands
                .entity(text_id)
                .insert(TextReadWriteMode::Editable)
                .insert(EntityCursor::System(bevy_window::SystemCursorIcon::Text));

            // Replace the text before editing; this lets us change the degree symbol (°), which
            // is hard to type, into `d`, which is easier.
            let editable_digits = format_value(units_registry.resolve(units), *value, true);
            if editable_text.value() != editable_digits {
                editable_text.queue_edit(TextEdit::SelectAll);
                editable_text.queue_edit(TextEdit::Insert(editable_digits.into()));
            }
            editable_text.queue_edit(TextEdit::MoveToPoint(local_pos));
        }
    }
}

fn scrubber_on_drag_start(
    mut drag_start: On<PointerDragStart>,
    mut capture_map: ResMut<PointerCaptureMap>,
    q_root: Query<(
        &NumericValue,
        Option<&SoftLimit>,
        Option<&NumberInputPrecision>,
        Option<&NumberInputStep>,
        Has<InteractionDisabled>,
        Option<&ThemeContext>,
        Option<&NumberInputUnits>,
    )>,
    mut q_text_input: Query<(&mut BackgroundGradient, &mut DragState)>,
    mut q_scrubber: Query<&ComputedNode>,
    q_parent: Query<&ChildOf>,
    input_focus: Res<InputFocus>,
    theme: Res<UiTheme>,
    units_registry: Res<UnitsRegistry>,
    mut commands: Commands,
) {
    if let Ok(&ChildOf(text_id)) = q_parent.get(drag_start.event_target())
        && let Ok(&ChildOf(root_id)) = q_parent.get(text_id)
        && let Ok((input_value, soft_limit, precision, step, disabled, theme_context, units)) =
            q_root.get(root_id)
        && let Ok((mut gradient, mut drag)) = q_text_input.get_mut(text_id)
        && !disabled
        && let Ok(node) = q_scrubber.get_mut(drag_start.event_target())
        && drag.mode == EditMode::Scrubbing
    {
        let slider_size = (node.size().x * node.inverse_scale_factor).max(1.0) as f64;
        drag_start.propagate(false);
        drag.base_value = *input_value;
        capture_map.capture(
            drag_start.pointer.id,
            drag_start.event_target(),
            drag_start.hit.clone(),
        );
        drag.max_distance = 0.0;
        drag.value_offset = 0.0f64;
        (drag.drag_speed, drag.drag_precision) = drag_speed_and_precision(
            units_registry.resolve(units),
            *input_value,
            soft_limit,
            precision,
            step,
            slider_size,
        );

        set_slidebar_styles(
            text_id,
            &theme,
            theme_context.map(|tc| tc.0).unwrap_or(SurfaceLevel::Base),
            disabled,
            true,
            false,
            input_focus.get() == Some(text_id),
            &mut gradient,
            &mut commands,
        );
    }
}

fn scrubber_on_drag(
    mut drag: On<PointerDrag>,
    q_root: Query<(
        Option<&SoftLimit>,
        Option<&HardLimit>,
        Option<&NumberInputPrecision>,
        Option<&NumberInputStep>,
        Has<NumberInputSnapToStep>,
        Has<InteractionDisabled>,
        Option<&NumberInputWrap>,
        Option<&NumberInputUnits>,
    )>,
    mut q_text_input: Query<&mut DragState>,
    mut q_scrubber: Query<&UiGlobalTransform>,
    q_parent: Query<&ChildOf>,
    mut commands: Commands,
    ui_scale: Res<UiScale>,
    keys: Res<ButtonInput<Key>>,
    units_registry: Res<UnitsRegistry>,
) {
    if let Ok(&ChildOf(text_id)) = q_parent.get(drag.event_target())
        && let Ok(&ChildOf(root_id)) = q_parent.get(text_id)
        && let Ok((soft_limit, hard_limit, precision, step, snap_to_step, disabled, wrap, units)) =
            q_root.get(root_id)
        && let Ok(mut drag_state) = q_text_input.get_mut(text_id)
        && let Ok(transform) = q_scrubber.get_mut(drag.entity)
        && drag_state.mode == EditMode::Scrubbing
    {
        drag_state.max_distance = drag_state.max_distance.max(drag.distance.length());
        drag.propagate(false);
        if !disabled && drag_state.max_distance > DRAG_THRESHOLD_DISTANCE {
            let drag_delta = transform.transform_vector2(drag.delta / ui_scale.0).x;
            let mut delta = drag_delta as f64 * drag_state.drag_speed;
            if keys.pressed(Key::Shift) {
                delta *= 0.1;
                if drag_state.drag_precision.is_some() {
                    drag_state.drag_precision =
                        Some(precision_for_drag_speed(drag_state.drag_speed * 0.1));
                }
            }
            drag_state.value_offset += delta;
            emit_drag_value_change(
                &mut commands,
                root_id,
                units_registry.resolve(units),
                soft_limit,
                hard_limit,
                precision,
                step,
                snap_to_step,
                wrap,
                &mut drag_state,
                false,
            );
        }
    }
}

fn scrubber_on_drag_end(
    mut drag_end: On<PointerDragEnd>,
    mut capture_map: ResMut<PointerCaptureMap>,
    q_root: Query<(
        Option<&SoftLimit>,
        Option<&HardLimit>,
        Option<&NumberInputPrecision>,
        Option<&NumberInputStep>,
        Has<NumberInputSnapToStep>,
        Has<InteractionDisabled>,
        Option<&NumberInputWrap>,
        Option<&ThemeContext>,
        Option<&NumberInputUnits>,
    )>,
    mut q_text_input: Query<(&Hovered, &mut BackgroundGradient, &mut DragState)>,
    q_parent: Query<&ChildOf>,
    mut commands: Commands,
    theme: Res<UiTheme>,
    units_registry: Res<UnitsRegistry>,
) {
    if let Ok(&ChildOf(text_id)) = q_parent.get(drag_end.event_target())
        && let Ok(&ChildOf(root_id)) = q_parent.get(text_id)
        && let Ok((
            soft_limit,
            hard_limit,
            precision,
            step,
            snap_to_step,
            disabled,
            wrap,
            theme_context,
            units,
        )) = q_root.get(root_id)
        && let Ok((&Hovered(hovered), mut gradient, mut drag_state)) = q_text_input.get_mut(text_id)
        && drag_state.mode == EditMode::Scrubbing
    {
        drag_end.propagate(false);
        if !disabled {
            emit_drag_value_change(
                &mut commands,
                root_id,
                units_registry.resolve(units),
                soft_limit,
                hard_limit,
                precision,
                step,
                snap_to_step,
                wrap,
                &mut drag_state,
                true,
            );
        }
        set_slidebar_styles(
            text_id,
            &theme,
            theme_context.map(|tc| tc.0).unwrap_or(SurfaceLevel::Base),
            disabled,
            false,
            hovered,
            false,
            &mut gradient,
            &mut commands,
        );
        capture_map.release(drag_end.pointer.id);
    }
}

fn scrubber_on_drag_cancel(
    mut drag_cancel: On<PointerCancel>,
    q_parent: Query<&ChildOf>,
    mut q_text_input: Query<(
        &Hovered,
        &mut BackgroundGradient,
        &mut DragState,
        Option<&ThemeContext>,
    )>,
    theme: Res<UiTheme>,
    input_focus: Res<InputFocus>,
    mut commands: Commands,
) {
    if let Ok(&ChildOf(text_id)) = q_parent.get(drag_cancel.event_target())
        && let Ok((&Hovered(hovered), mut gradient, mut drag_state, theme_context)) =
            q_text_input.get_mut(text_id)
    {
        set_slidebar_styles(
            text_id,
            &theme,
            theme_context.map(|tc| tc.0).unwrap_or(SurfaceLevel::Base),
            false,
            false,
            hovered,
            input_focus.get() == Some(text_id),
            &mut gradient,
            &mut commands,
        );
        drag_cancel.propagate(false);
        drag_state.mode = EditMode::Idle;
    }
}

fn update_slider_pos(
    input_value: &NumericValue,
    limit: Option<&SoftLimit>,
    gradient: &mut BackgroundGradient,
) {
    if let [Gradient::Linear(linear_gradient)] = &mut gradient.0[..] {
        let percent_value = if let Some(SoftLimit(range)) = limit {
            (range.thumb_position(*input_value) * 100.0).clamp(0.0, 100.0)
        } else {
            // If there's no soft limit, then don't show the slide bar.
            0.0
        };
        linear_gradient.stops[1].point = percent(percent_value);
        linear_gradient.stops[2].point = percent(percent_value);
    }
}

fn set_slidebar_styles(
    slidebar_id: Entity,
    theme: &UiTheme,
    context: SurfaceLevel,
    disabled: bool,
    pressed: bool,
    hovered: bool,
    focused: bool,
    gradient: &mut BackgroundGradient,
    commands: &mut Commands,
) {
    let bar_color = theme.context_color(
        &if disabled {
            tokens::SLIDER_BAR_DISABLED
        } else if pressed {
            tokens::SLIDER_BAR_PRESSED
        } else if hovered {
            tokens::SLIDER_BAR_HOVER
        } else {
            tokens::SLIDER_BAR
        },
        context,
    );

    let bg_color = theme.context_color(
        &if focused {
            tokens::TEXT_INPUT_BG
        } else if disabled {
            tokens::SLIDER_BG_DISABLED
        } else if pressed {
            tokens::SLIDER_BG_PRESSED
        } else if hovered {
            tokens::SLIDER_BG_HOVER
        } else {
            tokens::SLIDER_BG
        },
        context,
    );

    let font_color_token = match disabled {
        true => tokens::TEXT_INPUT_TEXT_DISABLED,
        false => tokens::TEXT_INPUT_TEXT,
    };

    let cursor_shape = match disabled {
        true => bevy_window::SystemCursorIcon::NotAllowed,
        false => bevy_window::SystemCursorIcon::ColResize,
    };

    if let [Gradient::Linear(linear_gradient)] = &mut gradient.0[..] {
        linear_gradient.stops[0].color = bar_color;
        linear_gradient.stops[1].color = bar_color;
        linear_gradient.stops[2].color = bg_color;
        linear_gradient.stops[3].color = bg_color;
    }

    // Change cursor shape and text color
    commands
        .entity(slidebar_id)
        .try_insert(EntityCursor::System(cursor_shape))
        .try_insert(ThemeTextColor(font_color_token.clone()))
        // Also pass the color down to the interior label.
        .try_insert(InheritableThemeTextColor(font_color_token));
}

fn emit_drag_value_change(
    commands: &mut Commands,
    source: Entity,
    units: &dyn UnitsFormat,
    soft_limit: Option<&SoftLimit>,
    hard_limit: Option<&HardLimit>,
    precision: Option<&NumberInputPrecision>,
    step: Option<&NumberInputStep>,
    snap_to_step: bool,
    wrap: Option<&NumberInputWrap>,
    drag_state: &mut DragState,
    is_final: bool,
) {
    let value = drag_value_with_limits(
        units,
        soft_limit,
        hard_limit,
        precision,
        step,
        snap_to_step,
        wrap,
        drag_state,
    );

    trigger_value_change(commands, value, source, is_final);
}

/// The drag speed in display units per pixel, chosen from the components present, and the
/// precision to round dragged values to when the speed is guessed from the value's magnitude.
fn drag_speed_and_precision(
    units: &dyn UnitsFormat,
    value: NumericValue,
    soft_limit: Option<&SoftLimit>,
    precision: Option<&NumberInputPrecision>,
    step: Option<&NumberInputStep>,
    slider_size: f64,
) -> (f64, Option<NumberInputPrecision>) {
    if let Some(SoftLimit(nrange)) = soft_limit {
        let (start, end) = match nrange {
            NumericRange::F32(range) => (*range.start() as f64, *range.end() as f64),
            NumericRange::F64(range) => (*range.start(), *range.end()),
            NumericRange::I32(range) => (*range.start() as f64, *range.end() as f64),
            NumericRange::I64(range) => (*range.start() as f64, *range.end() as f64),
        };
        let speed =
            (units.canonical_to_display(end) - units.canonical_to_display(start)) / slider_size;
        (speed, None)
    } else if let Some(NumberInputStep(step)) = step {
        (*step / PIXELS_PER_STEP, None)
    } else if matches!(value.format(), NumericFormat::I32 | NumericFormat::I64) {
        // Treat integers as having a step size of 1
        (1.0 / PIXELS_PER_STEP, None)
    } else if let Some(prec) = precision {
        // Derive from precision
        (10.0_f64.powf(-(prec.0 as f64)), None)
    } else {
        // No clues present, so we'll have to guess. Use an adaptive algorithm based on
        // present value; this determines the nearest power of 10 to the current magnitude.
        let m = units.canonical_to_display(value.as_f64()).abs();
        let decade = if m >= 1.0 { m.log10().floor() } else { 0.0 };
        let speed = BASE_DRAG_SPEED * 10f64.powf(decade);
        (speed, Some(precision_for_drag_speed(speed)))
    }
}

/// The precision that resolves one pixel of movement at `drag_speed`, so a speed of 0.01 display
/// units per pixel rounds to 2 decimal places.
fn precision_for_drag_speed(drag_speed: f64) -> NumberInputPrecision {
    NumberInputPrecision(-drag_speed.log10().round() as i32)
}

/// Compute the final value of a drag: the [`dragged_value`] with the hard limit applied.
///
/// Dragging is normally confined to the [`SoftLimit`]. When the input wraps at a [`HardLimit`],
/// the soft limit is skipped so the value can wrap around instead of stopping at its ends.
fn drag_value_with_limits(
    units: &dyn UnitsFormat,
    soft_limit: Option<&SoftLimit>,
    hard_limit: Option<&HardLimit>,
    precision: Option<&NumberInputPrecision>,
    step: Option<&NumberInputStep>,
    snap_to_step: bool,
    wrap: Option<&NumberInputWrap>,
    drag_state: &DragState,
) -> NumericValue {
    let effective_soft_limit =
        if matches!(wrap, Some(NumberInputWrap::Wrap)) && hard_limit.is_some() {
            None
        } else {
            soft_limit
        };

    let precision = precision.copied().or(drag_state.drag_precision);
    let value = dragged_value(
        units,
        drag_state.base_value,
        drag_state.value_offset,
        effective_soft_limit,
        step,
        snap_to_step,
        precision.as_ref(),
    );
    // Hard limit is absolute and always applied last.
    apply_hard_limit(value, hard_limit, wrap)
}

/// Compute a scrubbed value from the value at drag start and an offset in display units, before
/// the hard limit is applied. The value snaps to `step` only when `snap_to_step` is true.
fn dragged_value(
    units: &dyn UnitsFormat,
    base: NumericValue,
    value_offset: f64,
    soft_limit: Option<&SoftLimit>,
    step: Option<&NumberInputStep>,
    snap_to_step: bool,
    precision: Option<&NumberInputPrecision>,
) -> NumericValue {
    let mut display = units.canonical_to_display(base.as_f64()) + value_offset;
    if snap_to_step && let Some(step) = step {
        display = step.snap_f64(display);
    }
    if let Some(precision) = effective_precision(precision, step, snap_to_step) {
        display = precision.round_f64(display);
    }
    let mut value = NumericValue::from_f64(units.display_to_canonical(display), base.format());

    // Dragging is confined to the soft range; typing can still exceed it.
    if let Some(SoftLimit(range)) = soft_limit {
        value = range.clamp(value);
    }
    value
}

/// Compute the value after a chevron press, before the hard limit is applied.
///
/// With `snap_to_step`, the value moves to the adjacent multiple of the step, rounded to the
/// effective precision; otherwise it moves by one step. Targets that store as the current value
/// are skipped, and if none of the next 16 differ, the value is returned unchanged.
fn chevron_value(
    units: &dyn UnitsFormat,
    value: NumericValue,
    step: Option<&NumberInputStep>,
    snap_to_step: bool,
    precision: Option<&NumberInputPrecision>,
    is_increment: bool,
) -> NumericValue {
    let step = step.copied().unwrap_or_default();
    if !step.is_valid() {
        return value;
    }
    let display = units.canonical_to_display(value.as_f64());
    // Targets are `origin + n * step`: multiples of the step when snapping, offsets from the value
    // otherwise.
    let (origin, position, precision) = if snap_to_step {
        let precision = effective_precision(precision, Some(&step), true);
        (0.0, display / step.0, precision)
    } else {
        (display, 0.0, None)
    };
    // Values converted from canonical units, or computed in `f64`, can land a few ULPs short of a
    // multiple.
    let slop = (4.0 * f64::EPSILON * position.abs().max(1.0)).min(0.25);
    let (sign, mut steps) = if is_increment {
        (1.0, (position + slop).floor())
    } else {
        (-1.0, (position - slop).ceil())
    };
    for _ in 0..16 {
        steps += sign;
        let target = origin + steps * step.0;
        let target = precision.map_or(target, |precision| precision.round_f64(target));
        let next = NumericValue::from_f64(units.display_to_canonical(target), value.format());
        if next != value {
            return next;
        }
    }
    value
}

/// The precision used for rounding.
///
/// When snapping to the step, this is the explicit precision raised to the decimal places of the
/// step, so that rounding never moves a value off the step. Steps that are not short decimals, such
/// as 1/3, are not rounded at all.
fn effective_precision(
    precision: Option<&NumberInputPrecision>,
    step: Option<&NumberInputStep>,
    snap_to_step: bool,
) -> Option<NumberInputPrecision> {
    let Some(step) = step.filter(|step| snap_to_step && step.is_valid()) else {
        return precision.copied();
    };
    let step_precision = step.decimal_places().map(NumberInputPrecision);
    match (precision, step_precision) {
        (Some(precision), Some(step_precision)) if precision.0 >= step_precision.0 => {
            Some(*precision)
        }
        (Some(_), Some(step_precision)) => {
            warn_once!(
                "NumberInputPrecision is too coarse to show the NumberInputStep; rounding to the step instead"
            );
            Some(step_precision)
        }
        (_, step_precision) => step_precision,
    }
}

/// Clamp or wrap the value to the hard limit, if there is one.
fn apply_hard_limit(
    value: NumericValue,
    hard_limit: Option<&HardLimit>,
    wrap: Option<&NumberInputWrap>,
) -> NumericValue {
    match (wrap, hard_limit) {
        (Some(NumberInputWrap::Wrap), Some(HardLimit(range))) => range.wrap(value),
        (Some(NumberInputWrap::Wrap), None) => {
            warn_once!("NumberInputWrap::Wrap specified without a HardLimit; ignoring wrap");
            value
        }
        (_, Some(HardLimit(range))) => range.clamp(value),
        (_, None) => value,
    }
}

fn emit_value_change(
    text_value: String,
    format: NumericFormat,
    units: &'static dyn UnitsFormat,
    source: Entity,
    hard_limit: Option<&HardLimit>,
    wrap: Option<&NumberInputWrap>,
    commands: &mut Commands,
    is_final: bool,
) {
    let text_value = text_value.trim();
    if text_value.is_empty() {
        return;
    }

    let Ok(new_value) = parse_value(units, text_value, format) else {
        // TODO: should handle errors better than this
        warn!("number input parsing failed, invalid format");
        return;
    };

    let value = apply_hard_limit(new_value, hard_limit, wrap);

    trigger_value_change(commands, value, source, is_final);
}

/// Decompose the input value enum and trigger a [`ValueChange`] with the appropriate generic
/// parameter type based on the enum variant.
fn trigger_value_change(
    commands: &mut Commands,
    value: NumericValue,
    source: Entity,
    is_final: bool,
) {
    match value {
        NumericValue::F32(value) => commands.trigger(ValueChange {
            source,
            value,
            is_final,
        }),
        NumericValue::F64(value) => commands.trigger(ValueChange {
            source,
            value,
            is_final,
        }),
        NumericValue::I32(value) => commands.trigger(ValueChange {
            source,
            value,
            is_final,
        }),
        NumericValue::I64(value) => commands.trigger(ValueChange {
            source,
            value,
            is_final,
        }),
    }
}

/// Re-apply the slidebar gradient colors for every number input when the theme changes.
fn update_slidebar_styles_theme(
    q_children: Query<&Children>,
    q_number_input: Query<
        (Entity, Has<InteractionDisabled>, Option<&ThemeContext>),
        With<FeathersNumberInput>,
    >,
    // Without<FeathersSlider> to avoid ambiguity with FeathersSlider systems.
    mut q_text_input: Query<
        (&Hovered, &mut BackgroundGradient),
        (With<FeathersTextInput>, Without<FeathersSlider>),
    >,
    theme: Res<UiTheme>,
    input_focus: Res<InputFocus>,
    mut commands: Commands,
) {
    if !theme.is_changed() {
        return;
    }
    for (root_entity, is_disabled, theme_context) in q_number_input.iter() {
        let Some(text_entity) = q_children
            .iter_descendants(root_entity)
            .find(|e| q_text_input.contains(*e))
        else {
            continue;
        };
        if let Ok((&Hovered(hovered), mut gradient)) = q_text_input.get_mut(text_entity) {
            set_slidebar_styles(
                text_entity,
                &theme,
                theme_context.map(|tc| tc.0).unwrap_or(SurfaceLevel::Base),
                is_disabled,
                false,
                hovered,
                input_focus.get() == Some(text_entity),
                &mut gradient,
                &mut commands,
            );
        }
    }
}

/// Re-apply the slidebar gradient colors for every number input when the theme context changes.
fn update_slidebar_styles_context(
    q_children: Query<&Children>,
    q_number_input: Query<
        (Entity, Has<InteractionDisabled>, Option<&ThemeContext>),
        (With<FeathersNumberInput>, Changed<ThemeContext>),
    >,
    // Without<FeathersSlider> to avoid ambiguity with FeathersSlider systems.
    mut q_text_input: Query<
        (&Hovered, &mut BackgroundGradient),
        (With<FeathersTextInput>, Without<FeathersSlider>),
    >,
    theme: Res<UiTheme>,
    input_focus: Res<InputFocus>,
    mut commands: Commands,
) {
    for (root_entity, is_disabled, theme_context) in q_number_input.iter() {
        let Some(text_entity) = q_children
            .iter_descendants(root_entity)
            .find(|e| q_text_input.contains(*e))
        else {
            continue;
        };
        if let Ok((&Hovered(hovered), mut gradient)) = q_text_input.get_mut(text_entity) {
            set_slidebar_styles(
                text_entity,
                &theme,
                theme_context.map(|tc| tc.0).unwrap_or(SurfaceLevel::Base),
                is_disabled,
                false,
                hovered,
                input_focus.get() == Some(text_entity),
                &mut gradient,
                &mut commands,
            );
        }
    }
}

// Updates the visibility of the chevron buttons based on the hover state and value limits.
fn update_chevron_visibility(
    hover: On<Insert<Hovered>>,
    q_hovered: Query<&Hovered>,
    q_parent: Query<&ChildOf>,
    q_number_input: Query<
        (&NumericValue, Option<&HardLimit>, Has<SoftLimit>),
        With<FeathersNumberInput>,
    >,
    q_children: Query<&Children>,
    mut q_chevron: Query<
        (
            &mut Node,
            Has<NumberInputDecrement>,
            Has<NumberInputIncrement>,
        ),
        Or<(With<NumberInputDecrement>, With<NumberInputIncrement>)>,
    >,
) {
    let text_input = hover.entity;
    let Ok(hovered) = q_hovered.get(text_input) else {
        return;
    };
    let Ok(&ChildOf(root)) = q_parent.get(text_input) else {
        return;
    };
    let Ok((value, hard_limit, has_soft_limit)) = q_number_input.get(root) else {
        return;
    };
    let base_visible = hovered.0 && !has_soft_limit;

    let (is_at_min, is_at_max) = if let Some(HardLimit(range)) = hard_limit {
        (is_at_limit_min(value, range), is_at_limit_max(value, range))
    } else {
        (false, false)
    };

    for child in q_children.iter_descendants(text_input) {
        if let Ok((mut node, is_dec, is_inc)) = q_chevron.get_mut(child) {
            let disabled_by_limit = (is_at_min && is_dec) || (is_at_max && is_inc);
            node.display = if base_visible && !disabled_by_limit {
                Display::Flex
            } else {
                Display::None
            };
        }
    }
}

// Increments or decrements the value by the step size when an up or down arrow key is pressed.
fn number_input_on_arrow_keys(
    mut press: On<FocusedInput<KeyboardInput>>,
    keys: Res<ButtonInput<Key>>,
    q_parent: Query<&ChildOf>,
    q_number_input: Query<
        (
            &NumericValue,
            Option<&HardLimit>,
            Option<&NumberInputStep>,
            Has<NumberInputSnapToStep>,
            Option<&NumberInputPrecision>,
            Option<&NumberInputWrap>,
            Has<InteractionDisabled>,
            Option<&NumberInputUnits>,
        ),
        With<FeathersNumberInput>,
    >,
    q_text_input: Query<(&EditableText, &DragState, Option<&NumberInputDisplayText>)>,
    units_registry: Res<UnitsRegistry>,
    mut commands: Commands,
) {
    if !matches!(press.input.key_code, KeyCode::ArrowUp | KeyCode::ArrowDown)
        || !press.input.state.is_pressed()
    {
        return;
    }
    press.propagate(false);

    let text_id = press.event_target();
    let is_increment = press.input.key_code == KeyCode::ArrowUp;
    if let Ok(&ChildOf(root_id)) = q_parent.get(text_id)
        && let Ok((&value, hard_limit, step, snap_to_step, precision, wrap, disabled, units)) =
            q_number_input.get(root_id)
        && let Ok((editable_text, drag_state, fit)) = q_text_input.get(text_id)
        && !disabled
    {
        let units = units_registry.resolve(units);

        // If the number the user already entered is valid, use that.
        let text_value = editable_text.value().into_owned();
        let shortened = is_shortened_display(&text_value, drag_state, fit);
        let text_value = text_value.trim();
        if text_value.is_empty() {
            return;
        }

        let new_value = match parse_value(units, text_value, value.format()) {
            Ok(new_value) if !shortened => new_value,
            // Else, use the previous value.
            _ => value,
        };

        let multiplier = if keys.pressed(Key::Control) {
            100.0
        } else if keys.pressed(Key::Shift) {
            10.0
        } else if keys.pressed(Key::Alt) {
            0.1
        } else {
            1.0
        };

        let adjusted_step = NumberInputStep(step.copied().unwrap_or_default().0 * multiplier);

        let new_value = chevron_value(
            units,
            new_value,
            Some(&adjusted_step),
            snap_to_step,
            precision,
            is_increment,
        );
        let new_value = apply_hard_limit(new_value, hard_limit, wrap);
        if new_value == value {
            return;
        }
        trigger_value_change(&mut commands, new_value, root_id, true);
    }
}

// Increments or decrements the value by the step size when a chevron is pressed.
fn chevron_on_press(
    mut press: On<PointerPress>,
    q_chevron: Query<Has<NumberInputIncrement>>,
    q_parent: Query<&ChildOf>,
    q_number_input: Query<
        (
            &NumericValue,
            Option<&HardLimit>,
            Option<&NumberInputStep>,
            Has<NumberInputSnapToStep>,
            Option<&NumberInputPrecision>,
            Option<&NumberInputWrap>,
            Has<InteractionDisabled>,
            Option<&NumberInputUnits>,
        ),
        With<FeathersNumberInput>,
    >,
    units_registry: Res<UnitsRegistry>,
    mut commands: Commands,
) {
    // Don't let the press reach the text input or the scrubber.
    press.propagate(false);
    if press.button != PointerButton::Primary {
        return;
    }

    let chevron_id = press.event_target();
    if let Ok(is_increment) = q_chevron.get(chevron_id)
        && let Ok(&ChildOf(text_id)) = q_parent.get(chevron_id)
        && let Ok(&ChildOf(root_id)) = q_parent.get(text_id)
        && let Ok((&value, hard_limit, step, snap_to_step, precision, wrap, disabled, units)) =
            q_number_input.get(root_id)
        && !disabled
    {
        let units = units_registry.resolve(units);
        let value = chevron_value(units, value, step, snap_to_step, precision, is_increment);
        let value = apply_hard_limit(value, hard_limit, wrap);
        trigger_value_change(&mut commands, value, root_id, true);
    }
}

// Highlights a chevron while the pointer is over it.
fn chevron_on_hover(
    hover: On<Insert<Hovered>>,
    q_chevron: Query<&Hovered>,
    mut commands: Commands,
) {
    if let Ok(&Hovered(hovered)) = q_chevron.get(hover.entity) {
        commands
            .entity(hover.entity)
            .insert(ThemeBackgroundColor(if hovered {
                tokens::BUTTON_PLAIN_BG_HOVER
            } else {
                tokens::BUTTON_PLAIN_BG
            }));
    }
}

// Prevents clicking a chevron from focusing the text input.
fn chevron_on_acquire_focus(mut acquire_focus: On<AcquireFocus>) {
    acquire_focus.propagate(false);
}

// Checks if the value is at the minimum limit of the range.
fn is_at_limit_min(value: &NumericValue, range: &NumericRange) -> bool {
    match (range, value) {
        (NumericRange::F32(r), NumericValue::F32(v)) => v <= r.start(),
        (NumericRange::F64(r), NumericValue::F64(v)) => v <= r.start(),
        (NumericRange::I32(r), NumericValue::I32(v)) => v <= r.start(),
        (NumericRange::I64(r), NumericValue::I64(v)) => v <= r.start(),
        _ => false,
    }
}

// Checks if the value is at the maximum limit of the range.
fn is_at_limit_max(value: &NumericValue, range: &NumericRange) -> bool {
    match (range, value) {
        (NumericRange::F32(r), NumericValue::F32(v)) => v >= r.end(),
        (NumericRange::F64(r), NumericValue::F64(v)) => v >= r.end(),
        (NumericRange::I32(r), NumericValue::I32(v)) => v >= r.end(),
        (NumericRange::I64(r), NumericValue::I64(v)) => v >= r.end(),
        _ => false,
    }
}

/// Trait that represents numerical units such as meters, seconds, degrees, etc.
/// [`UnitsFormat`] objects are static constants; a reference to this object can be associated
/// with a number input widget to allow display and conversion of number values with units.
/// The units are not actually stored with the numeric quantity, and are only used for display
/// and editing.
///
/// A [`UnitsFormat`] must be added to the [`UnitsRegistry`] resource before it can be used.
/// Widgets reference the units indirectly by id, allowing them to be serialized.
///
/// There are two unit spaces: the *canonical* units that the value is stored in (and that
/// [`ValueChange`], [`SoftLimit`] and [`HardLimit`] use), and the *display* units that the user
/// sees and types. [`UnitsFormat::canonical_to_display`] and [`UnitsFormat::display_to_canonical`] map between
/// them; formatting and parsing deal only in display units. The number input applies
/// [`NumberInputPrecision`] and [`NumberInputStep`] in display units, so a precision of 1 on an
/// angle means tenths of a degree, not tenths of a radian.
pub trait UnitsFormat: Send + Sync {
    /// Unique id of this format, e.g. ``"length_meters"``. This will be stored in the
    /// [`NumberInputUnits`] component and used to locate this object in the units registry.
    ///
    ///  The naming convention is `<dimension>_<preferred_display_unit>`, so examples are
    /// `length_meters`, `time_seconds`, or `angle_degrees`.
    fn id(&self) -> &'static str;

    /// Convert a value in canonical units to display units. This conversion must be a monotonically
    /// increasing function: higher input values must lead to a higher return value. The default conversion function is the identity function, returning the input `value` directly.
    fn canonical_to_display(&self, value: f64) -> f64 {
        value
    }

    /// Convert a value in display units to canonical units. This is the inverse of
    /// [`UnitsFormat::canonical_to_display`].
    fn display_to_canonical(&self, display: f64) -> f64 {
        display
    }

    /// Format a value, already converted to display units, as a string. `fmt` is the format of
    /// the stored value, which tells how many digits are meaningful; see
    /// [`format_display_value`]. The `editing` parameter allows us to format the string
    /// differently when the user is editing than when displaying or scrubbing. This can be used,
    /// for example, to transform the unicode degree symbol, (°), which is hard to type, into
    /// something easier.
    fn format(&self, display: f64, fmt: NumericFormat, editing: bool) -> String;

    /// Parse the input text into a value in display units. If the text includes a units
    /// signifier for some other unit, convert the value into display units.
    fn parse(&self, text: &str) -> Result<f64, String>;
}

/// Formats a number that has been converted from canonical to display units, removing the
/// noise introduced by the conversion. For example, 0.01° stored as an `f32` radian converts
/// back to 0.0099999998°; this formats it as 0.01.
///
/// The number is rounded to the significant digits that the stored format can reliably hold
/// (6 for `f32`, 15 for the others), then printed in the shortest form, with an exponent when
/// the magnitude is outside `1e-6..1e15`.
pub fn format_display_value(display: f64, fmt: NumericFormat) -> String {
    format_number(match fmt {
        NumericFormat::F32 => NumericValue::F32(
            format!("{:.5e}", display)
                .parse::<f32>()
                .unwrap_or(display as f32),
        ),
        _ => NumericValue::F64(
            format!("{:.14e}", display)
                .parse::<f64>()
                .unwrap_or(display),
        ),
    })
}

/// Formats `value` in its shortest form. Floats whose magnitude is outside `1e-6..1e15` use
/// exponent notation, such as `3.4028235e38`, so that they stay short enough to read. Negative
/// zero is shown as `0`.
pub fn format_number(value: NumericValue) -> String {
    let magnitude = value.as_f64().abs();
    if magnitude == 0.0 {
        return "0".to_string();
    }
    if (1e-6..1e15).contains(&magnitude) {
        return value.to_string();
    }
    match value {
        NumericValue::F32(value) => format!("{value:e}"),
        NumericValue::F64(value) => format!("{value:e}"),
        _ => value.to_string(),
    }
}

/// Replace the field text with the non-editing form of `value`, scrolled to its start.
///
/// Edit mode shows a typeable stand-in (for example `20d` instead of `20°`).
/// Exiting edit mode has to put the display form back even when the number
/// itself did not change, because nothing else rewrites the text in that case.
fn write_display_text(
    editable_text: &mut EditableText,
    units: &dyn UnitsFormat,
    value: NumericValue,
) {
    let display = format_value(units, value, false);
    if editable_text.value() != display {
        editable_text.queue_edit(TextEdit::SelectAll);
        editable_text.queue_edit(TextEdit::Insert(display.into()));
    }
    editable_text.queue_edit(TextEdit::TextStart(false));
}

/// Converts a value to display units and formats it.
fn format_value(units: &dyn UnitsFormat, value: NumericValue, editing: bool) -> String {
    units.format(
        units.canonical_to_display(value.as_f64()),
        value.format(),
        editing,
    )
}

fn is_shortened_display(
    text: &str,
    drag_state: &DragState,
    fit: Option<&NumberInputDisplayText>,
) -> bool {
    drag_state.mode != EditMode::Editing && fit.is_some_and(|fit| fit.is_shortened(text))
}

fn fit_number_input_text(
    q_number_input: Query<
        (&NumericValue, Option<&HardLimit>, Option<&NumberInputUnits>),
        With<FeathersNumberInput>,
    >,
    mut q_text_input: Query<
        (
            Entity,
            &ChildOf,
            &mut EditableText,
            &DragState,
            &mut NumberInputDisplayText,
            Ref<TextFont>,
            Option<&TextReadWriteMode>,
        ),
        Or<(Changed<EditableText>, Changed<TextFont>)>,
    >,
    input_focus: Res<InputFocus>,
    units_registry: Res<UnitsRegistry>,
    mut font_cx: ResMut<FontCx>,
    mut layout_cx: ResMut<LayoutCx>,
) {
    for (text_id, &ChildOf(root), mut editable_text, drag_state, mut fit, text_font, rw_mode) in
        &mut q_text_input
    {
        let static_text = rw_mode == Some(&TextReadWriteMode::Static);
        if drag_state.mode == EditMode::Editing
            || (input_focus.get() == Some(text_id) && !static_text)
        {
            continue;
        }
        let Ok((&value, hard_limit, units)) = q_number_input.get(root) else {
            continue;
        };
        let Some(current) = text_after_pending_edits(&editable_text) else {
            continue;
        };
        let units = units_registry.resolve(units);
        let clamped = hard_limit.map_or(value, |limit| limit.0.clamp(value));
        let Some(full) = [clamped, value]
            .into_iter()
            .map(|value| format_value(units, value, false))
            .find(|full| current == *full || (fit.full == *full && fit.is_shortened(&current)))
        else {
            continue;
        };

        let width = editable_text.viewport.size.x;
        if fit.full != full || fit.width != width || text_font.is_changed() {
            let shown = if width > 0.0 {
                let mut editor = editable_text.editor.clone();
                editor.set_width(None);
                fit_number_text(&full, |text| {
                    editor.set_text(text);
                    let mut driver = editor.driver(&mut font_cx, &mut layout_cx);
                    driver.layout().full_width() <= width
                })
            } else {
                full.clone()
            };
            *fit = NumberInputDisplayText { full, width, shown };
        }

        if current != fit.shown {
            editable_text.queue_edit(TextEdit::SelectAll);
            editable_text.queue_edit(TextEdit::Insert(fit.shown.as_str().into()));
            editable_text.queue_edit(TextEdit::TextStart(false));
        }
    }
}

fn text_after_pending_edits(editable_text: &EditableText) -> Option<String> {
    match editable_text.pending_edits.as_slice() {
        [] | [TextEdit::TextStart(_)] => Some(editable_text.value().into_owned()),
        [.., TextEdit::SelectAll, TextEdit::Insert(text)]
        | [.., TextEdit::SelectAll, TextEdit::Insert(text), TextEdit::TextStart(_)] => {
            Some(text.to_string())
        }
        _ => None,
    }
}

fn fit_number_text(full: &str, mut fits: impl FnMut(&str) -> bool) -> String {
    if fits(full) {
        return full.to_string();
    }
    let (number, suffix) = split_leading_number(full);
    let mut shortest: Option<String> = None;
    for rounded in rounded_numbers(number) {
        let text = format!("{}{suffix}", trim_fraction_zeros(&rounded));
        if fits(&text) {
            return text;
        }
        if shortest
            .as_ref()
            .is_none_or(|shortest| text.chars().count() < shortest.chars().count())
        {
            shortest = Some(text);
        }
    }
    shortest.unwrap_or_else(|| full.to_string())
}

fn split_leading_number(text: &str) -> (&str, &str) {
    let bytes = text.as_bytes();
    let digits = |from: usize| {
        bytes
            .get(from..)
            .unwrap_or_default()
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };
    let mut end = usize::from(matches!(bytes.first(), Some(b'-' | b'+')));
    let mut mantissa_digits = digits(end);
    end += mantissa_digits;
    if bytes.get(end) == Some(&b'.') {
        let fraction_digits = digits(end + 1);
        mantissa_digits += fraction_digits;
        end += 1 + fraction_digits;
    }
    if mantissa_digits == 0 {
        return ("", text);
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'-' | b'+')));
        let exponent_digits = digits(end + 1 + sign);
        if exponent_digits > 0 {
            end += 1 + sign + exponent_digits;
        }
    }
    text.split_at(end)
}

fn trim_fraction_zeros(number: &str) -> String {
    let (mantissa, exponent) = match number.find(['e', 'E']) {
        Some(at) => number.split_at(at),
        None => (number, ""),
    };
    if !mantissa.contains('.') {
        return number.to_string();
    }
    let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
    format!("{mantissa}{exponent}")
}

fn rounded_numbers(number: &str) -> Vec<String> {
    let mantissa = number.split(['e', 'E']).next().unwrap_or_default();
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let significant = digits.trim_start_matches('0').trim_end_matches('0').len();
    let has_exponent = mantissa.len() != number.len();

    let mut forms = Vec::new();
    if !has_exponent
        && !number.contains('.')
        && let Ok(integer) = number.parse::<i128>()
    {
        for digits in (1..=significant).rev() {
            forms.push(format!("{:.*e}", digits - 1, integer));
        }
    } else if let Ok(value) = number.parse::<f64>() {
        for digits in (1..=significant.min(17)).rev() {
            let exponent_form = format!("{:.*e}", digits - 1, value);
            let exponent = exponent_form
                .split_once('e')
                .and_then(|(_, exponent)| exponent.parse::<i32>().ok());
            if !has_exponent
                && let Some(exponent) = exponent
                && let Ok(decimals) = usize::try_from(digits as i32 - 1 - exponent)
            {
                forms.push(format!("{:.*}", decimals, value));
            }
            forms.push(exponent_form);
        }
    }
    forms
}

/// Parses text in display units and converts it to a canonical value of the given format.
fn parse_value(
    units: &dyn UnitsFormat,
    text: &str,
    fmt: NumericFormat,
) -> Result<NumericValue, String> {
    let display = units.parse(text)?;
    Ok(NumericValue::from_f64(
        units.display_to_canonical(display),
        fmt,
    ))
}

/// Parses a plain number, with no units suffix.
fn parse_number(text: &str) -> Result<f64, String> {
    text.trim()
        .parse::<f64>()
        .map_err(|_| format!("Could not parse '{}' as a number", text))
}

/// A [`UnitsFormat`] meaning "no units", which is the default units. This just does straight-up
/// number parsing and formatting with no suffix.
pub struct Dimensionless;

impl UnitsFormat for Dimensionless {
    fn id(&self) -> &'static str {
        "none"
    }

    fn format(&self, display: f64, fmt: NumericFormat, _editing: bool) -> String {
        // No conversion, so the value is exact; format it at its native precision.
        format_number(NumericValue::from_f64(display, fmt))
    }

    fn parse(&self, text: &str) -> Result<f64, String> {
        parse_number(text)
    }
}

/// Contains the definition of a "standard metrical unit". The [`StandardUnitKind`] struct maintains
/// a table of these items.
pub struct StandardUnitItem {
    /// e.g. ["km"], or ["cm"], first entry is canonical
    pub suffixes: &'static [&'static str],
    /// multiply a value in this unit to get the base unit (meters, radians, kg...)
    pub scale: f64,
}

/// A trait that provides an implementation of standard metrical units like meters or seconds.
///  The purpose of this struct is to provide an easy and convenient implementation of the
/// [`UnitsFormat`] trait. Whereas [`UnitsFormat`] allows arbitrary transformations between the
/// canonical units and the display units (including advanced use cases like log-scale conversion),
/// the [`StandardUnitKind`] just maintains a fixed, flat table of units, with an associated scale
/// factor for each one.
pub trait StandardUnitKind: Send + Sync {
    /// Lookup key for this unit type. The naming convention is `<dimension>_<preferred_display_unit>`,
    /// so examples are `length_meters`, `time_seconds`, or `angle_degrees`.
    ///
    /// This lookup key gets stored in the [`NumberInputUnits`] component.
    const ID: &'static str;

    /// Returns a reference to the table of units. Each entry in the table represents a single
    /// unit. For each unit, there's a scaling factor and a list of possible suffixes.
    fn units(&self) -> &'static [StandardUnitItem];

    /// Identifies the index of the table entry representing the canonical unit. This is the unit
    /// that is used for the value's internal representation, which is contained in the
    /// [`ValueChange`] event. For example, the canonical unit of [`LengthMeters`] is meters,
    /// suffix "m", which is table index 0.
    fn canonical_index(&self) -> usize {
        0
    }

    /// Returns the table index of the preferred display unit (as an index in the units table).
    /// Most of the time this will be the same as the canonical unit; however in some cases
    /// (such as angles), an alternate unit may be more user-friendly (e.g. degrees instead of
    /// radians).
    ///
    /// For example, the display unit for [`AngleDegrees`] is degrees, even though the canonical
    /// unit is radians.
    fn display_index(&self) -> usize {
        self.canonical_index()
    }

    /// Returns the table index of the preferred editing unit (as an index in the units table).
    /// Most of the time this will be the same as the canonical unit, or the display unit;
    /// however, in cases where the display unit is hard to type (like ° or μs), this lets us
    /// choose a different suffix.
    fn editing_index(&self) -> usize {
        self.display_index()
    }
}

/// Blanket impl of [`UnitsFormat`] for [`StandardUnitKind`]
impl<S: StandardUnitKind> UnitsFormat for S {
    fn id(&self) -> &'static str {
        Self::ID
    }

    fn canonical_to_display(&self, value: f64) -> f64 {
        let units_table = self.units();
        value * units_table[self.canonical_index()].scale / units_table[self.display_index()].scale
    }

    fn display_to_canonical(&self, display: f64) -> f64 {
        let units_table = self.units();
        display * units_table[self.display_index()].scale
            / units_table[self.canonical_index()].scale
    }

    fn format(&self, display: f64, fmt: NumericFormat, editing: bool) -> String {
        let units_table = self.units();
        let display_unit = &units_table[self.display_index()];
        let shown_unit = &units_table[if editing {
            self.editing_index()
        } else {
            self.display_index()
        }];

        // The editing unit is normally just a different spelling of the display unit, but
        // rescale in case it isn't.
        let shown = display * display_unit.scale / shown_unit.scale;
        let digits = if display_unit.scale == units_table[self.canonical_index()].scale
            && shown_unit.scale == display_unit.scale
        {
            // No conversion, so the value is exact.
            format_number(NumericValue::from_f64(shown, fmt))
        } else {
            format_display_value(shown, fmt)
        };

        // Append the display suffix
        format!("{}{}", digits, shown_unit.suffixes[0])
    }

    fn parse(&self, text: &str) -> Result<f64, String> {
        // Parse the input string, isolate the units token, find matching unit in table.
        // This will eventually be a parser to support complex exprs.
        let trimmed = text.trim();

        // Find where the numeric part ends (after the last digit, decimal point, or exponent)
        let mut magnitude_end = 0;
        let mut has_dot = false;
        let mut has_exp = false;

        // TODO: replace with a better parser, once we settle on a standard parser for Bevy.
        for (i, c) in trimmed.chars().enumerate() {
            match c {
                '0'..='9' | '+' | '-' => {
                    magnitude_end = i + 1;
                }
                '.' if !has_dot && !has_exp => {
                    has_dot = true;
                    magnitude_end = i + 1;
                }
                'e' | 'E' if !has_exp => {
                    has_exp = true;
                    magnitude_end = i + 1;
                }
                ' ' | '\t' => {
                    // Allow whitespace, but don't extend magnitude_end
                }
                _ => {
                    // First non-numeric character found
                    break;
                }
            }
        }

        let magnitude_str = trimmed[..magnitude_end].trim();
        let suffix_str = trimmed[magnitude_end..].trim();

        // Parse the magnitude
        let magnitude = parse_number(magnitude_str)?;

        // Find matching unit suffix
        let units_table = self.units();
        let display_unit = &units_table[self.display_index()];

        let typed_unit = if suffix_str.is_empty() {
            // If no suffix provided, use the default display unit
            display_unit
        } else {
            // Search for matching suffix in any unit
            units_table
                .iter()
                .find(|unit| unit.suffixes.contains(&suffix_str))
                .ok_or_else(|| format!("Unknown unit suffix: '{}'", suffix_str))?
        };

        // Convert from the typed units to display units.
        Ok(magnitude * typed_unit.scale / display_unit.scale)
    }
}

/// Unit representing length, where the preferred unit is meters.
pub struct LengthMeters;

impl StandardUnitKind for LengthMeters {
    const ID: &'static str = "length_meters";

    fn units(&self) -> &'static [StandardUnitItem] {
        &[
            // Metric
            StandardUnitItem {
                suffixes: &["m"],
                scale: 1.0,
            },
            StandardUnitItem {
                suffixes: &["km"],
                scale: 1000.0,
            },
            StandardUnitItem {
                suffixes: &["cm"],
                scale: 0.01,
            },
            StandardUnitItem {
                suffixes: &["mm"],
                scale: 0.001,
            },
            // Imperial
            StandardUnitItem {
                suffixes: &["ft"],
                scale: 0.3048,
            },
            StandardUnitItem {
                suffixes: &["in"],
                scale: 0.0254,
            },
            StandardUnitItem {
                suffixes: &["mi"],
                scale: 1609.34,
            },
        ]
    }
}

/// Unit representing time, where the preferred unit is seconds.
pub struct TimeSeconds;

impl StandardUnitKind for TimeSeconds {
    const ID: &'static str = "time_seconds";

    fn units(&self) -> &'static [StandardUnitItem] {
        &[
            StandardUnitItem {
                suffixes: &["s"],
                scale: 1.0,
            },
            StandardUnitItem {
                suffixes: &["ks"],
                scale: 1000.0,
            },
            StandardUnitItem {
                suffixes: &["cs"],
                scale: 0.01,
            },
            StandardUnitItem {
                suffixes: &["ms"],
                scale: 0.001,
            },
        ]
    }
}

/// Unit representing an angle. Internally this is represented as radians, but the preferred
/// display format is degrees. This will display the degree symbol (°) except when in editing
/// mode, in which case it will use the suffix "d" which is easier to type.
pub struct AngleDegrees;

impl StandardUnitKind for AngleDegrees {
    const ID: &'static str = "angle_degrees";

    fn units(&self) -> &'static [StandardUnitItem] {
        &[
            StandardUnitItem {
                suffixes: &["rad"],
                scale: 1.0,
            },
            StandardUnitItem {
                suffixes: &["°"],
                scale: std::f64::consts::PI / 180.0f64,
            },
            StandardUnitItem {
                suffixes: &["d", "deg"],
                scale: std::f64::consts::PI / 180.0f64,
            },
        ]
    }

    /// Override display to show degrees, not radians
    fn display_index(&self) -> usize {
        1
    }

    /// When editing, show "d" rather than degree symbol.
    fn editing_index(&self) -> usize {
        2
    }
}

/// Unit representing a fraction, displayed as a percentage: 0.4 shows as 40%. Typed text is read
/// as a percentage, with or without the sign.
pub struct RatioPercent;

impl StandardUnitKind for RatioPercent {
    const ID: &'static str = "ratio_percent";

    fn units(&self) -> &'static [StandardUnitItem] {
        &[
            // The stored ratio; no suffix, since nobody types one.
            StandardUnitItem {
                suffixes: &[],
                scale: 1.0,
            },
            StandardUnitItem {
                suffixes: &["%"],
                scale: 0.01,
            },
        ]
    }

    /// Display as a percentage, not a ratio.
    fn display_index(&self) -> usize {
        1
    }
}

/// Resource which contains registry of various units, which allows unit definitions to be serialized
/// and references in the editor.
#[derive(Resource, Default)]
pub struct UnitsRegistry(HashMap<&'static str, &'static dyn UnitsFormat>);

impl UnitsRegistry {
    /// Register a new [`UnitsFormat`].
    pub fn insert(&mut self, unit_format: &'static dyn UnitsFormat) -> &mut Self {
        self.0.insert(unit_format.id(), unit_format);
        self
    }

    /// Look up a [`UnitsFormat`] by name, defaulting to [`Dimensionless`] if it cannot be found,
    /// or if the name is not present.
    pub fn resolve(&self, units: Option<&NumberInputUnits>) -> &'static dyn UnitsFormat {
        match units {
            None => &Dimensionless,
            Some(NumberInputUnits(name)) => {
                self.0.get(name.as_str()).copied().unwrap_or_else(|| {
                    warn_once!(
                        "Unit format '{}' not found in registry, using Dimensionless",
                        name
                    );
                    &Dimensionless
                })
            }
        }
    }
}

/// Plugin which keeps number-input slidebar colors in sync with the theme.
pub struct NumberInputPlugin;

impl Plugin for NumberInputPlugin {
    fn build(&self, app: &mut bevy_app::App) {
        app.register_type::<ValueChange<f32>>()
            .register_type::<ValueChange<f64>>()
            .register_type::<ValueChange<i32>>()
            .register_type::<ValueChange<i64>>();

        let mut registry = UnitsRegistry::default();
        registry.insert(&Dimensionless);
        registry.insert(&LengthMeters);
        registry.insert(&TimeSeconds);
        registry.insert(&AngleDegrees);
        registry.insert(&RatioPercent);
        app.insert_resource(registry);

        app.add_systems(
            PreUpdate,
            (update_slidebar_styles_context, update_slidebar_styles_theme)
                .chain()
                .in_set(PickingSystems::Last)
                // After Dispatch systems so that these systems use the most updated `InputFocus`.
                .after(InputFocusSystems::Dispatch),
        );
        app.add_systems(
            PostUpdate,
            fit_number_input_text
                .after(bevy_ui::widget::sync_editable_text_viewports)
                .before(EditableTextSystems),
        );
    }
}

#[cfg(test)]
mod tests {
    use bevy_input::timestamp::InputTimestamp;

    use super::*;
    use bevy_app::App;
    use bevy_ecs::world::World;
    use bevy_input_focus::FocusCause;

    #[test]
    fn test_length_meters_format() {
        let length = LengthMeters;
        let value = NumericValue::F64(100.0);
        let formatted = format_value(&length, value, false);
        assert_eq!(formatted, "100m");
    }

    #[test]
    fn test_length_meters_parse() {
        let length = LengthMeters;
        let result = parse_value(&length, "100m", NumericFormat::F64);
        match result.unwrap() {
            NumericValue::F64(val) => assert!((val - 100.0).abs() < 1e-6),
            _ => panic!("Expected F64 variant"),
        }
    }

    #[test]
    fn test_length_meters_convert_km_to_m() {
        let length = LengthMeters;
        let result = parse_value(&length, "1km", NumericFormat::F64);
        assert!(result.is_ok());
        match result.unwrap() {
            NumericValue::F64(val) => assert!((val - 1000.0).abs() < 1e-6),
            _ => panic!("Expected F64 variant"),
        }
    }

    #[test]
    fn test_length_meters_convert_mm_to_m() {
        let length = LengthMeters;
        let result = parse_value(&length, "1mm", NumericFormat::F64);
        match result.unwrap() {
            NumericValue::F64(val) => assert!((val - 0.001).abs() < 1e-6),
            _ => panic!("Expected F64 variant"),
        }
    }

    #[test]
    fn test_angle_degrees_format() {
        let angle = AngleDegrees;
        let value = NumericValue::F64(std::f64::consts::PI / 4.0); // 45 degrees in radians
        let formatted = format_value(&angle, value, false);
        assert_eq!(formatted, "45°");

        let formatted = format_value(&angle, value, true);
        assert_eq!(formatted, "45d");
    }

    #[test]
    fn test_angle_degrees_parse() {
        let angle = AngleDegrees;
        let result = parse_value(&angle, "45d", NumericFormat::F64);
        match result.unwrap() {
            NumericValue::F64(val) => assert!((val - std::f64::consts::PI / 4.0).abs() < 1e-6),
            _ => panic!("Expected F64 variant"),
        }
    }

    #[test]
    fn test_angle_degrees_convert_rad_to_deg() {
        let angle = AngleDegrees;
        let result = parse_value(&angle, "1rad", NumericFormat::F64);
        match result.unwrap() {
            NumericValue::F64(val) => assert!((val - 1.0).abs() < 1e-6),
            _ => panic!("Expected F64 variant"),
        }
    }

    #[test]
    fn test_angle_degrees_parse_deg_suffix() {
        let angle = AngleDegrees;
        let result = parse_value(&angle, "90deg", NumericFormat::F64);
        match result.unwrap() {
            NumericValue::F64(val) => assert!((val - std::f64::consts::PI / 2.0).abs() < 1e-6),
            _ => panic!("Expected F64 variant"),
        }
    }

    #[test]
    fn test_parse_negative_numbers() {
        let length = LengthMeters;
        let result = parse_value(&length, "-100", NumericFormat::F64);
        match result.unwrap() {
            NumericValue::F64(val) => assert!((val - (-100.0)).abs() < 1e-6),
            _ => panic!("Expected F64 variant"),
        }

        let result = parse_value(&length, "-50.5cm", NumericFormat::F64);
        match result.unwrap() {
            NumericValue::F64(val) => assert!((val - (-0.505)).abs() < 1e-6),
            _ => panic!("Expected F64 variant"),
        }
    }

    fn round(units: &dyn UnitsFormat, value: NumericValue, precision: i32) -> NumericValue {
        let precision = NumberInputPrecision(precision);
        dragged_value(units, value, 0.0, None, None, false, Some(&precision))
    }

    fn chevron(value: f64, step: f64, snap_to_step: bool, is_increment: bool) -> NumericValue {
        chevron_value(
            &Dimensionless,
            NumericValue::F64(value),
            Some(&NumberInputStep(step)),
            snap_to_step,
            None,
            is_increment,
        )
    }

    fn snap(units: &dyn UnitsFormat, value: NumericValue, step: f64) -> NumericValue {
        dragged_value(
            units,
            value,
            0.0,
            None,
            Some(&NumberInputStep(step)),
            true,
            None,
        )
    }

    fn format_name(format: NumericFormat) -> &'static str {
        match format {
            NumericFormat::F32 => "f32",
            NumericFormat::F64 => "f64",
            NumericFormat::I32 => "i32",
            NumericFormat::I64 => "i64",
        }
    }

    /// Assert that `value` sits on the multiple of `step` at `expected`, in display units.
    fn assert_on_multiple(
        units: &dyn UnitsFormat,
        value: NumericValue,
        step: f64,
        expected: f64,
        context: &str,
    ) {
        let multiples = units.canonical_to_display(value.as_f64()) / step;
        assert!(
            (multiples - expected).abs() < 0.25,
            "{context}: {multiples} multiples of {step}",
        );
    }

    /// Press a chevron `presses` times up from zero, then down past zero to `-presses`, checking
    /// that every press lands on the adjacent multiple.
    fn assert_chevron_walk(
        units: &dyn UnitsFormat,
        format: NumericFormat,
        step: f64,
        precision: Option<&NumberInputPrecision>,
        presses: i32,
    ) {
        let step_size = NumberInputStep(step);
        let mut value = NumericValue::from_f64(units.display_to_canonical(0.0), format);
        for index in 1..=presses {
            value = chevron_value(units, value, Some(&step_size), true, precision, true);
            assert_on_multiple(
                units,
                value,
                step,
                index as f64,
                &format!("{} incrementing in {}", units.id(), format_name(format)),
            );
        }
        for index in (-presses..presses).rev() {
            value = chevron_value(units, value, Some(&step_size), true, precision, false);
            assert_on_multiple(
                units,
                value,
                step,
                index as f64,
                &format!("{} decrementing in {}", units.id(), format_name(format)),
            );
        }
    }

    #[test]
    fn precision_rounds_in_display_units() {
        // 0.31 rad is about 17.761973°; precision 2 should round to hundredths of a degree.
        let rounded = round(&AngleDegrees, NumericValue::F32(0.31), 2);
        assert_eq!(format_value(&AngleDegrees, rounded, false), "17.76°");

        // Negative precision rounds integers to tens.
        let rounded = round(&Dimensionless, NumericValue::I32(1234), -1);
        assert_eq!(rounded, NumericValue::I32(1230));
    }

    #[test]
    fn converted_values_format_without_noise() {
        for hundredths in -36000..=36000 {
            let degrees = hundredths as f64 / 100.0;
            let value =
                parse_value(&AngleDegrees, &format!("{degrees}d"), NumericFormat::F32).unwrap();
            assert_eq!(
                format_value(&AngleDegrees, value, false),
                format!("{}°", degrees as f32)
            );
        }
    }

    #[test]
    fn ratio_percent_formats_and_parses() {
        for (ratio, shown) in [(0.3, "30%"), (0.07, "7%"), (0.955, "95.5%"), (1.0, "100%")] {
            let value = NumericValue::F32(ratio);
            assert_eq!(format_value(&RatioPercent, value, false), shown);
            for typed in [shown, shown.trim_end_matches('%'), &format!("{shown} ")] {
                let read = parse_value(&RatioPercent, typed, NumericFormat::F32);
                assert_eq!(read, Ok(value), "{typed:?}");
            }
        }

        // Precision 1 rounds to tenths of a percent.
        let rounded = round(&RatioPercent, NumericValue::F32(0.12345), 1);
        assert_eq!(format_value(&RatioPercent, rounded, false), "12.3%");
    }

    #[test]
    fn step_snaps_to_nearest_multiple() {
        assert_eq!(
            snap(&Dimensionless, NumericValue::F64(78.09567), 0.5),
            NumericValue::F64(78.0)
        );
        assert_eq!(
            snap(&Dimensionless, NumericValue::F64(78.3), 0.5),
            NumericValue::F64(78.5)
        );
        assert_eq!(
            snap(&Dimensionless, NumericValue::F64(-1.3), 0.5),
            NumericValue::F64(-1.5)
        );
        assert_eq!(
            snap(&Dimensionless, NumericValue::I32(7), 0.5),
            NumericValue::I32(7)
        );
    }

    #[test]
    fn step_snap_then_precision_removes_noise() {
        let snapped = snap(&Dimensionless, NumericValue::F64(0.138), 0.05);
        assert!((snapped.as_f64() - 0.15).abs() < 1e-12);
        let value = dragged_value(
            &Dimensionless,
            NumericValue::F64(0.138),
            0.0,
            None,
            Some(&NumberInputStep(0.05)),
            true,
            Some(&NumberInputPrecision(2)),
        );
        assert_eq!(value, NumericValue::F64(0.15));
    }

    #[test]
    fn step_snaps_in_display_units() {
        let snapped = snap(&AngleDegrees, NumericValue::F32(0.31), 5.0);
        assert_eq!(format_value(&AngleDegrees, snapped, false), "20°");

        let snapped = snap(&RatioPercent, NumericValue::F32(0.437), 10.0);
        assert_eq!(format_value(&RatioPercent, snapped, false), "40%");
    }

    #[test]
    fn drag_snaps_to_step_then_hard_limit() {
        let base = NumericValue::F64(78.0);
        let step = NumberInputStep(0.5);
        let precision = NumberInputPrecision(2);

        let value = dragged_value(
            &Dimensionless,
            base,
            0.09567,
            None,
            None,
            true,
            Some(&precision),
        );
        assert_eq!(value, NumericValue::F64(78.1));

        let value = dragged_value(&Dimensionless, base, 0.09567, None, Some(&step), true, None);
        assert_eq!(value, NumericValue::F64(78.0));

        let value = dragged_value(
            &Dimensionless,
            base,
            0.3,
            None,
            Some(&step),
            true,
            Some(&precision),
        );
        assert_eq!(value, NumericValue::F64(78.5));

        let hard_limit = HardLimit::f64(0.0..=78.3);
        assert_eq!(
            apply_hard_limit(value, Some(&hard_limit), None),
            NumericValue::F64(78.3)
        );
    }

    #[test]
    fn drag_snaps_integers_to_step() {
        let value = dragged_value(
            &Dimensionless,
            NumericValue::I32(10),
            13.4,
            None,
            Some(&NumberInputStep(5.0)),
            true,
            None,
        );
        assert_eq!(value, NumericValue::I32(25));
    }

    #[test]
    fn drag_without_snap_marker_only_rounds() {
        let base = NumericValue::F64(78.0);
        let step = NumberInputStep(0.5);
        let precision = NumberInputPrecision(2);

        let value = dragged_value(
            &Dimensionless,
            base,
            0.3,
            None,
            Some(&step),
            false,
            Some(&precision),
        );
        assert_eq!(value, NumericValue::F64(78.3));

        let value = dragged_value(
            &Dimensionless,
            NumericValue::I32(10),
            13.4,
            None,
            Some(&NumberInputStep(5.0)),
            false,
            None,
        );
        assert_eq!(value, NumericValue::I32(23));
    }

    #[test]
    fn invalid_step_leaves_value_unchanged() {
        for step in [0.0, -1.0, f64::NAN] {
            let value = NumericValue::F64(1.2345);
            assert_eq!(snap(&Dimensionless, value, step), value);
        }
    }

    #[test]
    fn drag_snaps_within_soft_limit() {
        let soft_limit = SoftLimit::f64(0.0..=78.2);
        let value = dragged_value(
            &Dimensionless,
            NumericValue::F64(78.0),
            0.3,
            Some(&soft_limit),
            Some(&NumberInputStep(0.5)),
            true,
            None,
        );
        assert_eq!(value, NumericValue::F64(78.2));
    }

    #[test]
    fn drag_wraps_past_soft_limit() {
        let soft_limit = SoftLimit::f64(0.0..=360.0);
        let hard_limit = HardLimit::f64(0.0..=360.0);
        let drag_state = DragState {
            base_value: NumericValue::F64(350.0),
            value_offset: 20.0,
            ..Default::default()
        };

        let value = drag_value_with_limits(
            &Dimensionless,
            Some(&soft_limit),
            Some(&hard_limit),
            None,
            None,
            false,
            Some(&NumberInputWrap::Wrap),
            &drag_state,
        );
        assert_eq!(value, NumericValue::F64(10.0));
    }

    #[test]
    fn drag_wrap_without_hard_limit_keeps_soft_limit() {
        let soft_limit = SoftLimit::f64(0.0..=360.0);
        let drag_state = DragState {
            base_value: NumericValue::F64(350.0),
            value_offset: 20.0,
            ..Default::default()
        };

        let value = drag_value_with_limits(
            &Dimensionless,
            Some(&soft_limit),
            None,
            None,
            None,
            false,
            Some(&NumberInputWrap::Wrap),
            &drag_state,
        );
        assert_eq!(value, NumericValue::F64(360.0));
    }

    fn adaptive_drag(
        units: &dyn UnitsFormat,
        base: NumericValue,
        pixels: f64,
        fine: bool,
    ) -> NumericValue {
        let (speed, precision) = drag_speed_and_precision(units, base, None, None, None, 100.0);
        let (speed, precision) = if fine {
            (speed * 0.1, Some(precision_for_drag_speed(speed * 0.1)))
        } else {
            (speed, precision)
        };
        let drag_state = DragState {
            base_value: base,
            value_offset: pixels * speed,
            drag_precision: precision,
            ..Default::default()
        };
        drag_value_with_limits(units, None, None, None, None, false, None, &drag_state)
    }

    #[test]
    fn drag_speed_is_independent_of_step_size() {
        for (step, expected) in [(0.05, 0.005), (1.0, 0.1), (20.0, 2.0)] {
            let (speed, precision) = drag_speed_and_precision(
                &Dimensionless,
                NumericValue::F64(0.0),
                None,
                None,
                Some(&NumberInputStep(step)),
                100.0,
            );
            assert!((speed - expected).abs() < 1e-12);
            assert!(precision.is_none());
        }
    }

    #[test]
    fn integer_inputs_drag_one_unit_per_step_of_pixels() {
        for value in [NumericValue::I32(0), NumericValue::I64(0)] {
            let (speed, _) =
                drag_speed_and_precision(&Dimensionless, value, None, None, None, 100.0);
            assert!((speed - 1.0 / PIXELS_PER_STEP).abs() < 1e-12);
        }
    }

    #[test]
    fn adaptive_drag_rounds_small_values_to_hundredths() {
        let value = adaptive_drag(&Dimensionless, NumericValue::F32(1.2), 17.291667, false);
        assert_eq!(value, NumericValue::F32(1.37));

        let value = adaptive_drag(&Dimensionless, NumericValue::F64(0.0), -37.291667, false);
        assert_eq!(value, NumericValue::F64(-0.37));
    }

    #[test]
    fn adaptive_drag_rounds_hundreds_to_whole_numbers() {
        let value = adaptive_drag(&Dimensionless, NumericValue::F64(250.0), 12.7291, false);
        assert_eq!(value, NumericValue::F64(263.0));

        let value = adaptive_drag(&Dimensionless, NumericValue::F64(-250.0), -12.7291, false);
        assert_eq!(value, NumericValue::F64(-263.0));
    }

    #[test]
    fn adaptive_drag_rounds_in_display_units() {
        let base = NumericValue::F64(45f64.to_radians());
        let value = adaptive_drag(&AngleDegrees, base, 12.345, false);
        assert_eq!(
            value,
            NumericValue::F64(AngleDegrees.display_to_canonical(46.2))
        );
    }

    #[test]
    fn fine_drag_keeps_one_more_decimal_place() {
        let value = adaptive_drag(&Dimensionless, NumericValue::F64(0.5), 37.291667, true);
        assert_eq!(value, NumericValue::F64(0.537));

        let value = adaptive_drag(&Dimensionless, NumericValue::F64(250.0), 12.7291, true);
        assert_eq!(value, NumericValue::F64(251.3));
    }

    #[test]
    fn drag_with_limit_step_or_precision_is_not_rounded_to_drag_resolution() {
        let base = NumericValue::F64(0.5);
        let precision = NumberInputPrecision(4);
        let step = NumberInputStep(0.25);
        let soft_limit = SoftLimit::f64(0.0..=1.0);
        for (soft_limit, precision, step) in [
            (Some(&soft_limit), None, None),
            (None, Some(&precision), None),
            (None, None, Some(&step)),
        ] {
            let (_, drag_precision) =
                drag_speed_and_precision(&Dimensionless, base, soft_limit, precision, step, 100.0);
            assert!(drag_precision.is_none());
        }

        let (speed, drag_precision) =
            drag_speed_and_precision(&Dimensionless, base, None, Some(&precision), None, 100.0);
        let drag_state = DragState {
            base_value: base,
            value_offset: 37.291667 * speed,
            drag_precision,
            ..Default::default()
        };
        let value = drag_value_with_limits(
            &Dimensionless,
            None,
            None,
            Some(&precision),
            None,
            false,
            None,
            &drag_state,
        );
        assert_eq!(value, NumericValue::F64(0.5037));

        let (_, drag_precision) =
            drag_speed_and_precision(&Dimensionless, base, None, None, Some(&step), 100.0);
        let drag_state = DragState {
            base_value: base,
            value_offset: 0.3,
            drag_precision,
            ..Default::default()
        };
        let value = drag_value_with_limits(
            &Dimensionless,
            None,
            None,
            None,
            Some(&step),
            true,
            None,
            &drag_state,
        );
        assert_eq!(value, NumericValue::F64(0.75));

        let value = drag_value_with_limits(
            &Dimensionless,
            None,
            None,
            None,
            Some(&step),
            false,
            None,
            &drag_state,
        );
        assert_eq!(value, NumericValue::F64(0.5 + 0.3));
    }

    #[test]
    fn chevron_snaps_to_next_multiple() {
        assert_eq!(chevron(78.3, 0.5, true, true), NumericValue::F64(78.5));
        assert_eq!(chevron(78.3, 0.5, true, false), NumericValue::F64(78.0));
        assert_eq!(chevron(78.5, 0.5, true, true), NumericValue::F64(79.0));
        assert_eq!(chevron(78.5, 0.5, true, false), NumericValue::F64(78.0));
        assert_eq!(chevron(-1.3, 0.5, true, true), NumericValue::F64(-1.0));
        assert_eq!(chevron(-1.3, 0.5, true, false), NumericValue::F64(-1.5));
        assert_eq!(chevron(0.15, 0.05, true, true), NumericValue::F64(0.2));
        assert_eq!(chevron(0.15, 0.05, true, false), NumericValue::F64(0.1));
    }

    #[test]
    fn chevron_moves_to_adjacent_multiple() {
        // Each of these steps reads slightly off its multiples once stored as `f32`.
        let float_cases: [(&dyn UnitsFormat, f64); _] = [
            (&Dimensionless, 0.1),
            (&AngleDegrees, 1.0),
            (&AngleDegrees, 0.1),
            (&RatioPercent, 0.1),
        ];
        for (units, step) in float_cases {
            assert_chevron_walk(units, NumericFormat::F32, step, None, 100);
        }

        // Integers take the same path through the check for sitting on a multiple.
        assert_chevron_walk(&Dimensionless, NumericFormat::I32, 15.0, None, 100);
    }

    #[test]
    fn chevron_does_not_skip_multiples_at_large_magnitudes() {
        let step = NumberInputStep(1.0);
        for start in [1e12, -1e12] {
            let mut value = NumericValue::F64(start);
            for press in 1..=3 {
                value = chevron_value(&Dimensionless, value, Some(&step), true, None, true);
                assert_eq!(
                    value,
                    NumericValue::F64(start + press as f64),
                    "from {start:e}"
                );
            }
        }
    }

    #[test]
    fn chevron_steps_where_f32_barely_resolves_the_step() {
        // At these magnitudes, neighboring `f32` values are between half a step and a full step
        // apart, so most multiples of the step cannot be stored exactly.
        let cases = [
            (0.001, 8_192.001),
            (0.01, 65_536.01),
            (0.05, 262_144.05),
            (0.1, 524_288.1),
            (15.0, 67_108_875.0),
            (45.0, 268_435_485.0),
        ];
        for (step, start) in cases {
            for is_increment in [true, false] {
                let mut value = NumericValue::F32(start);
                for press in 1..=8 {
                    let next = chevron_value(
                        &Dimensionless,
                        value,
                        Some(&NumberInputStep(step)),
                        true,
                        None,
                        is_increment,
                    );
                    let moved = next.as_f64() - value.as_f64();
                    let moved = if is_increment { moved } else { -moved };
                    assert!(
                        moved > 0.0 && moved < 2.0 * step,
                        "step {step} from {start}, press {press} moved {moved}",
                    );
                    value = next;
                }
            }
        }
    }

    #[test]
    fn precision_rounding_moves_values_by_at_most_half_a_unit() {
        // Scaling these by the precision factor takes them past the range where `f64` holds
        // integers exactly.
        let precision = NumberInputPrecision(2);
        for value in [100_000_000_000_000.03, -100_000_000_000_000.03] {
            let rounded = precision.round_f64(value);
            assert!(
                (rounded - value).abs() <= 0.005,
                "{value} rounded to {rounded}"
            );
        }

        for precision in [NumberInputPrecision(-400), NumberInputPrecision(400)] {
            assert!(precision.round_f64(5.0).is_finite());
        }
    }

    #[test]
    fn chevron_steps_finer_than_the_precision() {
        // 1/3 and 1e-7 have more decimal places than can be inferred, and a precision of 0 is too
        // coarse for 0.001, so rounding to either would undo the step.
        let cases = [
            (1.0 / 3.0, None),
            (1e-7, None),
            (0.001, Some(NumberInputPrecision(0))),
        ];
        for (step, precision) in cases {
            for format in [NumericFormat::F32, NumericFormat::F64] {
                assert_chevron_walk(&Dimensionless, format, step, precision.as_ref(), 10);
            }
        }
    }

    #[test]
    fn chevron_moves_values_off_a_multiple_to_the_adjacent_one() {
        let cases = [
            (
                NumericValue::F32(1_000_000.0 + 0.375),
                1.0,
                false,
                NumericValue::F32(1_000_000.0),
            ),
            (
                NumericValue::F32(100.00001),
                1.0,
                false,
                NumericValue::F32(100.0),
            ),
            (
                NumericValue::F32(10.000005),
                1.0,
                false,
                NumericValue::F32(10.0),
            ),
            (
                NumericValue::F32(59_035.88),
                0.1,
                true,
                NumericValue::F32(59_035.9),
            ),
        ];
        for (value, step, is_increment, expected) in cases {
            assert_eq!(
                chevron_value(
                    &Dimensionless,
                    value,
                    Some(&NumberInputStep(step)),
                    true,
                    None,
                    is_increment,
                ),
                expected,
                "{} by {step}",
                value.as_f64(),
            );
        }
    }

    #[test]
    fn chevron_skips_targets_the_format_cannot_hold() {
        let cases = [
            (NumericValue::I32(3), 0.5, true, NumericValue::I32(4)),
            (NumericValue::I32(3), 0.5, false, NumericValue::I32(2)),
            (NumericValue::I32(-3), 0.5, true, NumericValue::I32(-2)),
            (NumericValue::I32(-3), 0.5, false, NumericValue::I32(-4)),
            // Neighboring `f32` values are 2 apart above 2^24.
            (
                NumericValue::F32(16_777_216.0),
                1.0,
                true,
                NumericValue::F32(16_777_218.0),
            ),
            (
                NumericValue::F32(16_777_218.0),
                1.0,
                false,
                NumericValue::F32(16_777_216.0),
            ),
        ];
        for (value, step, is_increment, expected) in cases {
            for snap_to_step in [true, false] {
                assert_eq!(
                    chevron_value(
                        &Dimensionless,
                        value,
                        Some(&NumberInputStep(step)),
                        snap_to_step,
                        None,
                        is_increment,
                    ),
                    expected,
                    "{} by {step}, snapping: {snap_to_step}",
                    value.as_f64(),
                );
            }
        }
    }

    #[test]
    fn precision_is_raised_only_when_too_coarse_for_the_step() {
        let cases = [
            (2, 0.05, Some(2)),
            (10, 1e-7, Some(10)),
            (-1, 10.0, Some(-1)),
            (-1, 15.0, Some(0)),
            (0, 0.001, Some(3)),
            (2, 1.0 / 3.0, None),
        ];
        for (precision, step, expected) in cases {
            let effective = effective_precision(
                Some(&NumberInputPrecision(precision)),
                Some(&NumberInputStep(step)),
                true,
            );
            assert_eq!(
                effective.map(|precision| precision.0),
                expected,
                "precision {precision} with step {step}",
            );
        }
    }

    #[test]
    fn chevron_with_invalid_step_leaves_value_unchanged() {
        for step in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            for snap_to_step in [true, false] {
                for is_increment in [true, false] {
                    let value = chevron_value(
                        &Dimensionless,
                        NumericValue::F64(5.0),
                        Some(&NumberInputStep(step)),
                        snap_to_step,
                        None,
                        is_increment,
                    );
                    assert_eq!(value, NumericValue::F64(5.0), "step {step}");
                }
            }
        }
    }

    #[test]
    fn chevron_steps_from_f64_radians_just_short_of_a_multiple() {
        // π/3 reads as 59.99999999999999°.
        let step = NumberInputStep(15.0);
        let value = NumericValue::F64(std::f64::consts::FRAC_PI_3);
        let up = chevron_value(&AngleDegrees, value, Some(&step), true, None, true);
        let down = chevron_value(&AngleDegrees, value, Some(&step), true, None, false);
        assert_eq!(format_value(&AngleDegrees, up, false), "75°");
        assert_eq!(format_value(&AngleDegrees, down, false), "45°");
    }

    #[test]
    fn chevron_steps_through_f32_degrees() {
        // Radians stored as `f32` convert back to degrees slightly off each multiple of 15°.
        let step = NumberInputStep(15.0);
        let mut value = NumericValue::F32(0.0);
        for degrees in (15..=360).step_by(15) {
            value = chevron_value(&AngleDegrees, value, Some(&step), true, None, true);
            assert_eq!(
                format_value(&AngleDegrees, value, false),
                format!("{degrees}°"),
            );
        }
    }

    #[test]
    fn chevron_without_snap_marker_adds_step() {
        assert_eq!(chevron(78.3, 0.5, false, true), NumericValue::F64(78.8));
        assert_eq!(chevron(78.3, 0.5, false, false), NumericValue::F64(77.8));
        assert_eq!(chevron(78.5, 0.5, false, true), NumericValue::F64(79.0));
    }

    #[test]
    fn chevron_snaps_in_display_units_then_hard_limit() {
        let value = chevron_value(
            &AngleDegrees,
            NumericValue::F32(0.31),
            Some(&NumberInputStep(5.0)),
            true,
            None,
            true,
        );
        assert_eq!(format_value(&AngleDegrees, value, false), "20°");

        let hard_limit = HardLimit::f64(0.0..=78.7);
        let value = chevron(78.5, 0.5, true, true);
        assert_eq!(
            apply_hard_limit(value, Some(&hard_limit), None),
            NumericValue::F64(78.7)
        );
    }

    #[test]
    fn step_decimal_places() {
        assert_eq!(NumberInputStep(5.0).decimal_places(), Some(0));
        assert_eq!(NumberInputStep(0.5).decimal_places(), Some(1));
        assert_eq!(NumberInputStep(0.05).decimal_places(), Some(2));
        assert_eq!(NumberInputStep(0.125).decimal_places(), Some(3));
        assert_eq!(NumberInputStep(1e-7).decimal_places(), Some(7));
        assert_eq!(NumberInputStep(100.0).decimal_places(), Some(-2));
        assert_eq!(NumberInputStep(100_000.0).decimal_places(), Some(-5));
        assert_eq!(NumberInputStep(1.0 / 3.0).decimal_places(), None);
        assert_eq!(NumberInputStep(0.0).decimal_places(), None);
    }

    #[test]
    fn drag_infers_precision_from_step() {
        let step = NumberInputStep(0.05);
        let value = dragged_value(
            &Dimensionless,
            NumericValue::F64(0.1),
            0.038,
            None,
            Some(&step),
            true,
            None,
        );
        assert_eq!(value, NumericValue::F64(0.15));

        let value = dragged_value(
            &Dimensionless,
            NumericValue::F64(0.1),
            0.038,
            None,
            Some(&step),
            true,
            Some(&NumberInputPrecision(0)),
        );
        assert_eq!(value, NumericValue::F64(0.15));

        let value = dragged_value(
            &Dimensionless,
            NumericValue::F64(0.1),
            0.038,
            None,
            Some(&step),
            false,
            None,
        );
        assert!((value.as_f64() - 0.138).abs() < 1e-12);
    }

    #[test]
    fn chevron_precision_is_raised_to_fit_step() {
        let step = NumberInputStep(0.05);
        let value = chevron_value(
            &Dimensionless,
            NumericValue::F64(0.1),
            Some(&step),
            true,
            Some(&NumberInputPrecision(1)),
            true,
        );
        assert_eq!(value, NumericValue::F64(0.15));
    }

    #[test]
    fn unconverted_values_format_exactly() {
        // No conversion, so all of the f32's digits are shown.
        let value = NumericValue::F32(12.345678);
        assert_eq!(format_value(&Dimensionless, value, false), "12.345678");
        assert_eq!(format_value(&LengthMeters, value, false), "12.345678m");
    }

    #[test]
    fn very_large_and_small_floats_format_with_an_exponent() {
        let cases = [
            (NumericValue::F32(f32::MAX), "3.4028235e38"),
            (NumericValue::F32(-1e25), "-1e25"),
            (NumericValue::F32(1.5e-7), "1.5e-7"),
            (NumericValue::F64(1e300), "1e300"),
            (NumericValue::F32(123456.78), "123456.78"),
            (NumericValue::F32(0.000_25), "0.00025"),
            (NumericValue::F32(0.0), "0"),
            (NumericValue::I64(i64::MIN), "-9223372036854775808"),
        ];
        for (value, text) in cases {
            assert_eq!(format_value(&Dimensionless, value, false), text);
        }
        assert_eq!(
            format_value(&LengthMeters, NumericValue::F32(2e20), false),
            "2e20m"
        );
        assert_eq!(Dimensionless.parse("3.4028235e38"), Ok(3.4028235e38));
        assert_eq!(LengthMeters.parse("2e20m"), Ok(2e20));
    }

    #[test]
    fn negative_zero_formats_as_zero() {
        assert_eq!(format_number(NumericValue::F32(-0.0)), "0");
        assert_eq!(format_number(NumericValue::F64(-0.0)), "0");
        assert_eq!(format_display_value(-0.0, NumericFormat::F32), "0");
        assert_eq!(
            format_value(&LengthMeters, NumericValue::F32(-0.0), false),
            "0m"
        );
        assert_eq!(
            format_value(&AngleDegrees, NumericValue::F32(-0.0), true),
            "0d"
        );
    }

    #[test]
    fn parse_converts_to_display_units() {
        assert_eq!(AngleDegrees.parse("45"), Ok(45.0));
        assert_eq!(AngleDegrees.parse("1rad"), Ok(180.0 / std::f64::consts::PI));
        assert_eq!(LengthMeters.parse("2km"), Ok(2000.0));
    }

    #[test]
    fn despawn_disabled_number_input_does_not_panic() {
        let mut world = World::new();
        world.init_resource::<UiTheme>();
        world.init_resource::<InputFocus>();

        let text_id = world
            .spawn((
                Hovered::default(),
                BackgroundGradient(vec![Gradient::Linear(LinearGradient {
                    angle: 0.0,
                    stops: vec![
                        ColorStop::new(Color::NONE, percent(0)),
                        ColorStop::new(Color::NONE, percent(50)),
                        ColorStop::new(Color::NONE, percent(50)),
                        ColorStop::new(Color::NONE, percent(100)),
                    ],
                    color_space: InterpolationColorSpace::Srgba,
                })]),
            ))
            .id();

        let number_input = world
            .spawn((FeathersNumberInput, InteractionDisabled))
            .add_child(text_id)
            .id();

        world
            .entity_mut(number_input)
            .observe(number_input_on_insert_disabled)
            .observe(number_input_on_remove_disabled);

        world.despawn(number_input);
        world.flush();
    }

    /// How the app in [`editing_app`] responds to a [`ValueChange`].
    #[derive(Clone, Copy)]
    enum Accept {
        /// Ignores it.
        Never,
        /// Inserts the new [`NumericValue`] from its observer.
        InObserver,
        /// Stores the value, and a later system inserts the new [`NumericValue`],
        /// as `feathers_gallery` does.
        InSystem,
    }

    #[derive(Resource, Default)]
    struct StoredValue(Option<i32>);

    fn text_app(units: &'static dyn UnitsFormat) -> App {
        let mut app = App::new();
        let mut registry = UnitsRegistry::default();
        registry.insert(units);
        // `SelectAll` needs a text layout, which needs a font.
        let mut font_cx = FontCx::default();
        let font =
            bevy_text::Font::from_bytes(include_bytes!("../assets/fonts/Firava.ttf").to_vec());
        font_cx.collection.register_fonts(font.data, None);
        font_cx.set_sans_serif_family("Firava").unwrap();
        app.insert_resource(registry)
            .insert_resource(font_cx)
            .init_resource::<LayoutCx>()
            .init_resource::<bevy_clipboard::Clipboard>();
        app
    }

    /// Spawns a number input with its edit-mode observers, and puts the field
    /// in edit mode showing `typed`.
    fn editing_app(
        value: NumericValue,
        units: &'static dyn UnitsFormat,
        typed: &str,
        accept: Accept,
    ) -> (App, Entity, Entity) {
        let mut app = text_app(units);
        app.add_systems(bevy_app::Update, bevy_text::apply_text_edits);

        let text_id = app
            .world_mut()
            .spawn((
                EditableText::default(),
                DragState {
                    mode: EditMode::Editing,
                    ..Default::default()
                },
                BackgroundGradient(Vec::new()),
            ))
            .observe(number_input_on_enter_key)
            .observe(number_input_on_focus_lost)
            .id();
        let root = app
            .world_mut()
            .spawn((FeathersNumberInput, value, NumberInputUnits::new(units)))
            .add_child(text_id)
            .observe(number_input_on_insert_value)
            .id();
        match accept {
            Accept::Never => {}
            Accept::InObserver => {
                app.world_mut().entity_mut(root).observe(
                    |change: On<ValueChange<i32>>, mut commands: Commands| {
                        commands
                            .entity(change.source)
                            .insert(NumericValue::I32(change.value));
                    },
                );
            }
            Accept::InSystem => {
                app.world_mut().entity_mut(root).observe(
                    |change: On<ValueChange<i32>>, mut stored: ResMut<StoredValue>| {
                        stored.0 = Some(change.value);
                    },
                );
                app.init_resource::<StoredValue>().add_systems(
                    bevy_app::Update,
                    (move |mut stored: ResMut<StoredValue>, mut commands: Commands| {
                        if let Some(value) = stored.0.take() {
                            commands.entity(root).insert(NumericValue::I32(value));
                        }
                    })
                    .before(bevy_text::apply_text_edits),
                );
            }
        }

        let mut editable_text = app.world_mut().get_mut::<EditableText>(text_id).unwrap();
        editable_text.queue_edit(TextEdit::Insert(typed.into()));
        app.update();
        (app, root, text_id)
    }

    fn press_enter(app: &mut App, text_id: Entity) {
        let window = app.world_mut().spawn_empty().id();
        app.world_mut().trigger(FocusedInput::new(
            text_id,
            KeyboardInput {
                key_code: KeyCode::Enter,
                logical_key: Key::Enter,
                state: bevy_input::ButtonState::Pressed,
                text: None,
                repeat: false,
                window,
                timestamp: InputTimestamp::default(),
            },
            window,
        ));
    }

    fn lose_focus(app: &mut App, text_id: Entity) {
        app.world_mut().trigger(FocusLost { entity: text_id });
    }

    fn field_text(app: &App, text_id: Entity) -> String {
        app.world()
            .get::<EditableText>(text_id)
            .unwrap()
            .value()
            .into_owned()
    }

    #[test]
    fn leaving_edit_mode_shows_accepted_value() {
        for accept in [Accept::InObserver, Accept::InSystem] {
            for leave in [press_enter, lose_focus] {
                let (mut app, root, text_id) =
                    editing_app(NumericValue::I32(20), &Dimensionless, "25", accept);
                leave(&mut app, text_id);
                app.world_mut().flush();
                app.update();

                assert_eq!(
                    app.world().get::<NumericValue>(root),
                    Some(&NumericValue::I32(25))
                );
                assert_eq!(field_text(&app, text_id), "25");
            }
        }
    }

    #[test]
    fn leaving_edit_mode_shows_unchanged_value() {
        for leave in [press_enter, lose_focus] {
            let (mut app, _, text_id) =
                editing_app(NumericValue::I32(20), &Dimensionless, "25", Accept::Never);
            leave(&mut app, text_id);
            app.world_mut().flush();
            app.update();

            assert_eq!(field_text(&app, text_id), "20");
        }
    }

    #[test]
    fn leaving_edit_mode_restores_display_form() {
        let value = NumericValue::F64(20f64.to_radians());
        for leave in [press_enter, lose_focus] {
            let (mut app, _, text_id) = editing_app(value, &AngleDegrees, "20d", Accept::Never);
            leave(&mut app, text_id);
            app.world_mut().flush();
            app.update();

            assert_eq!(field_text(&app, text_id), "20°");
        }
    }

    fn fit_chars(full: &str, chars: usize) -> String {
        fit_number_text(full, |text| text.chars().count() <= chars)
    }

    #[test]
    fn number_that_fits_is_unchanged() {
        assert_eq!(fit_chars("12.5", 4), "12.5");
        assert_eq!(fit_chars("-123456790000000", 16), "-123456790000000");
        assert_eq!(fit_chars("0", 0), "0");
        assert_eq!(fit_chars("inf", 1), "inf");
    }

    #[test]
    fn number_too_wide_keeps_the_digits_that_fit() {
        let full = "-123456790000000";
        assert_eq!(fit_chars(full, 15), "-1.2345679e14");
        assert_eq!(fit_chars(full, 12), "-1.234568e14");
        assert_eq!(fit_chars(full, 10), "-1.2346e14");
        assert_eq!(fit_chars(full, 8), "-1.23e14");
        assert_eq!(fit_chars(full, 6), "-1e14");
        assert_eq!(fit_chars("3.4028235e38", 8), "3.403e38");
    }

    #[test]
    fn fractions_too_wide_round_to_fewer_decimals() {
        assert_eq!(fit_chars("0.123456789", 5), "0.123");
        assert_eq!(fit_chars("123456.78", 8), "123456.8");
        assert_eq!(fit_chars("123456.78", 6), "123457");
        assert_eq!(fit_chars("123456.78", 5), "1.2e5");
        assert_eq!(fit_chars("9.9999999", 4), "10");
        assert_eq!(fit_chars("0.000012345678", 7), "1.23e-5");
    }

    #[test]
    fn shortened_number_keeps_its_units() {
        assert_eq!(fit_chars("12345678.6m", 9), "12345679m");
        assert_eq!(fit_chars("123.456789°", 6), "123.5°");
        assert_eq!(fit_chars("-2.6e20m", 6), "-3e20m");
        assert_eq!(fit_chars("12345.678%", 7), "12346%");
    }

    #[test]
    fn shortened_fraction_drops_trailing_zeros() {
        assert_eq!(fit_chars("0.40000001", 8), "0.4");
        assert_eq!(fit_chars("0.40000001", 4), "0.4");
        assert_eq!(fit_chars("1.5000001", 6), "1.5");
        assert_eq!(fit_chars("12.0000001m", 7), "12m");
    }

    #[test]
    fn shortened_exponent_drops_trailing_zeros_in_the_mantissa() {
        assert_eq!(fit_chars("120000000000001", 8), "1.2e14");
        assert_eq!(fit_chars("100000000000001", 8), "1e14");
        assert_eq!(fit_chars("1.2000001e20m", 7), "1.2e20m");
    }

    #[test]
    fn shortened_integer_keeps_its_zeros() {
        assert_eq!(fit_chars("1000000", 7), "1000000");
        assert_eq!(fit_chars("1000007", 7), "1000007");
        assert_eq!(fit_chars("123456.78", 6), "123457");
        assert_eq!(fit_chars("100.4", 3), "100");
    }

    #[test]
    fn integers_too_wide_use_an_exponent() {
        assert_eq!(fit_chars("-9223372036854775808", 8), "-9.22e18");
        assert_eq!(fit_chars("9223372036854775807", 10), "9.22337e18");
        assert_eq!(fit_chars("99999", 4), "1e5");
        assert_eq!(fit_chars("2147483647", 7), "2.147e9");
    }

    #[test]
    fn shortest_form_is_shown_when_nothing_fits() {
        assert_eq!(fit_chars("-123456790000000", 2), "-1e14");
        assert_eq!(fit_chars("123456.78", 1), "1e5");
        assert_eq!(fit_chars("0.5555555", 1), "0.6");
        assert_eq!(fit_chars("12345678.6m", 1), "1e7m");
    }

    #[derive(Resource, Default)]
    struct ValueChanges(Vec<f64>);

    /// Spawns a number input showing `value` in a field `width` pixels wide.
    fn fitting_app(
        value: NumericValue,
        units: &'static dyn UnitsFormat,
        width: f32,
    ) -> (App, Entity, Entity) {
        let mut app = text_app(units);
        app.init_resource::<ValueChanges>()
            .init_resource::<InputFocus>()
            .add_systems(
                bevy_app::Update,
                (fit_number_input_text, bevy_text::apply_text_edits).chain(),
            );

        let mut editable_text = EditableText::default();
        editable_text.viewport.size.x = width;
        write_display_text(&mut editable_text, units, value);
        let text_id = app
            .world_mut()
            .spawn((
                editable_text,
                DragState::default(),
                NumberInputDisplayText::default(),
                BackgroundGradient(Vec::new()),
            ))
            .observe(number_input_on_enter_key)
            .observe(number_input_on_focus_gained)
            .observe(number_input_on_focus_lost)
            .id();
        let root = app
            .world_mut()
            .spawn((FeathersNumberInput, value, NumberInputUnits::new(units)))
            .add_child(text_id)
            .observe(number_input_on_insert_value)
            .observe(
                |change: On<ValueChange<f64>>, mut changes: ResMut<ValueChanges>| {
                    changes.0.push(change.value);
                },
            )
            .id();
        app.update();
        (app, root, text_id)
    }

    fn set_width(app: &mut App, text_id: Entity, width: f32) {
        let mut editable_text = app.world_mut().get_mut::<EditableText>(text_id).unwrap();
        editable_text.viewport.size.x = width;
    }

    fn assert_stable(app: &mut App, text_id: Entity, expected: &str) {
        for _ in 0..4 {
            assert_eq!(field_text(app, text_id), expected);
            app.update();
        }
        assert_eq!(field_text(app, text_id), expected);
    }

    #[test]
    fn narrow_field_shows_short_form_and_wide_field_full_form() {
        let full = "-123456790000000";
        let (mut app, _, text_id) =
            fitting_app(NumericValue::F64(-123456790000000.0), &Dimensionless, 400.0);
        let short = field_text(&app, text_id);
        assert_ne!(short, full);
        assert!(short.starts_with("-1."), "{short}");
        assert!(short.ends_with("e14"), "{short}");
        assert_stable(&mut app, text_id, &short);

        set_width(&mut app, text_id, 2000.0);
        app.update();
        assert_stable(&mut app, text_id, full);

        set_width(&mut app, text_id, 400.0);
        app.update();
        assert_stable(&mut app, text_id, &short);
    }

    #[test]
    fn short_form_keeps_units() {
        let (mut app, _, text_id) =
            fitting_app(NumericValue::F64(123456780000000.0), &LengthMeters, 400.0);
        let short = field_text(&app, text_id);
        assert!(short.ends_with("e14m"), "{short}");
        assert_stable(&mut app, text_id, &short);
    }

    #[test]
    fn short_form_follows_value_changes() {
        let (mut app, root, text_id) =
            fitting_app(NumericValue::F64(-123456790000000.0), &Dimensionless, 400.0);
        let short = field_text(&app, text_id);

        app.world_mut()
            .entity_mut(root)
            .insert(NumericValue::F64(-123456790000000.0));
        let editable_text = app.world().get::<EditableText>(text_id).unwrap();
        assert!(editable_text.pending_edits.is_empty());
        assert_stable(&mut app, text_id, &short);

        app.world_mut()
            .entity_mut(root)
            .insert(NumericValue::F64(987654321098765.0));
        app.update();
        let changed = field_text(&app, text_id);
        assert!(
            changed.starts_with("9.8") && changed.ends_with("e14"),
            "{changed}"
        );
        assert_stable(&mut app, text_id, &changed);

        app.world_mut()
            .entity_mut(root)
            .insert(NumericValue::F64(1.5));
        app.update();
        assert_stable(&mut app, text_id, "1.5");
    }

    #[test]
    fn leaving_a_short_form_keeps_the_value() {
        for leave in [press_enter, lose_focus] {
            let value = NumericValue::F64(-123456790000000.0);
            let (mut app, root, text_id) = fitting_app(value, &Dimensionless, 400.0);
            let short = field_text(&app, text_id);
            leave(&mut app, text_id);
            app.world_mut().flush();
            app.update();

            assert!(app.world().resource::<ValueChanges>().0.is_empty());
            assert_eq!(app.world().get::<NumericValue>(root), Some(&value));
            assert_stable(&mut app, text_id, &short);
        }
    }

    fn tab_focus(app: &mut App, text_id: Entity) {
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(text_id, FocusCause::Navigated);
        app.world_mut().trigger(FocusGained {
            entity: text_id,
            cause: FocusCause::Navigated,
        });
    }

    fn type_text(app: &mut App, text_id: Entity, text: &str) {
        let mut editable_text = app.world_mut().get_mut::<EditableText>(text_id).unwrap();
        editable_text.queue_edit(TextEdit::Insert(text.into()));
    }

    const WIDE_VALUE: f64 = -123456790000000.0;
    const WIDE_TEXT: &str = "-123456790000000";

    #[test]
    fn tab_focus_on_a_short_form_edits_the_full_value() {
        let (mut app, _, text_id) =
            fitting_app(NumericValue::F64(WIDE_VALUE), &Dimensionless, 400.0);
        assert_ne!(field_text(&app, text_id), WIDE_TEXT);

        tab_focus(&mut app, text_id);
        app.update();

        let drag_state = app.world().get::<DragState>(text_id).unwrap();
        assert_eq!(drag_state.mode, EditMode::Editing);
        assert_stable(&mut app, text_id, WIDE_TEXT);
    }

    #[test]
    fn typing_the_full_value_after_tab_focus_commits_the_typed_value() {
        let (mut app, _, text_id) =
            fitting_app(NumericValue::F64(WIDE_VALUE), &Dimensionless, 400.0);
        tab_focus(&mut app, text_id);
        app.update();

        let mut editable_text = app.world_mut().get_mut::<EditableText>(text_id).unwrap();
        editable_text.queue_edit(TextEdit::SelectAll);
        type_text(&mut app, text_id, WIDE_TEXT);
        app.update();
        assert_stable(&mut app, text_id, WIDE_TEXT);

        type_text(&mut app, text_id, "9");
        app.update();
        assert_eq!(field_text(&app, text_id), "-1234567900000009");

        press_enter(&mut app, text_id);
        app.world_mut().flush();
        app.update();
        assert_eq!(
            app.world().resource::<ValueChanges>().0,
            [-1234567900000009.0]
        );
    }

    #[test]
    fn focused_field_is_not_rewritten() {
        let (mut app, _, text_id) =
            fitting_app(NumericValue::F64(WIDE_VALUE), &Dimensionless, 400.0);
        app.world_mut()
            .insert_resource(InputFocus::from_entity(text_id));

        let mut editable_text = app.world_mut().get_mut::<EditableText>(text_id).unwrap();
        editable_text.queue_edit(TextEdit::SelectAll);
        type_text(&mut app, text_id, WIDE_TEXT);
        app.update();
        assert_stable(&mut app, text_id, WIDE_TEXT);
    }

    #[test]
    fn enter_restores_the_short_form_while_focus_stays() {
        let (mut app, _, text_id) =
            fitting_app(NumericValue::F64(WIDE_VALUE), &Dimensionless, 400.0);
        let short = field_text(&app, text_id);
        tab_focus(&mut app, text_id);
        app.update();

        press_enter(&mut app, text_id);
        app.world_mut().flush();
        app.update();
        assert_stable(&mut app, text_id, &short);
    }

    #[test]
    fn focused_disabled_field_shows_the_full_value() {
        let (mut app, root, text_id) =
            fitting_app(NumericValue::F64(WIDE_VALUE), &Dimensionless, 400.0);
        let short = field_text(&app, text_id);
        app.world_mut().entity_mut(root).insert(InteractionDisabled);
        app.world_mut()
            .entity_mut(text_id)
            .insert(TextReadWriteMode::ReadOnly);

        tab_focus(&mut app, text_id);
        app.update();
        let drag_state = app.world().get::<DragState>(text_id).unwrap();
        assert_eq!(drag_state.mode, EditMode::Idle);
        assert_stable(&mut app, text_id, WIDE_TEXT);

        app.world_mut().resource_mut::<InputFocus>().clear();
        lose_focus(&mut app, text_id);
        app.world_mut().flush();
        app.update();
        assert_stable(&mut app, text_id, &short);
    }
}
