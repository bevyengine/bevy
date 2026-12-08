mod column;

pub use column::Column;

use crate::{
    change_detection::{
        AtomicTick, CheckChangeTicks, ComponentTickCells, ComponentTicks, MaybeLocation, Tick,
    },
    component::{ComponentId, ComponentInfo, Components},
    entity::Entity,
    storage::{AbortOnPanic, ImmutableSparseSet, SparseSet},
};
use alloc::{boxed::Box, vec, vec::Vec};
use bevy_platform::collections::HashMap;
use bevy_ptr::{OwningPtr, Ptr};
use core::{
    cell::UnsafeCell,
    num::NonZeroUsize,
    ops::{Index, IndexMut},
    panic::Location,
};
use nonmax::NonMaxU32;

/// An opaque unique ID for a [`Table`] within a [`World`].
///
/// Can be used with [`Tables::get`] to fetch the corresponding
/// table.
///
/// Each [`Archetype`] always points to a table via [`Archetype::table_id`].
/// Multiple archetypes can point to the same table so long as the components
/// stored in the table are identical, but do not share the same sparse set
/// components.
///
/// [`World`]: crate::world::World
/// [`Archetype`]: crate::archetype::Archetype
/// [`Archetype::table_id`]: crate::archetype::Archetype::table_id
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableId(u32);

impl TableId {
    /// Creates a new [`TableId`].
    ///
    /// `index` *must* be retrieved from calling [`TableId::as_u32`] on a `TableId` you got
    /// from a table of a given [`World`] or the created ID may be invalid.
    ///
    /// [`World`]: crate::world::World
    #[inline]
    pub const fn from_u32(index: u32) -> Self {
        Self(index)
    }

    /// Creates a new [`TableId`].
    ///
    /// `index` *must* be retrieved from calling [`TableId::as_usize`] on a `TableId` you got
    /// from a table of a given [`World`] or the created ID may be invalid.
    ///
    /// [`World`]: crate::world::World
    ///
    /// # Panics
    ///
    /// Will panic if the provided value does not fit within a [`u32`].
    #[inline]
    pub const fn from_usize(index: usize) -> Self {
        debug_assert!(index as u32 as usize == index);
        Self(index as u32)
    }

    /// Gets the underlying table index from the ID.
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }

    /// Gets the underlying table index from the ID.
    #[inline]
    pub const fn as_usize(self) -> usize {
        // usize is at least u32 in Bevy
        self.0 as usize
    }

    /// The [`TableId`] of the [`Table`] without any components.
    #[inline]
    pub const fn empty() -> Self {
        Self(0)
    }
}

/// An opaque newtype for rows in [`Table`]s. Specifies a single row in a specific table.
///
/// Values of this type are retrievable from [`Archetype::entity_table_row`] and can be
/// used alongside [`Archetype::table_id`] to fetch the exact table and row where an
/// [`Entity`]'s components are stored.
///
/// Values of this type are only valid so long as entities have not moved around.
/// Adding and removing components from an entity, or despawning it will invalidate
/// potentially any table row in the table the entity was previously stored in. Users
/// should *always* fetch the appropriate row from the entity's [`Archetype`] before
/// fetching the entity's components.
///
/// [`Archetype`]: crate::archetype::Archetype
/// [`Archetype::entity_table_row`]: crate::archetype::Archetype::entity_table_row
/// [`Archetype::table_id`]: crate::archetype::Archetype::table_id
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct TableRow(NonMaxU32);

impl TableRow {
    /// Creates a [`TableRow`].
    #[inline]
    pub const fn new(index: NonMaxU32) -> Self {
        Self(index)
    }

    /// Gets the index of the row as a [`usize`].
    #[inline]
    pub const fn index(self) -> usize {
        // usize is at least u32 in Bevy
        self.0.get() as usize
    }

    /// Gets the index of the row as a [`usize`].
    #[inline]
    pub const fn index_u32(self) -> u32 {
        self.0.get()
    }
}

/// A builder type for constructing [`Table`]s.
///
///  - Use [`with_capacity`] to initialize the builder.
///  - Repeatedly call [`add_column`] to add columns for components.
///  - Finalize with [`build`] to get the constructed [`Table`].
///
/// [`with_capacity`]: Self::with_capacity
/// [`add_column`]: Self::add_column
/// [`build`]: Self::build
//
// # Safety
// The capacity of all columns is determined by that of the `entities` Vec. This means that
// it must be the correct capacity to allocate, reallocate, and deallocate all columns. This
// means the safety invariant must be enforced even in `TableBuilder`.
pub(crate) struct TableBuilder {
    columns: SparseSet<ComponentId, Column>,
    entities: Vec<Entity>,
}

impl TableBuilder {
    /// Start building a new [`Table`] with a specified
    /// `column_capacity` (How many columns?) and `capacity` (How many entities per column?).
    pub fn with_capacity(capacity: usize, column_capacity: usize) -> Self {
        Self {
            columns: SparseSet::with_capacity(column_capacity),
            entities: Vec::with_capacity(capacity),
        }
    }

