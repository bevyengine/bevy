//! A unified interface for interacting with all input devices.

use core::time::Duration;

use bevy_ecs::{
    entity::Entity,
    message::{Message, MessageReader, MessageWriter},
};
use bevy_math::Vec2;

#[cfg(feature = "bevy_reflect")]
use bevy_reflect::Reflect;

#[cfg(feature = "bevy_reflect")]
use bevy_ecs::prelude::ReflectMessage;

#[cfg(all(feature = "serialize", feature = "bevy_reflect"))]
use bevy_reflect::{ReflectDeserialize, ReflectSerialize};

use crate::{
    gamepad::{
        GamepadAxis, GamepadAxisChangedEvent, GamepadButton, GamepadButtonChangedEvent,
        GamepadButtonStateChangedEvent,
    },
    keyboard::{Key, KeyCode, KeyboardInput},
    mouse::{MouseButton, MouseButtonInput, MouseMotion, MouseWheel},
    timestamp::InputTimestamp,
    touch::TouchInput,
    unified::ButtonControl::Gamepad,
};

/// A unified input message, composited from all connected input devices.
///
/// Within a frame, events are sorted by timestamp.
#[derive(Message, PartialEq, Debug, Clone)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Message, PartialEq, Debug, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
pub struct InputMessage {
    /// The [`Control`] variant representing the input that is being activated.
    pub control: Control,
    /// The normalized value of the message.
    ///
    /// This varies by the "shape" of the input: buttons, throttles and gamepad sticks all store different information.
    ///
    /// Any unit scaling (e.g. for mouse scrolling) or device-specific correction (e.g. for gamestick drift) has already been done,
    /// and values are clamped to the appropriate range.
    pub value: InputValue,
    /// Whether this input is being held and repeated, or whether the input is a new activation.
    pub repeated: bool,
    /// The input device that created this message.
    pub device: Option<Entity>,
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
#[derive(Debug, PartialEq, Eq, Hash, Clone)]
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
#[derive(Debug, PartialEq, Eq, Hash, Clone)]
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
    /// A key on a keyboard being pressed, like "J", "Space", or "F5".
    Keyboard {
        /// The location of the physical key on a 101-key, QWERTY-styled keyboard.
        code: KeyCode,
        /// The actual value that is produced when pressing a key (regardless of the keyboard's layout), as determined by the host computer's system language.
        value: Key,
    },
    /// A button on a mouse, like "Mouse1" or "Mouse4".
    Mouse(MouseButton),
    /// A button on a gamepad ("North", "Start", "`DPadLeft`").
    Gamepad(GamepadButton),
    // Custom(InputId),
}

/// An input type that actuates between a value of `0.0` and `1.0`.
#[derive(Debug, PartialEq, Eq, Hash, Clone)]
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
    // Custom(InputId),
}

/// An input type that actuates between a value of `-1.0` and `1.0`.
#[derive(Debug, PartialEq, Eq, Hash, Clone)]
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
    /// The throttle axis of a HOTAS setup, or another single axis input on a gamepad-like device, like `GamepadAxis::LeftZ` or `GamepadAxis::RightZ`.
    Gamepad(GamepadAxis),
    // Custom(InputId),
}

/// A two dimensional input type that actuates between `(-1.0, -1.0)` and `(1.0, 1.0)`.
#[derive(Debug, PartialEq, Eq, Hash, Clone)]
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
    Joystick(GamepadStick),
    // Custom(InputId)
}

/// The Left or Right joystick from a [`Gamepad`](crate::gamepad::Gamepad) device.
#[derive(Debug, PartialEq, Eq, Hash, Clone)]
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
pub enum GamepadStick {
    /// The Left joystick.
    Left,
    /// The Right joystick.
    Right,
}

/// An accumulated input type that tracks the distance moved from the last measurement.
#[derive(Debug, PartialEq, Eq, Hash, Clone)]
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
    MouseMovement,
    /// Input from the scroll-wheel of a mouse device.
    MouseScroll,
    /// Input from a trackpad or touchpad device.
    ///
    /// The `u64` value corresponds to the finger ID.
    Touchpad(u64),
    // Custom(InputId)
}

