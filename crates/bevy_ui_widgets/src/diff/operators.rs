//! Operators for creating diff pipelines. Loosely organized into sourcing, filtering, sorting,
//! slicing, transformation, side-channel, and tree operators.
//! Example here.
use alloc::vec::Vec;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{
    component::Mutable,
    prelude::*,
    query::{QueryFilter, QueryItem, ReadOnlyQueryData},
    system::{Adapt, IntoAdapterSystem, RunSystemError},
};
use core::{cmp::Ordering, ops::Range};

use super::DiffItem;

// --- Sourcing ---

/// `from_resource` starts a diff pipeline by extracting a Vec<T> from Resource R.
pub fn from_resource<R, T>(
    mut extract: impl FnMut(&R) -> Vec<T> + Send + Sync + 'static,
) -> impl System<In = (), Out = Vec<T>>
where
    R: Resource,
    T: 'static,
{
    IntoSystem::into_system(move |res: Res<R>| extract(&res))
}

/// `from_query` starts a diff pipeline by mapping every item matching Query<D> into T.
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

/// `from_query_filtered` starts a diff pipeline by mapping every item matching Query<D> with
/// QueryFilter F into T.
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

/// Retains items matching Resource R: DiffFilter<T>.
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

/// Retains items matching the first Component C: DiffFilter<T>.
/// Leaves the list unchanged if no entity has C.
pub fn filter_with_component<C, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    C: Component + DiffFilter<T>,
    T: 'static,
{
    IntoSystem::into_system(move |In(mut list): In<Vec<T>>, query: Query<&C>| {
        if let Some(filter) = query.iter().next() {
            list.retain(|item| filter.matches(item));
        }
        list
    })
}

//TODO_ROSS: Explain that reject drops items for which predicate returns true (inverse of filter).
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

//TODO_ROSS: Explain that reject_with_res drops items matching Resource R: DiffFilter<T>.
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

//TODO_ROSS: Explain that reject_with_component drops items matching the first Component C: DiffFilter<T>
// (leaves the list unchanged if no entity has C).
pub fn reject_with_component<C, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    C: Component + DiffFilter<T>,
    T: 'static,
{
    IntoSystem::into_system(move |In(mut list): In<Vec<T>>, query: Query<&C>| {
        if let Some(filter) = query.iter().next() {
            list.retain(|item| !filter.matches(item));
        }
        list
    })
}

//TODO_ROSS: Explain that DiffSort lets a Resource or Component define an ordering for sort_with_res,
// sort_with_component, and sort_siblings_with_res.
pub trait DiffSort<T> {
    //TODO_ROSS: Explain that this compares two items to determine their relative order.
    fn compare(&self, a: &T, b: &T) -> Ordering;
}

//TODO_ROSS: Explain that sort stably sorts the list in-place using the given comparator closure.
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

//TODO_ROSS: Explain that sort_by_key stably sorts the list in-place by an Ord key extracted from each item.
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

//TODO_ROSS: Explain that sort_with_res stably sorts the list using Resource R: DiffSort<T>.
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

