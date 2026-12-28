use alloc::{boxed::Box, vec::Vec};
use bevy_platform::cell::SyncUnsafeCell;
use bevy_platform::sync::Arc;
use bevy_tasks::{ComputeTaskPool, Scope, TaskPool, ThreadExecutor};
use concurrent_queue::ConcurrentQueue;
use core::{any::Any, panic::AssertUnwindSafe};
use fixedbitset::FixedBitSet;
use std::sync::{Mutex, MutexGuard};

#[cfg(feature = "trace")]
use tracing::{info_span, Span};

use crate::{
    error::{BevyError, ErrorContext, ErrorHandler, Result},
    prelude::Resource,
    schedule::{
        is_apply_deferred, ConditionWithAccess, SystemExecutor, SystemSchedule, SystemWithAccess,
    },
    system::{BoxedSystem, RunSystemError, ScheduleSystem},
    world::{unsafe_world_cell::UnsafeWorldCell, World},
};
#[cfg(feature = "hotpatching")]
use crate::{prelude::DetectChanges, HotPatchChanges};

use super::__rust_begin_short_backtrace;

/// Borrowed data used by the [`MultiThreadedExecutor`].
struct Environment<'env, 'sys> {
    executor: &'env MultiThreadedExecutor,
    systems: &'sys [SyncUnsafeCell<SystemWithAccess>],
    conditions: SyncUnsafeCell<Conditions<'sys>>,
    world_cell: UnsafeWorldCell<'env>,
}

struct Conditions<'a> {
    system_conditions: &'a mut [Vec<ConditionWithAccess>],
    set_conditions: &'a mut [Vec<ConditionWithAccess>],
    sets_with_conditions_of_systems: &'a [FixedBitSet],
    systems_in_sets_with_conditions: &'a [FixedBitSet],
}

impl<'env, 'sys> Environment<'env, 'sys> {
    fn new(
        executor: &'env MultiThreadedExecutor,
        schedule: &'sys mut SystemSchedule,
        world: &'env mut World,
    ) -> Self {
        Environment {
            executor,
            systems: SyncUnsafeCell::from_mut(schedule.systems.as_mut_slice()).as_slice_of_cells(),
            conditions: SyncUnsafeCell::new(Conditions {
                system_conditions: &mut schedule.system_conditions,
                set_conditions: &mut schedule.set_conditions,
                sets_with_conditions_of_systems: &schedule.sets_with_conditions_of_systems,
                systems_in_sets_with_conditions: &schedule.systems_in_sets_with_conditions,
            }),
            world_cell: world.as_unsafe_world_cell(),
        }
    }
}

/// Per-system data used by the [`MultiThreadedExecutor`].
// Copied here because it can't be read from the system when it's running.
struct SystemTaskMetadata {
    /// The set of systems whose `component_access_set()` conflicts with this one.
    conflicting_systems: FixedBitSet,
    /// The set of systems whose `component_access_set()` conflicts with this system's conditions.
    /// Note that this is separate from `conflicting_systems` to handle the case where
    /// a system is skipped by an earlier system set condition or system stepping,
    /// and needs access to run its conditions but not for itself.
    condition_conflicting_systems: FixedBitSet,
    /// Indices of the systems that directly depend on the system.
    dependents: Vec<usize>,
    /// Is `true` if the system does not access `!Send` data.
    is_send: bool,
    /// Is `true` if the system is exclusive.
    is_exclusive: bool,
    /// Whether the system can produce deferred work.
    has_deferred: bool,
    /// An `ApplyDeferred` node with no system or set conditions to evaluate.
    unconditional_apply_deferred: bool,
}

/// The result of running a system that is sent across a channel.
struct SystemResult {
    system_index: usize,
    /// Whether this completed run still needs its buffers applied.
    pending_deferred: bool,
}

/// Runs the schedule using a thread pool. Non-conflicting systems can run in parallel.
pub struct MultiThreadedExecutor {
    /// The running state, protected by a mutex so that a reference to the executor can be shared across tasks.
    state: Mutex<ExecutorState>,
    /// Queue of system completion events.
    system_completion: ConcurrentQueue<SystemResult>,
    /// Setting when true applies deferred system buffers after all systems have run
    apply_final_deferred: bool,
    /// When set, tells the executor that a thread has panicked.
    panic_payload: Mutex<Option<Box<dyn Any + Send>>>,
    starting_systems: FixedBitSet,
    /// Cached tracing span
    #[cfg(feature = "trace")]
    executor_span: Span,
}

/// The state of the executor while running.
pub struct ExecutorState {
    /// Metadata for scheduling and running system tasks.
    system_task_metadata: Vec<SystemTaskMetadata>,
    /// The set of systems whose `component_access_set()` conflicts with this system set's conditions.
    set_condition_conflicting_systems: Vec<FixedBitSet>,
    /// Returns `true` if a system with non-`Send` access is running.
    local_thread_running: bool,
    /// Returns `true` if an exclusive system is running.
    exclusive_running: bool,
    /// The number of systems that are running.
    num_running_systems: usize,
    /// The number of dependencies each system has that have not been satisfied. A dependency
    /// is satisfied when the predecessor completes.
    num_dependencies_remaining: Vec<usize>,
    /// System sets whose conditions have been evaluated.
    evaluated_sets: FixedBitSet,
    /// Systems that have no remaining dependencies and are waiting to run.
    ready_systems: FixedBitSet,
    /// copy of `ready_systems`
    ready_systems_copy: FixedBitSet,
    /// Systems that are running.
    running_systems: FixedBitSet,
    /// Systems that got skipped.
    skipped_systems: FixedBitSet,
    /// Systems whose conditions have been evaluated and were run or skipped.
    completed_systems: FixedBitSet,
    /// Completed systems with pending buffers. Retained between runs when
    /// final application is disabled.
    unapplied_systems: FixedBitSet,
    /// Completed deferred systems in application order. Even an empty
    /// command queue may have to flush work queued by an earlier buffer
    /// at the same sync point.
    deferred_systems: FixedBitSet,
    /// An empty local command queue can still flush commands left in the
    /// world by a previous sync point. Only inspect it while no systems run.
    world_has_commands: bool,
}

