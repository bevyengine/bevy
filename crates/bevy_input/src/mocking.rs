//! Simulating input values of one input type based on a different input type.
use bevy_ecs::resource::Resource;
use bevy_math::Rot2;

use bevy_platform::collections::HashMap;

use crate::unified::{AxisControl, ButtonControl, DeltaControl, DualAxisControl, ThrottleControl};

#[cfg(feature = "bevy_reflect")]
use bevy_reflect::Reflect;

#[cfg(all(feature = "serialize", feature = "bevy_reflect"))]
use bevy_reflect::{ReflectDeserialize, ReflectSerialize};

/// A resource holding a pair of values: a [`Control`](crate::unified::Control) input value for the actual input being activated, and a [`MockedControl`] input value representing the converted value that is output.
#[derive(Resource, Debug, Clone, PartialEq)]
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
pub struct MockedInputs(pub HashMap<ButtonControl, MockedControl>);

/// A simulated [`Control`](crate::unified::Control) value that is created from a different [`Control`](crate::unified::Control) variant.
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
pub enum MockedControl {
    /// A "button"-like input, which can be pressed or released.
    Button {
        /// The [`ButtonControl`] variant that should be simulated.
        button: ButtonControl,
        /// A threshold value that the source input needs to hit before the mocked button is "pressed".
        threshold: Option<f32>,
        /// A single axis direction that maps to the value of a button "press".
        direction: Option<f32>,
        /// A dual axis rotation that maps to the value of a button "press".
        wedge: Option<Rot2>,
        /// Whether the conversion should prevent quick, successive changes to the [`ThrottleControl`] value from activating "pressed" and "released" events.
        hysteresis: bool,
    },
    /// An input that actuates between a value of `0.0` and `1.0`.
    Throttle {
        /// The [`ThrottleControl`] variant that should be simulated.
        throttle: ThrottleControl,
        /// A single axis direction that maps to the throttle's `0.0` to `1.0` value.
        direction: Option<f32>,
        /// A dual axis rotation that maps to the throttle's `0.0` to `1.0` value.
        wedge: Option<Rot2>,
    },
    /// An input that actuates between a value of `-1.0` and `1.0`.
    Axis {
        /// The [`AxisControl`] variant that should be simulated.
        axis: AxisControl,
        /// A single direction to map to the axis' `-1.0` and `1.0` values.
        direction: Option<f32>,
        /// A single rotation to map to the axis' `-1.0` and `1.0` values.
        wedge: Option<Rot2>,
    },
    /// A two dimensional input that actuates between `(-1.0, -1.0)` and `(1.0, 1.0)`.
    DualAxis {
        /// The [`DualAxisControl`] variant that should be simulated.
        dual: DualAxisControl,
    },
    /// An accumulated input that tracks the distance moved from the last measurement.
    Delta {
        /// The [`DeltaControl`] variant that should be simulated.
        delta: DeltaControl,
    },
}
