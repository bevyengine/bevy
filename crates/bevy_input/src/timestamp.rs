//! Timing information for input messages.
use core::time::Duration;

use bevy_time::{Real, Time};

#[cfg(feature = "bevy_reflect")]
use bevy_reflect::{std_traits::ReflectDefault, Reflect};

#[cfg(all(feature = "serialize", feature = "bevy_reflect"))]
use bevy_reflect::{ReflectDeserialize, ReflectSerialize};

/// A timestamp recording the time that an input occurred, with provenance information.
///
/// This is a best effort timestamp; accuracy will vary based on the OS and input device used.
/// See [`TimestampSource`] for more information.
#[derive(Debug, Hash, Ord, PartialOrd, PartialEq, Eq, Clone, Copy)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, Default, PartialEq, PartialOrd, Hash, Clone)
)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    all(feature = "serialize", feature = "bevy_reflect"),
    reflect(Serialize, Deserialize)
)]
pub struct InputTimestamp {
    /// The time the input event occurred at.
    ///
    /// This is measured on the same clock as [`Time<Real>::elapsed`](bevy_time::Time::elapsed),
    /// so timestamps from every device and backend can be compared and ordered,
    /// and compared directly against the current [`Time<Real>`](bevy_time::Real).
    pub elapsed_time: Duration,
    /// How the timing was measured.
    pub source: TimestampSource,
}

/// A [`TimestampSource::Synthetic`] timestamp with an elapsed time of zero.
///
/// This is useful for tests and other virtual input, where the exact time is unimportant.
impl Default for InputTimestamp {
    fn default() -> Self {
        Self::synthetic(Duration::ZERO)
    }
}

impl InputTimestamp {
    /// Creates a [`TimestampSource::Frame`] timestamp at the current [`Time<Real>::elapsed`](Time::elapsed).
    pub fn frame(time: &Time<Real>) -> Self {
        Self {
            elapsed_time: time.elapsed(),
            source: TimestampSource::Frame,
        }
    }

    /// Creates a [`TimestampSource::Synthetic`] timestamp at `elapsed_time`.
    pub const fn synthetic(elapsed_time: Duration) -> Self {
        Self {
            elapsed_time,
            source: TimestampSource::Synthetic,
        }
    }
}

/// How an [`InputTimestamp`] was measured.
///
/// Every source is measured on the same clock as [`Time<Real>::elapsed`](bevy_time::Time::elapsed), so timestamps from different sources can be compared.
/// Timing-sensitive games (such as rhythm games) can check the source to decide how far to trust a timestamp.
///
/// The variants are arranged in a most-to-least-precise order (hence the [`Ord`] impl).
/// Generally speaking, libraries should attempt to use the most precise timestamp
/// they have access to for any OS / device combination,
/// falling back to less precise options as needed.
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
    /// Reported by the operating system or input library when the input occurred.
    Device,
    /// Measured when Bevy received the input from the operating system or input library.
    Received,
    /// Measured as the [`Time<Real>`](bevy_time::Real) for the frame that the input was received.
    Frame,
    /// Set by tests, replays, or other virtual input.
    Synthetic,
}
