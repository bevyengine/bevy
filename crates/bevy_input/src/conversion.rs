//! Simulate input values of one input type using a different input type.
use bevy_ecs::resource::Resource;
use bevy_math::Rot2;

use bevy_platform::collections::HashMap;

use crate::unified::{AxisControl, ButtonControl, DeltaControl, DualAxisControl, ThrottleControl};

#[cfg(feature = "bevy_reflect")]
use bevy_reflect::Reflect;

#[cfg(all(feature = "serialize", feature = "bevy_reflect"))]
use bevy_reflect::{ReflectDeserialize, ReflectSerialize};

/// A resource holding a pair of values: a [`Control`](crate::unified::Control) input value for the actual input being activated, and a [`ConvertedControl`] input value representing the converted value that is output.
#[derive(Resource, Debug, Default, Clone, PartialEq)]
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
pub struct ConvertedInputs(pub HashMap<ButtonControl, ConvertedControl>);

/// A converted [`Control`](crate::unified::Control) value that is created from a different [`Control`](crate::unified::Control) variant.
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
pub enum ConvertedControl {
    /// A converted button type that is simulated from a [`ThrottleControl`] value.
    ButtonFromThrottle {
        /// The [`ButtonControl`] variant that should be simulated.
        button: ButtonControl,
        /// A threshold value that the source input needs to hit before the mocked button is "pressed".
        ///
        /// For example, if this is set to `Some(0.5)`, then the input throttle would have to be actuated beyond `0.5` (held more than halfway down) before the converted button would be "pressed".
        threshold: Option<f32>,
        /// Whether the conversion should prevent quick, successive changes to the [`ThrottleControl`] value from activating "pressed" and "released" events.
        hysteresis: bool,
    },
    /// A converted button type that is simulated from an [`AxisControl`] value.
    ButtonFromAxis {
        /// The [`ButtonControl`] variant that should be simulated.
        button: ButtonControl,
        /// The signed direction (either `0.0` to `1.0` or `-1.0` to `0.0`) of the [`AxisControl`] that will map to the value of a button "press".
        direction: f32,
        /// A threshold value that the [`AxisControl`] needs to reach before the mocked button reaches a "pressed" state.
        ///
        /// For example, if this is set to `Some(0.5)`, then the input axis would have to be moved beyond `0.5` before the converted button would be "pressed".
        threshold: Option<f32>,
    },
    /// A converted button type that is simulated from a [`DualAxisControl`] value.
    ButtonFromDualAxis {
        /// The [`ButtonControl`] variant that should be simulated.
        button: ButtonControl,
        /// A rotation that maps to the value of a button "press".
        wedge_start: Rot2,
        /// A rotation that maps to the value of a button "release".
        wedge_end: Rot2,
        /// The values representing in order:
        /// - Livezone Lowerbound: the value below which inputs will be rounded down to -1.0.
        /// - Deadzone Lowerbound: the value above which negative inputs will be rounded up to 0.0.
        /// - Deadzone Upperbound: the value below which positive inputs will be rounded down to 0.0.
        /// - Livezone Upperbound: the value above which inputs will be rounded up to 1.0.
        deadzone: Option<(f32, f32, f32, f32)>,
    },
    /// A converted button type that is simulated from a [`DeltaControl`] value.
    ButtonFromDelta {
        /// The [`ButtonControl`] variant that should be simulated.
        button: ButtonControl,
        /// A rotation that maps to the value of a button "press".
        wedge_start: Rot2,
        /// A rotation that maps to the value of a button "release".
        wedge_end: Rot2,
        /// The values representing in order:
        /// - Livezone Lowerbound: the value below which inputs will be rounded down to -1.0.
        /// - Deadzone Lowerbound: the value above which negative inputs will be rounded up to 0.0.
        /// - Deadzone Upperbound: the value below which positive inputs will be rounded down to 0.0.
        /// - Livezone Upperbound: the value above which inputs will be rounded up to 1.0.
        deadzone: Option<(f32, f32, f32, f32)>,
    },
    /// Simulates a generic "button"-like input, which can be pressed or released.
    ///
    /// If you know that your source input type is similar to an existing control type, we recommend using one of the previous `Button` mock controls.
    GenericButton {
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
    /// A converted throttle type that is simulated from an [`AxisControl`].
    ThrottleFromAxis {
        /// The [`ThrottleControl`] variant that should be simulated.
        throttle: ThrottleControl,
        /// A signed float value that determines which [`AxisControl`] direction is converted into the [`ThrottleControl`].
        direction: f32,
    },
    /// A converted throttle type that is simulated from a [`DualAxisControl`].
    ThrottleFromDualAxis {
        /// The [`ThrottleControl`] variant that should be simulated.
        throttle: ThrottleControl,
        /// A rotation value that determines which [`DualAxisControl`] direction is converted into the [`ThrottleControl`].
        direction: Rot2,
    },
    /// A converted throttle type that is simulated from a [`DeltaControl`].
    ThrottleFromDelta {
        /// The [`ThrottleControl`] variant that should be simulated.
        throttle: ThrottleControl,
        /// A rotation value that determines which [`DeltaControl`] direction is converted into the [`ThrottleControl`].
        direction: Rot2,
    },
    /// Simulates a generic throttle input that actuates between a value of `0.0` and `1.0`.
    ///
    /// If you know that your source input type is similar to an existing control type, we recommend using one of the previous `Throttle` mock controls.
    GenericThrottle {
        /// The [`ThrottleControl`] variant that should be simulated.
        throttle: ThrottleControl,
        /// A single axis direction that maps to the throttle's `0.0` to `1.0` value.
        direction: Option<f32>,
        /// A dual axis rotation that maps to the throttle's `0.0` to `1.0` value.
        wedge: Option<Rot2>,
    },
    /// A converted axis type that is simulated from a [`ThrottleControl`].
    AxisFromThrottle {
        /// The [`AxisControl`] variant that should be simulated.
        axis: AxisControl,
        /// A signed float value that indicates which axis direction (`0.0` to `1.0`, or `-1.0` to `0.0`) the [`ThrottleControl`] value converts to.
        direction: f32,
    },
    /// A converted dual axis type that is simulated from a [`DeltaControl`].
    AxisFromDelta {
        /// The [`AxisControl`] variant that should be simulated.
        axis: AxisControl,
        /// A rotation value that indicates which axis direction (`0.0` to `1.0`, or `-1.0` to `0.0`) the [`DeltaControl`] value converts to.
        direction: Rot2,
    },
    /// Simulates a generic axis input that actuates between a value of `-1.0` and `1.0`.
    ///
    /// If you know that your source input type is similar to an existing control type, we recommend using one of the previous `Axis` mock controls.
    GenericAxis {
        /// The [`AxisControl`] variant that should be simulated.
        axis: AxisControl,
        /// A single direction to map to the axis' `-1.0` and `1.0` values.
        direction: Option<f32>,
        /// A single rotation to map to the axis' `-1.0` and `1.0` values.
        wedge: Option<Rot2>,
    },
    /// A converted dual axis type that is simulated from a [`DeltaControl`].
    DualAxisFromDelta {
        /// The [`DualAxisControl`] variant that should be simulated.
        dual: DualAxisControl,
    },
    /// Simulates a generic two dimensional input that actuates between `(-1.0, -1.0)` and `(1.0, 1.0)`.
    ///
    /// If you know that your source input type is similar to an existing control type, we recommend using one of the previous `DualAxis` mock controls.
    GenericDualAxis {
        /// The [`DualAxisControl`] variant that should be simulated.
        dual: DualAxisControl,
    },
    /// Simulates a generic accumulated input that tracks the distance moved from the last measurement.
    ///
    /// If you know that your source input type is similar to an existing control type, we recommend using one of the previous `Delta` mock controls.
    GenericDelta {
        /// The [`DeltaControl`] variant that should be simulated.
        delta: DeltaControl,
    },
}
