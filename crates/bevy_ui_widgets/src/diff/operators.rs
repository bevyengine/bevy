//! Diff-specific sourcing and key-disambiguation operators for building diff pipelines.
//!
//! Operators compose via Bevy's [`IntoSystem::pipe`] with ordinary Bevy systems into a producer
//! pipeline that feeds [`crate::diff::run_diff`] (or [`crate::diff::run_diff_feed`]), e.g.
//! `from_resource(...).pipe(my_filter).pipe(my_sort).pipe(run_diff::<T>())`.
use alloc::vec::Vec;
use bevy_derive::Deref;
use bevy_ecs::{
    prelude::*,
    query::{QueryFilter, QueryItem, ReadOnlyQueryData},
};
use bevy_platform::collections::HashMap;
use core::{fmt, hash::Hash};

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
/// follow `from_query` with a deterministic sort system when stable UI order is needed.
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
/// follow `from_query_filtered` with a deterministic sort system when stable UI order is needed.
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

// --- Key Disambiguation ---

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

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use bevy_app::{App, Update};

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
        let feed_entity = app
            .world()
            .resource::<DefaultDiffFeed<NonUnique<Tag, &'static str>>>()
            .entity();
        let feed = app
            .world()
            .get::<DiffFeed<NonUnique<Tag, &'static str>>>(feed_entity)
            .unwrap();
        assert_eq!(feed.items().len(), 2);
        assert_eq!(feed.items()[0].id(), &("x", 0));
        assert_eq!(feed.items()[1].id(), &("x", 1));

        // Remove one duplicate "x" -> only occurrence 1 is removed
        app.world_mut().resource_mut::<Tags>().0.pop();
        app.update();
        let feed = app
            .world()
            .get::<DiffFeed<NonUnique<Tag, &'static str>>>(feed_entity)
            .unwrap();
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
        let str_feed_entity = str_app
            .world()
            .resource::<DefaultDiffFeed<NonUnique<String>>>()
            .entity();
        let str_feed = str_app
            .world()
            .get::<DiffFeed<NonUnique<String>>>(str_feed_entity)
            .unwrap();
        assert_eq!(str_feed.items().len(), 2);
        assert_eq!(str_feed.items()[1].id(), &("a".to_string(), 1));
    }
}