    /// Add a new column to the [`Table`].
    ///
    /// Specify the component which will be stored in the [`column`](Column) using its [`ComponentId`]
    ///
    /// Columns must be added in order of increasing [`ComponentId`],
    /// or else [`TableBuilder::build`] will panic.
    #[must_use]
    pub fn add_column(mut self, id: ComponentId, component_info: &ComponentInfo) -> Self {
        self.columns.insert(
            id,
            Column::with_capacity(component_info, self.entities.capacity()),
        );
        self
    }

    /// Build the [`Table`].
    ///
    /// After this operation, the caller won't be able to add more columns.
    ///
    /// # Panics
    /// - If the table's columns were not added in order, sorted by [`ComponentId`].
    #[must_use]
    pub fn build(self) -> Table {
        assert!(self.columns.indices().is_sorted());
        Table {
            columns: self.columns.into_immutable(),
            entities: self.entities,
        }
    }
}

/// A column-oriented [structure-of-arrays] based storage for [`Component`]s of entities
/// in a [`World`].
///
/// Conceptually, a `Table` can be thought of as a `HashMap<ComponentId, Column>`, where
/// each [`Column`] is a type-erased `Vec<T: Component>`. Each row corresponds to a single entity
/// (i.e. index 3 in Column A and index 3 in Column B point to different components on the same
/// entity). Fetching components from a table involves fetching the associated column for a
/// component type (via its [`ComponentId`]), then fetching the entity's row within that column.
///
/// [structure-of-arrays]: https://en.wikipedia.org/wiki/AoS_and_SoA#Structure_of_arrays
/// [`Component`]: crate::component::Component
/// [`World`]: crate::world::World
//
// # Safety
// The capacity of all columns is determined by that of the `entities` Vec. This means that
// it must be the correct capacity to allocate, reallocate, and deallocate all columns. This
// means the safety invariant must be enforced even in `TableBuilder`.
pub struct Table {
    columns: ImmutableSparseSet<ComponentId, Column>,
    entities: Vec<Entity>,
}

impl Table {
    /// Fetches a read-only slice of the entities stored within the [`Table`].
    #[inline]
    pub fn entities(&self) -> &[Entity] {
        &self.entities
    }