/// Creates an [`InputMessage`] for each [`KeyboardInput`] message.
pub fn keyboard_input(
    mut keyboard_input_reader: MessageReader<KeyboardInput>,
    mut unified_input: MessageWriter<InputMessage>,
) {
    unified_input.write_batch(
        keyboard_input_reader
            .read()
            .map(|key| InputMessage::from(key)),
    );
}

impl From<&KeyboardInput> for InputMessage {
    fn from(value: &KeyboardInput) -> Self {
        InputMessage {
            control: Control::Button(ButtonControl::Keyboard {
                code: value.key_code.clone(),
                value: value.logical_key.clone(),
            }),
            value: InputValue::Button(match value.state {
                crate::ButtonState::Pressed => true,
                crate::ButtonState::Released => false,
            }),
            repeated: value.repeat,
            device: None,
            window: Some(value.window),
            timestamp: InputTimestamp {
                time_since_startup: Duration::default(),
                source: crate::timestamp::TimestampSource::Device,
            },
        }
    }
}

/// Creates a new [`InputMessage`] for every [`MouseButtonInput`], [`MouseMotion`], and [`MouseScroll`] message.
pub fn mouse_input(
    mut mouse_button: MessageReader<MouseButtonInput>,
    mut mouse_movement: MessageReader<MouseMotion>,
    mut mouse_scroll: MessageReader<MouseWheel>,
    mut unified_input: MessageWriter<InputMessage>,
) {
    unified_input.write_batch(mouse_button.read().map(|button| InputMessage::from(button)));
    unified_input.write_batch(
        mouse_movement
            .read()
            .map(|movement| InputMessage::from(movement)),
    );
    unified_input.write_batch(mouse_scroll.read().map(|scroll| InputMessage::from(scroll)));
}

impl From<&MouseButtonInput> for InputMessage {
    fn from(value: &MouseButtonInput) -> Self {
        InputMessage {
            control: Control::Button(ButtonControl::Mouse(value.button.clone())),
            value: InputValue::Button(value.state.is_pressed()),
            repeated: false,
            device: None,
            window: Some(value.window),
            timestamp: InputTimestamp {
                time_since_startup: Duration::default(),
                source: crate::timestamp::TimestampSource::Device,
            },
        }
    }
}
impl From<&MouseMotion> for InputMessage {
    fn from(value: &MouseMotion) -> Self {
        InputMessage {
            control: Control::Delta(DeltaControl::MouseMovement),
            value: InputValue::Delta(value.delta),
            repeated: false,
            device: None,
            window: None,
            timestamp: InputTimestamp {
                time_since_startup: Duration::default(),
                source: crate::timestamp::TimestampSource::Device,
            },
        }
    }
}
impl From<&MouseWheel> for InputMessage {
    fn from(value: &MouseWheel) -> Self {
        InputMessage {
            control: Control::Delta(DeltaControl::MouseScroll),
            value: InputValue::Delta(Vec2::new(value.x, value.y)),
            repeated: false,
            device: None,
            window: Some(value.window),
            timestamp: InputTimestamp {
                time_since_startup: Duration::default(),
                source: crate::timestamp::TimestampSource::Device,
            },
        }
    }
}

/// Creates a new [`InputMessage`] for every [`GamepadAxisChangedEvent`], [`GamepadButtonChangedEvent`], and [`GamepadButtonStateChangedEvent`] message.
pub fn gamepad_input(
    mut axis: MessageReader<GamepadAxisChangedEvent>,
    mut analog_button: MessageReader<GamepadButtonChangedEvent>,
    mut digital_button: MessageReader<GamepadButtonStateChangedEvent>,
    mut unified_input: MessageWriter<InputMessage>,
) {
    unified_input.write_batch(axis.read().map(|axis| InputMessage::from(axis)));
    unified_input.write_batch(
        analog_button
            .read()
            .map(|analog| InputMessage::from(analog)),
    );
    unified_input.write_batch(
        digital_button
            .read()
            .map(|digital| InputMessage::from(digital)),
    );
}

