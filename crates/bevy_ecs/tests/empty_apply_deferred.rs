#![doc(hidden)]
#![cfg(all(
    feature = "std",
    feature = "multi_threaded",
    not(target_family = "wasm")
))]

use bevy_ecs::{
    prelude::*,
    schedule::{MultiThreadedExecutor, ScheduleBuildSettings},
    system::{Deferred, SystemBuffer, SystemMeta},
    world::DeferredWorld,
};
use bevy_platform::sync::Arc;
use bevy_tasks::{ComputeTaskPool, TaskPoolBuilder};
use std::{
    io::Write as _,
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

fn schedule() -> Schedule {
    ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(4).build());
    let mut schedule = Schedule::default();
    schedule.set_executor(MultiThreadedExecutor::new());
    schedule
}

#[test]
fn empty_commands_do_not_wait_for_unrelated_systems() {
    #[derive(Default)]
    struct Gate {
        started: usize,
        resumed: bool,
        timed_out: bool,
    }

    let mut schedule = schedule();
    let gate = Arc::new((Mutex::new(Gate::default()), Condvar::new()));
    let timeout = Duration::from_secs(3);
    for index in 0..3 {
        let gate = gate.clone();
        let wait = move || {
            let (lock, wake) = &*gate;
            let mut state = lock.lock().unwrap();
            state.started += 1;
            wake.notify_all();
            let (mut state, _) = wake
                .wait_timeout_while(state, timeout, |s| !s.resumed)
                .unwrap();
            state.timed_out |= !state.resumed;
        };
        if index == 0 {
            // This producer has no edge to the short chain. Its queue must
            // stay private until the producer finishes.
            schedule.add_systems(move |mut commands: Commands| {
                commands.insert_resource(Applied);
                wait();
            });
        } else {
            schedule.add_systems(wait);
        }
    }

    let enter = gate.clone();
    let exit = gate.clone();
    schedule.add_systems(
        (
            move |_: Commands| {
                let (lock, wake) = &*enter;
                let (state, _) = wake
                    .wait_timeout_while(lock.lock().unwrap(), timeout, |s| s.started != 3)
                    .unwrap();
                assert_eq!(state.started, 3);
            },
            (|_: Commands| true)
                .pipe(|_: In<bool>, _: Local<bool>, _: Commands| {})
                .map(|()| ()),
            move |applied: Option<Res<Applied>>| {
                assert!(applied.is_none());
                exit.0.lock().unwrap().resumed = true;
                exit.1.notify_all();
            },
        )
            .chain(),
    );
    let mut world = World::new();
    schedule.run(&mut world);
    assert!(world.contains_resource::<Applied>());
    let state = gate.0.lock().unwrap();
    assert!(state.resumed && !state.timed_out);
}

#[derive(Resource)]
struct Applied;

#[test]
fn commands_apply_before_dependents_and_at_schedule_end() {
    let mut schedule = schedule();
    schedule.add_systems(
        (
            |_: Commands, mut commands: Commands| {
                commands.insert_resource(Applied);
            },
            |applied: Option<Res<Applied>>, mut commands: Commands| {
                assert!(applied.is_some());
                commands.remove_resource::<Applied>();
            },
        )
            .chain(),
    );
    let mut world = World::new();
    for _ in 0..4 {
        schedule.run(&mut world);
        assert!(!world.contains_resource::<Applied>());
    }
}

#[test]
fn pipes_forward_pending_work_from_either_side() {
    for first in [false, true] {
        let mut schedule = schedule();
        let pipe = (move |mut commands: Commands| {
            if first {
                commands.insert_resource(Applied);
            }
            first
        })
        .pipe(|In(first): In<bool>, mut commands: Commands| {
            if !first {
                commands.insert_resource(Applied);
            }
        });
        schedule
            .add_systems((pipe, |value: Option<Res<Applied>>| assert!(value.is_some())).chain());
        schedule.run(&mut World::new());
    }
}

