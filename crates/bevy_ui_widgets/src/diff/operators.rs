//! Operators for creating diff pipelines. Loosely organized into sourcing, filtering, sorting,
//! slicing, transformation, side-channel, and tree operators.
//! Example here.
use alloc::vec::Vec;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{
    component::Mutable,
    prelude::*,
    query::{QueryFilter, QueryItem, QuerySingleError, ReadOnlyQueryData},
    system::{Adapt, IntoAdapterSystem, RunSystemError},
};
use bevy_log::warn_once;
use core::{cmp::Ordering, ops::Range};

use super::DiffItem;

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
/// Queries don't return items in a stable order, so follow it with a deterministic sort.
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
/// This is required for `filter_with_res`, `filter_with_component`, `reject_with_*`, and
/// `filter_tree_with_res`.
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

/// Defines an ordering for `sort_with_res`, `sort_with_component`, and `sort_siblings_with_res`.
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

// --- Tree Operators ---

/// Hierarchical tree node with optional children.
/// Used for tree operators
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffTreeItem<T> {
    /// Contains the data for this tree node.
    pub data: T,
    /// Hold the ordered child nodes.
    pub children: Vec<DiffTreeItem<T>>,
    /// When true, `flatten_tree` expands the children.
    pub expanded: bool,
}

impl<T> DiffTreeItem<T> {
    /// Create an expanded `DiffTreeItem` with the given data and children.
    pub fn new(data: T, children: Vec<DiffTreeItem<T>>) -> Self {
        Self {
            data,
            children,
            expanded: true,
        }
    }

    /// Create a leaf `DiffTreeItem` with the given data.
    pub fn leaf(data: T) -> Self {
        Self {
            data,
            children: Vec::new(),
            expanded: true,
        }
    }
}

/// The flattened output of `flatten_tree`,
/// carries `depth`, `has_children`, and `expanded` metadata and uses them in `DiffItem::content_eq`.
#[derive(Debug, Clone, PartialEq, Eq, Deref, DerefMut)]
pub struct FlatDiffTreeItem<T> {
    /// Underlying data item T.
    #[deref]
    pub data: T,
    /// 0-based depth level in the tree.
    pub depth: usize,
    /// True if the node has children.
    pub has_children: bool,
    /// True if the node is currently expanded.
    pub expanded: bool,
}

impl<T: DiffItem> DiffItem for FlatDiffTreeItem<T> {
    type Id = T::Id;

    fn id(&self) -> &Self::Id {
        self.data.id()
    }

    fn content_eq(&self, other: &Self) -> bool {
        self.depth == other.depth
            && self.has_children == other.has_children
            && self.expanded == other.expanded
            && self.data.content_eq(&other.data)
    }
}

fn sort_items_recursive<T>(
    items: &mut [DiffTreeItem<T>],
    cmp: &mut impl FnMut(&T, &T) -> Ordering,
) {
    items.sort_by(|a, b| cmp(&a.data, &b.data));
    for item in items {
        sort_items_recursive(&mut item.children, cmp);
    }
}

/// `sort_siblings` walks the entire tree and sorts adjacent siblings with the comparator closure.
pub fn sort_siblings<T>(
    mut cmp: impl FnMut(&T, &T) -> Ordering + Send + Sync + 'static,
) -> impl System<In = In<Vec<DiffTreeItem<T>>>, Out = Vec<DiffTreeItem<T>>>
where
    T: 'static,
{
    IntoSystem::into_system(move |In(mut items): In<Vec<DiffTreeItem<T>>>| {
        sort_items_recursive(&mut items, &mut cmp);
        items
    })
}

/// `sort_siblings_with_res` walks the entire tree and sorts adjacent siblings with Resource `R: DiffSort<T>`.
pub fn sort_siblings_with_res<R, T>(
) -> impl System<In = In<Vec<DiffTreeItem<T>>>, Out = Vec<DiffTreeItem<T>>>
where
    R: Resource + DiffSort<T>,
    T: 'static,
{
    IntoSystem::into_system(
        move |In(mut items): In<Vec<DiffTreeItem<T>>>, res: Res<R>| {
            sort_items_recursive(&mut items, &mut |a, b| res.compare(a, b));
            items
        },
    )
}

fn filter_items_recursive<T>(
    items: &mut Vec<DiffTreeItem<T>>,
    predicate: &mut impl FnMut(&T) -> bool,
) {
    items.retain_mut(|item| {
        filter_items_recursive(&mut item.children, predicate);
        predicate(&item.data) || !item.children.is_empty()
    });
}

/// `filter_tree` filters a `DiffTreeItem` forest recursively, keeping nodes that match or have a matching
/// descendant. It uses the supplied predicate closure.
pub fn filter_tree<T>(
    mut predicate: impl FnMut(&T) -> bool + Send + Sync + 'static,
) -> impl System<In = In<Vec<DiffTreeItem<T>>>, Out = Vec<DiffTreeItem<T>>>
where
    T: 'static,
{
    IntoSystem::into_system(move |In(mut items): In<Vec<DiffTreeItem<T>>>| {
        filter_items_recursive(&mut items, &mut predicate);
        items
    })
}

