//! Operators for creating diff pipelines. Loosely organized into sourcing, filtering, sorting,
//! slicing, transformation, and side-channel operators.
//!
//! Operators compose via Bevy's [`IntoSystem::pipe`] into a producer pipeline that feeds
//! [`crate::diff::run_diff`] (or its variants), e.g.
//! `from_resource(...).pipe(filter(...)).pipe(sort_by_key(...)).pipe(run_diff::<T>())`.
use alloc::vec::Vec;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{
    component::Mutable,
    prelude::*,
    query::{QueryFilter, QueryItem, QuerySingleError, ReadOnlyQueryData},
    system::{Adapt, IntoAdapterSystem, RunSystemError},
};
use bevy_log::warn_once;
use bevy_platform::collections::HashMap;
use core::{cmp::Ordering, fmt, hash::Hash, ops::Range};

use super::{DiffItem, NonUniqueDiffItem};

// --- Sourcing ---

/// `from_resource` starts a diff pipeline by extracting a `Vec<T>` from Resource `R`.
pub fn from_resource<R, T>(
    mut extract: impl FnMut(&R) -> Vec<T> + Send + Sync + 'static,
) -> impl System<In = (), Out = Vec<T>>
where
    R: Resource,
    T: 'static,
{
    IntoSystem::into_system(move |res: Res<R>| extract(&res))
}

/// `from_query` starts a diff pipeline by mapping every item matching `Query<D>` into `T`.
///
/// Note: ECS query iteration order is not stable across archetype changes or swap-removes;
/// follow `from_query` with a deterministic `sort*` operator when stable UI order is needed.
pub fn from_query<D, T>(
    mut extract: impl FnMut(QueryItem<'_, '_, D>) -> T + Send + Sync + 'static,
) -> impl System<In = (), Out = Vec<T>>
where
    D: ReadOnlyQueryData + 'static,
    T: 'static,
{
    IntoSystem::into_system(move |query: Query<D>| {
        query.iter().map(&mut extract).collect::<Vec<_>>()
    })
}

/// `from_query_filtered` starts a diff pipeline by mapping every item matching `Query<D>` with
/// `QueryFilter` `F` into `T`.
///
/// Note: ECS query iteration order is not stable across archetype changes or swap-removes;
/// follow `from_query_filtered` with a deterministic `sort*` operator when stable UI order is needed.
pub fn from_query_filtered<D, F, T>(
    mut extract: impl FnMut(QueryItem<'_, '_, D>) -> T + Send + Sync + 'static,
) -> impl System<In = (), Out = Vec<T>>
where
    D: ReadOnlyQueryData + 'static,
    F: QueryFilter + 'static,
    T: 'static,
{
    IntoSystem::into_system(move |query: Query<D, F>| {
        query.iter().map(&mut extract).collect::<Vec<_>>()
    })
}

// --- Filters & Ordering ---

/// `DiffFilter` can be implemented by a Resource or Component to provide a filter predicate.
/// This is required for `filter_with_res`, `filter_with_component`, and `reject_with_*`.
pub trait DiffFilter<T> {
    /// Returns true if the item should be included in the list or excluded in reject_* operators.
    fn matches(&self, item: &T) -> bool;
}

/// Retains data items when the predicate returns true.
pub fn filter<T>(
    mut predicate: impl FnMut(&T) -> bool + Send + Sync + 'static,
) -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    T: 'static,
{
    IntoSystem::into_system(move |In(mut list): In<Vec<T>>| {
        list.retain(|item| predicate(item));
        list
    })
}

/// Retains items matching Resource `R: DiffFilter<T>`.
pub fn filter_with_res<R, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    R: Resource + DiffFilter<T>,
    T: 'static,
{
    IntoSystem::into_system(move |In(mut list): In<Vec<T>>, res: Res<R>| {
        list.retain(|item| res.matches(item));
        list
    })
}

/// Retains items matching the single Component `C: DiffFilter<T>`.
/// Leaves the list unchanged if no entity has C, and warns if multiple entities have C.
pub fn filter_with_component<C, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    C: Component + DiffFilter<T>,
    T: 'static,
{
    IntoSystem::into_system(move |In(mut list): In<Vec<T>>, query: Query<&C>| {
        match query.single() {
            Ok(filter) => list.retain(|item| filter.matches(item)),
            Err(QuerySingleError::NoEntities(_)) => {}
            Err(QuerySingleError::MultipleEntities(_)) => {
                warn_once!(
                    "filter_with_component: expected a single entity with component `{}`, found multiple; skipping",
                    core::any::type_name::<C>()
                );
            }
        }
        list
    })
}