#[test]
fn check_all_parallel_queues() {
    let mut schedule = schedule();
    schedule.add_systems(
        (
            |parallel: ParallelCommands| {
                parallel.command_scope(|_| {});
                std::thread::scope(|scope| {
                    scope.spawn(|| {
                        parallel.command_scope(|mut commands| commands.insert_resource(Applied));
                    });
                });
            },
            |value: Option<Res<Applied>>| assert!(value.is_some()),
        )
            .chain(),
    );
    schedule.run(&mut World::new());
}

#[test]
fn another_deferred_buffer_is_not_an_empty_command_queue() {
    #[derive(Default)]
    struct Other;

    impl SystemBuffer for Other {
        fn has_pending_deferred(&mut self, _world_has_commands: bool) -> bool {
            true
        }

        fn apply(&mut self, _: &SystemMeta, world: &mut World) {
            world.insert_resource(Applied);
        }

        fn queue(&mut self, _: &SystemMeta, mut world: DeferredWorld) {
            world.commands().insert_resource(Applied);
        }
    }

    let mut schedule = schedule();
    schedule.add_systems(
        (
            |_: Commands, _: Deferred<Other>| {},
            |applied: Option<Res<Applied>>| assert!(applied.is_some()),
        )
            .chain(),
    );
    schedule.run(&mut World::new());
}

#[test]
fn empty_local_queue_still_flushes_world_commands() {
    let mut schedule = schedule();
    schedule.add_systems(
        (
            |_: Commands| {},
            |applied: Option<Res<Applied>>| assert!(applied.is_some()),
        )
            .chain(),
    );
    let mut world = World::new();
    schedule.initialize(&mut world).unwrap();
    world.commands().insert_resource(Applied);
    schedule.run(&mut world);
}

#[test]
fn empty_commands_flush_world_work_in_application_order() {
    #[derive(Default)]
    struct Enqueue;

    impl SystemBuffer for Enqueue {
        fn has_pending_deferred(&mut self, _: bool) -> bool {
            true
        }

        fn queue(&mut self, _: &SystemMeta, mut world: DeferredWorld) {
            world.commands().insert_resource(Applied);
        }
    }

    fn enqueue(_: Deferred<Enqueue>) {}
    fn empty(_: Commands) {}

    for order in [None, Some(false), Some(true)] {
        let mut schedule = schedule();
        schedule.set_build_settings(ScheduleBuildSettings {
            auto_insert_apply_deferred: false,
            ..Default::default()
        });
        let check =
            move |value: Option<Res<Applied>>| assert_eq!(value.is_some(), order == Some(true));
        match order {
            None => schedule.add_systems((enqueue, ApplyDeferred, check).chain()),
            Some(false) => schedule.add_systems((empty, enqueue, ApplyDeferred, check).chain()),
            Some(true) => schedule.add_systems((enqueue, empty, ApplyDeferred, check).chain()),
        };
        let mut world = World::new();
        schedule.run(&mut world);
        world.flush();
        assert!(world.contains_resource::<Applied>());
    }
}

#[test]
fn deferred_world_registers_its_own_sync_point() {
    let mut schedule = schedule();
    schedule.add_systems(
        (
            |mut world: DeferredWorld| {
                world.commands().insert_resource(Applied);
            },
            |value: Option<Res<Applied>>| assert!(value.is_some()),
        )
            .chain(),
    );
    schedule.run(&mut World::new());
}

