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
    conversion::ConvertedControl,
    gamepad::{GamepadAxis, GamepadButton},
    keyboard::KeyCode,
    mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseButton},
    timestamp::InputTimestamp,
    touch::Touch,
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
    /// The [`Control`] variant that is produced by this message.
    /// When evaluating each `InputMessage`, this should be the field you read from.
    ///
    /// By default, this value will contain the [`Control`] variant produced by the input (for example, `Control::Button(ButtonControl::PhysicalKey(KeyCode::KeyW))` for a `W` key press on a keyboard).
    ///
    /// If you're using input conversion, this value is the converted [`Control`] variant, not the source [`Control`].
    /// To see which [`Control`] variant was actually pressed for a converted input, see the `source` field.
    pub control: Control,
    /// Which control was originally pressed, moved or otherwise activated.
    ///
    /// This field is intended for debugging purposes only.
    /// When evaluating each `InputMessage` for evaluating actions or gameplay, you should read the `control` field instead of this.
    /// If an input is not using input conversion (i.e. it does not have a conversion entry inside of the [`ConvertedInputs`](crate::conversion::ConvertedInputs) resource), this field will read `None`.
    pub source: Option<Control>,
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
#[derive(Debug, PartialEq, Eq, Hash, Clone, Copy)]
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
    /// The location of a physical key on a US QWERTY-styled keyboard ("J", or "Space").
    ///
    /// You should prefer this variant for keyboard input when you want to respond to the **physical keyboard key** being pressed, not the character that the key represents.
    PhysicalKey(KeyCode),
    /// A `char` type (Unicode scalar value), used in place of winit's `Key` type.
    /// This represents the actual value that is produced when pressing a key on a keyboard (regardless of the keyboard's layout) as determined by the host computer's system language.
    ///
    /// You should prefer this variant for keyboard input when you want to respond to the **character** being pressed, not the physical key.
    /// Keep in mind that capitalizations ("A" vs. "a") have different Unicode values, meaning they won't provide the same `CharacterKey` values.
    CharacterKey(char),
    /// A button on a mouse, like "Mouse1" or "Mouse4".
    Mouse(MouseButton),
    /// A button on a gamepad ("North", "Start", "`DPadLeft`").
    Gamepad(GamepadButton),
    /// A button used alongside another button to create a "shortcut" ("Ctrl", "Shift").
    Modifier(ModifierKey),
    // Custom(InputId),
}

/// A specific key used alongside another keyboard key to create a "shortcut".
#[derive(Debug, PartialEq, Eq, Hash, Clone, Copy)]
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
    /// A converted axis type that is simulated from a [`ThrottleControl`].
    FromThrottle {
        /// The [`ThrottleControl`] variant to convert from.
        control: ThrottleControl,
        /// A signed float value that indicates which axis direction (`0.0` to `1.0`, or `-1.0` to `0.0`) the [`ThrottleControl`] value converts to.
        direction: f32,
    },
    /// A converted dual axis type that is simulated from a [`DeltaControl`].
    FromDelta {
        /// The [`DeltaControl`] variant to convert from.
        control: DeltaControl,
        /// A rotation value that indicates which axis direction (`0.0` to `1.0`, or `-1.0` to `0.0`) the [`DeltaControl`] value converts to.
        direction: Rot2,
    }, // Custom(InputId)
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
    /// A converted dual axis type that is simulated from a [`DeltaControl`].
    FromDelta {
        /// The [`DeltaControl`] variant to convert from.
        control: DeltaControl,
    }, // Custom(InputId)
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
