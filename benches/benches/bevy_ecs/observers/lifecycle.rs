use bevy_ecs::{
    bundle::Bundle,
    component::Component,
    lifecycle::{Insert, Remove},
    observer::On,
    world::{EntityWorldMut, World},
};
use core::{hint::black_box, time::Duration};
use criterion::{Bencher, Criterion};
use std::time::Instant;

const BATCH_SIZE: usize = 10_000;

pub fn observer_lifecycle(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("observe");
    group.warm_up_time(Duration::from_millis(500));
    group.measurement_time(Duration::from_secs(4));

    group.bench_function("observer_lifecycle_insert", |bencher| {
        let mut world = World::new();
        world.add_observer(on_insert);
        let mut entity = world.spawn(A);
        bencher.iter(|| {
            for _ in 0..BATCH_SIZE {
                entity.insert(A);
            }
        });
    });

    group.bench_function("observer_lifecycle_insert_bundle", |bencher| {
        bench_insert_bundle(bencher, |_| {});
    });
    group.bench_function("observer_lifecycle_insert_partial_bundle", |bencher| {
        // Replace A and B and add C and D on every insertion.
        bench_insert_bundle(bencher, |mut entity| {
            entity.remove::<(C, D)>();
        });
    });

    group.bench_function("observer_lifecycle_remove", bench_remove::<A>);
    group.bench_function(
        "observer_lifecycle_remove_bundle",
        bench_remove::<(A, B, C, D)>,
    );
    group.bench_function(
        "observer_lifecycle_remove_partial_bundle",
        bench_remove::<(A, B, C, D, Missing)>,
    );
    group.finish();
}

fn bench_insert_bundle(bencher: &mut Bencher, setup: impl Fn(EntityWorldMut)) {
    let mut world = World::new();
    world.add_observer(on_insert);
    bench_batch(bencher, world, setup, |mut entity| {
        entity.insert((A, B, C, D));
    });
}

fn bench_remove<T: Bundle>(bencher: &mut Bencher) {
    let mut world = World::new();
    world.add_observer(|event: On<Remove<A>>| {
        black_box(event);
    });
    bench_batch(
        bencher,
        world,
        |mut entity| {
            entity.insert((A, B, C, D));
        },
        |mut entity| {
            entity.remove::<T>();
        },
    );
}

fn bench_batch(
    bencher: &mut Bencher,
    mut world: World,
    setup: impl Fn(EntityWorldMut),
    run: impl Fn(EntityWorldMut),
) {
    let entities: Vec<_> = (0..BATCH_SIZE)
        .map(|_| world.spawn((A, B, C, D)).id())
        .collect();

    // Restore the source archetype outside the timed part of each batch.
    bencher.iter_custom(|iters| {
        let mut elapsed = Duration::ZERO;
        for _ in 0..iters {
            for &entity in &entities {
                setup(world.entity_mut(entity));
            }

            let start = Instant::now();
            for &entity in &entities {
                run(world.entity_mut(entity));
            }
            elapsed += start.elapsed();
        }
        elapsed
    });
}

#[derive(Component)]
struct A;
#[derive(Component)]
struct B;
#[derive(Component)]
struct C;
#[derive(Component)]
struct D;
#[derive(Component)]
struct Missing;

fn on_insert(event: On<Insert<A>>) {
    black_box(event);
}