/// `filter_tree_with_res` filters a `DiffTreeItem` forest recursively, keeping nodes that match or have a matching
/// descendant. It uses the supplied `Resource: DiffFilter<T>`
pub fn filter_tree_with_res<R, T>(
) -> impl System<In = In<Vec<DiffTreeItem<T>>>, Out = Vec<DiffTreeItem<T>>>
where
    R: Resource + DiffFilter<T>,
    T: 'static,
{
    IntoSystem::into_system(
        move |In(mut items): In<Vec<DiffTreeItem<T>>>, res: Res<R>| {
            filter_items_recursive(&mut items, &mut |item| res.matches(item));
            items
        },
    )
}

fn apply_expanded_recursive<T>(
    items: &mut [DiffTreeItem<T>],
    is_expanded: &mut impl FnMut(&T) -> bool,
) {
    for item in items {
        item.expanded = is_expanded(&item.data);
        apply_expanded_recursive(&mut item.children, is_expanded);
    }
}

/// A resource that controls whether a `DiffTreeItem` is expanded or not.
pub trait DiffExpanded<T> {
    /// Returning true marks the node as expanded, so children are emitted by `flatten_tree`.
    fn is_expanded(&self, item: &T) -> bool;
}

/// Recursively expand or collapse all `DiffTreeItem` nodes in the tree.
pub fn expand_collapse<R, T>(
) -> impl System<In = In<Vec<DiffTreeItem<T>>>, Out = Vec<DiffTreeItem<T>>>
where
    R: Resource + DiffExpanded<T>,
    T: 'static,
{
    IntoSystem::into_system(
        move |In(mut items): In<Vec<DiffTreeItem<T>>>, res: Res<R>| {
            apply_expanded_recursive(&mut items, &mut |item| res.is_expanded(item));
            items
        },
    )
}

fn flatten_recursive<T>(
    items: Vec<DiffTreeItem<T>>,
    depth: usize,
    out: &mut Vec<FlatDiffTreeItem<T>>,
) {
    for item in items {
        let has_children = !item.children.is_empty();
        let expanded = item.expanded;
        out.push(FlatDiffTreeItem {
            data: item.data,
            depth,
            has_children,
            expanded,
        });
        if expanded && has_children {
            flatten_recursive(item.children, depth + 1, out);
        }
    }
}

/// Convert a `DiffTreeItem` forest into a flattened list of items, with `depth`, `has_children`, and `expanded` metadata.
pub fn flatten_tree<T>(
) -> impl System<In = In<Vec<DiffTreeItem<T>>>, Out = Vec<FlatDiffTreeItem<T>>>
where
    T: 'static,
{
    IntoSystem::into_system(move |In(items): In<Vec<DiffTreeItem<T>>>| {
        let mut out = Vec::new();
        flatten_recursive(items, 0, &mut out);
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{string::String, vec};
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

    #[derive(Resource, Default)]
    struct TreeFilter(String);

    impl DiffFilter<String> for TreeFilter {
        fn matches(&self, item: &String) -> bool {
            item.contains(self.0.as_str())
        }
    }

    #[derive(Resource, Default)]
    struct ExpandedNames(Vec<String>);

    impl DiffExpanded<String> for ExpandedNames {
        fn is_expanded(&self, item: &String) -> bool {
            self.0.contains(item)
        }
    }

    #[derive(Resource, Default)]
    struct TreeSource(Vec<DiffTreeItem<String>>);

    #[derive(Resource, Default)]
    struct FlatOut(Vec<FlatDiffTreeItem<String>>);

    #[test]
    fn tree_operators_sort_filter_expand_and_flatten() {
        let mut app = App::new();
        app.insert_resource(TreeSource(vec![
            DiffTreeItem::new(
                "root_b".into(),
                vec![
                    DiffTreeItem::leaf("b_2".into()),
                    DiffTreeItem::leaf("b_1".into()),
                ],
            ),
            DiffTreeItem::new(
                "root_a".into(),
                vec![
                    DiffTreeItem::leaf("a_match".into()),
                    DiffTreeItem::leaf("a_other".into()),
                ],
            ),
            DiffTreeItem::new("root_c".into(), vec![DiffTreeItem::leaf("c_match".into())]),
        ]))
        .insert_resource(TreeFilter("match".into()))
        .insert_resource(ExpandedNames(vec!["root_a".into()]))
        .init_resource::<FlatOut>()
        .add_systems(
            Update,
            from_resource(|src: &TreeSource| src.0.clone())
                .pipe(sort_siblings(|a: &String, b: &String| a.cmp(b)))
                .pipe(filter_tree_with_res::<TreeFilter, _>())
                .pipe(expand_collapse::<ExpandedNames, _>())
                .pipe(flatten_tree())
                .pipe(
                    |In(flat): In<Vec<FlatDiffTreeItem<String>>>, mut out: ResMut<FlatOut>| {
                        out.0 = flat;
                    },
                ),
        );

        app.update();

        // root_b pruned (no matches); root_a expanded -> shows a_match; root_c collapsed -> keeps has_children=true
        assert_eq!(
            app.world().resource::<FlatOut>().0,
            vec![
                FlatDiffTreeItem {
                    data: "root_a".into(),
                    depth: 0,
                    has_children: true,
                    expanded: true,
                },
                FlatDiffTreeItem {
                    data: "a_match".into(),
                    depth: 1,
                    has_children: false,
                    expanded: false,
                },
                FlatDiffTreeItem {
                    data: "root_c".into(),
                    depth: 0,
                    has_children: true,
                    expanded: false,
                },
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
}
