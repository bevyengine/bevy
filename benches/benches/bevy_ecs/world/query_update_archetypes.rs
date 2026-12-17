use core::hint::black_box;

use bevy_ecs::{
    component::{Component, ComponentDescriptor},
    world::World,
};
use criterion::Criterion;

#[derive(Component)]
struct Padding;

#[derive(Component)]
struct Queried;

/// Benchmarks [`QueryState::update_archetypes`](bevy_ecs::query::QueryState::update_archetypes)
/// for a query that is already up to date, which is what every system does for each of its
/// queries on every run.
///
/// The queried component is registered after `padding` other components, so that it gets a high
/// [`ComponentId`](bevy_ecs::component::ComponentId), as components of an app do that are
/// registered after the engine's own.
pub fn query_update_archetypes_up_to_date(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("query_update_archetypes_up_to_date");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));

    for padding in [0, 2_000, 6_000] {
        group.bench_function(format!("{padding}_components"), |bencher| {
            let mut world = World::new();
            for _ in 0..padding {
                // Each call registers a new component, also for the same type.
                world.register_component_with_descriptor(ComponentDescriptor::new::<Padding>());
            }
            world.spawn(Queried);
            let mut query = world.query::<&Queried>();

            bencher.iter(|| {
                black_box(&mut query).update_archetypes(black_box(&world));
            });
        });
    }

    group.finish();
}
