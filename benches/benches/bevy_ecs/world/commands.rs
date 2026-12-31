use core::hint::black_box;

use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::With,
    system::{Command, Commands},
    world::{CommandQueue, World},
};
use criterion::Criterion;

use crate::world_builder::WorldBuilder;

#[derive(Component, Clone, Copy)]
struct A;
#[derive(Component)]
struct B;
#[derive(Component)]
struct C;

pub fn empty_commands(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("empty_commands");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));

    group.bench_function("0_entities", |bencher| {
        let mut world = World::default();
        let mut command_queue = CommandQueue::default();

        bencher.iter(|| {
            command_queue.apply(&mut world);
        });
    });

    group.finish();
}

pub fn spawn_commands(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("spawn_commands");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));

    for entity_count in [100, 1_000, 10_000] {
        group.bench_function(format!("{entity_count}_entities"), |bencher| {
            let mut world = WorldBuilder::new()
                .with_max_expected_entities(entity_count)
                .warm_up_entity_allocator()
                .build();
            let mut command_queue = CommandQueue::default();

            bencher.iter(|| {
                let mut commands = Commands::new(&mut command_queue, &world);
                for i in 0..entity_count {
                    let mut entity = commands.spawn_empty();
                    entity
                        .insert_if(A, || black_box(i % 2 == 0))
                        .insert_if(B, || black_box(i % 3 == 0))
                        .insert_if(C, || black_box(i % 4 == 0));

                    if black_box(i % 5 == 0) {
                        entity.despawn();
                    }
                }
                command_queue.apply(&mut world);
            });
        });
    }

    group.finish();
}

pub fn nonempty_spawn_commands(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("nonempty_spawn_commands");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));

    for entity_count in [100, 1_000, 10_000] {
        group.bench_function(format!("{entity_count}_entities"), |bencher| {
            let mut world = WorldBuilder::new()
                .with_max_expected_entities(entity_count)
                .warm_up_entity_allocator()
                .build();
            let mut command_queue = CommandQueue::default();

            bencher.iter(|| {
                let mut commands = Commands::new(&mut command_queue, &world);
                for i in 0..entity_count {
                    if black_box(i % 2 == 0) {
                        commands.spawn(A);
                    }
                }
                command_queue.apply(&mut world);
            });
        });
    }

    group.finish();
}

/// Initializes a world with many entity archetypes
fn init_many_archetypes(mut world: World) -> World {
    // Rust still doesn't have a stable way to concat idents so we have to do it manually
    macro_rules! init_archetype_entity {
        ($($component_name:ident,)*) => {
            $(
                #[derive(Component)]
                struct $component_name;
                world.spawn($component_name).despawn();
                world.spawn((A, $component_name)).despawn();
                world.spawn((B, $component_name)).despawn();
                world.spawn((C, $component_name)).despawn();
                world.spawn((A, B, $component_name)).despawn();
                world.spawn((A, C, $component_name)).despawn();
                world.spawn((B, C, $component_name)).despawn();
                world.spawn((A, B, C, $component_name)).despawn();
            )*
        };
    }

    init_archetype_entity!(
        Component0,
        Component1,
        Component2,
        Component3,
        Component4,
        Component5,
        Component6,
        Component7,
        Component8,
        Component9,
        Component10,
        Component11,
        Component12,
        Component13,
        Component14,
        Component15,
        Component16,
        Component17,
        Component18,
        Component19,
        Component20,
        Component21,
        Component22,
        Component23,
        Component24,
        Component25,
        Component26,
        Component27,
        Component28,
        Component29,
        Component30,
        Component31,
        Component32,
        Component33,
        Component34,
        Component35,
        Component36,
        Component37,
        Component38,
        Component39,
        Component40,
        Component41,
        Component42,
        Component43,
        Component44,
        Component45,
        Component46,
        Component47,
        Component48,
        Component49,
        Component50,
        Component51,
        Component52,
        Component53,
        Component54,
        Component55,
        Component56,
        Component57,
        Component58,
        Component59,
        Component60,
        Component61,
        Component62,
        Component63,
        Component64,
        Component65,
        Component66,
        Component67,
        Component68,
        Component69,
        Component70,
        Component71,
        Component72,
        Component73,
        Component74,
        Component75,
        Component76,
        Component77,
        Component78,
        Component79,
        Component80,
        Component81,
        Component82,
        Component83,
        Component84,
        Component85,
        Component86,
        Component87,
        Component88,
        Component89,
        Component90,
        Component91,
        Component92,
        Component93,
        Component94,
        Component95,
        Component96,
        Component97,
        Component98,
        Component99,
    );

    world
}

