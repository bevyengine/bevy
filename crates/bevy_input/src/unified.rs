//! A unified interface for interacting with all input devices.

use bevy_ecs::{entity::Entity, message::Message};
use bevy_math::{Rot2, Vec2};

#[cfg(feature = "bevy_reflect")]
use bevy_reflect::Reflect;

#[cfg(feature = "bevy_reflect")]
use bevy_ecs::prelude::ReflectMessage;

#[cfg(all(feature = "serialize", feature = "bevy_reflect"))]
use bevy_reflect::{ReflectDeserialize, ReflectSerialize};

use crate::{
    gamepad::{GamepadAxis, GamepadButton},
    keyboard::KeyCode,
    mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseButton},
    touch::Touch,
    InputTimestamp,
};

/// A unified input message, composited from all connected input devices.
///
/// Within a frame, events are sorted by timestamp.
#[derive(Message, PartialEq, Debug, Clone)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, PartialEq, Clone, Message)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
pub struct InputMessage {
    /// Which control was pressed, moved or otherwise activated.
    pub control: Control,
    /// The normalized value of the message.
    ///
    /// This varies by the "shape" of the input: buttons, throttles and gamepad sticks all store different information.
    ///
    /// Any unit scaling (e.g. for mouse scrolling) or device-specific correction (e.g. for gamestick drift) has already been done,
    /// and values are clamped to the appropriate range.
    pub value: InputValue,
    /// The input device that created this message.
    pub device: Entity,
    /// The window that the input device is focused on.
    pub window: Option<Entity>,
    /// The time that this message was created.
    ///
    /// This uses OS timestamps where available, and falls back to time of reception when this information is not provided.
    pub timestamp: InputTimestamp,
}

/// The normalized value of an input device.
///
/// This can either represent a single reported *change* in a device's state or its accumulated level.
/// Be sure to check the documentation for the containing type (e.g. [`InputMessage`]).
#[derive(Debug, PartialEq, Clone, Copy)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, PartialEq, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
pub enum InputValue {
    /// The state of a button. `true` means the button is/was pressed, `false` means it is/was released.
    Button(bool),
    /// The degree to which an analog button (like most gamepad triggers) or similar is depressed, in the range of 0 to 1
    ///
    /// 1.0 means the button is fully pressed, while 0.0 means the button is fully released.
    Throttle(f32),
    /// A normalized position along a single axis, in the range of -1 to 1.
    Axis(f32),
    /// A normalized position on two axes, where both axes are in the range of -1 to 1.
    DualAxis(Vec2),
    /// A positional change that has occurred, e.g. via accumulated mouse motion.
    ///
    /// Unlike the other variants of this enum, changes are rescaled but not clamped to a range.
    Delta(Vec2),
}

/// A kind of user input.
///
/// This type unifies all supported input kinds across Bevy, for storage in cross-device data structures such as [`InputMessage`].
///
/// Each variant represents a different shape of input, corresponding to a variant on [`InputValue`].
#[derive(Debug, PartialEq, Clone, Copy)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, PartialEq, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
pub enum Control {
    /// A "button"-like input, which can be pressed or released.
    Button(ButtonControl),
    /// An input that actuates between a value of `0.0` and `1.0`.
    Throttle(ThrottleControl),
    /// An input that actuates between a value of `-1.0` and `1.0`.
    Axis(AxisControl),
    /// A two dimensional input that actuates between `(-1.0, -1.0)` and `(1.0, 1.0)`.
    DualAxis(DualAxisControl),
    /// An accumulated input that tracks the distance moved from the last measurement.
    Delta(DeltaControl),
}

