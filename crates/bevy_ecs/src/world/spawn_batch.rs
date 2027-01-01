use bevy_ptr::move_as_ptr;

use crate::{
    bundle::{Bundle, BundleSpawner, NoBundleEffect},
    change_detection::MaybeLocation,
    entity::{AllocEntitiesIterator, Entity, EntitySetIterator},
    world::World,
};
use core::iter::FusedIterator;

/// An iterator that spawns a series of entities and returns the [ID](Entity) of
/// each spawned entity.
///
/// If this iterator is not fully exhausted, any remaining entities will be spawned when this type is dropped.
pub struct SpawnBatchIter<'w, I>
where
    I: Iterator,
    I::Item: Bundle<Effect: NoBundleEffect>,
{
    inner: I,
    spawner: BundleSpawner<'w>,
    allocator: AllocEntitiesIterator<'w>,
    caller: MaybeLocation,
}

impl<'w, I> SpawnBatchIter<'w, I>
where
    I: Iterator,
    I::Item: Bundle<Effect: NoBundleEffect>,
{
    #[inline]
    #[track_caller]
    pub(crate) fn new(world: &'w mut World, iter: I, caller: MaybeLocation) -> Self {
        let change_tick = world.change_tick();

        let (lower, upper) = iter.size_hint();
        let length = upper.unwrap_or(lower);

        let mut spawner = BundleSpawner::new::<I::Item>(world, change_tick);
        spawner.reserve_storage(length);
        let allocator = spawner.allocator().alloc_many(length as u32);

        Self {
            inner: iter,
            allocator,
            spawner,
            caller,
        }
    }
}

impl<I> Drop for SpawnBatchIter<'_, I>
where
    I: Iterator,
    I::Item: Bundle<Effect: NoBundleEffect>,
{
    fn drop(&mut self) {
        // Iterate through self in order to spawn remaining bundles.
        for _ in &mut *self {}
        // Free all the over allocated entities.
        for e in self.allocator.by_ref() {
            self.spawner.allocator().free(e);
        }
        // Apply any commands from those operations.
        // SAFETY: `self.spawner` will be dropped immediately after this call.
        unsafe { self.spawner.flush_commands() };
    }
}

impl<I> Iterator for SpawnBatchIter<'_, I>
where
    I: Iterator,
    I::Item: Bundle<Effect: NoBundleEffect>,
{
    type Item = Entity;

    fn next(&mut self) -> Option<Entity> {
        let bundle = self.inner.next()?;
        move_as_ptr!(bundle);
        Some(if let Some(bulk) = self.allocator.next() {
            // SAFETY:
            // - bundle matches spawner type and we just allocated it
            // - I::Item::Effect: NoBundleEffect
            unsafe {
                self.spawner.spawn_at(bulk, bundle, self.caller);
            }
            bulk
        } else {
            // SAFETY:
            // - bundle matches spawner type
            // - I::Item::Effect: NoBundleEffect
            unsafe { self.spawner.spawn(bundle, self.caller) }
        })
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<I, T> ExactSizeIterator for SpawnBatchIter<'_, I>
where
    I: ExactSizeIterator<Item = T>,
    T: Bundle<Effect: NoBundleEffect>,
{
    fn len(&self) -> usize {
        self.inner.len()
    }
}

impl<I, T> FusedIterator for SpawnBatchIter<'_, I>
where
    I: FusedIterator<Item = T>,
    T: Bundle<Effect: NoBundleEffect>,
{
}

// SAFETY: Newly spawned entities are unique.
unsafe impl<I: Iterator, T> EntitySetIterator for SpawnBatchIter<'_, I>
where
    I: FusedIterator<Item = T>,
    T: Bundle<Effect: NoBundleEffect>,
{
}

#[cfg(test)]
mod tests {
    use alloc::{vec, vec::Vec};
    use bevy_ecs_macros::Component;

    use super::*;
    use crate::{
        lifecycle::Add,
        observer::On,
        query::Added,
        system::{Query, ResMut},
    };

    #[derive(Clone, Copy, Component)]
    struct ComponentA;

    #[test]
    fn spawn_batch_does_not_leak_entities() {
        let mut world = World::new();
        world.spawn_batch((0u32..50).filter(|&i| i & 1 > 0).map(|_| ComponentA));
        let total_allocated = world.entity_allocator().inner.total_entity_indices();
        world.entity_allocator_mut().inner.flush_freed();
        world.entity_allocator_mut().alloc();
        let reused = world.entity_allocator().inner.total_entity_indices() == total_allocated;
        assert!(reused);
    }

    #[test]
    fn spawn_batch_updates_change_tick_between_observer_runs() {
        #[derive(crate::resource::Resource, Default)]
        struct Observed(Vec<(Entity, Vec<Entity>)>);

        let mut world = World::new();
        world.init_resource::<Observed>();
        world.add_observer(
            |event: On<Add<ComponentA>>,
             added: Query<Entity, Added<ComponentA>>,
             mut observed: ResMut<Observed>| {
                observed
                    .0
                    .push((event.entity, added.iter().collect::<Vec<_>>()));
            },
        );

        let spawned: Vec<Entity> = world
            .spawn_batch([ComponentA, ComponentA, ComponentA])
            .collect();

        let observed = world.resource::<Observed>();
        let expected: Vec<(Entity, Vec<Entity>)> =
            spawned.into_iter().map(|e| (e, vec![e])).collect();
        assert_eq!(observed.0, expected);
    }
}
