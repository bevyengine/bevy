use bevy_ecs_macros::Event;
use bevy_platform::sync::atomic::{AtomicU32, Ordering};
#[cfg(feature = "bevy_reflect")]
use bevy_reflect::Reflect;
use core::{
    cell::UnsafeCell,
    fmt::{self, Debug, Formatter},
    panic::Location,
};

use crate::change_detection::{MaybeLocation, MAX_CHANGE_AGE, MAX_SUMMARY_AGE};

/// A value that tracks when a system ran relative to other systems.
/// This is used to power change detection.
///
/// *Note* that a system that hasn't been run yet has a `Tick` of 0.
#[derive(Copy, Clone, Default, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, Hash, PartialEq, Clone)
)]
pub struct Tick {
    tick: u32,
}

impl Tick {
    /// The maximum relative age for a change tick.
    /// The value of this is equal to [`MAX_CHANGE_AGE`].
    ///
    /// Since change detection will not work for any ticks older than this,
    /// ticks are periodically scanned to ensure their relative values are below this.
    pub const MAX: Self = Self::new(MAX_CHANGE_AGE);

    /// Creates a new [`Tick`] wrapping the given value.
    #[inline]
    pub const fn new(tick: u32) -> Self {
        Self { tick }
    }

    /// Gets the value of this change tick.
    #[inline]
    pub const fn get(self) -> u32 {
        self.tick
    }

    /// Sets the value of this change tick.
    #[inline]
    pub fn set(&mut self, tick: u32) {
        self.tick = tick;
    }

    /// Returns `true` if this `Tick` occurred since the system's `last_run`.
    ///
    /// `this_run` is the current tick of the system, used as a reference to help deal with wraparound.
    #[inline]
    pub fn is_newer_than(self, last_run: Tick, this_run: Tick) -> bool {
        // This works even with wraparound because the world tick (`this_run`) is always "newer" than
        // `last_run` and `self.tick`, and we scan periodically to clamp `ComponentTicks` values
        // so they never get older than `u32::MAX` (the difference would overflow).
        //
        // The clamp here ensures determinism (since scans could differ between app runs).
        // Clamping `ticks_since_insert` is not needed, since any value `>= MAX_CHANGE_AGE` results in `false`.
        let ticks_since_insert = this_run.relative_to(self).tick;
        let ticks_since_system = this_run.relative_to(last_run).tick.min(MAX_CHANGE_AGE);

        ticks_since_system > ticks_since_insert
    }

    /// Returns a change tick representing the relationship between `self` and `other`.
    #[inline]
    pub(crate) fn relative_to(self, other: Self) -> Self {
        let tick = self.tick.wrapping_sub(other.tick);
        Self { tick }
    }

    /// Wraps this change tick's value if it exceeds [`Tick::MAX`].
    ///
    /// Returns `true` if wrapping was performed. Otherwise, returns `false`.
    #[inline]
    pub fn check_tick(&mut self, check: CheckChangeTicks) -> bool {
        let age = check.present_tick().relative_to(*self);
        // This comparison assumes that `age` has not overflowed `u32::MAX` before, which will be true
        // so long as this check always runs before that can happen.
        if age.get() > Self::MAX.get() {
            *self = check.present_tick().relative_to(Self::MAX);
            true
        } else {
            false
        }
    }
}

/// A snapshot of a summary tick representing a group of ticks.
///
/// Used to determine whether any of the summarized ticks may have changed.
#[derive(Debug, Clone, Copy)]
pub struct SummaryTick(Tick);

impl SummaryTick {
    /// Creates a conservative summary tick that indicates possible changes
    /// for the given system run.
    #[inline]
    pub(crate) fn conservative(this_run: Tick) -> Self {
        Self(Tick::new(this_run.get().wrapping_add(1)))
    }

