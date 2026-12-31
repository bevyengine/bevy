//! Timing information for input messages.
use core::time::Duration;

use bevy_platform::time::Instant;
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
    /// so timestamps from every device and backend can be compared and ordered.
    ///
    /// Inputs can arrive after [`Time<Real>`](bevy_time::Real) was last updated
    /// or before [`Time<Real>`](bevy_time::Real) was first updated,
    /// so this may be later than the current [`Time<Real>::elapsed`](bevy_time::Time::elapsed).
    /// To avoid panics, use [`Duration::saturating_sub`] when measuring how long ago an input occurred.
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

    /// Creates a timestamp at `instant`, measured by `source`.
    ///
    /// `first_update` should be [`Time<Real>::first_update`](Time::first_update), which never changes once set,
    /// so backends can cache it rather than reading [`Time<Real>`] for every input.
    /// Before the first update, or for instants before it, the elapsed time is zero.
    ///
    /// Inputs often arrive after [`Time<Real>`] was last updated,
    /// so these timestamps are often later than [`Time<Real>::elapsed`](Time::elapsed) in the update that processes the input.
    /// If [`Time<Real>`] is controlled manually (such as via [`TimeUpdateStrategy`](bevy_time::TimeUpdateStrategy)),
    /// these timestamps will not be on the same clock as [`Time<Real>::elapsed`](Time::elapsed).
    pub fn from_instant(
        instant: Instant,
        first_update: Option<Instant>,
        source: TimestampSource,
    ) -> Self {
        Self {
            elapsed_time: first_update.map_or(Duration::ZERO, |first_update| {
                instant.saturating_duration_since(first_update)
            }),
            source,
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
    /// Measured when the input was received from the operating system, by Bevy or by an input library.
    ///
    /// Input from the devices (via e.g. winit) is typically received continuously,
    /// but input events are recorded after [`Time<Real>`](bevy_time::Real)
    /// has been updated for the frame.
    Received,
    /// Measured as the [`Time<Real>`](bevy_time::Real) for the frame that the input was received.
    ///
    /// This is usually earlier than the moment the input occurred,
    /// so these timestamps may sort before more precise timestamps for inputs that happened first.
    Frame,
    /// Set by tests, replays, or other virtual input.
    Synthetic,
}
