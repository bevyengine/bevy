use bevy_ecs::prelude::*;
use criterion::{BatchSize, Criterion};

use crate::world_builder::WorldBuilder;

/// Despawns every other child of a parent, comparing despawning each child individually with
/// `despawn_related_entities`.
pub fn world_despawn_related_entities(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("despawn_related_entities");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));

    for child_count in [100, 1_000, 10_000] {
        let setup = move || {
            let mut world = WorldBuilder::new()
                .with_max_expected_entities(child_count + 1)
                .warm_up_entity_allocator()
                .build();
            let parent = world.spawn_empty().id();
            let doomed: Vec<Entity> = (0..child_count)
                .map(|_| world.spawn(ChildOf(parent)).id())
                .step_by(2)
                .collect();
            (world, parent, doomed)
        };

        group.bench_function(format!("individual_half_of_{child_count}"), |bencher| {
            bencher.iter_batched_ref(
                setup,
                |(world, _, doomed)| {
                    for &entity in doomed.iter() {
                        world.despawn(entity);
                    }
                },
                BatchSize::SmallInput,
            );
        });

        group.bench_function(format!("batched_half_of_{child_count}"), |bencher| {
            bencher.iter_batched_ref(
                setup,
                |(world, parent, doomed)| {
                    world
                        .entity_mut(*parent)
                        .despawn_related_entities::<Children>(doomed);
                },
                BatchSize::SmallInput,
            );
        });
    }

    group.finish();
}
