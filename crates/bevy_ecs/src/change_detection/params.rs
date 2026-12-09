use crate::{
    change_detection::{traits::*, AtomicTick, ComponentTickCells, MaybeLocation, Tick},
    component::{Component, Mutable},
    ptr::PtrMut,
    resource::Resource,
};
use bevy_ptr::{Ptr, ThinSlicePtr};
use core::{
    cell::UnsafeCell,
    ops::{
        Bound, Deref, DerefMut, Index, IndexMut, Range, RangeBounds, RangeFrom, RangeFull,
        RangeInclusive, RangeTo, RangeToInclusive,
    },
    panic::Location,
};

/// Used by immutable query parameters (such as [`Ref`] and [`Res`])
/// to store immutable access to the [`Tick`]s of a single component or resource.
#[derive(Clone, Copy)]
pub(crate) struct ComponentTicksRef<'w> {
    pub(crate) added: &'w Tick,
    pub(crate) changed: &'w Tick,
    pub(crate) changed_by: MaybeLocation<&'w &'static Location<'static>>,
    pub(crate) last_run: Tick,
    pub(crate) this_run: Tick,
}

impl<'w> ComponentTicksRef<'w> {
    /// # Safety
    /// This should never alias the underlying ticks with a mutable one such as `ComponentTicksMut`.
    #[inline]
    pub(crate) unsafe fn from_tick_cells(
        cells: ComponentTickCells<'w>,
        last_run: Tick,
        this_run: Tick,
    ) -> Self {
        Self {
            // SAFETY: Caller ensures there is no mutable access to the cell.
            added: unsafe { cells.added.as_ref_unchecked() },
            // SAFETY: Caller ensures there is no mutable access to the cell.
            changed: unsafe { cells.changed.as_ref_unchecked() },
            // SAFETY: Caller ensures there is no mutable access to the cell.
            changed_by: cells
                .changed_by
                .map(|changed_by| unsafe { changed_by.as_ref_unchecked() }),
            last_run,
            this_run,
        }
    }
}

/// Data type storing contiguously lying ticks.
///
/// Retrievable via [`ContiguousRef::split`] and probably only useful if you want to use the following
/// methods:
/// - [`ContiguousComponentTicksRef::is_changed_iter`],
/// - [`ContiguousComponentTicksRef::is_added_iter`]
#[derive(Clone)]
pub struct ContiguousComponentTicksRef<'w> {
    pub(crate) added: &'w [Tick],
    pub(crate) changed: &'w [Tick],
    pub(crate) changed_by: MaybeLocation<&'w [&'static Location<'static>]>,
    pub(crate) last_run: Tick,
    pub(crate) this_run: Tick,
    pub(crate) summary_tick: Option<&'w AtomicTick>,
}

impl<'w> ContiguousComponentTicksRef<'w> {
    /// # Safety
    /// - The caller must have permission for all given ticks to be read.
    /// - `len` must be the length of `added`, `changed` and `changed_by` (unless none) slices.
    /// - `range` must specify an in-bounds slice of the table rows.
    /// - `range.start` must be less than or equal to `range.end`.
    pub(crate) unsafe fn from_slice_ptrs(
        added: ThinSlicePtr<'w, UnsafeCell<Tick>>,
        changed: ThinSlicePtr<'w, UnsafeCell<Tick>>,
        summary_tick: Option<&'w AtomicTick>,
        changed_by: MaybeLocation<ThinSlicePtr<'w, UnsafeCell<&'static Location<'static>>>>,
        range: Range<usize>,
        this_run: Tick,
        last_run: Tick,
    ) -> Self {
        Self {
            // SAFETY:
            // - The caller ensures that `len` is the length of the slice.
            // - The caller ensures we have permission to read the data.
            // - The caller ensures that `range` specifies an in-bounds slice of
            //   the table rows.
            // - The caller ensures that `range.start` is less than or equal to
            //   `range.end`.
            added: unsafe { added.cast().slice_unchecked(range.clone()) },
            // SAFETY: see above.
            changed: unsafe { changed.cast().slice_unchecked(range.clone()) },
            summary_tick,
            // SAFETY: see above.
            changed_by: changed_by.map(|v| unsafe { v.cast().slice_unchecked(range) }),
            last_run,
            this_run,
        }
    }

    /// Creates a new `ContiguousComponentTicksRef` using provided values or returns [`None`] if lengths of
    /// `added`, `changed` and `changed_by` do not match    
    ///
    /// This is an advanced feature, `ContiguousComponentTicksRef`s are designed to be _created_ by
    /// engine-internal code and _consumed_ by end-user code.
    ///
    /// - `added` - [`Tick`]s that store the tick when the wrapped value was created.
    /// - `changed` - [`Tick`]s that store the last time the wrapped value was changed.
    /// - `last_run` - A [`Tick`], occurring before `this_run`, which is used
    ///   as a reference to determine whether the wrapped value is newly added or changed.
    /// - `this_run` - A [`Tick`] corresponding to the current point in time -- "now".
    /// - `caller` - [`Location`]s that store the location when the wrapper value was changed.
    pub fn new(
        added: &'w [Tick],
        changed: &'w [Tick],
        summary_tick: Option<&'w AtomicTick>,
        last_run: Tick,
        this_run: Tick,
        caller: MaybeLocation<&'w [&'static Location<'static>]>,
    ) -> Option<Self> {
        let eq = added.len() == changed.len()
            && caller
                .map(|v| v.len() == added.len())
                .into_option()
                .unwrap_or(true);
        eq.then_some(Self {
            added,
            changed,
            summary_tick,
            changed_by: caller,
            last_run,
            this_run,
        })
    }

    /// Returns added ticks' slice.
    pub fn added(&self) -> &'w [Tick] {
        self.added
    }

    /// Returns changed ticks' slice.
    pub fn changed(&self) -> &'w [Tick] {
        self.changed
    }

    /// Returns changed by locations' slice.
    pub fn changed_by(&self) -> MaybeLocation<&[&'static Location<'static>]> {
        self.changed_by.as_deref()
    }

    /// Returns the tick the system last ran.
    pub fn last_run(&self) -> Tick {
        self.last_run
    }

    /// Returns the tick of the current system's run.
    pub fn this_run(&self) -> Tick {
        self.this_run
    }

    /// Returns the summary tick, if any.
    pub fn summary_tick(&self) -> Option<Tick> {
        self.summary_tick.map(AtomicTick::get)
    }

    /// Returns an iterator where the i-th item corresponds to whether the i-th component was
    /// marked as changed. If the value equals [`prim@true`], then the component was changed.
    ///
    /// # Example
    /// ```
    /// # use bevy_ecs::prelude::*;
    /// #
    /// # #[derive(Component)]
    /// # struct A(pub i32);
    ///
    /// fn some_system(mut query: Query<Ref<A>>) {
    ///     for a in query.contiguous_iter().unwrap() {
    ///         let (a_values, a_ticks) = ContiguousRef::split(a);
    ///         for (value, is_changed) in a_values.iter().zip(a_ticks.is_changed_iter()) {
    ///             if is_changed {
    ///                 // do something
    ///             }
    ///         }
    ///     }
    /// }
    /// ```
    pub fn is_changed_iter(&self) -> impl Iterator<Item = bool> {
        self.changed
            .iter()
            .map(|v| v.is_newer_than(self.last_run, self.this_run))
    }

    /// Returns an iterator where the i-th item corresponds to whether the i-th component was
    /// marked as added. If the value equals [`prim@true`], then the component was added.
    ///
    /// # Example
    /// ```
    /// # use bevy_ecs::prelude::*;
    /// #
    /// # #[derive(Component)]
    /// # struct A(pub i32);
    ///
    /// fn some_system(mut query: Query<Ref<A>>) {
    ///     for a in query.contiguous_iter().unwrap() {
    ///         let (a_values, a_ticks) = ContiguousRef::split(a);
    ///         for (value, is_added) in a_values.iter().zip(a_ticks.is_added_iter()) {
    ///             if is_added {
    ///                 // do something
    ///             }
    ///         }
    ///     }
    /// }
    /// ```
    pub fn is_added_iter(&self) -> impl Iterator<Item = bool> {
        self.added
            .iter()
            .map(|v| v.is_newer_than(self.last_run, self.this_run))
    }

    /// Narrows the range of rows that this set of ticks represents.
    ///
    /// If the range is out of range, this method will panic.
    pub fn slice(self, range: Range<u32>) -> Self {
        Self {
            added: &self.added[(range.start as usize)..(range.end as usize)],
            changed: &self.changed[(range.start as usize)..(range.end as usize)],
            changed_by: self
                .changed_by
                .map(|changed_by| &changed_by[(range.start as usize)..(range.end as usize)]),
            last_run: self.last_run,
            this_run: self.this_run,
            summary_tick: self.summary_tick,
        }
    }

    /// Returns `Some(true)` if this component has a summary tick and any
    /// component in this column may have been changed since the last time the
    /// associated query ran.
    ///
    /// If the component has no summary tick, this method returns `None`. If
    /// there is a summary tick, but there has been no change since the last
    /// time the query ran, this method returns `Some(false)`.
    pub fn summary_tick_is_changed(&self) -> Option<bool> {
        self.summary_tick.map(|summary_tick| {
            summary_tick
                .get()
                .is_newer_than(self.last_run, self.this_run)
        })
    }
}