/// The inverse of `filter`, `reject` drops items when the predicate returns true.
pub fn reject<T>(
    mut predicate: impl FnMut(&T) -> bool + Send + Sync + 'static,
) -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    T: 'static,
{
    IntoSystem::into_system(move |In(mut list): In<Vec<T>>| {
        list.retain(|item| !predicate(item));
        list
    })
}

/// The inverse of `filter_with_res`, drops items matching Resource `R: DiffFilter<T>`.
pub fn reject_with_res<R, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    R: Resource + DiffFilter<T>,
    T: 'static,
{
    IntoSystem::into_system(move |In(mut list): In<Vec<T>>, res: Res<R>| {
        list.retain(|item| !res.matches(item));
        list
    })
}

/// The inverse of `filter_with_component`, drops items matching the single Component `C: DiffFilter<T>`.
///
/// Expects a single entity with `C`. If none exist, passes the list through unchanged; if multiple
/// exist, logs a warning once and passes the list through unchanged.
pub fn reject_with_component<C, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    C: Component + DiffFilter<T>,
    T: 'static,
{
    IntoSystem::into_system(move |In(mut list): In<Vec<T>>, query: Query<&C>| {
        match query.single() {
            Ok(filter) => list.retain(|item| !filter.matches(item)),
            Err(QuerySingleError::NoEntities(_)) => {}
            Err(QuerySingleError::MultipleEntities(_)) => {
                warn_once!(
                    "reject_with_component: expected a single entity with component `{}`, found multiple; skipping",
                    core::any::type_name::<C>()
                );
            }
        }
        list
    })
}

/// Defines an ordering for `sort_with_res` and `sort_with_component`.
pub trait DiffSort<T> {
    /// Defines the relative order of two items. Matches `core::cmp::Ord::cmp`.
    fn compare(&self, a: &T, b: &T) -> Ordering;
}

/// Stable sort the data list in-place.
pub fn sort<T>(
    mut cmp: impl FnMut(&T, &T) -> Ordering + Send + Sync + 'static,
) -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    T: 'static,
{
    IntoSystem::into_system(move |In(mut list): In<Vec<T>>| {
        list.sort_by(|a, b| cmp(a, b));
        list
    })
}

/// Stable sort the data list in-place by extracting an Ord key from each data item.
pub fn sort_by_key<T, K>(
    mut key: impl FnMut(&T) -> K + Send + Sync + 'static,
) -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    T: 'static,
    K: Ord,
{
    IntoSystem::into_system(move |In(mut list): In<Vec<T>>| {
        list.sort_by_key(|item| key(item));
        list
    })
}

/// Stable sort the data list in place using a Resource that implements `DiffSort<T>`.
pub fn sort_with_res<R, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    R: Resource + DiffSort<T>,
    T: 'static,
{
    IntoSystem::into_system(move |In(mut list): In<Vec<T>>, res: Res<R>| {
        list.sort_by(|a, b| res.compare(a, b));
        list
    })
}

/// Stable sort the data list in place using the single Component that implements `DiffSort<T>`.
///
/// Expects a single entity with `C`. If none exist, passes the list through unchanged; if multiple
/// exist, logs a warning once and passes the list through unchanged.
pub fn sort_with_component<C, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    C: Component + DiffSort<T>,
    T: 'static,
{
    IntoSystem::into_system(move |In(mut list): In<Vec<T>>, query: Query<&C>| {
        match query.single() {
            Ok(sort) => list.sort_by(|a, b| sort.compare(a, b)),
            Err(QuerySingleError::NoEntities(_)) => {}
            Err(QuerySingleError::MultipleEntities(_)) => {
                warn_once!(
                    "sort_with_component: expected a single entity with component `{}`, found multiple; skipping",
                    core::any::type_name::<C>()
                );
            }
        }
        list
    })
}

// --- Slicing ---

