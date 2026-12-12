use bevy_asset::Handle;
use bevy_camera::{
    primitives::{CascadesFrusta, Frustum},
    visibility::{CascadesVisibleEntities, InheritedVisibility, ViewVisibility},
};
use bevy_ecs::{prelude::*, schedule::SingleThreadedExecutor};
use bevy_light::{check_dir_light_mesh_visibility, DirectionalLight};
use bevy_mesh::Mesh3d;
use bevy_tasks::{ComputeTaskPool, TaskPool};
use criterion::{criterion_group, BenchmarkId, Criterion};
use seq_macro::seq;

criterion_group!(benches, dir_light_visibility);

#[derive(Component)]
struct Marker<const N: usize>;

/// Leaves `count` empty archetypes that hold `ViewVisibility`, as entities that come and go
/// with different components leave behind in an app.
fn add_empty_archetypes(world: &mut World, count: usize) {
    for bits in 1..count {
        let mut entity = world.spawn(ViewVisibility::default());
        seq!(N in 0..12 {
            if bits & (1 << N) != 0 {
                entity.insert(Marker::<N>);
            }
        });
        entity.despawn();
    }
}

fn setup(archetypes: usize, casters: usize) -> (World, Schedule) {
    ComputeTaskPool::get_or_init(TaskPool::default);
    let mut world = World::new();
    let view = world.spawn_empty().id();
    world.spawn((
        DirectionalLight {
            shadow_maps_enabled: true,
            ..Default::default()
        },
        CascadesFrusta {
            frusta: [(view, vec![Frustum::default()])].into_iter().collect(),
        },
        CascadesVisibleEntities::default(),
        ViewVisibility::VISIBLE,
    ));
    add_empty_archetypes(&mut world, archetypes);
    // no `Aabb`: every caster is queued without a frustum test
    world.spawn_batch((0..casters).map(|_| {
        (
            Mesh3d(Handle::default()),
            InheritedVisibility::VISIBLE,
            ViewVisibility::default(),
        )
    }));
    let mut schedule = Schedule::default();
    schedule.set_executor(SingleThreadedExecutor::new());
    schedule.add_systems(check_dir_light_mesh_visibility);
    schedule.run(&mut world);
    let queued: usize = world
        .query::<&CascadesVisibleEntities>()
        .single(&world)
        .unwrap()
        .entities
        .values()
        .flatten()
        .map(|cascade| cascade.entities.len())
        .sum();
    assert_eq!(queued, casters);
    assert!(world.archetypes().len() >= archetypes);
    (world, schedule)
}

fn dir_light_visibility(c: &mut Criterion) {
    let mut group = c.benchmark_group("check_dir_light_mesh_visibility");
    for casters in [100, 10_000] {
        for archetypes in [1, 1_000, 4_000] {
            let (mut world, mut schedule) = setup(archetypes, casters);
            group.bench_function(
                BenchmarkId::new(
                    format!("{casters}_casters"),
                    format!("{archetypes}_archetypes"),
                ),
                |b| b.iter(|| schedule.run(&mut world)),
            );
        }
    }
    group.finish();
}