pub fn despawn_commands(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("despawn_commands");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));

    for entity_count in [100, 1_000, 10_000] {
        group.throughput(criterion::Throughput::Elements(entity_count as u64));

        let input_setup = || {
            let mut world = WorldBuilder::new()
                .with_max_expected_entities(entity_count)
                .warm_up_entity_allocator()
                .build();
            let command_queue = CommandQueue::default();
            let query = world.query_filtered::<Entity, With<A>>();

            // Warm up any caches `despawn_all` might create
            world.despawn_all::<With<A>>();

            // we must iterate the iterator to force the spawn.
            world
                .spawn_batch(core::iter::repeat_n(A, entity_count as usize))
                .for_each(|_| {});

            (world, command_queue, query)
        };

        group.bench_function(format!("despawn_{entity_count}"), |bencher| {
            bencher.iter_batched(
                input_setup,
                |(mut world, mut command_queue, mut query)| {
                    let mut commands = Commands::new(&mut command_queue, &world);
                    for entity in query.iter(&world) {
                        commands.entity(entity).despawn();
                    }
                    command_queue.apply(&mut world);

                    // Return the world and stuff so we don't benchmark dropping it
                    (world, command_queue, query)
                },
                criterion::BatchSize::LargeInput,
            );
        });

        group.bench_function(format!("despawn_all_{entity_count}"), |bencher| {
            bencher.iter_batched(
                input_setup,
                |(mut world, mut command_queue, query)| {
                    let mut commands = Commands::new(&mut command_queue, &world);
                    commands.despawn_all::<With<A>>();
                    command_queue.apply(&mut world);

                    (world, command_queue, query)
                },
                criterion::BatchSize::LargeInput,
            );
        });

        let input_setup_2 = || {
            let mut world = WorldBuilder::new()
                .with_max_expected_entities(entity_count)
                .warm_up_entity_allocator()
                .build();
            let command_queue = CommandQueue::default();
            let query = world.query_filtered::<Entity, With<A>>();

            let mut world = init_many_archetypes(world);

            // Warm up any caches `despawn_all` might create
            world.spawn(A).despawn();
            world.despawn_all::<With<A>>();

            // we must iterate the iterator to force the spawn.
            world
                .spawn_batch(core::iter::repeat_n(A, entity_count as usize))
                .for_each(|_| {});

            (world, command_queue, query)
        };

        group.bench_function(
            format!("despawn_with_many_archetypes_{entity_count}"),
            |bencher| {
                bencher.iter_batched(
                    input_setup_2,
                    |(mut world, mut command_queue, mut query)| {
                        let mut commands = Commands::new(&mut command_queue, &world);
                        for entity in query.iter(&world) {
                            commands.entity(entity).despawn();
                        }
                        command_queue.apply(&mut world);

                        // Return the world and stuff so we don't benchmark dropping it
                        (world, command_queue, query)
                    },
                    criterion::BatchSize::LargeInput,
                );
            },
        );

        group.bench_function(
            format!("despawn_all_with_many_archetypes_{entity_count}"),
            |bencher| {
                bencher.iter_batched(
                    input_setup_2,
                    |(mut world, mut command_queue, query)| {
                        let mut commands = Commands::new(&mut command_queue, &world);
                        commands.despawn_all::<With<A>>();
                        command_queue.apply(&mut world);

                        (world, command_queue, query)
                    },
                    criterion::BatchSize::LargeInput,
                );
            },
        );
    }
}