fn apply_clamped_range<T>(mut list: Vec<T>, range: Range<usize>) -> Vec<T> {
    let len = list.len();
    let start = range.start.min(len);
    let end = range.end.clamp(start, len);
    list.truncate(end);
    if start > 0 {
        list.drain(..start);
    }
    list
}

/// `DiffRange` defines a desired subrange of a list from its total length.
pub trait DiffRange {
    /// Return the desired [start..end] index range for a list of length len.
    fn range(&self, len: usize) -> Range<usize>;
}

/// `slice` truncates the list to the clamped range provided by a `DiffRange` resource.
pub fn slice<R, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    R: Resource + DiffRange,
    T: 'static,
{
    IntoSystem::into_system(move |In(list): In<Vec<T>>, res: Res<R>| {
        let range = res.range(list.len());
        apply_clamped_range(list, range)
    })
}

/// `window` truncates the list to the clamped range provided by the single Component `C: DiffRange`.
///
/// Expects a single entity with `C`. If none exist, passes the list through unchanged; if multiple
/// exist, logs a warning once and passes the list through unchanged.
pub fn window<C, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    C: Component + DiffRange,
    T: 'static,
{
    IntoSystem::into_system(
        move |In(list): In<Vec<T>>, query: Query<&C>| match query.single() {
            Ok(win) => {
                let range = win.range(list.len());
                apply_clamped_range(list, range)
            }
            Err(QuerySingleError::NoEntities(_)) => list,
            Err(QuerySingleError::MultipleEntities(_)) => {
                warn_once!(
                    "window: expected a single entity with component `{}`, found multiple; skipping",
                    core::any::type_name::<C>()
                );
                list
            }
        },
    )
}

// --- Transformation ---

/// Transform each item T into U in order.
pub fn map<T, U>(
    mut f: impl FnMut(T) -> U + Send + Sync + 'static,
) -> impl System<In = In<Vec<T>>, Out = Vec<U>>
where
    T: 'static,
    U: 'static,
{
    IntoSystem::into_system(move |In(list): In<Vec<T>>| {
        list.into_iter().map(&mut f).collect::<Vec<_>>()
    })
}

/// Transform each item T into an iterator of U and flatten the results.
pub fn flat_map<T, U, I>(
    mut f: impl FnMut(T) -> I + Send + Sync + 'static,
) -> impl System<In = In<Vec<T>>, Out = Vec<U>>
where
    T: 'static,
    U: 'static,
    I: IntoIterator<Item = U>,
{
    IntoSystem::into_system(move |In(list): In<Vec<T>>| {
        list.into_iter().flat_map(&mut f).collect::<Vec<_>>()
    })
}

/// Pairs an item with a 0-based index and derefs to T.
#[derive(Debug, Clone, PartialEq, Eq, Deref, DerefMut)]
pub struct Indexed<T> {
    /// 0-based index at the point `with_index` ran.
    pub index: usize,
    /// Wrapped item.
    #[deref]
    pub item: T,
}

impl<T: DiffItem> DiffItem for Indexed<T> {
    type Id = T::Id;

    fn id(&self) -> &Self::Id {
        self.item.id()
    }

    fn content_eq(&self, other: &Self) -> bool {
        self.index == other.index && self.item.content_eq(&other.item)
    }
}

/// Wraps each item in an `Indexed<T>` to show its position in the list.
pub fn with_index<T>() -> impl System<In = In<Vec<T>>, Out = Vec<Indexed<T>>>
where
    T: 'static,
{
    IntoSystem::into_system(move |In(list): In<Vec<T>>| {
        list.into_iter()
            .enumerate()
            .map(|(index, item)| Indexed { index, item })
            .collect::<Vec<_>>()
    })
}

/// Wraps an item whose key may repeat in a list, pairing it with a 0-based occurrence index
/// so duplicates get distinct `(key, occurrence)` [`DiffItem::Id`]s. Derefs to `T`.
///
/// Construct via [`NonUnique::from_vec`] / [`non_unique`] for types implementing
/// [`NonUniqueDiffItem`], or via [`NonUnique::from_vec_by`] / [`non_unique_by`] for arbitrary
/// `PartialEq` types (such as `String` or `u32`).
///
/// Requires a stable list order across frames: duplicate keys are matched in occurrence order
/// (first copy with first copy, second with second).
#[derive(Clone, Deref)]
pub struct NonUnique<T, K = T> {
    id: (K, usize),
    content_eq: fn(&T, &T) -> bool,
    #[deref]
    item: T,
}