    /// Returns `true` if any of the summarized ticks may have changed
    /// since the system's last run.
    ///
    /// A return value of `false` guarantees that none of the summarized
    /// ticks have changed. A return value of `true` does not guarantee
    /// that any changes have occurred.
    #[inline]
    pub fn may_have_changed(&self, last_run: Tick, this_run: Tick) -> bool {
        // Check if the summary tick is ahead or within the system's change detection window.
        // Use `< 0` instead of `> 0` to allow branching directly on the sign flag.
        this_run.relative_to(self.0).tick.cast_signed() < 0
            || this_run.relative_to(last_run).tick.min(MAX_CHANGE_AGE)
                > this_run.relative_to(self.0).tick
    }
}

/// A summary of a group of ticks that supports concurrent updates.
///
/// It can summarize ticks for an entire column, a subset of its rows, or any
/// other group of ticks used to accelerate change detection.
///
/// Read-only snapshots are provided through [`SummaryTick`].
pub struct AtomicSummaryTick {
    tick: AtomicU32,
}

impl AtomicSummaryTick {
    /// Creates a summary tick for an empty group of ticks.
    ///
    /// The supplied `change_tick` must be the current world change tick.
    pub(crate) fn new(change_tick: Tick) -> Self {
        // Start at the oldest valid tick, as if the summary had just been clamped
        // by `check_tick`. This allows previously stored component ticks to
        // update the summary without introducing false negatives.
        Self {
            tick: AtomicU32::new(change_tick.get().wrapping_sub(MAX_SUMMARY_AGE)),
        }
    }

    /// Returns a snapshot of the summary tick using relaxed atomic ordering.
    #[inline]
    pub fn get(&self) -> SummaryTick {
        SummaryTick(Tick::new(self.tick.load(Ordering::Relaxed)))
    }