/// Used by mutable query parameters (such as [`Mut`] and [`ResMut`])
/// to store mutable access to the [`Tick`]s of a single component or resource.
pub(crate) struct ComponentTicksMut<'w> {
    pub(crate) added: &'w mut Tick,
    pub(crate) changed: &'w mut Tick,
    pub(crate) changed_by: MaybeLocation<&'w mut &'static Location<'static>>,
    pub(crate) last_run: Tick,
    pub(crate) this_run: Tick,
    /// A reference to the summary tick for the component, if the component is
    /// dense and has a summary tick.
    pub(crate) summary_tick: Option<&'w AtomicTick>,
}

impl<'w> ComponentTicksMut<'w> {
    /// # Safety
    /// This should never alias the underlying ticks. All access must be unique.
    #[inline]
    pub(crate) unsafe fn from_tick_cells(
        cells: ComponentTickCells<'w>,
        last_run: Tick,
        this_run: Tick,
    ) -> Self {
        Self {
            // SAFETY: Caller ensures there is no alias to the cell.
            added: unsafe { cells.added.as_mut_unchecked() },
            // SAFETY: Caller ensures there is no alias to the cell.
            changed: unsafe { cells.changed.as_mut_unchecked() },
            // SAFETY: Caller ensures there is no alias to the cell.
            changed_by: cells
                .changed_by
                .map(|changed_by| unsafe { changed_by.as_mut_unchecked() }),
            last_run,
            this_run,
            summary_tick: cells.summary_tick,
        }
    }
}

impl<'w> From<ComponentTicksMut<'w>> for ComponentTicksRef<'w> {
    fn from(ticks: ComponentTicksMut<'w>) -> Self {
        ComponentTicksRef {
            added: ticks.added,
            changed: ticks.changed,
            changed_by: ticks.changed_by.map(|changed_by| &*changed_by),
            last_run: ticks.last_run,
            this_run: ticks.this_run,
        }
    }
}

/// Data type storing contiguously lying ticks, which may be accessed to mutate.
///
/// Retrievable via [`ContiguousMut::split`] and probably only useful if you want to use the following
/// methods:
/// - [`ContiguousComponentTicksMut::is_changed_iter`],
/// - [`ContiguousComponentTicksMut::is_added_iter`]
pub struct ContiguousComponentTicksMut<'w> {
    pub(crate) added: &'w mut [Tick],
    pub(crate) changed: &'w mut [Tick],
    pub(crate) changed_by: MaybeLocation<&'w mut [&'static Location<'static>]>,
    pub(crate) last_run: Tick,
    pub(crate) this_run: Tick,
    pub(crate) summary_tick: Option<&'w AtomicTick>,
    /// Whether every row was already marked as changed during this run, so that
    /// [`Self::mark_all_as_changed`] can skip repeating its O(n) work.
    marked_all: bool,
}

impl<'w> ContiguousComponentTicksMut<'w> {
    /// # Safety
    /// - The caller must have permission to use all given ticks to be mutated.
    /// - `len` must be the length of `added`, `changed` and `changed_by` (unless none) slices.
    /// - `range` must specify an in-bounds slice of the table rows.
    /// - `range.start` must be less than or equal to `range.end`.
    pub(crate) unsafe fn from_slice_ptrs(
        added: ThinSlicePtr<'w, UnsafeCell<Tick>>,
        changed: ThinSlicePtr<'w, UnsafeCell<Tick>>,
        summary_tick: Option<&'w AtomicTick>,
        changed_by: MaybeLocation<ThinSlicePtr<'w, UnsafeCell<&'static Location<'static>>>>,
        range: Range<usize>,
        this_run: Tick,
        last_run: Tick,
    ) -> Self {
        Self {
            // SAFETY:
            // - The caller ensures that `len` is the length of the slice.
            // - The caller ensures we have permission to mutate the data.
            // - The caller ensures that `range` specifies an in-bounds slice of
            //   the table rows.
            // - The caller ensures that `range.start` is less than or equal to
            //   `range.end`.
            added: unsafe { added.slice_mut_unchecked(range.clone()) },
            // SAFETY: see above.
            changed: unsafe { changed.slice_mut_unchecked(range.clone()) },
            summary_tick,
            // SAFETY: see above.
            changed_by: changed_by.map(|v| unsafe { v.slice_mut_unchecked(range) }),
            last_run,
            this_run,
            marked_all: false,
        }
    }

    /// Creates a new `ContiguousComponentTicksMut` using provided values or returns [`None`] if lengths of
    /// `added`, `changed` and `changed_by` do not match    
    ///
    /// This is an advanced feature, `ContiguousComponentTicksMut`s are designed to be _created_ by
    /// engine-internal code and _consumed_ by end-user code.
    ///
    /// - `added` - [`Tick`]s that store the tick when the wrapped value was created.
    /// - `changed` - [`Tick`]s that store the last time the wrapped value was changed.
    /// - `last_run` - A [`Tick`], occurring before `this_run`, which is used
    ///   as a reference to determine whether the wrapped value is newly added or changed.
    /// - `this_run` - A [`Tick`] corresponding to the current point in time -- "now".
    /// - `caller` - [`Location`]s that store the location when the wrapper value was changed.
    pub fn new(
        added: &'w mut [Tick],
        changed: &'w mut [Tick],
        summary_tick: Option<&'w AtomicTick>,
        last_run: Tick,
        this_run: Tick,
        caller: MaybeLocation<&'w mut [&'static Location<'static>]>,
    ) -> Option<Self> {
        let eq = added.len() == changed.len()
            && caller
                .as_ref()
                .map(|v| v.len() == added.len())
                .into_option()
                .unwrap_or(true);
        eq.then_some(Self {
            added,
            changed,
            summary_tick,
            changed_by: caller,
            last_run,
            this_run,
            marked_all: false,
        })
    }

    /// Returns added ticks' slice.
    pub fn added(&self) -> &[Tick] {
        self.added
    }

    /// Returns changed ticks' slice.
    pub fn changed(&self) -> &[Tick] {
        self.changed
    }

    /// Returns changed by locations' slice.
    pub fn changed_by(&self) -> MaybeLocation<&[&'static Location<'static>]> {
        self.changed_by.as_deref()
    }

    /// Returns mutable added ticks' slice.
    pub fn added_mut(&mut self) -> &mut [Tick] {
        self.added
    }

    /// Returns mutable changed ticks' slice.
    pub fn changed_mut(&mut self) -> &mut [Tick] {
        self.changed
    }

    /// Returns mutable changed by locations' slice.
    pub fn changed_by_mut(&mut self) -> MaybeLocation<&mut [&'static Location<'static>]> {
        self.changed_by.as_deref_mut()
    }

    /// Returns the tick the system last ran.
    pub fn last_run(&self) -> Tick {
        self.last_run
    }

    /// Returns the tick of the current system's run.
    pub fn this_run(&self) -> Tick {
        self.this_run
    }

    /// Returns an iterator where the i-th item corresponds to whether the i-th component was
    /// marked as changed. If the value equals [`prim@true`], then the component was changed.
    ///
    /// # Example
    /// ```
    /// # use bevy_ecs::prelude::*;
    /// #
    /// # #[derive(Component)]
    /// # struct A(pub i32);
    ///
    /// fn some_system(mut query: Query<&mut A>) {
    ///     for a in query.contiguous_iter_mut().unwrap() {
    ///         let (a_values, a_ticks) = ContiguousMut::split(a);
    ///         for (value, is_changed) in a_values.iter_mut().zip(a_ticks.is_changed_iter()) {
    ///             if is_changed {
    ///                 value.0 *= 10;
    ///             }
    ///         }
    ///     }
    /// }
    /// ```
    pub fn is_changed_iter(&self) -> impl Iterator<Item = bool> {
        self.changed
            .iter()
            .map(|v| v.is_newer_than(self.last_run, self.this_run))
    }

    /// Returns an iterator where the i-th item corresponds to whether the i-th component was
    /// marked as added. If the value equals [`prim@true`], then the component was added.
    ///
    /// # Example
    /// ```
    /// # use bevy_ecs::prelude::*;
    /// #
    /// # #[derive(Component)]
    /// # struct A(pub i32);
    ///
    /// fn some_system(mut query: Query<&mut A>) {
    ///     for a in query.contiguous_iter_mut().unwrap() {
    ///         let (a_values, a_ticks) = ContiguousMut::split(a);
    ///         for (value, is_added) in a_values.iter_mut().zip(a_ticks.is_added_iter()) {
    ///             if is_added {
    ///                 value.0 = 10;
    ///             }
    ///         }
    ///     }
    /// }
    /// ```
    pub fn is_added_iter(&self) -> impl Iterator<Item = bool> {
        self.added
            .iter()
            .map(|v| v.is_newer_than(self.last_run, self.this_run))
    }

    /// Marks every tick as changed.
    ///
    /// Repeated calls during the same run are a no-op, so it is cheap to call
    /// this on every mutable dereference even after rows were already marked.
    #[inline]
    #[track_caller]
    pub fn mark_all_as_changed(&mut self) {
        if self.marked_all {
            return;
        }
        self.marked_all = true;

        if !self.changed.is_empty() {
            self.mark_range((Bound::Unbounded, Bound::Unbounded));
        }
    }

    /// Marks one row as changed.
    #[inline]
    #[track_caller]
    fn mark_changed(&mut self, index: usize) {
        self.mark_range_changed((Bound::Included(index), Bound::Included(index)));
    }