    /// Get the capacity of this table, in entities.
    /// Note that if an allocation is in process, this might not match the actual capacity of the columns, but it should once the allocation ends.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.entities.capacity()
    }

    /// Removes the entity at the given row and returns the entity swapped in to replace it (if an
    /// entity was swapped in)
    ///
    /// # Safety
    /// `row` must be in-bounds (`row.as_usize()` < `self.len()`)
    pub(crate) unsafe fn swap_remove_unchecked(&mut self, row: TableRow) -> Option<Entity> {
        debug_assert!(row.index_u32() < self.entity_count());
        let last_element_index = self.entity_count() - 1;
        if row.index_u32() != last_element_index {
            // Instead of checking this condition on every `swap_remove` call, we
            // check it here and use `swap_remove_nonoverlapping`.
            for col in self.columns.values_mut() {
                // SAFETY:
                // - `row` < `len`
                // - `last_element_index` = `len` - 1
                // - `row` != `last_element_index`
                // - the `len` is kept within `self.entities`, it will update accordingly.
                unsafe {
                    col.swap_remove_and_drop_unchecked_nonoverlapping(
                        last_element_index as usize,
                        row,
                    );
                };
            }
        } else {
            // If `row.as_usize()` == `last_element_index` than there's no point in removing the component
            // at `row`, but we still need to drop it.
            for col in self.columns.values_mut() {
                col.drop_last_component(last_element_index as usize);
            }
        }
        let is_last = row.index_u32() == last_element_index;
        self.entities.swap_remove(row.index());
        if is_last {
            None
        } else {
            // SAFETY: This was swap removed and was not last, so it must be in bounds.
            unsafe { Some(*self.entities.get_unchecked(row.index())) }
        }
    }

    /// Get the data of the column matching `component_id` as a slice.
    ///
    /// # Safety
    /// `row.as_usize()` < `self.len()`
    /// - `T` must match the `component_id`
    pub unsafe fn get_data_slice_for<T>(
        &self,
        component_id: ComponentId,
    ) -> Option<&[UnsafeCell<T>]> {
        self.get_column(component_id)
            .map(|col| col.get_data_slice(self.entity_count() as usize))
    }

    /// Get the added ticks of the column matching `component_id` as a slice.
    pub fn get_added_ticks_slice_for(
        &self,
        component_id: ComponentId,
    ) -> Option<&[UnsafeCell<Tick>]> {
        self.get_column(component_id)
            // SAFETY: `self.len()` is guaranteed to be the len of the ticks array
            .map(|col| unsafe { col.get_added_ticks_slice(self.entity_count() as usize) })
    }

    /// Get the changed ticks of the column matching `component_id` as a slice.
    pub fn get_changed_ticks_slice_for(
        &self,
        component_id: ComponentId,
    ) -> Option<&[UnsafeCell<Tick>]> {
        self.get_column(component_id)
            // SAFETY: `self.len()` is guaranteed to be the len of the ticks array
            .map(|col| unsafe { col.get_changed_ticks_slice(self.entity_count() as usize) })
    }

    /// Fetches the calling locations that last changed the each component
    pub fn get_changed_by_slice_for(
        &self,
        component_id: ComponentId,
    ) -> MaybeLocation<Option<&[UnsafeCell<&'static Location<'static>>]>> {
        MaybeLocation::new_with_flattened(|| {
            self.get_column(component_id)
                // SAFETY: `self.len()` is guaranteed to be the len of the locations array
                .map(|col| unsafe { col.get_changed_by_slice(self.entity_count() as usize) })
        })
    }

    /// Get the specific [`change tick`](Tick) of the component matching `component_id` in `row`.
    pub fn get_changed_tick(
        &self,
        component_id: ComponentId,
        row: TableRow,
    ) -> Option<&UnsafeCell<Tick>> {
        if row.index_u32() >= self.entity_count() {
            return None;
        }

        // SAFETY: `row.index()` < `len`
        self.get_column(component_id)
            .map(|col| unsafe { col.get_changed_tick_unchecked(row) })
    }

    /// Get the specific [`added tick`](Tick) of the component matching `component_id` in `row`.
    pub fn get_added_tick(
        &self,
        component_id: ComponentId,
        row: TableRow,
    ) -> Option<&UnsafeCell<Tick>> {
        if row.index_u32() >= self.entity_count() {
            return None;
        }

        // SAFETY: `row.index()` < `len`
        self.get_column(component_id)
            .map(|col| unsafe { col.get_added_tick_unchecked(row) })
    }

    /// Get the specific calling location that changed the component matching `component_id` in `row`
    pub fn get_changed_by(
        &self,
        component_id: ComponentId,
        row: TableRow,
    ) -> MaybeLocation<Option<&UnsafeCell<&'static Location<'static>>>> {
        MaybeLocation::new_with_flattened(|| {
            if row.index_u32() >= self.entity_count() {
                return None;
            }

            // SAFETY: `row.index()` < `len`
            self.get_column(component_id)
                .map(|col| unsafe { col.get_changed_by_unchecked(row) })
        })
    }

    /// Get the [`ComponentTicks`] of the component matching `component_id` in `row`.
    ///
    /// # Safety
    /// - `row.as_usize()` < `self.len()`
    pub unsafe fn get_ticks_unchecked(
        &self,
        component_id: ComponentId,
        row: TableRow,
    ) -> Option<ComponentTicks> {
        self.get_column(component_id)
            .map(|col| col.get_ticks_unchecked(row))
    }

    /// Fetches a read-only reference to the [`Column`] for a given [`Component`] within the table.
    ///
    /// Returns `None` if the corresponding component does not belong to the table.
    ///
    /// [`Component`]: crate::component::Component
    #[inline]
    pub fn get_column(&self, component_id: ComponentId) -> Option<&Column> {
        self.columns.get(component_id)
    }

    /// Fetches a mutable reference to the [`Column`] for a given [`Component`] within the
    /// table.
    ///
    /// Returns `None` if the corresponding component does not belong to the table.
    ///
    /// [`Component`]: crate::component::Component
    #[inline]
    pub(crate) fn get_column_mut(&mut self, component_id: ComponentId) -> Option<&mut Column> {
        self.columns.get_mut(component_id)
    }

    /// Checks if the table contains a [`Column`] for a given [`Component`].
    ///
    /// Returns `true` if the column is present, `false` otherwise.
    ///
    /// [`Component`]: crate::component::Component
    #[inline]
    pub fn has_column(&self, component_id: ComponentId) -> bool {
        self.columns.contains(component_id)
    }

    /// Reserves `additional` elements worth of capacity within the table.
    pub(crate) fn reserve(&mut self, additional: usize) {
        if (self.capacity() - self.entity_count() as usize) < additional {
            let column_cap = self.capacity();
            self.entities.reserve(additional);

            // use entities vector capacity as driving capacity for all related allocations
            let new_capacity = self.entities.capacity();

            if column_cap == 0 {
                // SAFETY: the current capacity is 0
                unsafe { self.alloc_columns(NonZeroUsize::new_unchecked(new_capacity)) };
            } else {
                // SAFETY:
                // - `column_cap` is indeed the columns' capacity
                unsafe {
                    self.realloc_columns(
                        NonZeroUsize::new_unchecked(column_cap),
                        NonZeroUsize::new_unchecked(new_capacity),
                    );
                };
            }
        }
    }

    /// Shrinks the capacity of the table with a lower bound.
    ///
    /// The capacity will remain at least as large as both the length
    /// and the supplied value.
    ///
    /// If the current capacity is less than the lower limit, this is a no-op.
    pub(crate) fn shrink_to(&mut self, min_capacity: usize) {
        let cur_capacity = self.capacity();

        // Never below the number of entities. If this fails, `entities` keeps its capacity, so the
        // columns still match it.
        self.entities.shrink_to(min_capacity);

        let new_capacity = self.capacity();

        if new_capacity == cur_capacity {
            return;
        }

        // SAFETY: `shrink_to` never grows the capacity and it changed, so the current capacity is
        // greater than the new one and therefore not 0.
        let cur_capacity = unsafe { NonZeroUsize::new_unchecked(cur_capacity) };

        match NonZeroUsize::new(new_capacity) {
            Some(new_capacity) => {
                // SAFETY: `cur_capacity` is indeed the columns' capacity
                unsafe { self.realloc_columns(cur_capacity, new_capacity) };
            }
            None => {
                // SAFETY:
                // - `cur_capacity` is indeed the columns' capacity
                // - The new capacity is 0, so the table holds no entities, and the columns no values
                unsafe { self.dealloc_columns(cur_capacity) };
            }
        }
    }

    /// Allocate memory for the columns in the [`Table`]
    ///
    /// # Aborts
    /// - Aborts if any of the new capacity overflows `isize::MAX` bytes.
    /// - Aborts if any of the new allocations causes an out-of-memory error.
    ///
    /// The current capacity of the columns should be 0, if it's not 0, then the previous data will be overwritten and leaked.
    ///
    /// # Safety
    /// The capacity of all columns is determined by that of the `entities` Vec. This means that
    /// it must be the correct capacity to allocate, reallocate, and deallocate all columns. This
    /// means the safety invariant must be enforced even in `TableBuilder`.
    fn alloc_columns(&mut self, new_capacity: NonZeroUsize) {
        // If any of these allocations trigger an unwind, the wrong capacity will be used while dropping this table - UB.
        // To avoid this, we use `AbortOnPanic`. If the allocation triggered a panic, the `AbortOnPanic`'s Drop impl will be
        // called, and abort the program.
        let _guard = AbortOnPanic;
        for col in self.columns.values_mut() {
            col.alloc(new_capacity);
        }
        core::mem::forget(_guard); // The allocation was successful, so we don't drop the guard.
    }

    /// Reallocate memory for the columns in the [`Table`]
    ///
    /// # Aborts
    /// - Aborts if any of the new capacities overflows `isize::MAX` bytes.
    /// - Aborts if any of the new reallocations causes an out-of-memory error.
    ///
    /// # Safety
    /// - `current_column_capacity` is indeed the capacity of the columns
    ///
    /// The capacity of all columns is determined by that of the `entities` Vec. This means that
    /// it must be the correct capacity to allocate, reallocate, and deallocate all columns. This
    /// means the safety invariant must be enforced even in `TableBuilder`.
    unsafe fn realloc_columns(
        &mut self,
        current_column_capacity: NonZeroUsize,
        new_capacity: NonZeroUsize,
    ) {
        // If any of these allocations trigger an unwind, the wrong capacity will be used while dropping this table - UB.
        // To avoid this, we use `AbortOnPanic`. If the allocation triggered a panic, the `AbortOnPanic`'s Drop impl will be
        // called, and abort the program.
        let _guard = AbortOnPanic;

        // SAFETY:
        // - There's no overflow
        // - `current_capacity` is indeed the capacity - safety requirement
        // - current capacity > 0
        for col in self.columns.values_mut() {
            col.realloc(current_column_capacity, new_capacity);
        }
        core::mem::forget(_guard); // The allocation was successful, so we don't drop the guard.
    }

    /// Frees the memory of the columns in the [`Table`].
    ///
    /// # Safety
    /// - `current_column_capacity` is indeed the capacity of the columns
    /// - The table holds no entities
    ///
    /// The capacity of all columns is determined by that of the `entities` Vec, which must
    /// therefore be 0 once this returns.
    unsafe fn dealloc_columns(&mut self, current_column_capacity: NonZeroUsize) {
        // A panic part way would leave some columns allocated while the table's capacity is 0.
        // To avoid this, we use `AbortOnPanic`, as for `alloc_columns` and `realloc_columns`.
        let _guard = AbortOnPanic;

        for col in self.columns.values_mut() {
            // SAFETY:
            // - `current_column_capacity` is indeed the capacity, as the caller guarantees
            // - The table holds no entities, so the column holds no values
            unsafe { col.dealloc(current_column_capacity) };
        }

        core::mem::forget(_guard);
    }

    /// Allocates space for a new entity
    ///
    /// # Aborts
    /// - Aborts if the allocation forces a reallocation and the new capacities overflows `isize::MAX` bytes.
    /// - Aborts if the allocation forces a reallocation and causes an out-of-memory error.
    ///
    /// # Safety
    ///
    /// The allocated row must be written to immediately with valid values in each column
    pub(crate) unsafe fn allocate(&mut self, entity: Entity) -> TableRow {
        self.reserve(1);
        // SAFETY: No entity index may be in more than one table row at once, so there are no duplicates,
        // and there can not be an entity index of u32::MAX. Therefore, this can not be max either.
        let row = unsafe { TableRow::new(NonMaxU32::new_unchecked(self.entity_count())) };
        self.entities.push(entity);
        row
    }

    /// Gets the number of entities currently being stored in the table.
    #[inline]
    pub fn entity_count(&self) -> u32 {
        // No entity may have more than one table row, so there are no duplicates,
        // and there may only ever be u32::MAX entities, so the length never exceeds u32's capacity.
        self.entities.len() as u32
    }

    /// Get the drop function for some component that is stored in this table.
    #[inline]
    pub fn get_drop_for(&self, component_id: ComponentId) -> Option<unsafe fn(OwningPtr<'_>)> {
        self.get_column(component_id)?.get_drop()
    }

    /// Gets the number of components being stored in the table.
    #[inline]
    pub fn component_count(&self) -> usize {
        self.columns.len()
    }

    /// Gets the maximum number of entities the table can currently store
    /// without reallocating the underlying memory.
    #[inline]
    pub fn entity_capacity(&self) -> usize {
        self.entities.capacity()
    }

    /// Checks if the [`Table`] is empty or not.
    ///
    /// Returns `true` if the table contains no entities, `false` otherwise.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Call [`Tick::check_tick`] on all of the ticks in the [`Table`]
    pub(crate) fn check_change_ticks(&mut self, check: CheckChangeTicks) {
        let len = self.entity_count() as usize;
        for col in self.columns.values_mut() {
            // SAFETY: `len` is the actual length of the column
            unsafe { col.check_change_ticks(len, check) };
        }
    }

    /// Iterates over the [`Column`]s of the [`Table`].
    pub fn iter_columns(&self) -> impl Iterator<Item = &Column> {
        self.columns.values()
    }

    /// Clears all of the stored components in the [`Table`].
    ///
    /// # Panics
    /// - Panics if any of the components in any of the columns panics while being dropped.
    pub(crate) fn clear(&mut self) {
        let len = self.entity_count() as usize;
        // We must clear the entities first, because in the drop function causes a panic, it will result in a double free of the columns.
        self.entities.clear();
        for column in self.columns.values_mut() {
            // SAFETY: we defer `self.entities.clear()` until after clearing the columns,
            // so `self.len()` should match the columns' len
            unsafe { column.clear(len) };
        }
    }

    /// Moves component data out of the [`Table`].
    ///
    /// This function leaves the underlying memory unchanged, but the component behind
    /// returned pointer is semantically owned by the caller and will not be dropped in its original location.
    /// Caller is responsible to drop component data behind returned pointer.
    ///
    /// # Safety
    /// - This table must hold the component matching `component_id`
    /// - `row` must be in bounds
    /// - The row's inconsistent state that happens after taking the component must be resolved—either initialize a new component or remove the row.
    pub(crate) unsafe fn take_component(
        &mut self,
        component_id: ComponentId,
        row: TableRow,
    ) -> OwningPtr<'_> {
        self.get_column_mut(component_id)
            .unwrap_unchecked()
            .get_data_unchecked(row)
            .assert_unique()
            .promote()
    }

    /// Get the component at a given `row`, if the [`Table`] stores components with the given `component_id`
    ///
    /// # Safety
    /// `row.as_usize()` < `self.len()`
    pub unsafe fn get_component_untyped(
        &self,
        component_id: ComponentId,
        row: TableRow,
    ) -> Option<Ptr<'_>> {
        self.get_column(component_id)
            .map(|col| col.get_data_unchecked(row))
    }

    /// Returns a reference to the value in `row` for the component matching `component_id`.
    /// Since the type `T` is statically known, it is more efficient than
    /// [`Self::get_component_untyped`].
    ///
    /// Returns `None` if this table does not store that component.
    ///
    /// # Safety
    /// - `T` must be the type of the component matching `component_id`.
    /// - `row` must be below the number of entities in this table.
    #[inline]
    pub unsafe fn get_component<T>(
        &self,
        component_id: ComponentId,
        row: TableRow,
    ) -> Option<&UnsafeCell<T>> {
        let column = self.get_column(component_id)?;
        // SAFETY:
        // - the caller ensures that `T` is the type of the values in `column`
        // - the length of `column` is the number of entities in this table
        // - the caller ensures that `row` is below that number
        unsafe {
            Some(
                column
                    .get_data_slice::<T>(self.entity_count() as usize)
                    .get_unchecked(row.index()),
            )
        }
    }

    /// Returns references to the value in `row` for the component matching `component_id`, and
    /// to the [`ComponentTickCells`] of that value. It computes the address of the value with the
    /// size of `T`.
    ///
    /// Returns `None` if this table does not store that component.
    ///
    /// # Safety
    /// - `T` must be the type of the component matching `component_id`.
    /// - `row` must be below the number of entities in this table.
    #[inline]
    pub unsafe fn get_with_ticks<T>(
        &self,
        component_id: ComponentId,
        row: TableRow,
    ) -> Option<(&UnsafeCell<T>, ComponentTickCells<'_>)> {
        let column = self.get_column(component_id)?;
        // SAFETY:
        // - the caller ensures that `T` is the type of the values in `column`
        // - the length of `column` is the number of entities in this table
        // - the caller ensures that `row` is below that number
        unsafe {
            Some((
                column
                    .get_data_slice::<T>(self.entity_count() as usize)
                    .get_unchecked(row.index()),
                column.get_tick_cells_unchecked(row),
            ))
        }
    }

    /// Returns a reference to this table's summary tick for the given
    /// component, if the component is dense and the component tracks summary
    /// ticks.
    pub fn get_summary_tick(&self, component_id: ComponentId) -> Option<&AtomicTick> {
        self.get_column(component_id)
            .and_then(Column::get_summary_tick)
    }
}