impl From<&GamepadAxisChangedEvent> for InputMessage {
    fn from(value: &GamepadAxisChangedEvent) -> Self {
        let (stick, data) = match value.axis {
            GamepadAxis::LeftStickX => (
                Control::DualAxis(DualAxisControl::Joystick(GamepadStick::Left)),
                InputValue::Axis(value.value),
            ),
            GamepadAxis::LeftStickY => (
                Control::DualAxis(DualAxisControl::Joystick(GamepadStick::Left)),
                InputValue::Axis(value.value),
            ),
            GamepadAxis::RightStickX => (
                Control::DualAxis(DualAxisControl::Joystick(GamepadStick::Right)),
                InputValue::Axis(value.value),
            ),
            GamepadAxis::RightStickY => (
                Control::DualAxis(DualAxisControl::Joystick(GamepadStick::Right)),
                InputValue::Axis(value.value),
            ),
            GamepadAxis::LeftZ => (
                Control::Throttle(ThrottleControl::Gamepad(GamepadButton::Z)),
                InputValue::Throttle(value.value),
            ),
            GamepadAxis::RightZ => (
                Control::Throttle(ThrottleControl::Gamepad(GamepadButton::Z)),
                InputValue::Throttle(value.value),
            ),
            GamepadAxis::Other(custom) => (
                Control::Throttle(ThrottleControl::Gamepad(GamepadButton::Other(custom))),
                InputValue::Throttle(value.value),
            ),
        };
        InputMessage {
            control: stick,
            value: data,
            repeated: false,
            device: Some(value.entity),
            window: None,
            timestamp: InputTimestamp {
                time_since_startup: Duration::default(),
                source: crate::timestamp::TimestampSource::Device,
            },
        }
    }
}
impl From<&GamepadButtonChangedEvent> for InputMessage {
    fn from(value: &GamepadButtonChangedEvent) -> Self {
        let (button, data) = match value.button {
            GamepadButton::LeftTrigger => (
                Control::Throttle(ThrottleControl::Gamepad(value.button)),
                InputValue::Throttle(value.value),
            ),
            GamepadButton::LeftTrigger2 => (
                Control::Throttle(ThrottleControl::Gamepad(value.button)),
                InputValue::Throttle(value.value),
            ),
            GamepadButton::RightTrigger => (
                Control::Throttle(ThrottleControl::Gamepad(value.button)),
                InputValue::Throttle(value.value),
            ),
            GamepadButton::RightTrigger2 => (
                Control::Throttle(ThrottleControl::Gamepad(value.button)),
                InputValue::Throttle(value.value),
            ),
            _ => (
                Control::Button(Gamepad(value.button)),
                InputValue::Button(value.state.is_pressed()),
            ),
        };
        InputMessage {
            control: button,
            value: data,
            repeated: false,
            device: Some(value.entity),
            window: None,
            timestamp: InputTimestamp {
                time_since_startup: Duration::default(),
                source: crate::timestamp::TimestampSource::Device,
            },
        }
    }
}
impl From<&GamepadButtonStateChangedEvent> for InputMessage {
    fn from(value: &GamepadButtonStateChangedEvent) -> Self {
        InputMessage {
            control: Control::Button(Gamepad(value.button)),
            value: InputValue::Button(value.state.is_pressed()),
            repeated: false,
            device: Some(value.entity),
            window: None,
            timestamp: InputTimestamp {
                time_since_startup: Duration::default(),
                source: crate::timestamp::TimestampSource::Device,
            },
        }
    }
}

/// Creates an [`InputMessage`] for each [`TouchInput`] message.
pub fn touch_input(
    mut touch_input: MessageReader<TouchInput>,
    mut unified_input: MessageWriter<InputMessage>,
) {
    unified_input.write_batch(touch_input.read().map(|touch| InputMessage::from(touch)));
}

impl From<&TouchInput> for InputMessage {
    fn from(value: &TouchInput) -> Self {
        InputMessage {
            control: Control::Delta(DeltaControl::Touchpad(value.id)),
            value: InputValue::Delta(value.position),
            repeated: false,
            device: None,
            window: Some(value.window),
            timestamp: InputTimestamp {
                time_since_startup: Duration::default(),
                source: crate::timestamp::TimestampSource::Device,
            },
        }
    }
}
