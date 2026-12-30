use core::hint::black_box;

use bevy_ecs::prelude::*;
use criterion::Criterion;

#[derive(Resource, Default)]
struct R<const N: usize>(u64);

fn one_res(a: Res<R<0>>) {
    black_box(a.0);
}

fn one_res_mut(mut a: ResMut<R<0>>) {
    a.0 = a.0.wrapping_add(1);
}

fn five_res_one_res_mut(
    a: Res<R<0>>,
    b: Res<R<1>>,
    c: Res<R<2>>,
    d: Res<R<3>>,
    e: Res<R<4>>,
    mut f: ResMut<R<5>>,
) {
    f.0 = f.0.wrapping_add(a.0 ^ b.0 ^ c.0 ^ d.0 ^ e.0);
}

/// One run of a system whose parameters are resources.
pub fn resource_params(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("param/resource_params");

    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(3));

    let mut world = World::new();
    world.init_resource::<R<0>>();
    world.init_resource::<R<1>>();
    world.init_resource::<R<2>>();
    world.init_resource::<R<3>>();
    world.init_resource::<R<4>>();
    world.init_resource::<R<5>>();

    let mut system = IntoSystem::into_system(one_res);
    system.initialize(&mut world);
    group.bench_function("1_res", |bencher| {
        bencher.iter(|| {
            black_box(system.run((), &mut world)).unwrap();
        });
    });

    let mut system = IntoSystem::into_system(one_res_mut);
    system.initialize(&mut world);
    group.bench_function("1_res_mut", |bencher| {
        bencher.iter(|| {
            black_box(system.run((), &mut world)).unwrap();
        });
    });

    let mut system = IntoSystem::into_system(five_res_one_res_mut);
    system.initialize(&mut world);
    group.bench_function("5_res_1_res_mut", |bencher| {
        bencher.iter(|| {
            black_box(system.run((), &mut world)).unwrap();
        });
    });

    group.finish();
}