/// References to data required by the executor.
/// This is copied to each system task so that can invoke the executor when they complete.
// These all need to outlive 'scope in order to be sent to new tasks,
// and keeping them all in a struct means we can use lifetime elision.
#[derive(Copy, Clone)]
struct Context<'scope, 'env, 'sys> {
    environment: &'env Environment<'env, 'sys>,
    scope: &'scope Scope<'scope, 'env, ()>,
    error_handler: ErrorHandler,
}

impl Default for MultiThreadedExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemExecutor for MultiThreadedExecutor {
    fn init(&mut self, schedule: &SystemSchedule) {
        let state = self.state.get_mut().unwrap();
        // pre-allocate space
        let sys_count = schedule.system_ids.len();
        let set_count = schedule.set_ids.len();

        self.system_completion = ConcurrentQueue::bounded(sys_count.max(1));
        self.starting_systems = FixedBitSet::with_capacity(sys_count);
        state.evaluated_sets = FixedBitSet::with_capacity(set_count);
        state.ready_systems = FixedBitSet::with_capacity(sys_count);
        state.ready_systems_copy = FixedBitSet::with_capacity(sys_count);
        state.running_systems = FixedBitSet::with_capacity(sys_count);
        state.completed_systems = FixedBitSet::with_capacity(sys_count);
        state.skipped_systems = FixedBitSet::with_capacity(sys_count);
        state.unapplied_systems = FixedBitSet::with_capacity(sys_count);
        state.deferred_systems = FixedBitSet::with_capacity(sys_count);

        state.system_task_metadata = Vec::with_capacity(sys_count);
        for index in 0..sys_count {
            state.system_task_metadata.push(SystemTaskMetadata {
                conflicting_systems: FixedBitSet::with_capacity(sys_count),
                condition_conflicting_systems: FixedBitSet::with_capacity(sys_count),
                dependents: schedule.system_dependents[index].clone(),
                is_send: schedule.systems[index].system.is_send(),
                is_exclusive: schedule.systems[index].access.is_exclusive(),
                has_deferred: schedule.systems[index].system.has_deferred(),
                unconditional_apply_deferred: is_apply_deferred(&*schedule.systems[index].system)
                    && schedule.system_conditions[index].is_empty()
                    && schedule.sets_with_conditions_of_systems[index].is_clear(),
            });
            // A system with no dependencies is a starting system.
            if schedule.system_dependencies[index] == 0 {
                self.starting_systems.insert(index);
            }
        }

        {
            #[cfg(feature = "trace")]
            let _span = info_span!("calculate conflicting systems").entered();
            for index1 in 0..sys_count {
                let system1 = &schedule.systems[index1];
                for index2 in 0..index1 {
                    let system2 = &schedule.systems[index2];
                    if !system2.access.is_compatible(&system1.access) {
                        state.system_task_metadata[index1]
                            .conflicting_systems
                            .insert(index2);
                        state.system_task_metadata[index2]
                            .conflicting_systems
                            .insert(index1);
                    }
                }

                for index2 in 0..sys_count {
                    let system2 = &schedule.systems[index2];
                    if schedule.system_conditions[index1]
                        .iter()
                        .any(|condition| !system2.access.is_compatible(&condition.access))
                    {
                        state.system_task_metadata[index1]
                            .condition_conflicting_systems
                            .insert(index2);
                    }
                }
            }

            state.set_condition_conflicting_systems.clear();
            state.set_condition_conflicting_systems.reserve(set_count);
            for set_idx in 0..set_count {
                let mut conflicting_systems = FixedBitSet::with_capacity(sys_count);
                for sys_index in 0..sys_count {
                    let system = &schedule.systems[sys_index];
                    if schedule.set_conditions[set_idx]
                        .iter()
                        .any(|condition| !system.access.is_compatible(&condition.access))
                    {
                        conflicting_systems.insert(sys_index);
                    }
                }
                state
                    .set_condition_conflicting_systems
                    .push(conflicting_systems);
            }
        }

        state.num_dependencies_remaining = Vec::with_capacity(sys_count);
    }