    /// Marks the rows in `range` as changed.
    #[inline]
    #[track_caller]
    fn mark_range_changed(&mut self, range: (Bound<usize>, Bound<usize>)) {
        let marked = self.changed[range].len();
        // An empty range must not bump the summary tick.
        if marked == 0 {
            return;
        }

        self.mark_range(range);
        // Marking every row is equivalent to `mark_all_as_changed`, so future
        // full passes can be skipped. Unlike `mark_all_as_changed`, indexed
        // access must still refresh `changed_by` on later calls.
        if marked == self.changed.len() {
            self.marked_all = true;
        }
    }

    /// Marks `range` as changed, updating `changed_by` and the summary tick.
    ///
    /// `range` must be non-empty and in bounds; the caller handles the
    /// `marked_all` bookkeeping.
    #[inline]
    #[track_caller]
    fn mark_range(&mut self, range: (Bound<usize>, Bound<usize>)) {
        let this_run = self.this_run;
        for t in &mut self.changed[range] {
            *t = this_run;
        }

        self.changed_by
            .as_mut()
            // Note: this must not be a closure, or the recorded location is the
            // closure body instead of this function's caller.
            .zip(MaybeLocation::caller())
            .map(move |(changed_by, caller)| {
                for location in &mut changed_by[range] {
                    *location = caller;
                }
            });

        if let Some(summary_tick) = self.summary_tick {
            summary_tick.set(this_run);
        }
    }

    /// Returns a `ContiguousComponentTicksMut` with a smaller lifetime.
    pub fn reborrow(&mut self) -> ContiguousComponentTicksMut<'_> {
        ContiguousComponentTicksMut {
            added: self.added,
            changed: self.changed,
            summary_tick: self.summary_tick,
            changed_by: self.changed_by.as_deref_mut(),
            last_run: self.last_run,
            this_run: self.this_run,
            marked_all: self.marked_all,
        }
    }

    /// Narrows the range of rows that this set of ticks represents.
    ///
    /// If the range is out of range, this method will panic.
    pub fn slice(self, range: Range<u32>) -> Self {
        ContiguousComponentTicksMut {
            added: &mut self.added[(range.start as usize)..(range.end as usize)],
            changed: &mut self.changed[(range.start as usize)..(range.end as usize)],
            summary_tick: self.summary_tick,
            changed_by: self
                .changed_by
                .map(|changed_by| &mut changed_by[(range.start as usize)..(range.end as usize)]),
            last_run: self.last_run,
            this_run: self.this_run,
            marked_all: self.marked_all,
        }
    }
}

impl<'w> From<ContiguousComponentTicksMut<'w>> for ContiguousComponentTicksRef<'w> {
    fn from(value: ContiguousComponentTicksMut<'w>) -> Self {
        Self {
            added: value.added,
            changed: value.changed,
            summary_tick: value.summary_tick,
            changed_by: value.changed_by.map(|v| &*v),
            last_run: value.last_run,
            this_run: value.this_run,
        }
    }
}

/// Shared borrow of a [`Resource`].
///
/// See the [`Resource`] documentation for usage.
///
/// If you need a unique mutable borrow, use [`ResMut`] instead.
///
/// This [`SystemParam`](crate::system::SystemParam) fails validation if resource doesn't exist.
/// This will cause a panic. To skip this system without panicking when the resource
/// is missing, use [`If<Res<T>>`](crate::system::If).
///
/// Use [`Option<Res<T>>`] instead if the resource might not always exist
/// and you want to handle that case yourself.
pub struct Res<'w, T: ?Sized + Resource> {
    pub(crate) value: &'w T,
    pub(crate) ticks: ComponentTicksRef<'w>,
}

impl<'w, T: Resource> Res<'w, T> {
    /// Copies a reference to a resource.
    ///
    /// Note that unless you actually need an instance of `Res<T>`, you should
    /// prefer to just convert it to `&T` which can be freely copied.
    #[expect(
        clippy::should_implement_trait,
        reason = "As this struct derefs to the inner resource, a `Clone` trait implementation would interfere with the common case of cloning the inner content."
    )]
    pub fn clone(this: &Self) -> Self {
        Self {
            value: this.value,
            ticks: this.ticks,
        }
    }

    /// Due to lifetime limitations of the `Deref` trait, this method can be used to obtain a
    /// reference of the [`Resource`] with a lifetime bound to `'w` instead of the lifetime of the
    /// struct itself.
    pub fn into_inner(self) -> &'w T {
        self.value
    }
}

impl<'w, T: Resource<Mutability = Mutable>> From<ResMut<'w, T>> for Res<'w, T> {
    fn from(res: ResMut<'w, T>) -> Self {
        Self {
            value: res.value,
            ticks: res.ticks.into(),
        }
    }
}

impl<'w, T: Resource> From<Res<'w, T>> for Ref<'w, T> {
    /// Convert a `Res` into a `Ref`. This allows keeping the change-detection feature of `Ref`
    /// while losing the specificity of `Res` for resources.
    fn from(res: Res<'w, T>) -> Self {
        Self {
            value: res.value,
            ticks: res.ticks,
        }
    }
}

impl<'w, 'a, T: Resource> IntoIterator for &'a Res<'w, T>
where
    &'a T: IntoIterator,
{
    type Item = <&'a T as IntoIterator>::Item;
    type IntoIter = <&'a T as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.value.into_iter()
    }
}
change_detection_impl!(Res<'w, T>, T, Resource);
impl_debug!(Res<'w, T>, Resource);

/// Unique mutable borrow of a [`Resource`].
///
/// See the [`Resource`] documentation for usage.
///
/// If you need a shared borrow, use [`Res`] instead.
///
/// This [`SystemParam`](crate::system::SystemParam) fails validation if resource doesn't exist.
/// This will cause a panic. To skip this system without panicking when the resource
/// is missing, use [`If<ResMut<T>>`](crate::system::If).
///
/// Use [`Option<ResMut<T>>`] instead if the resource might not always exist
/// and you want to handle that case yourself.
pub struct ResMut<'w, T: ?Sized + Resource<Mutability = Mutable>> {
    pub(crate) value: &'w mut T,
    pub(crate) ticks: ComponentTicksMut<'w>,
}

impl<'w, 'a, T: Resource<Mutability = Mutable>> IntoIterator for &'a ResMut<'w, T>
where
    &'a T: IntoIterator,
{
    type Item = <&'a T as IntoIterator>::Item;
    type IntoIter = <&'a T as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.value.into_iter()
    }
}

impl<'w, 'a, T: Resource<Mutability = Mutable>> IntoIterator for &'a mut ResMut<'w, T>
where
    &'a mut T: IntoIterator,
{
    type Item = <&'a mut T as IntoIterator>::Item;
    type IntoIter = <&'a mut T as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.set_changed();
        self.value.into_iter()
    }
}

