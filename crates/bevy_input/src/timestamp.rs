//! Timing information for input messages.
use core::time::Duration;

#[cfg(feature = "bevy_reflect")]
use bevy_reflect::Reflect;

#[cfg(all(feature = "serialize", feature = "bevy_reflect"))]
use bevy_reflect::{ReflectDeserialize, ReflectSerialize};

/// A timestamp recording the time that an input message was created at.
#[derive(Debug, Hash, Ord, PartialOrd, PartialEq, Eq, Clone, Copy)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, PartialEq, PartialOrd, Hash, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
pub struct InputTimestamp {
    /// The exact time that an input message was created at, measured from `Time::<Real>`.
    pub time_since_startup: Duration,
    /// The source of the input message.
    pub source: TimestampSource,
}

/// The source of an [`InputTimestamp`].
#[derive(Debug, Hash, PartialOrd, Ord, PartialEq, Eq, Clone, Copy)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, PartialEq, Hash, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
pub enum TimestampSource {
    /// An input device created the [`InputTimestamp`].
    Device,
    /// The [`InputTimestamp`] was received from a non-input device.
    Received,
    /// The [`InputTimestamp`] was created from a frame-specific event.
    Frame,
    /// The [`InputTimestamp`] was manually created.
    Synthetic,
}
