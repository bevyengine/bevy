//! A bounded log of the world's change tick against [`Time<Real>`], used to show how long ago a
//! tick happened.
//!
//! One sample is recorded per frame. The log is split into [`LEVELS`] rings of [`LEVEL_LEN`]
//! samples, and each ring keeps every second sample pushed out of the ring before it, so sample
//! spacing doubles from one ring to the next. At 60 fps this covers the last 9.7 hours in 512
//! samples. A tick within the last 32 frames is dated to its frame, and an older tick is dated in
//! time, off by less than 7% of its age. Ticks from before the first sample are dated to it while
//! it is held.

use core::{fmt, time::Duration};

use bevy_ecs::{
    change_detection::{Tick, MAX_CHANGE_AGE},
    resource::Resource,
    system::{If, Res, ResMut, SystemChangeTick},
    world::World,
};
use bevy_time::{Real, Time};

/// The number of samples in each ring of the log.
pub(crate) const LEVEL_LEN: usize = 32;
/// The number of rings in the log, each with twice the sample spacing of the one before it.
pub(crate) const LEVELS: usize = 16;

/// A world change tick and the real time elapsed when it was current.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Sample {
    tick: Tick,
    elapsed: Duration,
}

/// A ring of samples, newest last.
#[derive(Clone, Copy, Debug)]
struct Level {
    samples: [Sample; LEVEL_LEN],
    next: usize,
    len: usize,
    pass_next: bool,
}

impl Default for Level {
    fn default() -> Self {
        Self {
            samples: [Sample::default(); LEVEL_LEN],
            next: 0,
            len: 0,
            pass_next: true,
        }
    }
}

impl Level {
    /// Appends `sample`, returning the oldest sample if the ring was full.
    fn push(&mut self, sample: Sample) -> Option<Sample> {
        let evicted = (self.len == LEVEL_LEN).then(|| self.samples[self.next]);
        self.samples[self.next] = sample;
        self.next = (self.next + 1) % LEVEL_LEN;
        self.len = (self.len + 1).min(LEVEL_LEN);
        evicted
    }

    /// The sample `back` places before the newest one.
    fn get(&self, back: usize) -> Sample {
        self.samples[(self.next + LEVEL_LEN - 1 - back) % LEVEL_LEN]
    }

    /// The oldest sample, if the ring holds any.
    fn oldest(&self) -> Option<Sample> {
        self.len.checked_sub(1).map(|back| self.get(back))
    }

    /// The samples from newest to oldest.
    fn newest_first(&self) -> impl Iterator<Item = Sample> + '_ {
        (0..self.len).map(|back| self.get(back))
    }
}

/// How long ago a tick happened, estimated from a [`TickLog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TickAge {
    /// The tick is at or after the newest sample, recorded this frame.
    ThisFrame,
    /// The tick happened during the frame this many frames before the newest sample.
    Frames(usize),
    /// The tick happened about this long ago.
    Ago(Duration),
    /// The tick is older than the oldest sample still held, which is this old.
    Over(Duration),
}

impl fmt::Display for TickAge {
    /// Writes the age as "this frame", "3 frames ago", "2m 14s ago" or "over 3h 5m ago".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            TickAge::ThisFrame => f.write_str("this frame"),
            TickAge::Frames(1) => f.write_str("1 frame ago"),
            TickAge::Frames(frames) => write!(f, "{frames} frames ago"),
            TickAge::Ago(age) => write!(f, "{} ago", AgeDuration(age)),
            TickAge::Over(age) => write!(f, "over {} ago", AgeDuration(age)),
        }
    }
}

/// An age written as "840ms", "3.4s", "42s", "2m 14s" or "3h 5m".
struct AgeDuration(Duration);

impl fmt::Display for AgeDuration {
    /// Writes the duration in milliseconds below a second, in tenths of a second below ten
    /// seconds, and in its two largest units above that.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = self.0.as_secs();
        match seconds {
            0 => write!(f, "{}ms", self.0.subsec_millis()),
            1..10 => write!(f, "{seconds}.{}s", self.0.subsec_millis() / 100),
            10..60 => write!(f, "{seconds}s"),
            60..3600 => write!(f, "{}m {}s", seconds / 60, seconds % 60),
            _ => write!(f, "{}h {}m", seconds / 3600, seconds % 3600 / 60),
        }
    }
}