    /// Updates the summary with the given tick if it is newer.
    ///
    /// The supplied tick must be within an unambiguous comparison range
    /// of the current summary tick. This is ensured for current system
    /// ticks by periodic change tick checks.
    ///
    /// This method can be called concurrently from multiple threads.
    /// The update uses relaxed atomic ordering and does not synchronize
    /// access to other memory locations.
    pub fn update(&self, new_tick: Tick) {
        let new = new_tick.get();
        // TODO: Replace this with `try_update` once portable_atomic adds support.
        // https://github.com/taiki-e/portable-atomic/issues/259
        let mut cur = self.tick.load(Ordering::Relaxed);

        // Use `< 0` instead of `> 0` to allow branching directly on the sign flag.
        while cur.wrapping_sub(new).cast_signed() < 0 {
            match self
                .tick
                .compare_exchange_weak(cur, new, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    /// Updates the summary with the given tick if it is newer, using exclusive access.
    ///
    /// Equivalent to [`Self::update_clamped`] with both arguments set to `tick`.
    /// The supplied tick must be within the unambiguous comparison range
    /// of the current summary tick.
    pub(crate) fn update_max(&mut self, tick: Tick) {
        let cur = self.tick.get_mut();
        let new = tick.get();

        // Use `< 0` instead of `> 0` to allow branching directly on the sign flag.
        if cur.wrapping_sub(new).cast_signed() < 0 {
            *cur = new;
        }
    }

    /// Updates the summary with the given `tick` if it is newer, using exclusive access
    /// and clamping its age.
    ///
    /// The supplied `this_run` must be the current world change tick and is used
    /// as the reference point for interpreting the age of `tick`.
    pub(crate) fn update_clamped(&mut self, tick: Tick, this_run: Tick) {
        let age = this_run.relative_to(tick).get().min(MAX_SUMMARY_AGE);
        let tick = this_run.relative_to(Tick::new(age));

        self.update_max(tick);
    }

    /// Clamps the summary tick age to preserve unambiguous tick ordering.
    ///
    /// Unlike regular change ticks, summary ticks must remain within half of
    /// the tick range to distinguish older ticks from newer ones across wraparound.
    ///
    /// Advancing the summary tick is conservative: it may produce false positives
    /// but must never cause actual changes to be missed.
    #[inline]
    pub(crate) fn check_tick(&mut self, check: CheckChangeTicks) {
        let present = check.present_tick();
        let tick = self.tick.get_mut();

        // Clamp the age relative to the current world tick rather than using
        // `update`, which relies on unambiguous wrap-aware tick ordering.
        if present.get().wrapping_sub(*tick) > MAX_SUMMARY_AGE {
            *tick = present.get().wrapping_sub(MAX_SUMMARY_AGE);
        }
    }
}

impl Debug for AtomicSummaryTick {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("AtomicSummaryTick")
            .field("tick", &self.tick.load(Ordering::Relaxed))
            .finish()
    }
}

/// An [`Event`] that can be used to maintain [`Tick`]s in custom data structures, enabling to make
/// use of bevy's periodic checks that clamps ticks to a certain range, preventing overflows and thus
/// keeping methods like [`Tick::is_newer_than`] reliably return `false` for ticks that got too old.
///
/// # Example
///
/// Here a schedule is stored in a custom resource. This way the systems in it would not have their change
/// ticks automatically updated via [`World::check_change_ticks`](crate::world::World::check_change_ticks),
/// possibly causing `Tick`-related bugs on long-running apps.
///
/// To fix that, add an observer for this event that calls the schedule's
/// [`Schedule::check_change_ticks`](bevy_ecs::schedule::Schedule::check_change_ticks).
///
/// ```
/// use bevy_ecs::prelude::*;
/// use bevy_ecs::change_detection::CheckChangeTicks;
///
/// #[derive(Resource)]
/// struct CustomSchedule(Schedule);
///
/// # let mut world = World::new();
/// world.add_observer(|check: On<CheckChangeTicks>, mut schedule: ResMut<CustomSchedule>| {
///     schedule.0.check_change_ticks(*check);
/// });
/// ```
#[derive(Debug, Clone, Copy, Event)]
pub struct CheckChangeTicks(pub(crate) Tick);

impl CheckChangeTicks {
    /// Get the present `Tick` that other ticks get compared to.
    pub fn present_tick(self) -> Tick {
        self.0
    }
}

/// Interior-mutable access to the [`Tick`]s of a single component or resource.
#[derive(Copy, Clone, Debug)]
pub struct ComponentTickCells<'a> {
    /// The tick indicating when the value was added to the world.
    pub added: &'a UnsafeCell<Tick>,
    /// The tick indicating the last time the value was modified.
    pub changed: &'a UnsafeCell<Tick>,
    /// The calling location that last modified the value.
    pub changed_by: MaybeLocation<&'a UnsafeCell<&'static Location<'static>>>,
    /// The summary tick for the column, if the component is dense and has a
    /// summary tick.
    pub summary_tick: Option<&'a AtomicSummaryTick>,
}

/// Records when a component or resource was added and when it was last mutably dereferenced (or added).
#[derive(Copy, Clone, Debug)]
#[cfg_attr(feature = "bevy_reflect", derive(Reflect), reflect(Debug, Clone))]
pub struct ComponentTicks {
    /// Tick recording the time this component or resource was added.
    pub added: Tick,

    /// Tick recording the time this component or resource was most recently changed.
    pub changed: Tick,
}

impl ComponentTicks {
    /// Returns `true` if the component or resource was added after the system last ran
    /// (or the system is running for the first time).
    #[inline]
    pub fn is_added(&self, last_run: Tick, this_run: Tick) -> bool {
        self.added.is_newer_than(last_run, this_run)
    }

    /// Returns `true` if the component or resource was added or mutably dereferenced after the system last ran
    /// (or the system is running for the first time).
    #[inline]
    pub fn is_changed(&self, last_run: Tick, this_run: Tick) -> bool {
        self.changed.is_newer_than(last_run, this_run)
    }