//TODO_ROSS: Explain that sort_with_component stably sorts the list using the first Component C: DiffSort<T>
// (leaves order unchanged if no entity has C).
pub fn sort_with_component<C, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    C: Component + DiffSort<T>,
    T: 'static,
{
    IntoSystem::into_system(move |In(mut list): In<Vec<T>>, query: Query<&C>| {
        if let Some(sort) = query.iter().next() {
            list.sort_by(|a, b| sort.compare(a, b));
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

//TODO_ROSS: Explain that DiffRange lets a Resource (slice) or Component (window) specify a visible
// subrange of a list given its total length; out-of-bounds endpoints are clamped automatically.
pub trait DiffRange {
    //TODO_ROSS: Explain that this returns the desired [start..end) index range for a list of length len.
    fn range(&self, len: usize) -> Range<usize>;
}

//TODO_ROSS: Explain that slice truncates/drains the list to the clamped range provided by Resource R: DiffRange
// (useful for pagination).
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

//TODO_ROSS: Explain that window truncates/drains the list to the clamped range provided by the first
// Component C: DiffRange (useful for viewport virtualization; returns full list if no entity has C).
pub fn window<C, T>() -> impl System<In = In<Vec<T>>, Out = Vec<T>>
where
    C: Component + DiffRange,
    T: 'static,
{
    IntoSystem::into_system(move |In(list): In<Vec<T>>, query: Query<&C>| {
        let Some(win) = query.iter().next() else {
            return list;
        };
        let range = win.range(list.len());
        apply_clamped_range(list, range)
    })
}

// --- Transformation ---

//TODO_ROSS: Explain that map transforms each item T into U in order.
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

//TODO_ROSS: Explain that flat_map maps each item T into an iterator of U and flattens the results.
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

//TODO_ROSS: Explain that Indexed<T> pairs an item with its 0-based position from with_index,
// Deref-ing to T and including index in DiffItem::content_eq so index shifts trigger Update.
#[derive(Debug, Clone, PartialEq, Eq, Deref, DerefMut)]
pub struct Indexed<T> {
    //TODO_ROSS: Explain that this is the item's 0-based position at the point with_index ran.
    pub index: usize,
    //TODO_ROSS: Explain that this is the wrapped item (target of Deref/DerefMut).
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

//TODO_ROSS: Explain that with_index wraps each item in Indexed<T> with its current 0-based position.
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

//TODO_ROSS: Explain that DiffCount lets a Resource or Component receive the item count at any point
// in a pipeline via count_into_res or count_into_component (only mutating when the count changes).
pub trait DiffCount {
    //TODO_ROSS: Explain that this returns the currently stored count (used to avoid redundant change detection).
    fn count(&self) -> usize;
    //TODO_ROSS: Explain that this updates the stored count when it differs from the pipeline length.
    fn set_count(&mut self, count: usize);
}

//TODO_ROSS: Explain that count_into_res records the current list length into Resource R: DiffCount
// (only mutating when changed) and passes the list through unchanged.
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

//TODO_ROSS: Explain that count_into_component records the current list length into all Components C: DiffCount
// (only mutating when changed) and passes the list through unchanged.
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

//TODO_ROSS: Explain that inspect runs a pure closure on &T (e.g. logging/debugging) and passes T through unchanged.
pub fn inspect<T>(
    mut f: impl FnMut(&T) + Send + Sync + 'static,
) -> impl System<In = In<T>, Out = T>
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

//TODO_ROSS: Explain that tap runs an arbitrary ECS system taking InRef<T> (with any Queries/Resources)
// as a side-channel observer and passes T through unchanged.
pub fn tap<T, M>(
    system: impl IntoSystem<InRef<'static, T>, (), M>,
) -> impl System<In = In<T>, Out = T>
where
    T: 'static,
{
    IntoSystem::into_system(IntoAdapterSystem::new(TapAdapter, system))
}

// --- Tree Operators ---

//TODO_ROSS: Explain that DiffTreeItem<T> represents a pre-flattened hierarchical node for tree operators
// (sort_siblings, filter_tree, expand_collapse, flatten_tree).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffTreeItem<T> {
    //TODO_ROSS: Explain that this is the payload data for this tree node.
    pub data: T,
    //TODO_ROSS: Explain that this holds the ordered direct child nodes.
    pub children: Vec<DiffTreeItem<T>>,
    //TODO_ROSS: Explain that when true, flatten_tree descends into children.
    pub expanded: bool,
}

impl<T> DiffTreeItem<T> {
    //TODO_ROSS: Explain that this creates an expanded DiffTreeItem with the given data and children.
    pub fn new(data: T, children: Vec<DiffTreeItem<T>>) -> Self {
        Self {
            data,
            children,
            expanded: true,
        }
    }

    //TODO_ROSS: Explain that this creates a leaf DiffTreeItem with no children.
    pub fn leaf(data: T) -> Self {
        Self {
            data,
            children: Vec::new(),
            expanded: true,
        }
    }
}

//TODO_ROSS: Explain that FlatDiffTreeItem<T> is the flattened output of flatten_tree (or direct flat tree builders),
// carrying depth/has_children/expanded metadata and incorporating them into DiffItem::content_eq.
#[derive(Debug, Clone, PartialEq, Eq, Deref, DerefMut)]
pub struct FlatDiffTreeItem<T> {
    //TODO_ROSS: Explain that this is the underlying item data (target of Deref/DerefMut).
    #[deref]
    pub data: T,
    //TODO_ROSS: Explain that this is the 0-based nesting depth in the tree.
    pub depth: usize,
    //TODO_ROSS: Explain that this indicates whether the node has any children (e.g. to show a disclosure chevron).
    pub has_children: bool,
    //TODO_ROSS: Explain that this indicates whether the node is currently expanded.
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

//TODO_ROSS: Explain that sort_siblings recursively sorts each sibling group in a DiffTreeItem forest
// using the given comparator closure.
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

//TODO_ROSS: Explain that sort_siblings_with_res recursively sorts each sibling group using Resource R: DiffSort<T>.
pub fn sort_siblings_with_res<R, T>(
) -> impl System<In = In<Vec<DiffTreeItem<T>>>, Out = Vec<DiffTreeItem<T>>>
where
    R: Resource + DiffSort<T>,
    T: 'static,
{
    IntoSystem::into_system(move |In(mut items): In<Vec<DiffTreeItem<T>>>, res: Res<R>| {
        sort_items_recursive(&mut items, &mut |a, b| res.compare(a, b));
        items
    })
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

//TODO_ROSS: Explain that filter_tree prunes a DiffTreeItem forest, keeping any node that matches predicate
// or has at least one matching descendant (preserving ancestor paths).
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

//TODO_ROSS: Explain that filter_tree_with_res is like filter_tree using Resource R: DiffFilter<T>.
pub fn filter_tree_with_res<R, T>(
) -> impl System<In = In<Vec<DiffTreeItem<T>>>, Out = Vec<DiffTreeItem<T>>>
where
    R: Resource + DiffFilter<T>,
    T: 'static,
{
    IntoSystem::into_system(move |In(mut items): In<Vec<DiffTreeItem<T>>>, res: Res<R>| {
        filter_items_recursive(&mut items, &mut |item| res.matches(item));
        items
    })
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

//TODO_ROSS: Explain that DiffExpanded lets a Resource control which DiffTreeItem nodes are expanded
// in the expand_collapse operator.
pub trait DiffExpanded<T> {
    //TODO_ROSS: Explain that returning true marks the node expanded so its children are emitted by flatten_tree.
    fn is_expanded(&self, item: &T) -> bool;
}

//TODO_ROSS: Explain that expand_collapse recursively sets each DiffTreeItem's expanded flag from Resource R: DiffExpanded<T>.
pub fn expand_collapse<R, T>(
) -> impl System<In = In<Vec<DiffTreeItem<T>>>, Out = Vec<DiffTreeItem<T>>>
where
    R: Resource + DiffExpanded<T>,
    T: 'static,
{
    IntoSystem::into_system(move |In(mut items): In<Vec<DiffTreeItem<T>>>, res: Res<R>| {
        apply_expanded_recursive(&mut items, &mut |item| res.is_expanded(item));
        items
    })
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

//TODO_ROSS: Explain that flatten_tree converts a DiffTreeItem forest into a depth-first Vec<FlatDiffTreeItem<T>>,
// skipping descendants of collapsed nodes so the result can be windowed and diffed as a flat list.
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
                    .pipe(|In(items): In<Vec<Indexed<u32>>>, mut cap: ResMut<Captured>| {
                        cap.0 = items;
                    }),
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
                    .pipe(tap(|InRef(list): InRef<Vec<u32>>, mut log: ResMut<ResTapLog>| {
                        log.before = list.len();
                    }))
                    .pipe(filter_with_component::<CompFilter, _>())
                    .pipe(reject_with_component::<CompReject, _>())
                    .pipe(tap(|InRef(list): InRef<Vec<u32>>, mut q: Query<&mut CompTapLog>| {
                        for mut log in &mut q {
                            log.after_filter = list.len();
                        }
                    }))
                    .pipe(sort_with_component::<CompSortDesc, _>())
                    .pipe(tap(|InRef(list): InRef<Vec<u32>>, mut log: ResMut<ResTapLog>| {
                        log.after = list.len();
                    }))
                    .pipe(|In(v): In<Vec<u32>>, mut out: ResMut<Out>| out.0 = v),
            );

        let log_entity = app
            .world_mut()
            .spawn((CompFilter { min: 20 }, CompReject(40), CompSortDesc, CompTapLog::default()))
            .id();

        app.update();

        assert_eq!(app.world().resource::<Out>().0, vec![50, 30, 20]);
        assert_eq!(app.world().resource::<ResTapLog>().before, 5);
        assert_eq!(app.world().resource::<ResTapLog>().after, 3);
        assert_eq!(app.world().get::<CompTapLog>(log_entity).unwrap().after_filter, 3);
    }
}
