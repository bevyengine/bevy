use core::hint::black_box;

use bevy_ecs::prelude::*;
use criterion::{BenchmarkId, Criterion};
use seq_macro::seq;

#[derive(Component)]
struct Data(f32);

#[derive(Component)]
struct Marker<const N: usize>;

/// Spawns `live` entities with `Data`, then leaves `archetypes` empty archetypes that also hold
/// `Data`, as entities that come and go with different components do in an app.
fn setup(archetypes: usize, live: usize) -> (World, Vec<Entity>) {
    let mut world = World::new();
    let entities = world
        .spawn_batch((0..live).map(|_| Data(1.0)))
        .collect::<Vec<_>>();
    for bits in 1..archetypes {
        let mut entity = world.spawn(Data(1.0));
        seq!(N in 0..12 {
            if bits & (1 << N) != 0 {
                entity.insert(Marker::<N>);
            }
        });
        entity.despawn();
    }
    assert!(world.archetypes().len() >= archetypes);
    (world, entities)
}

/// A fresh `World::query` matches every archetype holding the queried components, so its cost
/// grows with the archetypes the world has accumulated, live or empty. A reused `QueryState`
/// only matches archetypes created since its last update.
pub fn world_query_new(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("world_query_new");
    for archetypes in [1, 1_000, 4_000] {
        let (mut world, entities) = setup(archetypes, 100);

        group.bench_function(BenchmarkId::new("fresh", archetypes), |bencher| {
            bencher.iter(|| {
                let mut query = world.query::<&Data>();
                for data in query.iter_many(&world, &entities) {
                    black_box(data.unwrap());
                }
            });
        });

        let mut query = world.query::<&Data>();
        group.bench_function(BenchmarkId::new("reused", archetypes), |bencher| {
            bencher.iter(|| {
                for data in query.iter_many(&world, &entities) {
                    black_box(data.unwrap());
                }
            });
        });
    }
    group.finish();
}