    /// Creates a new instance with the same change tick for `added` and `changed`.
    pub fn new(change_tick: Tick) -> Self {
        Self {
            added: change_tick,
            changed: change_tick,
        }
    }

    /// Manually sets the change tick.
    ///
    /// This is normally done automatically via the [`DerefMut`](core::ops::DerefMut) implementation
    /// on [`Mut<T>`](crate::change_detection::Mut), [`ResMut<T>`](crate::change_detection::ResMut), etc.
    /// However, components and resources that make use of interior mutability might require manual updates.
    ///
    /// # Example
    /// ```no_run
    /// # use bevy_ecs::{world::World, change_detection::ComponentTicks};
    /// let world: World = unimplemented!();
    /// let component_ticks: ComponentTicks = unimplemented!();
    ///
    /// component_ticks.set_changed(world.read_change_tick());
    /// ```
    #[inline]
    pub fn set_changed(&mut self, change_tick: Tick) {
        self.changed = change_tick;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod summary_tick {
        use super::*;
        use crate::change_detection::CHECK_TICK_THRESHOLD;

        fn summary(tick: u32) -> AtomicSummaryTick {
            AtomicSummaryTick {
                tick: AtomicU32::new(tick),
            }
        }

        #[test]
        fn before_window() {
            let last_run = Tick::new(100);
            let this_run = Tick::new(200);
            let summary = SummaryTick(Tick::new(99));

            assert!(!summary.may_have_changed(last_run, this_run));
        }

        #[test]
        fn at_window_start() {
            let last_run = Tick::new(100);
            let this_run = Tick::new(200);
            let summary = SummaryTick(last_run);

            assert!(!summary.may_have_changed(last_run, this_run));
        }

        #[test]
        fn at_window_end() {
            let last_run = Tick::new(100);
            let this_run = Tick::new(200);
            let summary = SummaryTick(this_run);

            assert!(summary.may_have_changed(last_run, this_run));
        }

        #[test]
        fn with_wraparound() {
            let last_run = Tick::new(u32::MAX - 10);
            let this_run = Tick::new(10);

            assert!(SummaryTick(Tick::new(u32::MAX)).may_have_changed(last_run, this_run));
            assert!(SummaryTick(Tick::new(0)).may_have_changed(last_run, this_run));
            assert!(!SummaryTick(Tick::new(u32::MAX - 11)).may_have_changed(last_run, this_run));
        }

        #[test]
        fn in_future() {
            let last_run = Tick::new(100);
            let this_run = Tick::new(200);
            let summary = SummaryTick(Tick::new(201));

            assert!(summary.may_have_changed(last_run, this_run));
        }

        #[test]
        fn in_future_with_wraparound() {
            let last_run = Tick::new(u32::MAX - 10);
            let this_run = Tick::new(u32::MAX);
            let summary = SummaryTick(Tick::new(0));

            assert!(summary.may_have_changed(last_run, this_run));
        }

        #[test]
        fn at_max_age() {
            let this_run = Tick::new(MAX_SUMMARY_AGE);
            let summary = SummaryTick(Tick::new(0));

            // The summary tick is at the start of the change detection window.
            assert!(!summary.may_have_changed(Tick::new(0), this_run));
            // The summary tick is within the change detection window.
            assert!(summary.may_have_changed(Tick::new(u32::MAX), this_run));
        }

        #[test]
        fn with_empty_window() {
            let tick = Tick::new(100);

            assert!(!SummaryTick(tick).may_have_changed(tick, tick));
            assert!(SummaryTick(Tick::new(101)).may_have_changed(tick, tick));
        }

        #[test]
        fn with_large_change_window() {
            let last_run = Tick::new(0);
            let this_run = Tick::new(MAX_CHANGE_AGE);
            let summary = SummaryTick(Tick::new(MAX_CHANGE_AGE - 1));

            // The summary tick is within the system's change detection window,
            // even though its distance from `last_run` exceeds half the tick range.
            assert!(summary.may_have_changed(last_run, this_run));
        }

        #[test]
        fn beyond_max_change_age() {
            let last_run = Tick::new(0);
            let this_run = Tick::new(MAX_CHANGE_AGE + 100);
            let summary = SummaryTick(Tick::new(MAX_CHANGE_AGE));

            // Changes must still be detected when the system's change detection
            // window exceeds MAX_CHANGE_AGE.
            assert!(summary.may_have_changed(last_run, this_run));
        }

        #[test]
        fn future_with_max_change_age() {
            let last_run = Tick::new(0);
            let this_run = Tick::new(MAX_CHANGE_AGE);
            let summary = SummaryTick(Tick::new(MAX_CHANGE_AGE + 1));

            // A future summary tick must be conservatively treated as changed,
            // even when the system's change detection window spans MAX_CHANGE_AGE.
            assert!(summary.may_have_changed(last_run, this_run));
        }

        #[test]
        fn update_with_newer_tick() {
            let summary = summary(0);

            summary.update(Tick::new(10));
            summary.update(Tick::new(20));

            // A newer tick replaces the current summary tick.
            assert_eq!(summary.get().0, Tick::new(20));
        }

        #[test]
        fn update_with_older_tick() {
            let summary = summary(0);

            summary.update(Tick::new(20));
            summary.update(Tick::new(10));

            // An older tick must not overwrite a newer summary tick.
            assert_eq!(summary.get().0, Tick::new(20));
        }

        #[test]
        fn update_with_wraparound() {
            let summary = summary(u32::MAX - 1);

            summary.update(Tick::new(1));
            summary.update(Tick::new(u32::MAX));

            // The newest tick must be retained across wraparound.
            assert_eq!(summary.get().0, Tick::new(1));
        }

        #[test]
        fn conservative() {
            let last_run = Tick::new(100);
            let this_run = Tick::new(200);
            let summary = SummaryTick::conservative(this_run);

            // A conservative summary must indicate possible changes.
            assert!(summary.may_have_changed(last_run, this_run));
        }

        #[test]
        fn conservative_with_empty_window() {
            let this_run = Tick::new(100);
            let summary = SummaryTick::conservative(this_run);

            // A conservative summary must indicate possible changes even when the window is empty.
            assert!(summary.may_have_changed(this_run, this_run));
        }

        #[test]
        fn conservative_with_wraparound() {
            let last_run = Tick::new(u32::MAX - 1);
            let this_run = Tick::new(u32::MAX);
            let summary = SummaryTick::conservative(this_run);

            // A conservative summary must remain valid across tick wraparound.
            assert!(summary.may_have_changed(last_run, this_run));
            assert!(summary.may_have_changed(this_run, this_run));
        }

        #[test]
        fn update_after_check_tick() {
            let mut summary = summary(0);
            let present = Tick::new(MAX_SUMMARY_AGE + CHECK_TICK_THRESHOLD);

            summary.check_tick(CheckChangeTicks(present));

            // An older tick must not overwrite the clamped summary tick.
            summary.update(Tick::new(CHECK_TICK_THRESHOLD - 1));
            assert_eq!(summary.get().0, Tick::new(CHECK_TICK_THRESHOLD));

            // A newer tick must still advance the summary tick after clamping.
            summary.update(present);
            assert_eq!(summary.get().0, present);
        }

        #[test]
        fn new_at_max_age() {
            let present = Tick::new(MAX_SUMMARY_AGE + 100);
            let mut summary = AtomicSummaryTick::new(present);

            // A new summary tick starts at the maximum allowed age.
            assert_eq!(summary.get().0, Tick::new(100));

            summary.check_tick(CheckChangeTicks(present));

            assert_eq!(summary.get().0, Tick::new(100));

            summary.check_tick(CheckChangeTicks(Tick::new(present.get() + 1)));

            assert_eq!(summary.get().0, Tick::new(101));
        }

        #[test]
        fn new_with_wraparound() {
            let present = Tick::new(100);
            let summary = AtomicSummaryTick::new(present);

            // The initial summary tick must account for tick wraparound.
            assert_eq!(
                summary.get().0,
                Tick::new(100u32.wrapping_sub(MAX_SUMMARY_AGE))
            );
            assert!(!summary.get().may_have_changed(Tick::new(0), present));
        }

        #[test]
        fn update_max_with_older_tick() {
            let mut summary = summary(0);

            summary.update_max(Tick::new(20));
            summary.update_max(Tick::new(10));

            // An older tick must not overwrite a newer summary tick.
            assert_eq!(summary.get().0, Tick::new(20));
        }

        #[test]
        fn update_max_with_wraparound() {
            let mut summary = summary(u32::MAX - 1);

            summary.update_max(Tick::new(1));
            summary.update_max(Tick::new(u32::MAX));

            // The newest tick must be retained across wraparound.
            assert_eq!(summary.get().0, Tick::new(1));
        }

        #[test]
        fn update_clamped_with_older_tick() {
            let this_run = Tick::new(100);
            let mut summary = AtomicSummaryTick::new(this_run);

            summary.update_clamped(this_run, this_run);
            summary.update_clamped(Tick::new(50), this_run);

            // An older tick must not overwrite a newer summary tick.
            assert_eq!(summary.get().0, this_run);
        }

        #[test]
        fn update_clamped_with_old_tick() {
            let this_run = Tick::new(MAX_CHANGE_AGE);
            let mut summary = AtomicSummaryTick::new(this_run);

            summary.update_clamped(Tick::new(0), this_run);

            // Clamp the age before comparing ticks to avoid ambiguous ordering.
            assert_eq!(summary.get().0, Tick::new(MAX_CHANGE_AGE - MAX_SUMMARY_AGE));
        }

        #[test]
        fn check_tick_recent() {
            let mut summary = summary(100);
            let present = Tick::new(200);

            summary.check_tick(CheckChangeTicks(present));

            // A recent summary tick must remain unchanged.
            assert_eq!(summary.get().0, Tick::new(100));
        }

        #[test]
        fn check_tick_at_max_age() {
            let mut summary = summary(100);
            let present = Tick::new(MAX_SUMMARY_AGE + 100);

            summary.check_tick(CheckChangeTicks(present));

            // A summary tick at the maximum allowed age must remain unchanged.
            assert_eq!(summary.get().0, Tick::new(100));
        }

        #[test]
        fn check_tick_beyond_max_age() {
            let mut summary = summary(100);
            let present = Tick::new(MAX_SUMMARY_AGE + 101);

            summary.check_tick(CheckChangeTicks(present));

            // An expired summary tick must be advanced to the maximum allowed age.
            assert_eq!(summary.get().0, Tick::new(101));
        }

        #[test]
        fn check_tick_with_wraparound() {
            let mut summary = summary(u32::MAX - 100);
            let present = Tick::new(MAX_SUMMARY_AGE - 50);

            summary.check_tick(CheckChangeTicks(present));

            // Clamping must account for tick wraparound.
            assert_eq!(summary.get().0, Tick::new(u32::MAX - 49));
        }

        #[test]
        fn beyond_max_age_between_checks() {
            let mut summary = summary(0);
            let last_run = Tick::new(1);

            // The summary is within `MAX_SUMMARY_AGE`, so it is not clamped.
            summary.check_tick(CheckChangeTicks(Tick::new(MAX_SUMMARY_AGE)));

            // Before the next check, both ticks exceed `MAX_SUMMARY_AGE`,
            // but the summary tick is still older than `last_run`.
            let this_run = Tick::new(MAX_SUMMARY_AGE + CHECK_TICK_THRESHOLD - 1);

            assert!(!summary.get().may_have_changed(last_run, this_run));
        }
    }
}