impl<T: fmt::Debug, K: fmt::Debug> fmt::Debug for NonUnique<T, K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NonUnique")
            .field("id", &self.id)
            .field("item", &self.item)
            .finish()
    }
}

impl<T: PartialEq, K: PartialEq> PartialEq for NonUnique<T, K> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.item == other.item
    }
}

impl<T: Eq, K: Eq> Eq for NonUnique<T, K> {}

impl<T, K> NonUnique<T, K> {
    /// Returns the 0-based occurrence index of this item's key in the list.
    pub fn occurrence(&self) -> usize {
        self.id.1
    }
}

impl<T: NonUniqueDiffItem> NonUnique<T, T::Key> {
    /// Assigns a 0-based occurrence index to each item's [`NonUniqueDiffItem::key`], converting a
    /// `Vec<T>` with potentially duplicate keys into a `Vec<NonUnique<T, T::Key>>` with unique
    /// [`DiffItem::Id`]s.
    ///
    /// Requires a stable list order across frames.
    pub fn from_vec(items: Vec<T>) -> Vec<Self> {
        Self::from_vec_with(items, |item| item.key().clone(), T::content_eq)
    }
}

impl<T: PartialEq, K: Eq + Hash + Clone> NonUnique<T, K> {
    /// Assigns a 0-based occurrence index to each key produced by `key_fn`, converting a `Vec<T>`
    /// with potentially duplicate keys into a `Vec<NonUnique<T, K>>` with unique [`DiffItem::Id`]s.
    /// Uses `PartialEq` for [`DiffItem::content_eq`].
    ///
    /// Requires a stable list order across frames.
    pub fn from_vec_by(items: Vec<T>, key_fn: impl FnMut(&T) -> K) -> Vec<Self> {
        Self::from_vec_with(items, key_fn, PartialEq::eq)
    }
}

impl<T, K: Eq + Hash + Clone> NonUnique<T, K> {
    fn from_vec_with(
        items: Vec<T>,
        mut key_fn: impl FnMut(&T) -> K,
        content_eq: fn(&T, &T) -> bool,
    ) -> Vec<Self> {
        let mut counts: HashMap<K, usize> = HashMap::with_capacity(items.len());
        items
            .into_iter()
            .map(|item| {
                let key = key_fn(&item);
                let occurrence = if let Some(count) = counts.get_mut(&key) {
                    *count += 1;
                    *count
                } else {
                    counts.insert(key.clone(), 0);
                    0
                };
                Self {
                    id: (key, occurrence),
                    content_eq,
                    item,
                }
            })
            .collect()
    }
}

impl<T, K> DiffItem for NonUnique<T, K>
where
    T: Clone + Send + Sync + 'static,
    K: Eq + Hash + Clone + Send + Sync + 'static,
{
    type Id = (K, usize);

    fn id(&self) -> &Self::Id {
        &self.id
    }

    fn content_eq(&self, other: &Self) -> bool {
        (self.content_eq)(&self.item, &other.item)
    }
}

/// Wraps each [`NonUniqueDiffItem`] in a [`NonUnique<T, T::Key>`], disambiguating duplicate keys
/// by their 0-based occurrence count in the input list.
///
/// Requires a stable list order across frames (e.g. from a `Vec` or after a deterministic sort).
pub fn non_unique<T: NonUniqueDiffItem>(
) -> impl System<In = In<Vec<T>>, Out = Vec<NonUnique<T, T::Key>>> {
    IntoSystem::into_system(|In(list): In<Vec<T>>| NonUnique::from_vec(list))
}

/// Wraps each item in a [`NonUnique<T, K>`] using `key_fn` to extract a (possibly duplicate) key,
/// disambiguating duplicates by their 0-based occurrence count in the input list.
///
/// Useful for foreign or primitive types (such as `String` or `u32`) that cannot implement
/// [`NonUniqueDiffItem`] directly. Requires a stable list order across frames.
pub fn non_unique_by<T, K>(
    mut key_fn: impl FnMut(&T) -> K + Send + Sync + 'static,
) -> impl System<In = In<Vec<T>>, Out = Vec<NonUnique<T, K>>>
where
    T: Clone + PartialEq + Send + Sync + 'static,
    K: Eq + Hash + Clone + Send + Sync + 'static,
{
    IntoSystem::into_system(move |In(list): In<Vec<T>>| NonUnique::from_vec_by(list, &mut key_fn))
}