change_detection_impl!(ResMut<'w, T>, T, Resource<Mutability = Mutable>);
change_detection_mut_impl!(ResMut<'w, T>, T, Resource<Mutability = Mutable>);
impl_methods!(ResMut<'w, T>, T, Resource<Mutability = Mutable>);
impl_debug!(ResMut<'w, T>, Resource<Mutability = Mutable>);

impl<'w, T: Resource<Mutability = Mutable>> From<ResMut<'w, T>> for Mut<'w, T> {
    /// Convert this `ResMut` into a `Mut`. This allows keeping the change-detection feature of `Mut`
    /// while losing the specificity of `ResMut` for resources.
    fn from(other: ResMut<'w, T>) -> Mut<'w, T> {
        Mut {
            value: other.value,
            ticks: other.ticks,
        }
    }
}

/// Shared borrow of a non-[`Send`] resource.
///
/// Only [`Send`] resources may be accessed with the [`Res`] [`SystemParam`](crate::system::SystemParam). In case that the
/// resource does not implement `Send`, this `SystemParam` wrapper can be used. This will instruct
/// the scheduler to instead run the system on the main thread so that it doesn't send the resource
/// over to another thread.
///
/// This [`SystemParam`](crate::system::SystemParam) fails validation if the non-send resource doesn't exist.
/// This will cause a panic. To skip this system without panicking when the resource
/// is missing, use [`If<NonSend<T>>`](crate::system::If).
///
/// Use [`Option<NonSend<T>>`] instead if the resource might not always exist
/// and you want to handle that case yourself.
pub struct NonSend<'w, T: ?Sized + 'static> {
    pub(crate) value: &'w T,
    pub(crate) ticks: ComponentTicksRef<'w>,
}

change_detection_impl!(NonSend<'w, T>, T,);
impl_debug!(NonSend<'w, T>,);

impl<'w, T> From<NonSendMut<'w, T>> for NonSend<'w, T> {
    fn from(other: NonSendMut<'w, T>) -> Self {
        Self {
            value: other.value,
            ticks: other.ticks.into(),
        }
    }
}

/// Unique borrow of a non-[`Send`] resource.
///
/// Only [`Send`] resources may be accessed with the [`ResMut`] [`SystemParam`](crate::system::SystemParam). In case that the
/// resource does not implement `Send`, this `SystemParam` wrapper can be used. This will instruct
/// the scheduler to instead run the system on the main thread so that it doesn't send the resource
/// over to another thread.
///
/// This [`SystemParam`](crate::system::SystemParam) fails validation if non-send resource doesn't exist.
/// This will cause a panic. To skip this system without panicking when the resource
/// is missing, use [`If<NonSendMut<T>>`](crate::system::If).
///
/// Use [`Option<NonSendMut<T>>`] instead if the resource might not always exist
/// and you want to handle that case yourself.
pub struct NonSendMut<'w, T: ?Sized + 'static> {
    pub(crate) value: &'w mut T,
    pub(crate) ticks: ComponentTicksMut<'w>,
}

change_detection_impl!(NonSendMut<'w, T>, T,);

impl<'w, T: ?Sized> DetectChangesMut for NonSendMut<'w, T> {
    type Inner = T;
    #[inline]
    #[track_caller]
    fn set_changed(&mut self) {
        *self.ticks.changed = self.ticks.this_run;
        self.ticks.changed_by.assign(MaybeLocation::caller());
        if let Some(summary_tick) = self.ticks.summary_tick {
            summary_tick.set(self.ticks.this_run);
        }
    }
    #[inline]
    #[track_caller]
    fn set_added(&mut self) {
        *self.ticks.changed = self.ticks.this_run;
        *self.ticks.added = self.ticks.this_run;
        self.ticks.changed_by.assign(MaybeLocation::caller());
        if let Some(summary_tick) = self.ticks.summary_tick {
            summary_tick.set(self.ticks.this_run);
        }
    }
    #[inline]
    #[track_caller]
    fn set_last_changed(&mut self, last_changed: Tick) {
        *self.ticks.changed = last_changed;
        self.ticks.changed_by.assign(MaybeLocation::caller());
        if let Some(summary_tick) = self.ticks.summary_tick {
            summary_tick.set(self.ticks.this_run);
        }
    }
    #[track_caller]
    fn set_last_added(&mut self, last_added: Tick) {
        *self.ticks.added = last_added;
        *self.ticks.changed = last_added;
        self.ticks.changed_by.assign(MaybeLocation::caller());
        if let Some(summary_tick) = self.ticks.summary_tick {
            summary_tick.set(self.ticks.this_run);
        }
    }
    #[inline]
    fn bypass_change_detection(&mut self) -> &mut Self::Inner {
        self.value
    }
}
impl<'w, T: ?Sized> DerefMut for NonSendMut<'w, T> {
    #[inline]
    #[track_caller]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.set_changed();
        self.ticks.changed_by.assign(MaybeLocation::caller());
        self.value
    }
}
impl<'w, T> AsMut<T> for NonSendMut<'w, T> {
    #[inline]
    fn as_mut(&mut self) -> &mut T {
        self.deref_mut()
    }
}
impl_methods!(NonSendMut<'w, T>, T,);
impl_debug!(NonSendMut<'w, T>,);

impl<'w, T: 'static> From<NonSendMut<'w, T>> for MutNoComp<'w, T> {
    /// Convert this `NonSendMut` into a `Mut`. This allows keeping the change-detection feature of `Mut`
    /// while losing the specificity of `NonSendMut`.
    fn from(other: NonSendMut<'w, T>) -> MutNoComp<'w, T> {
        MutNoComp {
            value: other.value,
            ticks: other.ticks,
        }
    }
}

/// Shared borrow of an entity's component with access to change detection.
/// Similar to [`Mut`] but is immutable and so doesn't require unique access.
///
/// # Examples
///
/// These two systems produce the same output.
///
/// ```
/// # use bevy_ecs::change_detection::DetectChanges;
/// # use bevy_ecs::query::{Changed, With};
/// # use bevy_ecs::system::Query;
/// # use bevy_ecs::world::Ref;
/// # use bevy_ecs_macros::Component;
/// # #[derive(Component)]
/// # struct MyComponent;
///
/// fn how_many_changed_1(query: Query<(), Changed<MyComponent>>) {
///     println!("{} changed", query.iter().count());
/// }
///
/// fn how_many_changed_2(query: Query<Ref<MyComponent>>) {
///     println!("{} changed", query.iter().filter(|c| c.is_changed()).count());
/// }
/// ```
pub struct Ref<'w, T: ?Sized> {
    pub(crate) value: &'w T,
    pub(crate) ticks: ComponentTicksRef<'w>,
}

impl<'w, T: ?Sized> Ref<'w, T> {
    /// Returns the reference wrapped by this type. The reference is allowed to outlive `self`, which makes this method more flexible than simply borrowing `self`.
    pub fn into_inner(self) -> &'w T {
        self.value
    }

    /// Map `Ref` to a different type using `f`.
    ///
    /// This doesn't do anything else than call `f` on the wrapped value.
    /// This is equivalent to [`Mut::map_unchanged`].
    pub fn map<U: ?Sized>(self, f: impl FnOnce(&T) -> &U) -> Ref<'w, U> {
        Ref {
            value: f(self.value),
            ticks: self.ticks,
        }
    }

    /// Create a new `Ref` using provided values.
    ///
    /// This is an advanced feature, `Ref`s are designed to be _created_ by
    /// engine-internal code and _consumed_ by end-user code.
    ///
    /// - `value` - The value wrapped by `Ref`.
    /// - `added` - A [`Tick`] that stores the tick when the wrapped value was created.
    /// - `changed` - A [`Tick`] that stores the last time the wrapped value was changed.
    /// - `last_run` - A [`Tick`], occurring before `this_run`, which is used
    ///   as a reference to determine whether the wrapped value is newly added or changed.
    /// - `this_run` - A [`Tick`] corresponding to the current point in time -- "now".
    pub fn new(
        value: &'w T,
        added: &'w Tick,
        changed: &'w Tick,
        last_run: Tick,
        this_run: Tick,
        caller: MaybeLocation<&'w &'static Location<'static>>,
    ) -> Ref<'w, T> {
        Ref {
            value,
            ticks: ComponentTicksRef {
                added,
                changed,
                changed_by: caller,
                last_run,
                this_run,
            },
        }
    }

    /// Overwrite the `last_run` and `this_run` tick that are used for change detection.
    ///
    /// This is an advanced feature. `Ref`s are usually _created_ by engine-internal code and
    /// _consumed_ by end-user code.
    pub fn set_ticks(&mut self, last_run: Tick, this_run: Tick) {
        self.ticks.last_run = last_run;
        self.ticks.this_run = this_run;
    }
}

// `Ref` is `Copy` to facilitate creation of split borrows. Compared to `Res`
// (which isn't `Copy`), `Ref` is not as widely used so can afford to require
// `ref.as_ref().clone()` or `ref.deref().clone()` in order to clone the inner `T`.
impl<'w, T: ?Sized> Copy for Ref<'w, T> {}

impl<'w, T: ?Sized> Clone for Ref<'w, T> {
    fn clone(&self) -> Self {
        *self
    }
}

/// Contiguous equivalent of [`Ref<T>`].
///
/// Data type returned by [`ContiguousQueryData::fetch_contiguous`](crate::query::ContiguousQueryData::fetch_contiguous) for [`Ref<T>`].
#[derive(Clone)]
pub struct ContiguousRef<'w, T> {
    pub(crate) value: &'w [T],
    pub(crate) ticks: ContiguousComponentTicksRef<'w>,
}

impl<'w, T> ContiguousRef<'w, T> {
    /// Returns the reference wrapped by this type. The reference is allowed to outlive `self`, which makes this method more flexible than simply borrowing `self`.
    pub fn into_inner(self) -> &'w [T] {
        self.value
    }

    /// Returns the added ticks.
    #[inline]
    pub fn added_ticks_slice(&self) -> &'w [Tick] {
        self.ticks.added
    }

    /// Returns the changed ticks.
    #[inline]
    pub fn changed_ticks_slice(&self) -> &'w [Tick] {
        self.ticks.changed
    }

    /// Returns the changed by ticks.
    #[inline]
    pub fn changed_by_ticks_slice(&self) -> MaybeLocation<&[&'static Location<'static>]> {
        self.ticks.changed_by.as_deref()
    }

    /// Returns the tick when the system last ran.
    #[inline]
    pub fn last_run_tick(&self) -> Tick {
        self.ticks.last_run
    }

    /// Returns the tick of the system's current run.
    #[inline]
    pub fn this_run_tick(&self) -> Tick {
        self.ticks.this_run
    }

    /// Returns the summary tick, if any.
    #[inline]
    pub fn summary_tick(&self) -> Option<Tick> {
        self.ticks.summary_tick()
    }

    /// Creates a new `ContiguousRef` using provided values or returns [`None`] if lengths of
    /// `value`, `added`, `changed` and `changed_by` do not match    
    ///
    /// This is an advanced feature, `ContiguousRef`s are designed to be _created_ by
    /// engine-internal code and _consumed_ by end-user code.
    ///
    /// - `value` - The values wrapped by `ContiguousRef`.
    /// - `added` - [`Tick`]s that store the tick when the wrapped value was created.
    /// - `changed` - [`Tick`]s that store the last time the wrapped value was changed.
    /// - `summary_tick` - A [`Tick`] that stores the most recent changed
    ///   timestamp that was written to any component instance in the column.
    ///   "Most recent" refers to the wall clock.
    /// - `last_run` - A [`Tick`], occurring before `this_run`, which is used
    ///   as a reference to determine whether the wrapped value is newly added or changed.
    /// - `this_run` - A [`Tick`] corresponding to the current point in time -- "now".
    /// - `caller` - [`Location`]s that store the location when the wrapper value was changed.
    pub fn new(
        value: &'w [T],
        added: &'w [Tick],
        changed: &'w [Tick],
        summary_tick: Option<&'w AtomicTick>,
        last_run: Tick,
        this_run: Tick,
        caller: MaybeLocation<&'w [&'static Location<'static>]>,
    ) -> Option<Self> {
        (value.len() == added.len())
            .then(|| {
                ContiguousComponentTicksRef::new(
                    added,
                    changed,
                    summary_tick,
                    last_run,
                    this_run,
                    caller,
                )
            })
            .flatten()
            .map(|ticks| Self { value, ticks })
    }

    /// Splits [`ContiguousRef`] into it's inner data types.
    pub fn split(this: Self) -> (&'w [T], ContiguousComponentTicksRef<'w>) {
        (this.value, this.ticks)
    }

    /// Reverse of [`ContiguousRef::split`], constructing a [`ContiguousRef`] using components'
    /// values and ticks.
    ///
    /// Returns [`None`] if lengths of `value` and `ticks` do not match, which doesn't happen if
    /// `ticks` and `value` come from the same [`Self::split`] call.
    pub fn from_parts(value: &'w [T], ticks: ContiguousComponentTicksRef<'w>) -> Option<Self> {
        (value.len() == ticks.changed.len()).then_some(Self { value, ticks })
    }

    /// Narrows the set of rows that this [`ContiguousRef`] represents.
    ///
    /// If the given `range` is out of bounds, this method will panic.
    pub fn slice(self, range: Range<u32>) -> Self {
        Self {
            value: &self.value[(range.start as usize)..(range.end as usize)],
            ticks: self.ticks.slice(range),
        }
    }
}