    fn run(
        &mut self,
        schedule: &mut SystemSchedule,
        world: &mut World,
        _skip_systems: Option<&FixedBitSet>,
        error_handler: ErrorHandler,
    ) {
        let state = self.state.get_mut().unwrap();
        // reset counts
        if schedule.systems.is_empty() {
            return;
        }
        state.num_running_systems = 0;
        state
            .num_dependencies_remaining
            .clone_from(&schedule.system_dependencies);
        state.ready_systems.clone_from(&self.starting_systems);

        // If stepping is enabled, make sure we skip those systems that should
        // not be run.
        #[cfg(feature = "bevy_debug_stepping")]
        if let Some(skipped_systems) = _skip_systems {
            debug_assert_eq!(skipped_systems.len(), state.completed_systems.len());
            // mark skipped systems as completed
            state.completed_systems |= skipped_systems;

            // signal the dependencies for each of the skipped systems, as
            // though they had run
            for system_index in skipped_systems.ones() {
                state.signal_dependents(system_index);
                state.ready_systems.remove(system_index);
            }
        }

        let thread_executor = world
            .get_resource::<MainThreadExecutor>()
            .map(|e| e.0.clone());
        let thread_executor = thread_executor.as_deref();

        let environment = &Environment::new(self, schedule, world);

        ComputeTaskPool::get_or_init(TaskPool::default).scope_with_executor(
            false,
            thread_executor,
            |scope| {
                let context = Context {
                    environment,
                    scope,
                    error_handler,
                };

                // The first tick won't need to process finished systems, but we still need to run the loop in
                // tick_executor() in case a system completes while the first tick still holds the mutex.
                context.tick_executor();
            },
        );

        // End the borrows of self and world in environment by copying out the reference to systems.
        let systems = environment.systems;

        let state = self.state.get_mut().unwrap();
        if self.apply_final_deferred {
            // Do one final apply buffers after all systems have completed
            // Commands should be applied while on the scope's thread, not the executor's thread
            let res = apply_deferred(
                &state.unapplied_systems,
                &state.deferred_systems,
                systems,
                world,
                error_handler,
            );
            if let Err(payload) = res {
                let panic_payload = self.panic_payload.get_mut().unwrap();
                *panic_payload = Some(payload);
            }
            state.unapplied_systems.clear();
            state.deferred_systems.clear();
        }

        // check to see if there was a panic
        let payload = self.panic_payload.get_mut().unwrap();
        if let Some(payload) = payload.take() {
            std::panic::resume_unwind(payload);
        }

        debug_assert!(state.ready_systems.is_clear());
        debug_assert!(state.running_systems.is_clear());
        state.evaluated_sets.clear();
        state.skipped_systems.clear();
        state.completed_systems.clear();
    }

    fn set_apply_final_deferred(&mut self, value: bool) {
        self.apply_final_deferred = value;
    }
}

impl<'scope, 'env: 'scope, 'sys> Context<'scope, 'env, 'sys> {
    fn system_completed(
        &self,
        system_index: usize,
        res: Result<(), Box<dyn Any + Send>>,
        pending_deferred: bool,
    ) {
        // tell the executor that the system finished
        self.environment
            .executor
            .system_completion
            .push(SystemResult {
                system_index,
                pending_deferred,
            })
            .unwrap_or_else(|error| unreachable!("{}", error));
        if let Err(payload) = res {
            // set the payload to propagate the error
            let mut panic_payload = self.environment.executor.panic_payload.lock().unwrap();
            *panic_payload = Some(payload);
        }
        self.tick_executor();
    }

    #[expect(
        clippy::mut_from_ref,
        reason = "Field is only accessed here and is guarded by lock with a documented safety comment"
    )]
    fn try_lock<'a>(&'a self) -> Option<(&'a mut Conditions<'sys>, MutexGuard<'a, ExecutorState>)> {
        let guard = self.environment.executor.state.try_lock().ok()?;
        // SAFETY: This is an exclusive access as no other location fetches conditions mutably, and
        // is synchronized by the lock on the executor state.
        let conditions = unsafe { &mut *self.environment.conditions.get() };
        Some((conditions, guard))
    }

    fn tick_executor(&self) {
        // Ensure that the executor handles any events pushed to the system_completion queue by this thread.
        // If this thread acquires the lock, the executor runs after the push() and they are processed.
        // If this thread does not acquire the lock, then the is_empty() check on the other thread runs
        // after the lock is released, which is after try_lock() failed, which is after the push()
        // on this thread, so the is_empty() check will see the new events and loop.
        loop {
            let Some((conditions, mut guard)) = self.try_lock() else {
                return;
            };
            guard.tick(self, conditions);
            // Make sure we drop the guard before checking system_completion.is_empty(), or we could lose events.
            drop(guard);
            if self.environment.executor.system_completion.is_empty() {
                return;
            }
        }
    }
}

impl MultiThreadedExecutor {
    /// Creates a new `multi_threaded` executor for use with a [`Schedule`].
    ///
    /// [`Schedule`]: crate::schedule::Schedule
    pub fn new() -> Self {
        Self {
            state: Mutex::new(ExecutorState::new()),
            system_completion: ConcurrentQueue::unbounded(),
            starting_systems: FixedBitSet::new(),
            apply_final_deferred: true,
            panic_payload: Mutex::new(None),
            #[cfg(feature = "trace")]
            executor_span: info_span!("multithreaded executor"),
        }
    }
}

impl ExecutorState {
    fn new() -> Self {
        Self {
            system_task_metadata: Vec::new(),
            set_condition_conflicting_systems: Vec::new(),
            num_running_systems: 0,
            num_dependencies_remaining: Vec::new(),
            local_thread_running: false,
            exclusive_running: false,
            evaluated_sets: FixedBitSet::new(),
            ready_systems: FixedBitSet::new(),
            ready_systems_copy: FixedBitSet::new(),
            running_systems: FixedBitSet::new(),
            skipped_systems: FixedBitSet::new(),
            completed_systems: FixedBitSet::new(),
            unapplied_systems: FixedBitSet::new(),
            deferred_systems: FixedBitSet::new(),
            world_has_commands: false,
        }
    }

    fn tick(&mut self, context: &Context, conditions: &mut Conditions) {
        #[cfg(feature = "trace")]
        let _span = context.environment.executor.executor_span.enter();

        for result in context.environment.executor.system_completion.try_iter() {
            self.finish_system_and_handle_dependents(result);
        }

        // SAFETY:
        // - `finish_system_and_handle_dependents` has updated the currently running systems.
        // - `rebuild_active_access` locks access for all currently running systems.
        unsafe {
            self.spawn_system_tasks(context, conditions);
        }
    }