/// A collection of [`Table`] storages, indexed by [`TableId`]
///
/// Can be accessed via [`Storages`](crate::storage::Storages)
pub struct Tables {
    tables: Vec<Table>,
    table_ids: HashMap<Box<[ComponentId]>, TableId>,
}

impl Default for Tables {
    fn default() -> Self {
        let empty_table = TableBuilder::with_capacity(0, 0).build();
        Tables {
            tables: vec![empty_table],
            table_ids: HashMap::default(),
        }
    }
}

pub(crate) struct TableMoveResult<'a> {
    pub swapped_entity: Option<Entity>,
    pub new_table: &'a mut Table,
    pub new_row: TableRow,
}

impl Tables {
    /// Returns the number of [`Table`]s this collection contains
    #[inline]
    pub fn len(&self) -> usize {
        self.tables.len()
    }

    /// Returns true if this collection contains no [`Table`]s
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }

    /// Fetches a [`Table`] by its [`TableId`].
    ///
    /// Returns `None` if `id` is invalid.
    #[inline]
    pub fn get(&self, id: TableId) -> Option<&Table> {
        self.tables.get(id.as_usize())
    }

    /// Fetches a [`Table`] by its [`TableId`] without doing bounds checking.
    ///
    /// # Safety
    /// - `id` must represent a valid [`Table`] for this [`Tables`].
    #[inline]
    pub unsafe fn get_unchecked(&self, id: TableId) -> &Table {
        // SAFETY:
        // - The caller ensures that `id` is in-bounds.
        unsafe { self.tables.get_unchecked(id.as_usize()) }
    }

    /// Fetches a [`Table`] by its [`TableId`] without doing bounds checking.
    ///
    /// # Safety
    /// - `id` must represent a valid [`Table`] for this [`Tables`].
    #[inline]
    pub(crate) unsafe fn get_unchecked_mut(&mut self, id: TableId) -> &mut Table {
        // SAFETY:
        // - The caller ensures that `id` is in-bounds.
        unsafe { self.tables.get_unchecked_mut(id.as_usize()) }
    }

    /// Attempts to fetch a table based on the provided components,
    /// creating and returning a new [`Table`] if one did not already exist.
    ///
    /// # Panics
    /// Panics if `component_ids` is not sorted.
    ///
    /// # Safety
    /// `component_ids` must only contain components that exist in `components`.
    pub(crate) unsafe fn get_id_or_insert(
        &mut self,
        component_ids: &[ComponentId],
        components: &Components,
    ) -> TableId {
        if component_ids.is_empty() {
            return TableId::empty();
        }

        let tables = &mut self.tables;
        let (_key, value) = self
            .table_ids
            .raw_entry_mut()
            .from_key(component_ids)
            .or_insert_with(|| {
                let mut table = TableBuilder::with_capacity(0, component_ids.len());
                for component_id in component_ids {
                    table = table
                        .add_column(*component_id, components.get_info_unchecked(*component_id));
                }
                tables.push(table.build());
                (component_ids.into(), TableId::from_usize(tables.len() - 1))
            });

        *value
    }

    /// Iterates through all of the tables stored within in [`TableId`] order.
    pub fn iter(&self) -> core::slice::Iter<'_, Table> {
        self.tables.iter()
    }

    /// Clears all data from all [`Table`]s stored within.
    pub(crate) fn clear(&mut self) {
        for table in &mut self.tables {
            table.clear();
        }
    }

    pub(crate) fn check_change_ticks(&mut self, check: CheckChangeTicks) {
        for table in &mut self.tables {
            table.check_change_ticks(check);
        }
    }

    /// Moves the `row` column values from `old_table_id` to a new row in `new_table_id`,
    /// for the columns shared between both tables.
    ///
    /// Returns a mutable reference to the new table, the new row in the new table,
    /// and the entity swapped in to the old row in the old table (if a swap occurred).
    ///
    /// # Note
    /// The `DROP` constant determines what happens to removed components
    /// (i.e. components that the old table has that the new table doesn't).
    ///
    /// If `DROP` is `true`, removed components will be dropped as needed.
    ///
    /// If `DROP` is `false`, removed components will be forgotten,
    /// allowing ownership to be relinquished to the caller.
    ///
    /// `change_tick` must be the change tick of the current system.
    ///
    /// # Safety
    /// - `old_table_id` and `new_table_id` must not be equal.
    /// - `old_table_id` and `new_table_id` must be valid indices for this [`Tables`].
    /// - `row` must be a valid index for the table corresponding to `old_table_id`.
    /// - If `DROP` is `true`, the caller must not drop any removed components
    ///   at any point.
    /// - If `DROP` is `false`, the caller must have previously obtained ownership
    ///   of all removed components and is responsible for dropping them.
    /// - If any components were added,
    ///   the returned row will be uninitialized in the corresponding columns
    ///   and must have valid values written to those columns immediately.
    pub(crate) unsafe fn move_row<const DROP: bool>(
        &mut self,
        old_table_id: TableId,
        new_table_id: TableId,
        row: TableRow,
        change_tick: Tick,
    ) -> TableMoveResult<'_> {
        debug_assert!(old_table_id != new_table_id);
        // SAFETY:
        // - The caller ensures `old_table_id` and `new_table_id` do not overlap.
        // - The caller ensures `old_table_id` and `new_table_id` are in-bounds.
        let [src_table, dst_table] = unsafe {
            self.tables
                .get_disjoint_unchecked_mut([old_table_id.as_usize(), new_table_id.as_usize()])
        };
        // SAFETY:
        // - All pre-existing columns will be written to immediately.
        // - The caller ensures that all new columns will be written to immediately.
        let dst_row = unsafe { dst_table.allocate(src_table.entities.swap_remove(row.index())) };
        let last_index = src_table.entities.len();
        let swapped_entity = src_table.entities.get(row.index()).copied();

        let mut dst_ids = dst_table.columns.indices.iter().copied().peekable();
        let mut dst_columns = dst_table.columns.dense.iter_mut();

        let src_ids = src_table.columns.indices.iter().copied();
        let src_columns = src_table.columns.dense.iter_mut();

        for (src_component_id, src_column) in core::iter::zip(src_ids, src_columns) {
            // `dst_component_id` < `src_component_id` means `dst_component_id` was inserted.
            // The caller is responsible for initializing those components, so we just skip them.
            //
            // `dst_component_id` == `src_component_id` means the component needs to be moved.
            //
            // `dst_component_id` > `src_component_id` means `src_component_id` was removed.
            loop {
                if let Some(dst_component_id) =
                    dst_ids.next_if(|&dst_component_id| dst_component_id <= src_component_id)
                    && let Some(dst_column) = dst_columns.next()
                {
                    if dst_component_id < src_component_id {
                        continue;
                    } else if dst_component_id == src_component_id {
                        // SAFETY:
                        // - `src_column` and `dst_column` correspond to the same `ComponentId`.
                        // - The caller ensures `row` is in-bounds for `src_column`.
                        // - `dst_row` was just allocated for the table containing `dst_column`.
                        // - `src_column` was initialized by a previous call to this function
                        //   or by a previous caller.
                        // - `dst_row` was just allocated and has not been written to.
                        // - `last_index` is the index of the last element in `src_column`.
                        unsafe {
                            dst_column.initialize_from_unchecked(
                                src_column,
                                last_index,
                                row,
                                dst_row,
                                change_tick,
                            );
                        }
                        break;
                    }
                } else {
                    // SAFETY:
                    // - `last_index` is the index of the last element.
                    // - The caller ensures `row` <= `last_index`.
                    // - The length of `src_column` is given by the length of `src_table.entities`,
                    //   which has been updated.
                    unsafe {
                        src_column.swap_remove_unchecked::<DROP>(last_index, row);
                    }
                    break;
                }
            }
        }

        TableMoveResult {
            new_table: dst_table,
            new_row: dst_row,
            swapped_entity,
        }
    }
}