impl<'w, T> Deref for ContiguousRef<'w, T> {
    type Target = [T];

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.value
    }
}

impl<'w, T> AsRef<[T]> for ContiguousRef<'w, T> {
    #[inline]
    fn as_ref(&self) -> &[T] {
        self.deref()
    }
}

impl<'w, T> IntoIterator for ContiguousRef<'w, T> {
    type Item = &'w T;

    type IntoIter = core::slice::Iter<'w, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.value.iter()
    }
}

impl<'w, T: core::fmt::Debug> core::fmt::Debug for ContiguousRef<'w, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("ContiguousRef").field(&self.value).finish()
    }
}

impl<'w, 'a, T> IntoIterator for &'a Ref<'w, T>
where
    &'a T: IntoIterator,
{
    type Item = <&'a T as IntoIterator>::Item;
    type IntoIter = <&'a T as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.value.into_iter()
    }
}
change_detection_impl!(Ref<'w, T>, T,);
impl_debug!(Ref<'w, T>,);

/// Unique mutable borrow of an entity's component or of a resource.
///
/// This can be used in queries to access change detection from immutable query methods, as opposed
/// to `&mut T` which only provides access to change detection from mutable query methods.
///
/// ```rust
/// # use bevy_ecs::prelude::*;
/// # use bevy_ecs::query::QueryData;
/// #
/// #[derive(Component, Clone, Debug)]
/// struct Name(String);
///
/// #[derive(Component, Clone, Copy, Debug)]
/// struct Health(f32);
///
/// fn my_system(mut query: Query<(Mut<Name>, &mut Health)>) {
///     // Mutable access provides change detection information for both parameters:
///     // - `name` has type `Mut<Name>`
///     // - `health` has type `Mut<Health>`
///     for (name, health) in query.iter_mut() {
///         println!("Name: {:?} (last changed {:?})", name, name.last_changed());
///         println!("Health: {:?} (last changed: {:?})", health, health.last_changed());
/// #        println!("{}{}", name.0, health.0); // Silence dead_code warning
///     }
///
///     // Immutable access only provides change detection for `Name`:
///     // - `name` has type `Ref<Name>`
///     // - `health` has type `&Health`
///     for (name, health) in query.iter() {
///         println!("Name: {:?} (last changed {:?})", name, name.last_changed());
///         println!("Health: {:?}", health);
///     }
/// }
///
/// # bevy_ecs::system::assert_is_system(my_system);
/// ```
pub struct Mut<'w, T: ?Sized + Component> {
    pub(crate) value: &'w mut T,
    pub(crate) ticks: ComponentTicksMut<'w>,
}

impl<'w, T: ?Sized + Component> Mut<'w, T> {
    /// Creates a new change-detection enabled smart pointer.
    /// In almost all cases you do not need to call this method manually,
    /// as instances of `Mut` will be created by engine-internal code.
    ///
    /// Many use-cases of this method would be better served by [`Mut::map_unchanged`]
    /// or [`Mut::reborrow`].
    ///
    /// - `value` - The value wrapped by this smart pointer.
    /// - `added` - A [`Tick`] that stores the tick when the wrapped value was created.
    /// - `last_changed` - A [`Tick`] that stores the last time the wrapped value was changed.
    ///   This will be updated to the value of `change_tick` if the returned smart pointer
    ///   is modified.
    /// - `summary_tick` - A [`Tick`] that stores the most recent changed
    ///   timestamp that was written to any component instance in the column.
    ///   "Most recent" refers to the wall clock.
    /// - `last_run` - A [`Tick`], occurring before `this_run`, which is used
    ///   as a reference to determine whether the wrapped value is newly added or changed.
    /// - `this_run` - A [`Tick`] corresponding to the current point in time -- "now".
    pub fn new(
        value: &'w mut T,
        added: &'w mut Tick,
        last_changed: &'w mut Tick,
        summary_tick: Option<&'w AtomicTick>,
        last_run: Tick,
        this_run: Tick,
        caller: MaybeLocation<&'w mut &'static Location<'static>>,
    ) -> Self {
        Self {
            value,
            ticks: ComponentTicksMut {
                added,
                changed: last_changed,
                changed_by: caller,
                last_run,
                this_run,
                summary_tick,
            },
        }
    }

    /// Converts this [`Mut`] into a [`MutNoComp`]. This allows removing the
    /// requirement for T to implement [`Component`].
    pub fn into_mut_no_component(self) -> MutNoComp<'w, T> {
        MutNoComp {
            value: self.value,
            ticks: self.ticks,
        }
    }

    /// Overwrite the `last_run` and `this_run` tick that are used for change detection.
    ///
    /// This is an advanced feature. `Mut`s are usually _created_ by engine-internal code and
    /// _consumed_ by end-user code.
    pub fn set_ticks(&mut self, last_run: Tick, this_run: Tick) {
        self.ticks.last_run = last_run;
        self.ticks.this_run = this_run;
    }
}

impl<'w, T: ?Sized + Component> From<Mut<'w, T>> for Ref<'w, T> {
    fn from(mut_ref: Mut<'w, T>) -> Self {
        Self {
            value: mut_ref.value,
            ticks: mut_ref.ticks.into(),
        }
    }
}

impl<'w, 'a, T: Component> IntoIterator for &'a Mut<'w, T>
where
    &'a T: IntoIterator,
{
    type Item = <&'a T as IntoIterator>::Item;
    type IntoIter = <&'a T as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.value.into_iter()
    }
}

impl<'w, 'a, T: Component> IntoIterator for &'a mut Mut<'w, T>
where
    &'a mut T: IntoIterator,
{
    type Item = <&'a mut T as IntoIterator>::Item;
    type IntoIter = <&'a mut T as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.set_changed();
        self.value.into_iter()
    }
}

change_detection_impl!(Mut<'w, T>, T, Component);
change_detection_mut_impl!(Mut<'w, T>, T, Component);
impl_methods!(Mut<'w, T>, T, Component);
impl_debug!(Mut<'w, T>, Component);

/// Unique mutable borrow of a type `T`.
/// This is the type returned by reflection and non send resources.
pub struct MutNoComp<'w, T: ?Sized> {
    pub(crate) value: &'w mut T,
    pub(crate) ticks: ComponentTicksMut<'w>,
}

impl<'w, T: ?Sized> MutNoComp<'w, T> {
    /// Creates a new change-detection enabled smart pointer.
    /// In almost all cases you do not need to call this method manually,
    /// as instances of `Mut` will be created by engine-internal code.
    ///
    /// Many use-cases of this method would be better served by [`MutNoComp::map_unchanged`]
    /// or [`MutNoComp::reborrow`].
    ///
    /// - `value` - The value wrapped by this smart pointer.
    /// - `added` - A [`Tick`] that stores the tick when the wrapped value was created.
    /// - `last_changed` - A [`Tick`] that stores the last time the wrapped value was changed.
    ///   This will be updated to the value of `change_tick` if the returned smart pointer
    ///   is modified.
    /// - `summary_tick` - A [`Tick`] that stores the most recent changed
    ///   timestamp that was written to any component instance in the column.
    ///   "Most recent" refers to the wall clock.
    /// - `last_run` - A [`Tick`], occurring before `this_run`, which is used
    ///   as a reference to determine whether the wrapped value is newly added or changed.
    /// - `this_run` - A [`Tick`] corresponding to the current point in time -- "now".
    pub fn new(
        value: &'w mut T,
        added: &'w mut Tick,
        last_changed: &'w mut Tick,
        summary_tick: Option<&'w AtomicTick>,
        last_run: Tick,
        this_run: Tick,
        caller: MaybeLocation<&'w mut &'static Location<'static>>,
    ) -> Self {
        Self {
            value,
            ticks: ComponentTicksMut {
                added,
                changed: last_changed,
                changed_by: caller,
                last_run,
                this_run,
                summary_tick,
            },
        }
    }

    /// Converts this [`MutNoComp`] into a [`Mut`]. This allows adding the
    /// requirement for `T` to implement [`Component`].
    pub fn into_mut(self) -> Mut<'w, T>
    where
        T: Component,
    {
        Mut {
            value: self.value,
            ticks: self.ticks,
        }
    }

    /// Overwrite the `last_run` and `this_run` tick that are used for change detection.
    ///
    /// This is an advanced feature. `Mut`s are usually _created_ by engine-internal code and
    /// _consumed_ by end-user code.
    pub fn set_ticks(&mut self, last_run: Tick, this_run: Tick) {
        self.ticks.last_run = last_run;
        self.ticks.this_run = this_run;
    }
}

impl<'w, T: ?Sized> From<MutNoComp<'w, T>> for Ref<'w, T> {
    fn from(mut_ref: MutNoComp<'w, T>) -> Self {
        Self {
            value: mut_ref.value,
            ticks: mut_ref.ticks.into(),
        }
    }
}

impl<'w, 'a, T> IntoIterator for &'a MutNoComp<'w, T>
where
    &'a T: IntoIterator,
{
    type Item = <&'a T as IntoIterator>::Item;
    type IntoIter = <&'a T as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.value.into_iter()
    }
}

impl<'w, 'a, T> IntoIterator for &'a mut MutNoComp<'w, T>
where
    &'a mut T: IntoIterator,
{
    type Item = <&'a mut T as IntoIterator>::Item;
    type IntoIter = <&'a mut T as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.set_changed();
        self.value.into_iter()
    }
}