#[derive(Default, Component)]
struct Matrix([[f32; 4]; 4]);

#[derive(Default, Component)]
struct Vec3([f32; 3]);

pub fn insert_commands(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("insert_commands");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));

    let entity_count = 10_000;
    group.bench_function("insert", |bencher| {
        let mut world = WorldBuilder::new()
            .with_max_expected_entities(entity_count)
            .warm_up_entity_allocator()
            .build();
        let mut command_queue = CommandQueue::default();
        let mut entities = Vec::new();
        for _ in 0..entity_count {
            entities.push(world.spawn_empty().id());
        }

        bencher.iter(|| {
            let mut commands = Commands::new(&mut command_queue, &world);
            for entity in &entities {
                commands
                    .entity(*entity)
                    .insert((Matrix::default(), Vec3::default()));
            }
            command_queue.apply(&mut world);
        });
    });
    group.bench_function("insert_batch", |bencher| {
        let mut world = WorldBuilder::new()
            .with_max_expected_entities(entity_count)
            .warm_up_entity_allocator()
            .build();
        let mut command_queue = CommandQueue::default();
        let mut entities = Vec::new();
        for _ in 0..entity_count {
            entities.push(world.spawn_empty().id());
        }

        bencher.iter(|| {
            let mut commands = Commands::new(&mut command_queue, &world);
            let mut values = Vec::with_capacity(entity_count as usize);
            for entity in &entities {
                values.push((*entity, (Matrix::default(), Vec3::default())));
            }
            commands.insert_batch(values);
            command_queue.apply(&mut world);
        });
    });

    group.finish();
}

struct FakeCommandA;
struct FakeCommandB(u64);

impl Command for FakeCommandA {
    type Out = ();

    fn apply(self, world: &mut World) {
        black_box(self);
        black_box(world);
    }
}

impl Command for FakeCommandB {
    type Out = ();

    fn apply(self, world: &mut World) {
        black_box(self);
        black_box(world);
    }
}

pub fn fake_commands(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("fake_commands");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));

    for command_count in [100, 1_000, 10_000] {
        group.bench_function(format!("{command_count}_commands"), |bencher| {
            let mut world = World::default();
            let mut command_queue = CommandQueue::default();

            bencher.iter(|| {
                let mut commands = Commands::new(&mut command_queue, &world);
                for i in 0..command_count {
                    if black_box(i % 2 == 0) {
                        commands.queue(FakeCommandA);
                    } else {
                        commands.queue(FakeCommandB(0));
                    }
                }
                command_queue.apply(&mut world);
            });
        });
    }

    group.finish();
}

#[derive(Default)]
struct SizedCommand<T: Default + Send + Sync + 'static>(T);

impl<T: Default + Send + Sync + 'static> Command for SizedCommand<T> {
    type Out = ();

    fn apply(self, world: &mut World) {
        black_box(self);
        black_box(world);
    }
}

struct LargeStruct([u64; 64]);

impl Default for LargeStruct {
    fn default() -> Self {
        Self([0; 64])
    }
}

pub fn sized_commands_impl<T: Default + Command>(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(format!("sized_commands_{}_bytes", size_of::<T>()));
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));

    for command_count in [100, 1_000, 10_000] {
        group.bench_function(format!("{command_count}_commands"), |bencher| {
            let mut world = World::default();
            let mut command_queue = CommandQueue::default();

            bencher.iter(|| {
                let mut commands = Commands::new(&mut command_queue, &world);
                for _ in 0..command_count {
                    commands.queue(T::default());
                }
                command_queue.apply(&mut world);
            });
        });
    }

    group.finish();
}

pub fn zero_sized_commands(criterion: &mut Criterion) {
    sized_commands_impl::<SizedCommand<()>>(criterion);
}

pub fn medium_sized_commands(criterion: &mut Criterion) {
    sized_commands_impl::<SizedCommand<(u32, u32, u32)>>(criterion);
}

pub fn large_sized_commands(criterion: &mut Criterion) {
    sized_commands_impl::<SizedCommand<LargeStruct>>(criterion);
}