#[test]
fn failed_system_still_applies_queued_work() {
    use bevy_ecs::error::{BevyError, ErrorContext, FallbackErrorHandler};
    use core::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Resource, Default)]
    struct Observed(bool);

    static ERRORS: AtomicUsize = AtomicUsize::new(0);
    let mut schedule = schedule();
    let mut world = World::new();
    world.init_resource::<Observed>();
    world.insert_resource(FallbackErrorHandler(|error, context| {
        assert!(matches!(context, ErrorContext::System { .. }));
        assert_eq!(format!("{error:#}"), "test error");
        ERRORS.fetch_add(1, Ordering::Relaxed);
    }));
    schedule.add_systems(
        (
            |mut commands: Commands| {
                commands.insert_resource(Applied);
                Err(BevyError::ignore("test error"))
            },
            |value: Option<Res<Applied>>, mut observed: ResMut<Observed>| {
                observed.0 = value.is_some();
            },
        )
            .chain(),
    );
    schedule.run(&mut world);
    // The fallback handler also receives panics from systems in the schedule.
    assert!(world.resource::<Observed>().0);
    assert_eq!(ERRORS.load(Ordering::Relaxed), 1);
}

#[test]
fn empty_apply_still_evaluates_its_condition() {
    use core::sync::atomic::{AtomicBool, Ordering};
    let called = Arc::new(AtomicBool::new(false));
    let check = called.clone();
    let mut schedule = schedule();
    schedule.set_build_settings(ScheduleBuildSettings {
        auto_insert_apply_deferred: false,
        ..Default::default()
    });
    schedule.add_systems(
        (
            |_: Commands| {},
            ApplyDeferred.run_if(move || {
                check.store(true, Ordering::Relaxed);
                false
            }),
            move || assert!(called.load(Ordering::Relaxed)),
        )
            .chain(),
    );
    schedule.run(&mut World::new());
}

#[test]
fn empty_apply_still_evaluates_its_set_condition() {
    use core::sync::atomic::{AtomicBool, Ordering};
    #[derive(SystemSet, Clone, Debug, Hash, PartialEq, Eq)]
    struct Flush;
    let called = Arc::new(AtomicBool::new(false));
    let check = called.clone();
    let mut schedule = schedule();
    schedule.configure_sets(Flush.run_if(move || {
        check.store(true, Ordering::Relaxed);
        true
    }));
    schedule.add_systems(
        (ApplyDeferred.in_set(Flush), move || {
            assert!(called.load(Ordering::Relaxed));
        })
            .chain(),
    );
    schedule.run(&mut World::new());
}

#[test]
fn deferred_work_survives_a_run_without_final_apply() {
    let mut schedule = schedule();
    schedule.set_apply_final_deferred(false);
    schedule.add_systems(
        (ApplyDeferred, |mut commands: Commands| {
            commands.insert_resource(Applied);
        })
            .chain(),
    );
    let mut world = World::new();
    schedule.run(&mut world);
    assert!(!world.contains_resource::<Applied>());
    schedule.run(&mut world);
    assert!(world.contains_resource::<Applied>());
}

#[test]
#[ignore = "release benchmark"]
fn empty_commands_timing() {
    fn work(duration: Duration) {
        let now = Instant::now();
        while now.elapsed() < duration {
            std::hint::spin_loop();
        }
    }
    fn long() {
        work(Duration::from_millis(2));
    }
    fn short(_: Commands) {
        work(Duration::from_micros(100));
    }
    for run in 0..5 {
        for insert in [true, false] {
            let mut schedule = schedule();
            let mut world = World::new();
            schedule.set_build_settings(ScheduleBuildSettings {
                auto_insert_apply_deferred: insert,
                ..Default::default()
            });
            schedule.add_systems((long, long, long));
            schedule.add_systems((short, short, short, short, short, short).chain());
            for _ in 0..20 {
                schedule.run(&mut world);
            }
            let mut samples: Vec<_> = (0..300)
                .map(|_| {
                    let start = Instant::now();
                    schedule.run(&mut world);
                    start.elapsed().as_nanos()
                })
                .collect();
            samples.sort_unstable();
            writeln!(
                std::io::stdout(),
                "run={run} auto={insert} median_ns={}",
                samples[150]
            )
            .unwrap();
        }
    }
}