change_detection_impl!(MutNoComp<'w, T>, T,);
impl<'w, T: ?Sized> DetectChangesMut for MutNoComp<'w, T> {
    type Inner = T;
    #[inline]
    #[track_caller]
    fn set_changed(&mut self) {
        *self.ticks.changed = self.ticks.this_run;
        self.ticks.changed_by.assign(MaybeLocation::caller());
        if let Some(summary_tick) = self.ticks.summary_tick {
            summary_tick.set(self.ticks.this_run);
        }
    }
    #[inline]
    #[track_caller]
    fn set_added(&mut self) {
        *self.ticks.changed = self.ticks.this_run;
        *self.ticks.added = self.ticks.this_run;
        self.ticks.changed_by.assign(MaybeLocation::caller());
        if let Some(summary_tick) = self.ticks.summary_tick {
            summary_tick.set(self.ticks.this_run);
        }
    }
    #[inline]
    #[track_caller]
    fn set_last_changed(&mut self, last_changed: Tick) {
        *self.ticks.changed = last_changed;
        self.ticks.changed_by.assign(MaybeLocation::caller());
        if let Some(summary_tick) = self.ticks.summary_tick
            && self.is_changed_after(summary_tick.get())
        {
            summary_tick.set(self.ticks.this_run);
        }
    }
    #[inline]
    #[track_caller]
    fn set_last_added(&mut self, last_added: Tick) {
        *self.ticks.added = last_added;
        *self.ticks.changed = last_added;
        self.ticks.changed_by.assign(MaybeLocation::caller());
        if let Some(summary_tick) = self.ticks.summary_tick
            && self.is_changed_after(summary_tick.get())
        {
            summary_tick.set(self.ticks.this_run);
        }
    }
    #[inline]
    fn bypass_change_detection(&mut self) -> &mut Self::Inner {
        self.value
    }
}
impl<'w, T: ?Sized> DerefMut for MutNoComp<'w, T> {
    #[inline]
    #[track_caller]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.set_changed();
        self.ticks.changed_by.assign(MaybeLocation::caller());
        self.value
    }
}
impl<'w, T> AsMut<T> for MutNoComp<'w, T> {
    #[inline]
    fn as_mut(&mut self) -> &mut T {
        self.deref_mut()
    }
}
impl_methods!(MutNoComp<'w, T>, T,);
impl_debug!(MutNoComp<'w, T>,);

/// Data type returned by [`ContiguousQueryData::fetch_contiguous`](crate::query::ContiguousQueryData::fetch_contiguous)
/// for [`Mut<T>`] and `&mut T`
///
/// # Warning
/// Implementations of [`DerefMut`], [`AsMut`] and [`IntoIterator`] update the
/// change ticks of every row, which may affect performance. This happens at
/// most once per system run; later dereferences are no-ops. [`IndexMut`]
/// updates only the accessed row or range.
pub struct ContiguousMut<'w, T> {
    pub(crate) value: &'w mut [T],
    pub(crate) ticks: ContiguousComponentTicksMut<'w>,
}

impl<'w, T> ContiguousMut<'w, T> {
    /// Manually bypasses change detection, allowing you to mutate the underlying values without updating the change tick,
    /// which may be useful to reduce amount of work to be done.
    ///
    /// # Warning
    /// This is a risky operation, that can have unexpected consequences on any system relying on this code.
    /// However, it can be an essential escape hatch when, for example,
    /// you are trying to synchronize representations using change detection and need to avoid infinite recursion.
    #[inline]
    pub fn bypass_change_detection(&mut self) -> &mut [T] {
        self.value
    }

    /// Returns the immutable added ticks' slice.
    #[inline]
    pub fn added_ticks_slice(&self) -> &[Tick] {
        self.ticks.added
    }

    /// Returns the immutable changed ticks' slice.
    #[inline]
    pub fn changed_ticks_slice(&self) -> &[Tick] {
        self.ticks.changed
    }

    /// Returns the mutable changed by ticks' slice
    #[inline]
    pub fn changed_by_ticks_mut(&self) -> MaybeLocation<&[&'static Location<'static>]> {
        self.ticks.changed_by.as_deref()
    }

    /// Returns the tick when the system last ran.
    #[inline]
    pub fn last_run_tick(&self) -> Tick {
        self.ticks.last_run
    }

    /// Returns the tick of the system's current run.
    #[inline]
    pub fn this_run_tick(&self) -> Tick {
        self.ticks.this_run
    }

    /// Returns the mutable added ticks' slice.
    #[inline]
    pub fn added_ticks_slice_mut(&mut self) -> &mut [Tick] {
        self.ticks.added
    }

    /// Returns the mutable changed ticks' slice.
    #[inline]
    pub fn changed_ticks_slice_mut(&mut self) -> &mut [Tick] {
        self.ticks.changed
    }

    /// Returns the mutable changed by ticks' slice
    #[inline]
    pub fn changed_by_ticks_slice_mut(
        &mut self,
    ) -> MaybeLocation<&mut [&'static Location<'static>]> {
        self.ticks.changed_by.as_deref_mut()
    }

    /// Marks all components as changed.
    ///
    /// **Runs in O(n), where n is the amount of rows**, unless the rows were
    /// already marked as changed during this run, in which case it is a no-op.
    #[inline]
    #[track_caller]
    pub fn mark_all_as_changed(&mut self) {
        self.ticks.mark_all_as_changed();
    }

    /// Creates a new `ContiguousMut` using provided values or returns [`None`] if lengths of
    /// `value`, `added`, `changed` and `changed_by` do not match    
    ///
    /// This is an advanced feature, `ContiguousMut`s are designed to be _created_ by
    /// engine-internal code and _consumed_ by end-user code.
    ///
    /// - `value` - The values wrapped by `ContiguousMut`.
    /// - `added` - [`Tick`]s that store the tick when the wrapped value was created.
    /// - `changed` - [`Tick`]s that store the last time the wrapped value was changed.
    /// - `summary_tick` - A [`Tick`] that stores the most recent changed
    ///   timestamp that was written to any component instance in the column.
    ///   "Most recent" refers to the wall clock.
    /// - `last_run` - A [`Tick`], occurring before `this_run`, which is used
    ///   as a reference to determine whether the wrapped value is newly added or changed.
    /// - `this_run` - A [`Tick`] corresponding to the current point in time -- "now".
    /// - `caller` - [`Location`]s that store the location when the wrapper value was changed.
    pub fn new(
        value: &'w mut [T],
        added: &'w mut [Tick],
        changed: &'w mut [Tick],
        summary_tick: Option<&'w AtomicTick>,
        last_run: Tick,
        this_run: Tick,
        caller: MaybeLocation<&'w mut [&'static Location<'static>]>,
    ) -> Option<Self> {
        (value.len() == added.len())
            .then(|| {
                ContiguousComponentTicksMut::new(
                    added,
                    changed,
                    summary_tick,
                    last_run,
                    this_run,
                    caller,
                )
            })
            .flatten()
            .map(|ticks| Self { value, ticks })
    }

    /// Returns a `ContiguousMut<T>` with a smaller lifetime.
    pub fn reborrow(&mut self) -> ContiguousMut<'_, T> {
        ContiguousMut {
            value: self.value,
            ticks: self.ticks.reborrow(),
        }
    }

    /// Splits [`ContiguousMut`] into it's inner data types. It may be useful, when you want to
    /// have an iterator over component values and check ticks simultaneously (using
    /// [`ContiguousComponentTicksMut::is_changed_iter`] and
    /// [`ContiguousComponentTicksMut::is_added_iter`]).
    ///
    /// Variant of [`Self::split`] which bypasses change detection: [`Self::bypass_change_detection_split`].
    ///
    /// Reverse of [`Self::split`] is [`Self::from_parts`].
    ///
    /// # Warning
    /// This version updates changed ticks **before** returning, hence
    /// [`ContiguousComponentTicksMut::is_changed_iter`] will be useless (the iterator will be filled with
    /// [`prim@true`]s).
    // NOTE: `ticks_since_insert` will be 0 (because `this.mark_all_as_changed` makes all changed ticks `this_run`),
    // `ticks_since_system` won't be 0, `tick` is newer if
    // `ticks_since_system` > `ticks_since_insert`, hence it will always be true.
    #[track_caller]
    pub fn split(mut this: Self) -> (&'w mut [T], ContiguousComponentTicksMut<'w>) {
        this.mark_all_as_changed();
        (this.value, this.ticks)
    }

    /// Splits [`ContiguousMut`] into it's inner data types. It may be useful, when you want to
    /// have an iterator over component values and check ticks simultaneously (using
    /// [`ContiguousComponentTicksMut::is_changed_iter`] and
    /// [`ContiguousComponentTicksMut::is_added_iter`]).
    ///
    /// Variant of [`Self::bypass_change_detection_split`] which **does not** bypass change detection: [`Self::split`].
    ///
    /// Reverse of [`Self::bypass_change_detection_split`] is [`Self::from_parts`].
    ///
    /// # Warning
    /// **Bypasses change detection**, call [`Self::split`] if you don't want to bypass it.
    ///
    /// See [`Self::bypass_change_detection`] for further explanations.
    pub fn bypass_change_detection_split(
        this: Self,
    ) -> (&'w mut [T], ContiguousComponentTicksMut<'w>) {
        (this.value, this.ticks)
    }

    /// Reverse of [`ContiguousMut::split`] and [`ContiguousMut::bypass_change_detection_split`],
    /// constructing a [`ContiguousMut`] using components' values and ticks.
    ///
    /// Returns [`None`] if lengths of `value` and `ticks` do not match, which doesn't happen if
    /// `ticks` and `value` come from the same [`Self::split`] or [`Self::bypass_change_detection_split`] call.
    pub fn from_parts(value: &'w mut [T], ticks: ContiguousComponentTicksMut<'w>) -> Option<Self> {
        (value.len() == ticks.changed.len()).then_some(Self { value, ticks })
    }

    /// Narrows the range of rows that this [`ContiguousMut`] represents.
    ///
    /// If the given `range` is out of bounds, this method will panic.
    pub fn slice(self, range: Range<u32>) -> Self {
        Self {
            value: &mut self.value[(range.start as usize)..(range.end as usize)],
            ticks: self.ticks.slice(range),
        }
    }

    /// Returns a mutable reference to the element at `index`, marking only that row as
    /// changed, or [`None`] if out of bounds.
    ///
    /// Unlike the slice method reached through [`DerefMut`], this does not mark every row.
    #[inline]
    #[track_caller]
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        if index >= self.value.len() {
            return None;
        }
        self.ticks.mark_changed(index);
        self.value.get_mut(index)
    }

    /// Returns a mutable reference to the first element, marking only that row as changed.
    #[inline]
    #[track_caller]
    pub fn first_mut(&mut self) -> Option<&mut T> {
        self.get_mut(0)
    }

    /// Returns a mutable reference to the last element, marking only that row as changed.
    #[inline]
    #[track_caller]
    pub fn last_mut(&mut self) -> Option<&mut T> {
        self.get_mut(self.value.len().checked_sub(1)?)
    }

    /// Swaps the elements at `a` and `b`, marking only those two rows as changed.
    ///
    /// # Panics
    /// Panics if `a` or `b` are out of bounds.
    #[inline]
    #[track_caller]
    pub fn swap(&mut self, a: usize, b: usize) {
        self.value.swap(a, b);
        self.ticks.mark_changed(a);
        self.ticks.mark_changed(b);
    }
}