    /// # Safety
    /// - Caller must ensure that `self.ready_systems` does not contain any systems that
    ///   have been mutably borrowed (such as the systems currently running).
    /// - `world_cell` must have permission to access all world data (not counting
    ///   any world data that is claimed by systems currently running on this executor).
    unsafe fn spawn_system_tasks(&mut self, context: &Context, conditions: &mut Conditions) {
        if self.exclusive_running {
            return;
        }

        if self.num_running_systems == 0 {
            // SAFETY: No system or condition is accessing the world. Any
            // concurrent change after this point is reported by its producer.
            self.world_has_commands =
                !unsafe { context.environment.world_cell.command_queue_is_empty() };
        }

        #[cfg(feature = "hotpatching")]
        #[expect(
            clippy::undocumented_unsafe_blocks,
            reason = "This actually could result in UB if a system tries to mutate
            `HotPatchChanges`. We allow this as the resource only exists with the `hotpatching` feature.
            and `hotpatching` should never be enabled in release."
        )]
        #[cfg(feature = "hotpatching")]
        let hotpatch_tick = unsafe {
            context
                .environment
                .world_cell
                .get_resource_ref::<HotPatchChanges>()
        }
        .map(|r| r.last_changed())
        .unwrap_or_default();

        // can't borrow since loop mutably borrows `self`
        let mut ready_systems = core::mem::take(&mut self.ready_systems_copy);

        // Skipping systems may cause their dependents to become ready immediately.
        // If that happens, we need to run again immediately or we may fail to spawn those dependents.
        let mut check_for_new_ready_systems = true;
        while check_for_new_ready_systems {
            check_for_new_ready_systems = false;

            ready_systems.clone_from(&self.ready_systems);

            for system_index in ready_systems.ones() {
                debug_assert!(!self.running_systems.contains(system_index));
                // SAFETY: Caller assured that these systems are not running.
                // Therefore, no other reference to this system exists and there is no aliasing.
                let system =
                    &mut unsafe { &mut *context.environment.systems[system_index].get() }.system;

                #[cfg(feature = "hotpatching")]
                if hotpatch_tick.is_newer_than(
                    system.get_last_run(),
                    context.environment.world_cell.change_tick(),
                ) {
                    system.refresh_hotpatch();
                }

                // Each predecessor has published its result before making
                // this node ready. Unrelated, still-running systems retain
                // their buffers until their own completion.
                if self.system_task_metadata[system_index].unconditional_apply_deferred
                    && self.unapplied_systems.is_clear()
                {
                    self.deferred_systems.clear();
                    self.ready_systems.remove(system_index);
                    self.skip_system_and_signal_dependents(system_index);
                    check_for_new_ready_systems = true;
                    continue;
                }

                if !self.can_run(system_index, conditions) {
                    // NOTE: exclusive systems with ambiguities are susceptible to
                    // being significantly displaced here (compared to single-threaded order)
                    // if systems after them in topological order can run
                    // if that becomes an issue, `break;` if exclusive system
                    continue;
                }

                self.ready_systems.remove(system_index);

                // SAFETY: `can_run` returned true, which means that:
                // - There can be no systems running whose accesses would conflict with any conditions.
                if unsafe {
                    !self.should_run(
                        system_index,
                        system,
                        conditions,
                        context.environment.world_cell,
                        context.error_handler,
                    )
                } {
                    self.skip_system_and_signal_dependents(system_index);
                    // signal_dependents may have set more systems to ready.
                    check_for_new_ready_systems = true;
                    continue;
                }

                self.running_systems.insert(system_index);
                self.num_running_systems += 1;

                if self.system_task_metadata[system_index].is_exclusive {
                    // SAFETY: `can_run` returned true for this system,
                    // which means no systems are currently borrowed.
                    unsafe {
                        self.spawn_exclusive_system_task(context, system_index);
                    }
                    check_for_new_ready_systems = false;
                    break;
                }

                // SAFETY:
                // - Caller ensured no other reference to this system exists.
                // - `system_task_metadata[system_index].is_exclusive` is `false`,
                //   so `System::is_exclusive` returned `false` when we called it.
                // - `can_run` returned true, so no systems with conflicting world access are running.
                unsafe {
                    self.spawn_system_task(context, system_index);
                }
            }
        }

        // give back
        self.ready_systems_copy = ready_systems;
    }

    fn can_run(&mut self, system_index: usize, conditions: &mut Conditions) -> bool {
        let system_meta = &self.system_task_metadata[system_index];
        if system_meta.is_exclusive && self.num_running_systems > 0 {
            return false;
        }

        if !system_meta.is_send && self.local_thread_running {
            return false;
        }

        // TODO: an earlier out if world's archetypes did not change
        for set_idx in conditions.sets_with_conditions_of_systems[system_index]
            .difference(&self.evaluated_sets)
        {
            if !self.set_condition_conflicting_systems[set_idx].is_disjoint(&self.running_systems) {
                return false;
            }
        }

        if !system_meta
            .condition_conflicting_systems
            .is_disjoint(&self.running_systems)
        {
            return false;
        }

        if !self.skipped_systems.contains(system_index)
            && !system_meta
                .conflicting_systems
                .is_disjoint(&self.running_systems)
        {
            return false;
        }

        true
    }

    /// # Safety
    /// * `world` must have permission to read any world data required by
    ///   the system's conditions: this includes conditions for the system
    ///   itself, and conditions for any of the system's sets.
    unsafe fn should_run(
        &mut self,
        system_index: usize,
        system: &mut ScheduleSystem,
        conditions: &mut Conditions,
        world: UnsafeWorldCell,
        error_handler: ErrorHandler,
    ) -> bool {
        let mut should_run = !self.skipped_systems.contains(system_index);

        for set_idx in conditions.sets_with_conditions_of_systems[system_index].ones() {
            if self.evaluated_sets.contains(set_idx) {
                continue;
            }

            // Evaluate the system set's conditions.
            // SAFETY:
            // - The caller ensures that `world` has permission to read any data
            //   required by the conditions.
            let set_conditions_met = unsafe {
                evaluate_and_fold_conditions(
                    &mut conditions.set_conditions[set_idx],
                    world,
                    error_handler,
                    system,
                    true,
                )
            };

            if !set_conditions_met {
                self.skipped_systems
                    .union_with(&conditions.systems_in_sets_with_conditions[set_idx]);
            }

            should_run &= set_conditions_met;
            self.evaluated_sets.insert(set_idx);
        }

        // Evaluate the system's conditions.
        // SAFETY:
        // - The caller ensures that `world` has permission to read any data
        //   required by the conditions.
        let system_conditions_met = unsafe {
            evaluate_and_fold_conditions(
                &mut conditions.system_conditions[system_index],
                world,
                error_handler,
                system,
                false,
            )
        };

        if !system_conditions_met {
            self.skipped_systems.insert(system_index);
        }

        should_run &= system_conditions_met;

        should_run
    }

    /// # Safety
    /// - Caller must not alias systems that are running.
    /// - `is_exclusive` must have returned `false` for the specified system.
    /// - `world` must have permission to access the world data
    ///   used by the specified system.
    unsafe fn spawn_system_task(&mut self, context: &Context, system_index: usize) {
        let system = &context.environment.systems[system_index];
        // Move the full context object into the new future.
        let context = *context;

        let system_meta = &self.system_task_metadata[system_index];
        let has_deferred = system_meta.has_deferred;
        let world_has_commands = self.world_has_commands;

        let task = async move {
            // On error or panic the system can have queued work before failing.
            let mut pending = has_deferred;
            let res = handle_errors(
                |system| {
                    // SAFETY:
                    // - The caller ensures that we have permission to
                    // access the world data used by the system.
                    // - `is_exclusive` returned false
                    unsafe {
                        __rust_begin_short_backtrace::run_unsafe(
                            system,
                            context.environment.world_cell,
                        )?;
                    }
                    if has_deferred {
                        pending = system.has_pending_deferred(world_has_commands);
                    }
                    Ok(())
                },
                // SAFETY: this system is not running, no other reference exists
                unsafe { &mut (*system.get()).system },
                context.error_handler,
                "System panicked",
            );
            context.system_completed(system_index, res, pending);
        };

        if system_meta.is_send {
            context.scope.spawn(task);
        } else {
            self.local_thread_running = true;
            context.scope.spawn_on_external(task);
        }
    }

    /// # Safety
    /// Caller must ensure no systems are currently borrowed.
    unsafe fn spawn_exclusive_system_task(&mut self, context: &Context, system_index: usize) {
        let system = &context.environment.systems[system_index];
        // Move the full context object into the new future.
        let context = *context;

        // SAFETY: this system is not running, no other reference exists
        if is_apply_deferred(unsafe { &*(*system.get()).system }) {
            // TODO: avoid allocation
            let unapplied_systems = self.unapplied_systems.clone();
            let deferred_systems = self.deferred_systems.clone();
            self.unapplied_systems.clear();
            self.deferred_systems.clear();
            let task = async move {
                // SAFETY: `can_run` returned true for this system, which means
                // that no other systems currently have access to the world.
                let world = unsafe { context.environment.world_cell.world_mut() };
                let res = apply_deferred(
                    &unapplied_systems,
                    &deferred_systems,
                    context.environment.systems,
                    world,
                    context.error_handler,
                );
                context.system_completed(system_index, res, false);
            };

            context.scope.spawn_on_scope(task);
        } else {
            let mut pending = self.system_task_metadata[system_index].has_deferred;
            let task = async move {
                // SAFETY: `can_run` returned true for this system, which means
                // that no other systems currently have access to the world.
                let world = unsafe { context.environment.world_cell.world_mut() };
                let res = handle_errors(
                    |system| {
                        // Exclusive systems apply their buffers inside `run`.
                        __rust_begin_short_backtrace::run(system, world)?;
                        pending = false;
                        Ok(())
                    },
                    // SAFETY: this system is not running, no other reference exists
                    unsafe { &mut (*system.get()).system },
                    context.error_handler,
                    "Exclusive system panicked",
                );
                context.system_completed(system_index, res, pending);
            };

            context.scope.spawn_on_scope(task);
        }

        self.exclusive_running = true;
        self.local_thread_running = true;
    }

    fn finish_system_and_handle_dependents(&mut self, result: SystemResult) {
        let SystemResult {
            system_index,
            pending_deferred,
        } = result;

        if self.system_task_metadata[system_index].is_exclusive {
            self.exclusive_running = false;
        }

        if self.system_task_metadata[system_index].is_exclusive
            || !self.system_task_metadata[system_index].is_send
        {
            self.local_thread_running = false;
        }

        debug_assert!(self.num_running_systems >= 1);
        self.num_running_systems -= 1;
        self.running_systems.remove(system_index);
        self.completed_systems.insert(system_index);
        if pending_deferred {
            self.unapplied_systems.insert(system_index);
        }
        if self.system_task_metadata[system_index].has_deferred {
            self.deferred_systems.insert(system_index);
        }

        self.signal_dependents(system_index);
    }

    fn skip_system_and_signal_dependents(&mut self, system_index: usize) {
        self.completed_systems.insert(system_index);
        self.signal_dependents(system_index);
    }

    /// Called when `system_index` completes, satisfying one dependency for each of its
    /// dependents and marking any that become ready to run.
    fn signal_dependents(&mut self, system_index: usize) {
        for &dep_idx in &self.system_task_metadata[system_index].dependents {
            let remaining = &mut self.num_dependencies_remaining[dep_idx];
            debug_assert!(*remaining >= 1);
            *remaining -= 1;
            if *remaining == 0 && !self.completed_systems.contains(dep_idx) {
                self.ready_systems.insert(dep_idx);
            }
        }
    }
}

