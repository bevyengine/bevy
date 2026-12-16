use core::hint::black_box;

use bevy_ecs::prelude::*;
use criterion::{BenchmarkId, Criterion};
use seq_macro::seq;

#[derive(Component)]
struct Captured;

#[derive(Component)]
struct Marker<const N: usize>;

/// A world with `archetypes` archetypes, none of which holds `Captured`.
fn setup(archetypes: usize) -> World {
    let mut world = World::new();
    world.register_component::<Captured>();
    for bits in 1..archetypes {
        let mut entity = world.spawn_empty();
        seq!(N in 0..12 {
            if bits & (1 << N) != 0 {
                entity.insert(Marker::<N>);
            }
        });
    }
    assert!(world.archetypes().len() >= archetypes);
    world
}

fn with_despawn_all(mut commands: Commands) {
    commands.despawn_all::<With<Captured>>();
}

fn with_cached_query(mut commands: Commands, captured: Query<Entity, With<Captured>>) {
    for entity in &captured {
        commands.entity(entity).despawn();
    }
}

/// A system that clears marked entities every frame, in a frame where nothing is marked.
pub fn despawn_all_idle(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("despawn_all_idle");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));
    for archetypes in [10, 100, 1_000, 4_000] {
        let mut world = setup(archetypes);

        let mut system = IntoSystem::into_system(with_despawn_all);
        system.initialize(&mut world);
        group.bench_function(BenchmarkId::new("despawn_all", archetypes), |bencher| {
            bencher.iter(|| {
                black_box(system.run((), &mut world)).unwrap();
            });
        });

        let mut system = IntoSystem::into_system(with_cached_query);
        system.initialize(&mut world);
        group.bench_function(BenchmarkId::new("cached_query", archetypes), |bencher| {
            bencher.iter(|| {
                black_box(system.run((), &mut world)).unwrap();
            });
        });
    }
    group.finish();
}