impl<T> Index<usize> for ContiguousMut<'_, T> {
    type Output = T;

    #[inline]
    fn index(&self, index: usize) -> &Self::Output {
        &self.value[index]
    }
}

impl<T> IndexMut<usize> for ContiguousMut<'_, T> {
    #[inline]
    #[track_caller]
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        self.ticks.mark_changed(index);
        &mut self.value[index]
    }
}

/// Forward range indexing to the underlying slice.
///
/// Implementing [`Index`] for `usize` alone shadows the slice's range indexing
/// impls (index expressions don't consider the index type when picking the
/// autoderef step), so every index type the slice supports is implemented here.
/// Mutable range access marks only the rows covered by the index, like
/// [`IndexMut`] for `usize`.
///
/// This mirrors the index impls that
/// [`UniqueEntityEquivalentSlice`](crate::entity::UniqueEntityEquivalentSlice)
/// and `UniqueEntityEquivalentVec`/`UniqueEntityEquivalentArray` provide on top
/// of their own slice-like `Deref` targets.
macro_rules! impl_range_index {
    ($($index:ty),* $(,)?) => {
        $(
            impl<T> Index<$index> for ContiguousMut<'_, T> {
                type Output = [T];

                #[inline]
                fn index(&self, index: $index) -> &Self::Output {
                    &self.value[index]
                }
            }

            impl<T> IndexMut<$index> for ContiguousMut<'_, T> {
                #[inline]
                #[track_caller]
                fn index_mut(&mut self, index: $index) -> &mut Self::Output {
                    let range = (index.start_bound().cloned(), index.end_bound().cloned());
                    self.ticks.mark_range_changed(range);
                    &mut self.value[range]
                }
            }
        )*
    };
}

impl_range_index!(
    (Bound<usize>, Bound<usize>),
    RangeFull,
    Range<usize>,
    RangeFrom<usize>,
    RangeTo<usize>,
    RangeInclusive<usize>,
    RangeToInclusive<usize>,
);

impl<'w, T> Deref for ContiguousMut<'w, T> {
    type Target = [T];

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.value
    }
}

impl<'w, T> DerefMut for ContiguousMut<'w, T> {
    #[inline]
    #[track_caller]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.mark_all_as_changed();
        self.value
    }
}

impl<'w, T> AsRef<[T]> for ContiguousMut<'w, T> {
    #[inline]
    fn as_ref(&self) -> &[T] {
        self.deref()
    }
}

impl<'w, T> AsMut<[T]> for ContiguousMut<'w, T> {
    #[inline]
    #[track_caller]
    fn as_mut(&mut self) -> &mut [T] {
        self.deref_mut()
    }
}

impl<'w, T> IntoIterator for ContiguousMut<'w, T> {
    type Item = &'w mut T;

    type IntoIter = core::slice::IterMut<'w, T>;

    #[track_caller]
    fn into_iter(mut self) -> Self::IntoIter {
        self.mark_all_as_changed();
        self.value.iter_mut()
    }
}

impl<'w, T: core::fmt::Debug> core::fmt::Debug for ContiguousMut<'w, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("ContiguousMut").field(&self.value).finish()
    }
}

impl<'w, T> From<ContiguousMut<'w, T>> for ContiguousRef<'w, T> {
    fn from(value: ContiguousMut<'w, T>) -> Self {
        Self {
            value: value.value,
            ticks: value.ticks.into(),
        }
    }
}

/// Unique mutable borrow of resources or an entity's component.
///
/// Similar to [`Mut`], but not generic over the component type, instead
/// exposing the raw pointer as a `*mut ()`.
///
/// Usually you don't need to use this and can instead use the APIs returning a
/// [`Mut`], but in situations where the types are not known at compile time
/// or are defined outside of rust this can be used.
pub struct MutUntyped<'w> {
    pub(crate) value: PtrMut<'w>,
    pub(crate) ticks: ComponentTicksMut<'w>,
}

impl<'w> MutUntyped<'w> {
    /// Returns the pointer to the value, marking it as changed.
    ///
    /// In order to avoid marking the value as changed, you need to call [`bypass_change_detection`](DetectChangesMut::bypass_change_detection).
    #[inline]
    pub fn into_inner(mut self) -> PtrMut<'w> {
        self.set_changed();
        self.value
    }

    /// Returns a [`MutUntyped`] with a smaller lifetime.
    /// This is useful if you have `&mut MutUntyped`, but you need a `MutUntyped`.
    #[inline]
    pub fn reborrow(&mut self) -> MutUntyped<'_> {
        MutUntyped {
            value: self.value.reborrow(),
            ticks: ComponentTicksMut {
                added: self.ticks.added,
                changed: self.ticks.changed,
                changed_by: self.ticks.changed_by.as_deref_mut(),
                last_run: self.ticks.last_run,
                this_run: self.ticks.this_run,
                summary_tick: self.ticks.summary_tick,
            },
        }
    }

    /// Returns `true` if this value was changed or mutably dereferenced
    /// either since a specific change tick.
    pub fn has_changed_since(&self, tick: Tick) -> bool {
        self.ticks.changed.is_newer_than(tick, self.ticks.this_run)
    }

    /// Returns a pointer to the value without taking ownership of this smart pointer, marking it as changed.
    ///
    /// In order to avoid marking the value as changed, you need to call [`bypass_change_detection`](DetectChangesMut::bypass_change_detection).
    #[inline]
    pub fn as_mut(&mut self) -> PtrMut<'_> {
        self.set_changed();
        self.value.reborrow()
    }

    /// Returns an immutable pointer to the value without taking ownership.
    #[inline]
    pub fn as_ref(&self) -> Ptr<'_> {
        self.value.as_ref()
    }

    /// Turn this [`MutUntyped`] into a [`Mut`] by mapping the inner [`PtrMut`] to another value,
    /// without flagging a change.
    /// This function is the untyped equivalent of [`Mut::map_unchanged`].
    ///
    /// You should never modify the argument passed to the closure – if you want to modify the data without flagging a change, consider using [`bypass_change_detection`](DetectChangesMut::bypass_change_detection) to make your intent explicit.
    ///
    /// If you know the type of the value you can do
    /// ```no_run
    /// # use bevy_ecs::change_detection::{Mut, MutUntyped};
    /// # let mut_untyped: MutUntyped = unimplemented!();
    /// // SAFETY: ptr is of type `u8`
    /// mut_untyped.map_unchanged(|ptr| unsafe { ptr.deref_mut::<u8>() });
    /// ```
    /// If you have a [`ReflectFromPtr`](bevy_reflect::ReflectFromPtr) that you know belongs to this [`MutUntyped`],
    /// you can do
    /// ```no_run
    /// # use bevy_ecs::change_detection::{Mut, MutUntyped};
    /// # let mut_untyped: MutUntyped = unimplemented!();
    /// # let reflect_from_ptr: bevy_reflect::ReflectFromPtr = unimplemented!();
    /// // SAFETY: from the context it is known that `ReflectFromPtr` was made for the type of the `MutUntyped`
    /// mut_untyped.map_unchanged(|ptr| unsafe { reflect_from_ptr.ptr_as_reflect_mut(ptr) });
    /// ```
    pub fn map_unchanged<T: ?Sized>(
        self,
        f: impl FnOnce(PtrMut<'w>) -> &'w mut T,
    ) -> MutNoComp<'w, T> {
        MutNoComp {
            value: f(self.value),
            ticks: self.ticks,
        }
    }

    /// Transforms this [`MutUntyped`] into a [`Mut<T>`] with the same lifetime.
    ///
    /// # Safety
    /// - `T` must be the erased pointee type for this [`MutUntyped`].
    pub unsafe fn with_type<T>(self) -> MutNoComp<'w, T> {
        MutNoComp {
            // SAFETY: `value` is `Aligned` and caller ensures the pointee type is `T`.
            value: unsafe { self.value.deref_mut() },
            ticks: self.ticks,
        }
    }
}