fn apply_deferred(
    unapplied_systems: &FixedBitSet,
    deferred_systems: &FixedBitSet,
    systems: &[SyncUnsafeCell<SystemWithAccess>],
    world: &mut World,
    error_handler: ErrorHandler,
) -> Result<(), Box<dyn Any + Send>> {
    #[cfg(feature = "trace")]
    let _span = info_span!("apply_deferred").entered();

    if unapplied_systems.is_clear() {
        return Ok(());
    }

    for system_index in deferred_systems.ones() {
        let pending = unapplied_systems.contains(system_index);
        if !pending && world.command_queue_is_empty() {
            continue;
        }

        // SAFETY: none of these systems are running, no other references exist
        let system = &mut unsafe { &mut *systems[system_index].get() }.system;
        handle_errors(
            |system| {
                // A preceding buffer can add world commands during this very
                // pass. Recheck only at the original position of a later buffer.
                if pending || system.has_pending_deferred(true) {
                    system.apply_deferred(world);
                }
                Ok(())
            },
            system,
            error_handler,
            "Encountered a panic while applying system buffers",
        )?;
    }
    Ok(())
}

/// # Safety
/// - `world` must have permission to read any world data
///   required by `conditions`.
unsafe fn evaluate_and_fold_conditions(
    conditions: &mut [ConditionWithAccess],
    world: UnsafeWorldCell,
    error_handler: ErrorHandler,
    for_system: &ScheduleSystem,
    on_set: bool,
) -> bool {
    #[expect(
        clippy::unnecessary_fold,
        reason = "Short-circuiting here would prevent conditions from mutating their own state as needed."
    )]
    conditions
        .iter_mut()
        .map(|ConditionWithAccess { condition, .. }| {
            let potential_unwind = std::panic::catch_unwind(AssertUnwindSafe(||
                // SAFETY:
                // - The caller ensures that `world` has permission to read any data
                //   required by the condition.
                unsafe {__rust_begin_short_backtrace::readonly_run_unsafe(&mut **condition, world)}
            ));
            match potential_unwind {
                // Let the error handler handle the panic
                Err(payload) => {
                    __rust_begin_short_backtrace::error_handler(
                        error_handler,
                        BevyError::panic(
                            "Encountered panic",
                            payload,
                        ),
                        ErrorContext::RunCondition {
                            name: condition.name(),
                            last_run: condition.get_last_run(),
                            system: for_system.name(),
                            on_set,
                        },
                    ); false},
                // Condition returned an error, let the error handler handle it
                Ok(Err(RunSystemError::Failed(err))) => {
                    __rust_begin_short_backtrace::error_handler(
                        error_handler,
                        err,
                        ErrorContext::RunCondition {
                            name: condition.name(),
                            last_run: condition.get_last_run(),
                            system: for_system.name(),
                            on_set,
                        },
                    ); false
                },
                Ok(Err(RunSystemError::Skipped(_))) => false,
                Ok(Ok(result)) => result,
            }
        })
        .fold(true, |acc, res| acc && res)
}

