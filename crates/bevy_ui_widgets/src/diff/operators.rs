//! Sourcing operators for building diff pipelines.
//!
//! Operators compose via Bevy's [`IntoSystem::pipe`] with ordinary Bevy systems into a producer
//! pipeline that feeds [`crate::diff::run_diff`] (or [`crate::diff::run_diff_feed`]), e.g.
//! `from_resource(...).pipe(my_filter).pipe(my_sort).pipe(run_diff::<MySlot, T>())`.
use alloc::vec::Vec;
use bevy_ecs::{
    prelude::*,
    query::{QueryFilter, QueryItem, ReadOnlyQueryData},
};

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