impl<'w> DetectChanges for MutUntyped<'w> {
    #[inline]
    fn is_added(&self) -> bool {
        self.is_added_after(self.ticks.last_run)
    }

    #[inline]
    fn is_changed(&self) -> bool {
        self.is_changed_after(self.ticks.last_run)
    }

    #[inline]
    fn is_added_after(&self, other: Tick) -> bool {
        self.ticks.added.is_newer_than(other, self.ticks.this_run)
    }

    #[inline]
    fn is_changed_after(&self, other: Tick) -> bool {
        self.ticks.changed.is_newer_than(other, self.ticks.this_run)
    }

    #[inline]
    fn last_changed(&self) -> Tick {
        *self.ticks.changed
    }

    #[inline]
    fn changed_by(&self) -> MaybeLocation {
        self.ticks.changed_by.copied()
    }

    #[inline]
    fn added(&self) -> Tick {
        *self.ticks.added
    }

    #[inline]
    fn this_run(&self) -> Tick {
        self.ticks.this_run
    }

    #[inline]
    fn last_run(&self) -> Tick {
        self.ticks.last_run
    }
}

impl<'w> DetectChangesMut for MutUntyped<'w> {
    type Inner = PtrMut<'w>;

    #[inline]
    #[track_caller]
    fn set_changed(&mut self) {
        *self.ticks.changed = self.ticks.this_run;
        self.ticks.changed_by.assign(MaybeLocation::caller());
        if let Some(summary_tick) = self.ticks.summary_tick {
            summary_tick.set(self.ticks.this_run);
        }
    }

    #[inline]
    #[track_caller]
    fn set_added(&mut self) {
        *self.ticks.changed = self.ticks.this_run;
        *self.ticks.added = self.ticks.this_run;
        self.ticks.changed_by.assign(MaybeLocation::caller());
        if let Some(summary_tick) = self.ticks.summary_tick {
            summary_tick.set(self.ticks.this_run);
        }
    }

    #[inline]
    #[track_caller]
    fn set_last_changed(&mut self, last_changed: Tick) {
        *self.ticks.changed = last_changed;
        self.ticks.changed_by.assign(MaybeLocation::caller());
        if let Some(summary_tick) = self.ticks.summary_tick
            && self.is_changed_after(summary_tick.get())
        {
            summary_tick.set(self.ticks.this_run);
        }
    }

    #[inline]
    #[track_caller]
    fn set_last_added(&mut self, last_added: Tick) {
        *self.ticks.added = last_added;
        *self.ticks.changed = last_added;
        self.ticks.changed_by.assign(MaybeLocation::caller());
        if let Some(summary_tick) = self.ticks.summary_tick
            && self.is_changed_after(summary_tick.get())
        {
            summary_tick.set(self.ticks.this_run);
        }
    }

    #[inline]
    #[track_caller]
    fn bypass_change_detection(&mut self) -> &mut Self::Inner {
        &mut self.value
    }
}

impl core::fmt::Debug for MutUntyped<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("MutUntyped")
            .field(&self.value.as_ptr())
            .finish()
    }
}

impl<'w, T> From<MutNoComp<'w, T>> for MutUntyped<'w> {
    fn from(value: MutNoComp<'w, T>) -> Self {
        MutUntyped {
            value: value.value.into(),
            ticks: value.ticks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contiguous_mut_index_marks_only_the_accessed_row() {
        let mut values = [1u32, 2, 3];
        let mut added = [Tick::new(0); 3];
        let mut changed = [Tick::new(0); 3];
        let mut callers = [Location::caller(); 3];
        let this_run = Tick::new(10);

        let mut values = ContiguousMut::new(
            &mut values,
            &mut added,
            &mut changed,
            None,
            Tick::new(0),
            this_run,
            MaybeLocation::new_with(|| &mut callers[..]),
        )
        .unwrap();

        values[1] = 20;

        assert_eq!(values[1], 20);
        assert_eq!(
            values.changed_ticks_slice(),
            &[Tick::new(0), this_run, Tick::new(0)]
        );
    }

    #[test]
    fn contiguous_mut_range_index_marks_only_the_accessed_range() {
        let mut values = [1u32, 2, 3];
        let mut added = [Tick::new(0); 3];
        let mut changed = [Tick::new(0); 3];
        let mut callers = [Location::caller(); 3];
        let this_run = Tick::new(10);

        let mut values = ContiguousMut::new(
            &mut values,
            &mut added,
            &mut changed,
            None,
            Tick::new(0),
            this_run,
            MaybeLocation::new_with(|| &mut callers[..]),
        )
        .unwrap();

        values[1..].copy_from_slice(&[20, 30]);

        assert_eq!(values.deref(), &[1, 20, 30]);
        assert_eq!(
            values.changed_ticks_slice(),
            &[Tick::new(0), this_run, this_run]
        );
    }

    #[test]
    fn contiguous_mut_element_methods_mark_only_the_accessed_rows() {
        let this_run = Tick::new(10);
        let unchanged = Tick::new(0);

        fn run(f: impl FnOnce(&mut ContiguousMut<u32>), expected: [Tick; 4], values: [u32; 4]) {
            let mut v = [1u32, 2, 3, 4];
            let mut added = [Tick::new(0); 4];
            let mut changed = [Tick::new(0); 4];
            let mut callers = [Location::caller(); 4];
            let mut c = ContiguousMut::new(
                &mut v,
                &mut added,
                &mut changed,
                None,
                Tick::new(0),
                Tick::new(10),
                MaybeLocation::new_with(|| &mut callers[..]),
            )
            .unwrap();
            f(&mut c);
            assert_eq!(c.changed_ticks_slice(), &expected);
            assert_eq!(c.deref(), &values);
        }

        run(
            |c| *c.get_mut(2).unwrap() = 30,
            [unchanged, unchanged, this_run, unchanged],
            [1, 2, 30, 4],
        );
        run(
            |c| assert!(c.get_mut(4).is_none()),
            [unchanged; 4],
            [1, 2, 3, 4],
        );
        run(
            |c| *c.first_mut().unwrap() = 10,
            [this_run, unchanged, unchanged, unchanged],
            [10, 2, 3, 4],
        );
        run(
            |c| *c.last_mut().unwrap() = 40,
            [unchanged, unchanged, unchanged, this_run],
            [1, 2, 3, 40],
        );
        run(
            |c| c.swap(0, 3),
            [this_run, unchanged, unchanged, this_run],
            [4, 2, 3, 1],
        );
    }

    #[test]
    fn contiguous_mut_deref_marks_every_row() {
        let mut values = [1u32, 2, 3];
        let mut added = [Tick::new(0); 3];
        let mut changed = [Tick::new(0); 3];
        let mut callers = [Location::caller(); 3];
        let this_run = Tick::new(10);

        let mut values = ContiguousMut::new(
            &mut values,
            &mut added,
            &mut changed,
            None,
            Tick::new(0),
            this_run,
            MaybeLocation::new_with(|| &mut callers[..]),
        )
        .unwrap();

        let slice = &mut *values;
        slice[1] = 20;

        assert_eq!(values.changed_ticks_slice(), &[this_run; 3]);
    }

    #[cfg(feature = "track_location")]
    #[test]
    fn contiguous_mut_records_caller_locations() {
        let mut values = [1u32, 2, 3];
        let mut added = [Tick::new(0); 3];
        let mut changed = [Tick::new(0); 3];
        let mut callers = [Location::caller(); 3];

        let mut values = ContiguousMut::new(
            &mut values,
            &mut added,
            &mut changed,
            None,
            Tick::new(0),
            Tick::new(10),
            MaybeLocation::new_with(|| &mut callers[..]),
        )
        .unwrap();

        #[track_caller]
        fn touch_all(values: &mut ContiguousMut<u32>) {
            let slice = &mut values[..];
            slice[0] = 2;
        }

        #[track_caller]
        fn touch_one(values: &mut ContiguousMut<u32>) {
            values[1] = 20;
        }

        let deref_line = line!() + 1;
        touch_all(&mut values);
        let index_line = line!() + 1;
        touch_one(&mut values);

        let callers = values.changed_by_ticks_mut().into_option().unwrap();
        assert_eq!(callers[0].line(), deref_line);
        assert_eq!(callers[1].line(), index_line);
        assert_eq!(callers[2].line(), deref_line);
    }
}