/// Handle a potential panic or failed system by invoking the error handler
/// and/or returning a panic payload with which to resume unwinding.
fn handle_errors(
    f: impl FnOnce(&mut BoxedSystem) -> Result<(), RunSystemError>,
    system: &mut BoxedSystem,
    error_handler: ErrorHandler,
    error_message: &str,
) -> Result<(), Box<dyn Any + Send>> {
    let potential_unwind = std::panic::catch_unwind(AssertUnwindSafe(|| f(system)));
    match potential_unwind {
        // Let the error handler handle the panic, passing on any panic it throws
        Err(payload) => std::panic::catch_unwind(AssertUnwindSafe(|| {
            __rust_begin_short_backtrace::error_handler(
                error_handler,
                BevyError::panic(error_message, payload),
                ErrorContext::System {
                    name: system.name(),
                    last_run: system.get_last_run(),
                },
            );
        })),
        // System returned an error, let the error handler handle it, passing on any panic it throws
        Ok(Err(RunSystemError::Failed(err))) => std::panic::catch_unwind(AssertUnwindSafe(|| {
            __rust_begin_short_backtrace::error_handler(
                error_handler,
                err,
                ErrorContext::System {
                    name: system.name(),
                    last_run: system.get_last_run(),
                },
            );
        })),
        // Success (or skipped system)
        _ => Ok(()),
    }
}