/// The world's change tick and [`Time<Real>`] elapsed time, sampled once per frame.
#[derive(Resource, Debug, Default)]
pub(crate) struct TickLog {
    levels: [Level; LEVELS],
    first: Option<Sample>,
}

impl TickLog {
    /// Records that `tick` was current when the real time elapsed was `elapsed`.
    pub(crate) fn record(&mut self, tick: Tick, elapsed: Duration) {
        let mut sample = Sample { tick, elapsed };
        self.first.get_or_insert(sample);
        for level in &mut self.levels {
            let Some(evicted) = level.push(sample) else {
                break;
            };
            let pass = level.pass_next;
            level.pass_next = !pass;
            if !pass {
                break;
            }
            sample = evicted;
        }
        self.forget_expired(tick);
    }

    /// Drops the samples older than [`MAX_CHANGE_AGE`] at `now`, whose ticks can no longer be
    /// compared.
    fn forget_expired(&mut self, now: Tick) {
        for level in self.levels.iter_mut().rev() {
            while let Some(oldest) = level.oldest() {
                if now.get().wrapping_sub(oldest.tick.get()) <= MAX_CHANGE_AGE {
                    return;
                }
                level.len -= 1;
            }
        }
    }

    /// The samples from newest to oldest.
    fn newest_first(&self) -> impl Iterator<Item = Sample> + '_ {
        self.levels.iter().flat_map(Level::newest_first)
    }

    /// The number of samples held.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.levels.iter().map(|level| level.len).sum()
    }

    /// Estimates how long before `elapsed` the given `tick` happened, where `now` is the world's
    /// change tick at `elapsed`, or returns `None` if nothing was recorded. Samples recorded after
    /// `now` are left out.
    ///
    /// A tick older than every sample happened at app start while the first sample recorded is
    /// still held, and reads as at least the oldest age once that sample is gone.
    pub(crate) fn age(&self, tick: Tick, now: Tick, elapsed: Duration) -> Option<TickAge> {
        let out_of_range =
            |sample: &Sample| now.get().wrapping_sub(sample.tick.get()) > MAX_CHANGE_AGE;
        let per_frame = self.levels[0]
            .newest_first()
            .filter(|sample| !out_of_range(sample))
            .count();
        let mut newer: Option<Sample> = None;
        for (frames, older) in self
            .newest_first()
            .filter(|sample| !out_of_range(sample))
            .enumerate()
        {
            if tick == older.tick || tick.is_newer_than(older.tick, now) {
                return Some(match (frames, newer) {
                    (0, _) if per_frame > 0 => TickAge::ThisFrame,
                    (frames, _) if frames < per_frame => TickAge::Frames(frames),
                    (_, Some(newer)) if tick != older.tick => {
                        TickAge::Ago(elapsed.saturating_sub(interpolate(older, newer, tick)))
                    }
                    _ => TickAge::Ago(elapsed.saturating_sub(older.elapsed)),
                });
            }
            newer = Some(older);
        }
        let oldest = newer?;
        let age = elapsed.saturating_sub(oldest.elapsed);
        match self.first == Some(oldest) {
            true => Some(TickAge::Ago(age)),
            false => Some(TickAge::Over(age)),
        }
    }
}

/// The elapsed time at `tick`, linear in ticks between the samples `older` and `newer`.
fn interpolate(older: Sample, newer: Sample, tick: Tick) -> Duration {
    let span = newer.tick.get().wrapping_sub(older.tick.get());
    let part = tick.get().wrapping_sub(older.tick.get());
    let between = newer.elapsed.saturating_sub(older.elapsed).as_nanos();
    let offset = between * u128::from(part) / u128::from(span.max(1));
    older.elapsed + Duration::from_nanos(u64::try_from(offset).unwrap_or(u64::MAX))
}

/// Records the current change tick and real time into the [`TickLog`], once per frame.
pub(crate) fn record_tick_time(
    ticks: SystemChangeTick,
    time: If<Res<Time<Real>>>,
    mut log: ResMut<TickLog>,
) {
    log.record(ticks.this_run(), time.elapsed());
}

/// How long ago `tick` happened in `world`, or `None` if `world` keeps no [`TickLog`].
pub(crate) fn tick_age(world: &World, tick: Tick) -> Option<TickAge> {
    let elapsed = world.get_resource::<Time<Real>>()?.elapsed();
    world
        .get_resource::<TickLog>()?
        .age(tick, world.read_change_tick(), elapsed)
}
