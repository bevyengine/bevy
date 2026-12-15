use bevy_ecs::{prelude::*, system::ScheduleSystem};
use bevy_tasks::{ComputeTaskPool, TaskPool};
use core::hint::black_box;
use criterion::{measurement::WallTime, BenchmarkGroup, Criterion};

const ENTITIES: u32 = 100_000;

#[derive(Message)]
struct BenchEvent(u32);

#[derive(Component)]
struct Value(u32);

fn busy_work<const STEPS: u32>() {
    let mut i = STEPS;
    while i > 0 {
        i = black_box(i - 1);
    }
}

fn message_writer<const STEPS: u32>(query: Query<&Value>, mut writer: MessageWriter<BenchEvent>) {
    for value in &query {
        busy_work::<STEPS>();
        writer.write(BenchEvent(value.0));
    }
}

fn commands<const STEPS: u32>(query: Query<&Value>, mut commands: Commands) {
    for value in &query {
        busy_work::<STEPS>();
        commands.write_message(BenchEvent(value.0));
    }
}

fn parallel_message_writer<const STEPS: u32>(
    query: Query<&Value>,
    writer: ParallelMessageWriter<BenchEvent>,
) {
    query.par_iter().for_each(|value| {
        busy_work::<STEPS>();
        writer.write(BenchEvent(value.0));
    });
}

fn parallel_commands<const STEPS: u32>(query: Query<&Value>, commands: ParallelCommands) {
    query.par_iter().for_each(|value| {
        busy_work::<STEPS>();
        commands.command_scope(|mut commands| {
            commands.write_message(BenchEvent(value.0));
        });
    });
}

fn bench<M>(
    group: &mut BenchmarkGroup<WallTime>,
    name: &str,
    system: impl IntoScheduleConfigs<ScheduleSystem, M>,
) {
    let mut world = World::new();
    world.init_resource::<Messages<BenchEvent>>();
    world.spawn_batch((0..ENTITIES).map(Value));
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    group.bench_function(name, |b| {
        b.iter(|| {
            schedule.run(&mut world);
            world.resource_mut::<Messages<BenchEvent>>().update();
        });
    });
}

pub fn parallel_send(c: &mut Criterion) {
    ComputeTaskPool::get_or_init(TaskPool::default);
    let mut group = c.benchmark_group("events_parallel_send");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));
    let g = &mut group;

    bench(g, "trivial_serial", message_writer::<0>);
    bench(g, "trivial_serial_commands", commands::<0>);
    bench(g, "trivial_parallel", parallel_message_writer::<0>);
    bench(g, "trivial_parallel_commands", parallel_commands::<0>);
    bench(g, "heavy_serial", message_writer::<1000>);
    bench(g, "heavy_serial_commands", commands::<1000>);
    bench(g, "heavy_parallel", parallel_message_writer::<1000>);
    bench(g, "heavy_parallel_commands", parallel_commands::<1000>);

    group.finish();
}