// --- Side Channel ---

/// Lets a resource or component receive item count updates from a diff pipeline.
pub trait DiffCount {
    /// Returns current count.
    fn count(&self) -> usize;
    /// Update the stored count.
    fn set_count(&mut self, count: usize);
}

/// Records the current list length into a Resource `R: DiffCount`.
pub fn count_into_res<R, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    R: Resource<Mutability = Mutable> + DiffCount,
    T: 'static,
{
    IntoSystem::into_system(move |In(list): In<Vec<T>>, mut target: ResMut<R>| {
        let len = list.len();
        if target.count() != len {
            target.set_count(len);
        }
        list
    })
}

/// Records the current list length into every Component `C: DiffCount`.
pub fn count_into_component<C, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    C: Component<Mutability = Mutable> + DiffCount,
    T: 'static,
{
    IntoSystem::into_system(move |In(list): In<Vec<T>>, mut query: Query<&mut C>| {
        let len = list.len();
        for mut target in &mut query {
            if target.count() != len {
                target.set_count(len);
            }
        }
        list
    })
}

/// Run a pure closure on the data list, then pass the result through unchanged.
pub fn inspect<T>(mut f: impl FnMut(&T) + Send + Sync + 'static) -> impl System<In = In<T>, Out = T>
where
    T: 'static,
{
    IntoSystem::into_system(move |In(value): In<T>| {
        f(&value);
        value
    })
}

struct TapAdapter;

impl<S, T> Adapt<S> for TapAdapter
where
    S: System<In = InRef<'static, T>, Out = ()>,
    T: 'static,
{
    type In = In<T>;
    type Out = T;

    fn adapt(
        &mut self,
        input: T,
        run_system: impl FnOnce(&T) -> Result<(), RunSystemError>,
    ) -> Result<T, RunSystemError> {
        run_system(&input)?;
        Ok(input)
    }
}

/// Run an arbitrary ECS system taking `InRef<T>` as a side-channel observer, then pass `T` through unchanged.
pub fn tap<T, M>(
    system: impl IntoSystem<InRef<'static, T>, (), M>,
) -> impl System<In = In<T>, Out = T>
where
    T: 'static,
{
    IntoSystem::into_system(IntoAdapterSystem::new(TapAdapter, system))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use bevy_app::{App, Update};

    #[derive(Component)]
    struct Score(u32);

    #[derive(Component)]
    struct Active;

    #[derive(Resource, Default)]
    struct MinScore(u32);

    impl DiffFilter<u32> for MinScore {
        fn matches(&self, item: &u32) -> bool {
            *item >= self.0
        }
    }

    #[derive(Resource, Default)]
    struct Descending(bool);

    impl DiffSort<u32> for Descending {
        fn compare(&self, a: &u32, b: &u32) -> Ordering {
            if self.0 {
                b.cmp(a)
            } else {
                a.cmp(b)
            }
        }
    }

    #[derive(Resource, Default)]
    struct PageSlice(Range<usize>);

    impl DiffRange for PageSlice {
        fn range(&self, _len: usize) -> Range<usize> {
            self.0.clone()
        }
    }

    #[derive(Component)]
    struct MaxWindow(usize);

    impl DiffRange for MaxWindow {
        fn range(&self, len: usize) -> Range<usize> {
            0..self.0.min(len)
        }
    }

    #[derive(Resource, Default)]
    struct TotalCount(usize);

    impl DiffCount for TotalCount {
        fn count(&self) -> usize {
            self.0
        }
        fn set_count(&mut self, count: usize) {
            self.0 = count;
        }
    }

    #[derive(Component, Default)]
    struct ShownCount(usize);

    impl DiffCount for ShownCount {
        fn count(&self) -> usize {
            self.0
        }
        fn set_count(&mut self, count: usize) {
            self.0 = count;
        }
    }

    #[derive(Resource, Default)]
    struct Captured(Vec<Indexed<u32>>);

    #[test]
    fn query_filter_sort_slice_window_count_and_index_pipeline() {
        let mut app = App::new();
        app.insert_resource(MinScore(20))
            .insert_resource(Descending(true))
            .insert_resource(PageSlice(1..10))
            .init_resource::<TotalCount>()
            .init_resource::<Captured>()
            .add_systems(
                Update,
                from_query_filtered::<&Score, With<Active>, _>(|s| s.0)
                    .pipe(filter_with_res::<MinScore, _>())
                    .pipe(reject(|&v| v == 50))
                    .pipe(sort_with_res::<Descending, _>())
                    .pipe(count_into_res::<TotalCount, _>())
                    .pipe(slice::<PageSlice, _>())
                    .pipe(window::<MaxWindow, _>())
                    .pipe(count_into_component::<ShownCount, _>())
                    .pipe(with_index())
                    .pipe(inspect(|items: &Vec<Indexed<u32>>| {
                        assert!(items.len() <= 2);
                    }))
                    .pipe(
                        |In(items): In<Vec<Indexed<u32>>>, mut cap: ResMut<Captured>| {
                            cap.0 = items;
                        },
                    ),
            );

        for (score, active) in [
            (10, true),
            (20, true),
            (30, true),
            (40, true),
            (50, true),
            (60, true),
            (70, false),
        ] {
            if active {
                app.world_mut().spawn((Score(score), Active));
            } else {
                app.world_mut().spawn(Score(score));
            }
        }
        let win = app.world_mut().spawn((MaxWindow(2), ShownCount(0))).id();

        app.update();

        // Active >= 20, rejecting 50 => [60, 40, 30, 20] (total 4)
        assert_eq!(app.world().resource::<TotalCount>().0, 4);
        // slice(1..10) => [40, 30, 20]; window(2) => [40, 30]
        assert_eq!(app.world().get::<ShownCount>(win).unwrap().0, 2);
        assert_eq!(
            app.world().resource::<Captured>().0,
            vec![
                Indexed { index: 0, item: 40 },
                Indexed { index: 1, item: 30 },
            ]
        );
    }

    #[test]
    fn map_flat_map_and_sort_by_key() {
        #[derive(Resource)]
        struct Input(Vec<i32>);
        #[derive(Resource, Default)]
        struct Output(Vec<i32>);

        let mut app = App::new();
        app.insert_resource(Input(vec![3, 1, 2]))
            .init_resource::<Output>()
            .add_systems(
                Update,
                from_resource(|i: &Input| i.0.clone())
                    .pipe(flat_map(|x: i32| [x, -x]))
                    .pipe(filter(|&x: &i32| x > 0))
                    .pipe(map(|x: i32| x * 10))
                    .pipe(sort_by_key(|&x: &i32| x))
                    .pipe(|In(v): In<Vec<i32>>, mut out: ResMut<Output>| out.0 = v),
            );

        app.update();
        assert_eq!(app.world().resource::<Output>().0, vec![10, 20, 30]);
    }

    #[test]
    fn component_filter_sort_and_tap_operators() {
        #[derive(Component)]
        struct CompFilter {
            min: u32,
        }
        impl DiffFilter<u32> for CompFilter {
            fn matches(&self, item: &u32) -> bool {
                *item >= self.min
            }
        }

        #[derive(Component)]
        struct CompReject(u32);
        impl DiffFilter<u32> for CompReject {
            fn matches(&self, item: &u32) -> bool {
                *item == self.0
            }
        }

        #[derive(Component)]
        struct CompSortDesc;
        impl DiffSort<u32> for CompSortDesc {
            fn compare(&self, a: &u32, b: &u32) -> Ordering {
                b.cmp(a)
            }
        }

        #[derive(Resource, Default)]
        struct ResTapLog {
            before: usize,
            after: usize,
        }

        #[derive(Component, Default)]
        struct CompTapLog {
            after_filter: usize,
        }

        #[derive(Resource)]
        struct Source(Vec<u32>);

        #[derive(Resource, Default)]
        struct Out(Vec<u32>);

        let mut app = App::new();
        app.insert_resource(Source(vec![10, 30, 20, 40, 50]))
            .init_resource::<ResTapLog>()
            .init_resource::<Out>()
            .add_systems(
                Update,
                from_resource(|s: &Source| s.0.clone())
                    .pipe(tap(
                        |InRef(list): InRef<Vec<u32>>, mut log: ResMut<ResTapLog>| {
                            log.before = list.len();
                        },
                    ))
                    .pipe(filter_with_component::<CompFilter, _>())
                    .pipe(reject_with_component::<CompReject, _>())
                    .pipe(tap(
                        |InRef(list): InRef<Vec<u32>>, mut q: Query<&mut CompTapLog>| {
                            for mut log in &mut q {
                                log.after_filter = list.len();
                            }
                        },
                    ))
                    .pipe(sort_with_component::<CompSortDesc, _>())
                    .pipe(tap(
                        |InRef(list): InRef<Vec<u32>>, mut log: ResMut<ResTapLog>| {
                            log.after = list.len();
                        },
                    ))
                    .pipe(|In(v): In<Vec<u32>>, mut out: ResMut<Out>| out.0 = v),
            );

        let log_entity = app
            .world_mut()
            .spawn((
                CompFilter { min: 20 },
                CompReject(40),
                CompSortDesc,
                CompTapLog::default(),
            ))
            .id();

        app.update();

        assert_eq!(app.world().resource::<Out>().0, vec![50, 30, 20]);
        assert_eq!(app.world().resource::<ResTapLog>().before, 5);
        assert_eq!(app.world().resource::<ResTapLog>().after, 3);
        assert_eq!(
            app.world()
                .get::<CompTapLog>(log_entity)
                .unwrap()
                .after_filter,
            3
        );
    }

    #[test]
    fn non_unique_diff_item_assigns_occurrences_and_diffs() {
        use crate::diff::{calculate_diff, run_diff, DefaultDiffFeed, DiffFeed, DiffOp, DiffPlan};

        #[derive(Debug, Clone, PartialEq, Eq)]
        struct Tag {
            label: &'static str,
            weight: u32,
        }

        impl NonUniqueDiffItem for Tag {
            type Key = &'static str;

            fn key(&self) -> &Self::Key {
                &self.label
            }

            fn content_eq(&self, other: &Self) -> bool {
                self.weight == other.weight
            }
        }

        let old = NonUnique::from_vec(vec![
            Tag {
                label: "a",
                weight: 1,
            },
            Tag {
                label: "b",
                weight: 1,
            },
            Tag {
                label: "a",
                weight: 2,
            },
        ]);
        assert_eq!(old[0].id(), &("a", 0));
        assert_eq!(old[1].id(), &("b", 0));
        assert_eq!(old[2].id(), &("a", 1));
        assert_eq!(old[2].occurrence(), 1);
        assert_eq!(old[2].weight, 2); // Deref

        // Update the second "a" and add a third "a"
        let new = NonUnique::from_vec(vec![
            Tag {
                label: "a",
                weight: 1,
            },
            Tag {
                label: "b",
                weight: 1,
            },
            Tag {
                label: "a",
                weight: 99,
            },
            Tag {
                label: "a",
                weight: 3,
            },
        ]);
        let ops = calculate_diff(&old, &new);
        assert_eq!(
            ops,
            vec![
                DiffOp::Update { new_index: 2 },
                DiffOp::Insert { new_index: 3 },
            ]
        );

        // End-to-end pipeline with `non_unique` -> `run_diff`
        #[derive(Resource)]
        struct Tags(Vec<Tag>);

        let mut app = App::new();
        app.insert_resource(Tags(vec![
            Tag {
                label: "x",
                weight: 1,
            },
            Tag {
                label: "x",
                weight: 2,
            },
        ]))
        .add_systems(
            Update,
            from_resource(|t: &Tags| t.0.clone())
                .pipe(non_unique::<Tag>())
                .pipe(run_diff::<NonUnique<Tag, &'static str>>()),
        );

        app.update();
        let mut feed_q = app
            .world_mut()
            .query_filtered::<&DiffFeed<NonUnique<Tag, &'static str>>, With<DefaultDiffFeed>>();
        let feed = feed_q.single(app.world()).unwrap();
        assert_eq!(feed.items().len(), 2);
        assert_eq!(feed.items()[0].id(), &("x", 0));
        assert_eq!(feed.items()[1].id(), &("x", 1));

        // Remove one duplicate "x" -> only occurrence 1 is removed
        app.world_mut().resource_mut::<Tags>().0.pop();
        app.update();
        let feed = feed_q.single(app.world()).unwrap();
        assert_eq!(
            feed.plan(),
            &DiffPlan::Edit(vec![DiffOp::Remove { old_index: 1 }])
        );

        // Closure-based `non_unique_by` works on foreign/primitive types without a trait impl
        let strings = NonUnique::from_vec_by(
            vec!["a".to_string(), "b".to_string(), "a".to_string()],
            Clone::clone,
        );
        assert_eq!(strings[0].id(), &("a".to_string(), 0));
        assert_eq!(strings[2].id(), &("a".to_string(), 1));
        assert_eq!(strings[2].occurrence(), 1);

        #[derive(Resource)]
        struct Names(Vec<String>);

        let mut str_app = App::new();
        str_app
            .insert_resource(Names(vec!["a".to_string(), "a".to_string()]))
            .add_systems(
                Update,
                from_resource(|n: &Names| n.0.clone())
                    .pipe(non_unique_by(Clone::clone))
                    .pipe(run_diff::<NonUnique<String>>()),
            );
        str_app.update();
        let mut str_feed_q = str_app
            .world_mut()
            .query_filtered::<&DiffFeed<NonUnique<String>>, With<DefaultDiffFeed>>();
        let str_feed = str_feed_q.single(str_app.world()).unwrap();
        assert_eq!(str_feed.items().len(), 2);
        assert_eq!(str_feed.items()[1].id(), &("a".to_string(), 1));
    }

    #[test]
    fn clamped_range_count_change_detection_and_multi_component_passthrough() {
        // Inverted and out-of-bounds ranges clamp cleanly to empty
        assert_eq!(
            apply_clamped_range(vec![1, 2, 3, 4], Range { start: 5, end: 2 }),
            Vec::<i32>::new()
        );
        assert_eq!(
            apply_clamped_range(vec![1, 2, 3, 4], 100..200),
            Vec::<i32>::new()
        );
        assert_eq!(apply_clamped_range(vec![1, 2, 3, 4], 2..99), vec![3, 4]);

        // count_into_res does not mark resource changed when count is unchanged
        #[derive(Resource, Default)]
        struct CountRes(usize);
        impl DiffCount for CountRes {
            fn count(&self) -> usize {
                self.0
            }
            fn set_count(&mut self, count: usize) {
                self.0 = count;
            }
        }

        #[derive(Resource, Default)]
        struct CountChanges(usize);

        #[derive(Component)]
        struct EvenFilter;
        impl DiffFilter<u32> for EvenFilter {
            fn matches(&self, item: &u32) -> bool {
                item.is_multiple_of(2)
            }
        }

        #[derive(Resource)]
        struct Nums(Vec<u32>);

        #[derive(Resource, Default)]
        struct Out(Vec<u32>);

        let mut app = App::new();
        app.insert_resource(Nums(vec![1, 2, 3]))
            .init_resource::<CountRes>()
            .init_resource::<CountChanges>()
            .init_resource::<Out>()
            .add_systems(
                Update,
                (
                    from_resource(|n: &Nums| n.0.clone())
                        .pipe(filter_with_component::<EvenFilter, _>())
                        .pipe(count_into_res::<CountRes, _>())
                        .pipe(|In(v): In<Vec<u32>>, mut out: ResMut<Out>| out.0 = v),
                    |res: Res<CountRes>, mut changes: ResMut<CountChanges>| {
                        if res.is_changed() {
                            changes.0 += 1;
                        }
                    },
                )
                    .chain(),
            );

        // 0 EvenFilter entities -> passthrough [1, 2, 3], count changes from 0 -> 3
        app.update();
        assert_eq!(app.world().resource::<Out>().0, vec![1, 2, 3]);
        assert_eq!(app.world().resource::<CountChanges>().0, 1);

        // Next frame with same length -> CountRes is NOT marked changed again
        app.update();
        assert_eq!(app.world().resource::<CountChanges>().0, 1);

        // 2 EvenFilter entities -> MultipleEntities warns and passes list through unchanged
        app.world_mut().spawn(EvenFilter);
        app.world_mut().spawn(EvenFilter);
        app.update();
        assert_eq!(app.world().resource::<Out>().0, vec![1, 2, 3]);
    }
}