impl Index<TableId> for Tables {
    type Output = Table;

    #[inline]
    fn index(&self, index: TableId) -> &Self::Output {
        &self.tables[index.as_usize()]
    }
}

impl IndexMut<TableId> for Tables {
    #[inline]
    fn index_mut(&mut self, index: TableId) -> &mut Self::Output {
        &mut self.tables[index.as_usize()]
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        let len = self.entity_count() as usize;
        let cap = self.capacity();
        self.entities.clear();
        for col in self.columns.values_mut() {
            // SAFETY: `cap` and `len` are correct. `col` is never accessed again after this call.
            unsafe {
                col.drop(cap, len);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        change_detection::{MaybeLocation, Tick},
        component::{Component, ComponentIds, Components, ComponentsRegistrator},
        entity::{Entity, EntityIndex},
        ptr::OwningPtr,
        storage::{TableBuilder, TableId, TableRow, Tables},
    };
    use alloc::vec::Vec;

    #[derive(Component)]
    struct W<T>(T);

    #[test]
    fn only_one_empty_table() {
        let components = Components::default();
        let mut tables = Tables::default();

        let component_ids = &[];
        // SAFETY: component_ids is empty, so we know it cannot reference invalid component IDs
        let table_id = unsafe { tables.get_id_or_insert(component_ids, &components) };

        assert_eq!(table_id, TableId::empty());
    }

    #[test]
    fn table() {
        let mut components = Components::default();
        let mut componentids = ComponentIds::default();
        // SAFETY: They are both new.
        let mut registrator =
            unsafe { ComponentsRegistrator::new(&mut components, &mut componentids) };
        let component_id = registrator.register_component::<W<TableRow>>();
        let columns = &[component_id];
        let mut table = TableBuilder::with_capacity(0, columns.len())
            .add_column(component_id, components.get_info(component_id).unwrap())
            .build();
        let entities = (0..200)
            .map(|index| Entity::from_index(EntityIndex::from_raw_u32(index).unwrap()))
            .collect::<Vec<_>>();
        for entity in &entities {
            // SAFETY: we allocate and immediately set data afterwards
            unsafe {
                let row = table.allocate(*entity);
                let value: W<TableRow> = W(row);
                OwningPtr::make(value, |value_ptr| {
                    table.get_column_mut(component_id).unwrap().initialize(
                        row,
                        value_ptr,
                        Tick::new(0),
                        MaybeLocation::caller(),
                    );
                });
            };
        }

        assert_eq!(table.entity_capacity(), 256);
        assert_eq!(table.entity_count(), 200);
    }

    mod shrink {
        use crate::{
            change_detection::{MaybeLocation, Tick},
            component::{Component, ComponentId, ComponentIds, Components, ComponentsRegistrator},
            entity::{Entity, EntityIndex},
            ptr::OwningPtr,
            storage::{Table, TableBuilder, TableRow},
        };
        use alloc::string::{String, ToString};
        use core::ops::Range;
        use nonmax::NonMaxU32;

        /// Needs dropping, so that freeing a column without dropping its values would leak.
        #[derive(Component, Debug, PartialEq, Eq)]
        struct Name(String);

        /// Zero-sized: its column allocates no memory.
        #[derive(Component)]
        struct Marker;

        /// The ids of the [`Name`] and [`Marker`] columns of a table built by [`TableFixture::new`].
        struct TableFixture {
            name: ComponentId,
            marker: ComponentId,
        }

        fn entity(i: u32) -> Entity {
            Entity::from_index(EntityIndex::from_raw_u32(i).unwrap())
        }

        fn row(i: u32) -> TableRow {
            TableRow::new(NonMaxU32::new(i).unwrap())
        }

        impl TableFixture {
            /// Builds an empty table with a [`Name`] and a [`Marker`] column.
            fn new() -> (Table, Self) {
                let mut components = Components::default();
                let mut component_ids = ComponentIds::default();
                // SAFETY: They are both new.
                let mut registrator =
                    unsafe { ComponentsRegistrator::new(&mut components, &mut component_ids) };
                let name = registrator.register_component::<Name>();
                let marker = registrator.register_component::<Marker>();
                let table = TableBuilder::with_capacity(0, 2)
                    .add_column(name, components.get_info(name).unwrap())
                    .add_column(marker, components.get_info(marker).unwrap())
                    .build();

                (table, Self { name, marker })
            }

            /// Appends entities for the given range, initializing their components
            /// and change ticks using each entity's index.
            fn initialize_rows(&self, table: &mut Table, rows: Range<u32>) {
                for i in rows {
                    // SAFETY: the new row is initialized right away, in every column.
                    unsafe {
                        let row = table.allocate(entity(i));
                        let tick = Tick::new(i);
                        OwningPtr::make(Name(i.to_string()), |value| {
                            table.get_column_mut(self.name).unwrap().initialize(
                                row,
                                value,
                                tick,
                                MaybeLocation::caller(),
                            );
                        });
                        OwningPtr::make(Marker, |value| {
                            table.get_column_mut(self.marker).unwrap().initialize(
                                row,
                                value,
                                tick,
                                MaybeLocation::caller(),
                            );
                        });
                    }
                }
            }

            /// Asserts that `table` holds rows `0..len`, as [`Self::initialize_rows`] wrote them.
            fn assert_rows(&self, table: &Table, len: u32) {
                assert_eq!(table.entity_count(), len);

                for i in 0..len {
                    assert_eq!(table.entities()[i as usize], entity(i));
                    // SAFETY: the row is in bounds, and the column stores `Name`.
                    let name = unsafe {
                        table
                            .get_component(self.name, row(i))
                            .unwrap()
                            .deref::<Name>()
                    };
                    assert_eq!(name, &Name(i.to_string()));

                    for column in [self.name, self.marker] {
                        // SAFETY: nothing else accesses the ticks.
                        let (added, changed) = unsafe {
                            (
                                *table.get_added_tick(column, row(i)).unwrap().get(),
                                *table.get_changed_tick(column, row(i)).unwrap().get(),
                            )
                        };
                        assert_eq!((added, changed), (Tick::new(i), Tick::new(i)));
                    }
                }
            }
        }

        /// Truncates the table to `len` rows, preserving the order of remaining rows.
        fn truncate(table: &mut Table, len: u32) {
            while table.entity_count() > len {
                let last = table.entity_count() - 1;
                // SAFETY: `last` is in bounds.
                unsafe { table.swap_remove_unchecked(row(last)) };
            }
        }

        #[test]
        fn shrinking_keeps_values_ticks_and_order() {
            let (mut table, fixture) = TableFixture::new();

            fixture.initialize_rows(&mut table, 0..1000);
            truncate(&mut table, 100);

            assert!(table.capacity() >= 1000);

            table.shrink_to(0);

            assert_eq!(table.capacity(), 100);

            fixture.assert_rows(&table, 100);
        }

        #[test]
        fn shrinking_keeps_at_least_min_capacity() {
            let (mut table, fixture) = TableFixture::new();

            fixture.initialize_rows(&mut table, 0..1000);
            truncate(&mut table, 10);
            table.shrink_to(256);

            assert_eq!(table.capacity(), 256);

            // A minimum above the current capacity leaves the table as it is
            table.shrink_to(512);

            assert_eq!(table.capacity(), 256);

            fixture.assert_rows(&table, 10);
        }

        #[test]
        fn a_full_table_keeps_its_capacity() {
            let (mut table, fixture) = TableFixture::new();

            fixture.initialize_rows(&mut table, 0..1024);
            table.shrink_to(0);

            assert_eq!(table.capacity(), 1024);

            fixture.assert_rows(&table, 1024);
        }

        #[test]
        fn a_shrunk_table_grows_again() {
            let (mut table, fixture) = TableFixture::new();

            fixture.initialize_rows(&mut table, 0..1000);
            truncate(&mut table, 100);
            table.shrink_to(0);

            fixture.initialize_rows(&mut table, 100..300);

            assert!(table.capacity() >= 400);

            fixture.assert_rows(&table, 300);
        }

        #[test]
        fn an_emptied_table_frees_its_storage_and_grows_again() {
            let (mut table, fixture) = TableFixture::new();

            fixture.initialize_rows(&mut table, 0..300);
            truncate(&mut table, 0);
            table.shrink_to(0);

            assert_eq!(table.capacity(), 0);

            fixture.initialize_rows(&mut table, 0..50);

            assert!(table.capacity() >= 50);

            fixture.assert_rows(&table, 50);

            // And empties and frees again
            truncate(&mut table, 0);
            table.shrink_to(0);

            assert_eq!(table.capacity(), 0);
        }
    }
}