/// New-typed [`ThreadExecutor`] [`Resource`] that is used to run systems on the main thread
#[derive(Resource, Clone)]
pub struct MainThreadExecutor(pub Arc<ThreadExecutor<'static>>);

impl Default for MainThreadExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl MainThreadExecutor {
    /// Creates a new executor that can be used to run systems on the main thread.
    pub fn new() -> Self {
        MainThreadExecutor(TaskPool::get_thread_executor())
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use core::{
        panic::AssertUnwindSafe,
        sync::atomic::{AtomicBool, Ordering::Relaxed},
    };
    use std::panic::catch_unwind;

    use crate::{
        change_detection::Tick,
        error::{BevyError, ErrorContext, FallbackErrorHandler},
        prelude::Resource,
        schedule::{IntoScheduleConfigs, MultiThreadedExecutor, Schedule},
        system::{
            Commands, NonSendMut, SystemAccess, SystemMeta, SystemParam, SystemParamAccessConflict,
            SystemParamValidationError,
        },
        world::{unsafe_world_cell::UnsafeWorldCell, World},
    };

    #[derive(Resource)]
    struct R;

    #[test]
    fn a_manual_system_can_skip_empty_applies() {
        use crate::{
            change_detection::CheckChangeTicks,
            system::{RunSystemError, System, SystemStateFlags},
            world::DeferredWorld,
        };
        use bevy_utils::prelude::DebugName;

        #[derive(Default)]
        struct Manual {
            ran: bool,
            pending: bool,
        }

        impl System for Manual {
            type In = ();
            type Out = ();

            fn name(&self) -> DebugName {
                DebugName::type_name::<Self>()
            }

            fn flags(&self) -> SystemStateFlags {
                SystemStateFlags::DEFERRED
            }

            fn initialize(&mut self, _: &mut World) -> SystemAccess {
                SystemAccess::None
            }

            unsafe fn run_unsafe(
                &mut self,
                _: (),
                _: UnsafeWorldCell,
            ) -> Result<(), RunSystemError> {
                self.pending = self.ran;
                self.ran = true;
                Ok(())
            }

            fn has_pending_deferred(&mut self, _: bool) -> bool {
                self.pending
            }

            fn apply_deferred(&mut self, world: &mut World) {
                assert!(core::mem::take(&mut self.pending));
                world.insert_resource(R);
            }

            fn queue_deferred(&mut self, mut world: DeferredWorld) {
                if core::mem::take(&mut self.pending) {
                    world.commands().insert_resource(R);
                }
            }

            fn refresh_hotpatch(&mut self) {}
            fn check_change_tick(&mut self, _: CheckChangeTicks) {}
            fn get_last_run(&self) -> Tick {
                Tick::new(0)
            }
            fn set_last_run(&mut self, _: Tick) {}
        }

        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.set_executor(MultiThreadedExecutor::new());
        #[derive(Resource)]
        struct External;
        schedule.add_systems((Manual::default(), |_: Commands| {}));
        schedule.initialize(&mut world).unwrap();
        world.commands().insert_resource(External);
        schedule.run(&mut world);
        assert!(!world.contains_resource::<R>());
        assert!(world.contains_resource::<External>());
        schedule.run(&mut world);
        assert!(world.contains_resource::<R>());
    }

    #[test]
    fn manual_parameter_is_checked_inside_wrappers() {
        use crate::system::{Local, ParamSet, Res};

        struct Flag<'s>(&'s mut bool);

        // SAFETY: Only accesses its own state. The world is touched only during application.
        unsafe impl SystemParam for Flag<'_> {
            type State = bool;
            type Item<'w, 's> = Flag<'s>;

            fn init_state(_: &mut World) -> bool {
                false
            }

            fn init_access(
                _: &bool,
                meta: &mut SystemMeta,
                _: &mut SystemAccess,
            ) -> Result<(), SystemParamAccessConflict> {
                meta.set_has_deferred();
                Ok(())
            }

            unsafe fn get_param<'w, 's>(
                state: &'s mut bool,
                _: &SystemMeta,
                _: UnsafeWorldCell<'w>,
                _: Tick,
            ) -> Result<Flag<'s>, SystemParamValidationError> {
                Ok(Flag(state))
            }

            fn has_pending_deferred(state: &mut bool, _: bool) -> bool {
                *state
            }

            fn apply(state: &mut bool, _: &SystemMeta, world: &mut World) {
                assert!(core::mem::take(state));
                world.insert_resource(R);
            }
        }

        #[derive(SystemParam)]
        struct Wrapped<'w, 's> {
            flags: ParamSet<'w, 's, (Option<Flag<'s>>,)>,
        }

        let mut schedule = Schedule::default();
        schedule.set_executor(MultiThreadedExecutor::new());
        schedule.add_systems(
            (
                |mut params: Wrapped, mut ran: Local<bool>| {
                    *params.flags.p0().unwrap().0 = *ran;
                    *ran = true;
                },
                |applied: Option<Res<R>>, mut ran: Local<bool>| {
                    assert_eq!(applied.is_some(), *ran);
                    *ran = true;
                },
            )
                .chain(),
        );
        let mut world = World::new();
        schedule.run(&mut world);
        schedule.run(&mut world);
    }

    #[test]
    fn a_pipe_ignores_the_default_check_of_a_non_deferred_parameter() {
        use crate::system::{In, IntoSystem, System};

        let mut world = World::new();
        // This manual parameter uses the conservative default but does
        // not register any deferred work in its inner system.
        let mut pipe = IntoSystem::into_system(
            (|_: Commands| true).pipe(|_: In<bool>, _: ExclusiveMarker| {}),
        );
        pipe.initialize(&mut world);
        pipe.run_without_applying_deferred((), &mut world).unwrap();
        assert!(pipe.has_deferred());
        assert!(!pipe.has_pending_deferred(false));
    }

    struct ExclusiveMarker;

    // SAFETY: No world data is accessed.
    unsafe impl SystemParam for ExclusiveMarker {
        type State = ();
        type Item<'world, 'state> = ExclusiveMarker;

        fn init_state(_world: &mut World) -> Self::State {}

        fn init_access(
            _state: &Self::State,
            _system_meta: &mut SystemMeta,
            system_access: &mut SystemAccess,
        ) -> Result<(), SystemParamAccessConflict> {
            system_access
                .try_extend_exclusive()
                .map_err(SystemParamAccessConflict::new::<Self>)
        }

        unsafe fn get_param<'world, 'state>(
            _state: &'state mut Self::State,
            _system_meta: &SystemMeta,
            _world: UnsafeWorldCell<'world>,
            _change_tick: Tick,
        ) -> Result<Self::Item<'world, 'state>, SystemParamValidationError> {
            Ok(ExclusiveMarker)
        }
    }

    #[test]
    fn skipped_systems_notify_dependents() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.set_executor(MultiThreadedExecutor::new());
        schedule.add_systems(
            (
                (|| {}).run_if(|| false),
                // This system depends on a system that is always skipped.
                |mut commands: Commands| {
                    commands.insert_resource(R);
                },
            )
                .chain(),
        );
        schedule.run(&mut world);
        assert!(world.get_resource::<R>().is_some());
    }

    /// Regression test for case where exclusive system left local thread state as not
    /// cleared and prevented subsequent non-send system runs
    #[test]
    fn exclusive_system_reporting_send_releases_the_local_thread() {
        #[derive(Default)]
        struct NonSendMarker(bool);

        let mut world = World::new();
        world.insert_non_send(NonSendMarker::default());

        let mut schedule = Schedule::default();
        schedule.set_executor(MultiThreadedExecutor::new());
        schedule.add_systems(
            (
                |_: ExclusiveMarker| {},
                |mut marker: NonSendMut<NonSendMarker>| {
                    marker.0 = true;
                },
            )
                .chain(),
        );

        schedule.run(&mut world);
        assert!(world.non_send::<NonSendMarker>().0);
    }

    /// Regression test for a weird bug flagged by MIRI in
    /// `spawn_exclusive_system_task`, related to a `&mut World` being captured
    /// inside an `async` block and somehow remaining alive even after its last use.
    #[test]
    fn check_spawn_exclusive_system_task_miri() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.set_executor(MultiThreadedExecutor::new());
        schedule.add_systems(((|_: Commands| {}), |_: Commands| {}).chain());
        schedule.run(&mut world);
    }

    #[test]
    fn panic_to_error() {
        let mut world = World::new();

        let mut schedule_error = Schedule::default();
        schedule_error.set_executor(MultiThreadedExecutor::new());
        schedule_error.add_systems(|| Err(BevyError::ignore("")));

        let mut schedule_panic = Schedule::default();
        schedule_panic.set_executor(MultiThreadedExecutor::new());
        schedule_panic.add_systems(|| {
            panic!("System's panic payload");
        });

        static HANDLER_CALLED: AtomicBool = AtomicBool::new(false);
        fn handle(_: BevyError, ctx: ErrorContext) {
            assert!(matches!(ctx, ErrorContext::System { .. }));
            HANDLER_CALLED.store(true, Relaxed);
        }
        world.insert_resource(FallbackErrorHandler(handle));

        // System error
        schedule_error.run(&mut world);
        assert!(HANDLER_CALLED.load(Relaxed));

        // System panic
        HANDLER_CALLED.store(false, Relaxed);
        schedule_panic.run(&mut world);
        assert!(HANDLER_CALLED.load(Relaxed));

        const PANIC_PAYLOAD: &str = "UwU";
        fn panic(_: BevyError, ctx: ErrorContext) {
            assert!(matches!(ctx, ErrorContext::System { .. }));
            panic!("{}", PANIC_PAYLOAD);
        }
        world.insert_resource(FallbackErrorHandler(panic));

        // System error, handler panic
        let result = catch_unwind(AssertUnwindSafe(|| schedule_error.run(&mut world)));
        let payload = result.unwrap_err();
        assert_eq!(
            payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .unwrap_or_else(|| payload.downcast_ref::<&str>().unwrap()),
            PANIC_PAYLOAD
        );

        // System panic, handler panic
        let result = catch_unwind(AssertUnwindSafe(|| schedule_panic.run(&mut world)));
        let payload = result.unwrap_err();
        assert_eq!(
            payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .unwrap_or_else(|| payload.downcast_ref::<&str>().unwrap()),
            PANIC_PAYLOAD
        );

        static SYSTEM_RAN: AtomicBool = AtomicBool::new(false);
        let system = || {
            SYSTEM_RAN.store(true, Relaxed);
        };
        let mut schedule_condition_error = Schedule::default();
        schedule_condition_error.set_executor(MultiThreadedExecutor::new());
        schedule_condition_error.add_systems(system.run_if(|| Err(BevyError::ignore(""))));

        let mut schedule_condition_panic = Schedule::default();
        schedule_condition_panic.set_executor(MultiThreadedExecutor::new());
        schedule_condition_panic.add_systems(system.run_if(|| {
            panic!("Condition's panic payload");
        }));

        world.insert_resource(FallbackErrorHandler(handle));

        // Condition error
        schedule_error.run(&mut world);
        assert!(HANDLER_CALLED.load(Relaxed));
        assert!(!SYSTEM_RAN.load(Relaxed));

        // Condition panic
        HANDLER_CALLED.store(false, Relaxed);
        schedule_panic.run(&mut world);
        assert!(HANDLER_CALLED.load(Relaxed));
        assert!(!SYSTEM_RAN.load(Relaxed));

        world.insert_resource(FallbackErrorHandler(panic));

        // Condition error, handler panic
        let result = catch_unwind(AssertUnwindSafe(|| schedule_error.run(&mut world)));
        let payload = result.unwrap_err();
        assert_eq!(
            payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .unwrap_or_else(|| payload.downcast_ref::<&str>().unwrap()),
            PANIC_PAYLOAD
        );
        assert!(!SYSTEM_RAN.load(Relaxed));

        // Condition panic, handler panic
        let result = catch_unwind(AssertUnwindSafe(|| schedule_panic.run(&mut world)));
        let payload = result.unwrap_err();
        assert_eq!(
            payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .unwrap_or_else(|| payload.downcast_ref::<&str>().unwrap()),
            PANIC_PAYLOAD
        );
        assert!(!SYSTEM_RAN.load(Relaxed));
    }
}
