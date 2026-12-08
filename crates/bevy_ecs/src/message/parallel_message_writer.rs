use crate::{
    change_detection::MaybeLocation,
    message::{Message, Messages},
    system::{Deferred, SystemBuffer, SystemMeta, SystemParam},
    world::DeferredWorld,
};
use alloc::vec::Vec;
use bevy_utils::Parallel;

/// A [`MessageWriter`](super::MessageWriter) for use in parallel contexts.
///
/// Messages are buffered per thread and written to [`Messages<M>`] at the next [`ApplyDeferred`](crate::schedule::ApplyDeferred).
/// Order readers after the writing system to read them in the same schedule run.
/// Order is not preserved between threads.
///
/// Prefer [`MessageWriter`](super::MessageWriter) until measuring.
/// Buffering has a cost and isn't always faster.
///
/// This is a good fit for:
///
/// - Expensive `par_iter` work, such as raycasts.
/// - Multiple systems that write the same message type, which can now run in parallel.
///
/// # Panics
///
/// When applied, if messages were written and [`Messages<M>`] doesn't exist.
///
/// # Example
///
/// ```
/// # use bevy_ecs::prelude::*;
/// # #[derive(Component)]
/// # struct Ray;
/// # fn raycast(_: &Ray) -> Option<Entity> { None }
/// #[derive(Message)]
/// struct RayHit {
///     ray: Entity,
///     target: Entity,
/// }
///
/// fn cast_rays(rays: Query<(Entity, &Ray)>, hits: ParallelMessageWriter<RayHit>) {
///     rays.par_iter().for_each(|(entity, ray)| {
///         if let Some(target) = raycast(ray) {
///             hits.write(RayHit { ray: entity, target });
///         }
///     });
/// }
/// # bevy_ecs::system::assert_is_system(cast_rays);
/// ```
#[derive(SystemParam)]
pub struct ParallelMessageWriter<'s, M: Message> {
    buffer: Deferred<'s, ParallelMessageBuffer<M>>,
}

impl<M: Message> ParallelMessageWriter<'_, M> {
    /// Buffers a `message`.
    #[track_caller]
    pub fn write(&self, message: M) {
        let caller = MaybeLocation::caller();
        self.buffer
            .queues
            .scope(|queue| queue.0.push((message, caller)));
    }

    /// Buffers a batch of `messages`.
    #[track_caller]
    pub fn write_batch(&self, messages: impl IntoIterator<Item = M>) {
        let caller = MaybeLocation::caller();
        self.buffer.queues.scope(|queue| {
            queue
                .0
                .extend(messages.into_iter().map(|message| (message, caller)));
        });
    }
}

struct ParallelMessageBuffer<M: Message> {
    queues: Parallel<Queue<M>>,
}

// Derived Default requires M: Default which isn't necessary for both Queue and ParallelMessageBuffer

// Aligned so that threads pushing to neighboring queues don't share a cache line.
#[repr(align(128))]
struct Queue<M>(Vec<(M, MaybeLocation)>);

impl<M> Default for Queue<M> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<M: Message> Default for ParallelMessageBuffer<M> {
    fn default() -> Self {
        Self {
            queues: Parallel::default(),
        }
    }
}

impl<M: Message> SystemBuffer for ParallelMessageBuffer<M> {
    fn queue(&mut self, _system_meta: &SystemMeta, mut world: DeferredWorld) {
        for queue in self.queues.iter_mut() {
            // Leave `Messages` unchanged when there is nothing to write.
            if !queue.0.is_empty() {
                world
                    .get_resource_mut::<Messages<M>>()
                    .expect("Message not initialized")
                    .extend_with_callers(queue.0.drain(..));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{message::ParallelMessageWriter, prelude::*};
    use alloc::vec::Vec;
    use bevy_tasks::{ComputeTaskPool, TaskPool};

    #[derive(Message)]
    struct Number(usize);

    #[derive(Component)]
    struct Value(usize);

    #[derive(Resource, Default)]
    struct Seen(Vec<usize>);

    #[test]
    fn writes_are_visible_after_sync_point() {
        ComputeTaskPool::get_or_init(TaskPool::default);
        let mut world = World::new();
        world.init_resource::<Messages<Number>>();
        world.init_resource::<Seen>();
        world.spawn_batch((0..1000).map(Value));

        let mut schedule = Schedule::default();
        schedule.add_systems(
            (
                |query: Query<&Value>, writer: ParallelMessageWriter<Number>| {
                    query
                        .par_iter()
                        .for_each(|value| writer.write(Number(value.0)));
                },
                |mut reader: MessageReader<Number>, mut seen: ResMut<Seen>| {
                    seen.0.extend(reader.read().map(|number| number.0));
                },
            )
                .chain(),
        );
        schedule.run(&mut world);

        let mut seen = world.remove_resource::<Seen>().unwrap().0;
        seen.sort_unstable();
        assert_eq!(seen, (0..1000).collect::<Vec<_>>());
    }
}