/// A kind of buttonlike input, which can be pressed or released.
#[derive(Debug, PartialEq, Clone, Copy)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, PartialEq, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
pub enum ButtonControl {
    /// A key on a keyboard ("J", or "+").
    PhysicalKey(KeyCode),
    /// A `char` type, used in place of winit's `Key` type.
    CharacterKey(char),
    /// A button on a mouse, like "Mouse1" or "Mouse4".
    Mouse(MouseButton),
    /// A button on a gamepad ("North", "Start", "DPadLeft").
    Gamepad(GamepadButton),
    /// A button used alongside another button to create a "shortcut" ("Ctrl", "Shift").
    Modifier(ModifierKey),
    /// A converted button type that is simulated from a [`ThrottleControl`] value.
    FromThrottle {
        /// The [`ThrottleControl`] variant to convert from.
        control: ThrottleControl,
        /// A threshold value that the throttle must surpass before a "pressed" state is activated.
        threshold: Option<f32>,
        /// Whether the conversion should prevent quick, successive changes to the [`ThrottleControl`] value from activating "pressed" and "released" events.
        hysteresis: bool,
    },
    /// A converted button type that is simulated from an [`AxisControl`] value.
    FromAxis {
        /// The [`AxisControl`] variant to convert from.
        control: AxisControl,
        /// The direction of the [`AxisControl`] that activates a "pressed" state.
        direction: f32,
        /// A threshold value that the axis must surpass before a "pressed" state is activated.
        threshold: Option<f32>,
    },
    /// A converted button type that is simulated from a [`DualAxisControl`] value.
    FromDualAxis {
        /// The [`DualAxisControl`] variant to convert from.
        control: DualAxisControl,
        wedge_start: Rot2,
        wedge_end: Rot2,
    },
    /// A converted button type that is simulated from a [`DeltaControl`] value.
    FromDelta {
        /// The [`DeltaControl`] variant to convert from.
        control: DeltaControl,
        wedge_start: Rot2,
        wedge_end: Rot2,
    },
    // Custom(InputId),
}

/// A specific key used alongside another keyboard key to create a "shortcut".
#[derive(Debug, PartialEq, Clone, Copy)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, PartialEq, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
pub enum ModifierKey {
    /// The `Ctrl` key.
    Ctrl,
    /// The `Alt` key.
    Alt,
    /// The `Option` key.
    Option,
    /// The `Shift` key.
    Shift,
    /// An OS-specific modifier key (The `Windows` key on Windows, `Super` on Linux)
    Os,
}

/// An input type that actuates between a value of `0.0` and `1.0`.
#[derive(Debug, PartialEq, Clone, Copy)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, PartialEq, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
pub enum ThrottleControl {
    /// A trigger or similar input type from a gamepad.
    Gamepad(GamepadButton),
    /// A converted throttle type that is simulated from an [`AxisControl`].
    FromAxis {
        /// The [`AxisControl`] variant to convert from.
        control: AxisControl,
        /// A signed float value that determines which [`AxisControl`] direction is converted into the [`ThrottleControl`].
        direction: f32,
    },
    /// A converted throttle type that is simulated from a [`DualAxisControl`].
    FromDualAxis {
        /// The [`DualAxisControl`] variant to convert from.
        control: DualAxisControl,
        /// A rotation value that determines which [`DualAxisControl`] direction is converted into the [`ThrottleControl`].
        direction: Rot2,
    },
    /// A converted throttle type that is simulated from a [`DeltaControl`].
    FromDelta {
        /// The [`DeltaControl`] variant to convert from.
        control: DeltaControl,
        /// A rotation value that determines which [`DeltaControl`] direction is converted into the [`ThrottleControl`].
        direction: Rot2,
    },
    // Custom(InputId),
}

/// An input type that actuates between a value of `-1.0` and `1.0`.
#[derive(Debug, PartialEq, Clone, Copy)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, PartialEq, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
pub enum AxisControl {
    // Custom(InputId)
}

/// A two dimensional input type that actuates between `(-1.0, -1.0)` and `(1.0, 1.0)`.
#[derive(Debug, PartialEq, Clone, Copy)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, PartialEq, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
pub enum DualAxisControl {
    /// A joystick input from a gamepad device.
    Joystick(GamepadAxis),
    // Custom(InputId)
}

/// An accumulated input type that tracks the distance moved from the last measurement.
#[derive(Debug, PartialEq, Clone, Copy)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, PartialEq, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
pub enum DeltaControl {
    /// Input from the movement of a mouse device.
    MouseMovement(AccumulatedMouseMotion),
    /// Input from the scroll-wheel of a mouse device.
    MouseScroll(AccumulatedMouseScroll),
    /// Input from a trackpad or touchpad device.
    Touchpad(Touch),
    // Custom(InputId)
}
