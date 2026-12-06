use alloc::{borrow::Cow, boxed::Box, string::String};
use core::any::TypeId;

use bevy_app::App;
use bevy_ecs::{
    event::Event,
    system::{
        BoxedSystem, Commands, IntoSystem, ReadOnlySystem, RegisteredSystemError, SystemId,
        SystemParamValidationError,
    },
    world::World,
};
use bevy_platform::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use log::{debug, warn};
use thiserror::Error;

use crate::{
    registry::Input, ArgumentProblem, Operation, OperationArgs, OperationEntry, OperationInfo,
    OperationResult, OperationUndo, Operations,
};

/// Triggered after an operation ran and the commands it queued were applied. An operation that
/// runs others, directly or through [`Commands`], triggers theirs before its own.
#[derive(Event, Clone, Debug, PartialEq)]
pub struct OperationRan {
    /// The id of the operation that ran.
    pub id: Cow<'static, str>,
    /// The arguments it ran with, after they were checked against its parameters.
    pub args: OperationArgs,
    /// How the run relates to the undo history.
    pub undo: OperationUndo,
    /// What the run returned.
    pub result: OperationResult,
}

/// Why an operation did not run.
#[derive(Error, Debug)]
#[non_exhaustive]
pub enum OperationError {
    /// No operation is registered under this id.
    #[error("no operation is registered with id `{0}`")]
    Unknown(Cow<'static, str>),
    /// An argument does not match the operation's declared parameters.
    #[error("argument `{name}` of operation `{id}` is invalid: {problem}")]
    Argument {
        /// The operation id.
        id: Cow<'static, str>,
        /// The argument name.
        name: Cow<'static, str>,
        /// What is wrong with it.
        problem: ArgumentProblem,
    },
    /// The operation's availability system returned false or was skipped.
    #[error("operation `{0}` is not available")]
    Unavailable(Cow<'static, str>),
    /// The operation was run directly from its own run system.
    #[error("operation `{0}` is already running; queue the run through `Commands` to chain it")]
    Recursive(Cow<'static, str>),
    /// An earlier run of the operation panicked and took its run system with it.
    #[error("operation `{0}` cannot run after an earlier run panicked")]
    Poisoned(Cow<'static, str>),
    /// The availability system failed.
    #[error("checking availability of operation `{id}` failed: {source}")]
    Availability {
        /// The operation id.
        id: Cow<'static, str>,
        /// The underlying error.
        source: RegisteredSystemError<Input, bool>,
    },
    /// The unavailable reason system failed.
    #[error("asking why operation `{id}` is unavailable failed: {source}")]
    Reason {
        /// The operation id.
        id: Cow<'static, str>,
        /// The underlying error.
        source: RegisteredSystemError<Input, Option<String>>,
    },
    /// The run system was skipped because its parameters failed validation.
    #[error("operation `{id}` was skipped: {source}")]
    Skipped {
        /// The operation id.
        id: Cow<'static, str>,
        /// The failed validation.
        source: SystemParamValidationError,
    },
    /// The run system failed.
    #[error("running operation `{id}` failed: {source}")]
    Run {
        /// The operation id.
        id: Cow<'static, str>,
        /// The underlying error.
        source: RegisteredSystemError<Input, OperationResult>,
    },
}

/// An operation described at runtime, for
/// [`register_operation_with`](OperationsAppExt::register_operation_with): its
/// [`OperationInfo`], its run system and, optionally, its availability and reason systems.
pub struct OperationRegistration {
    info: OperationInfo,
    source: Option<TypeId>,
    run: BoxedSystem<Input, OperationResult>,
    availability: Option<BoxedSystem<Input, bool>>,
    reason: Option<BoxedSystem<Input, Option<String>>>,
}

impl OperationRegistration {
    /// An operation described by `info` that runs `run` and is always available.
    pub fn new<M>(info: OperationInfo, run: impl IntoSystem<Input, OperationResult, M>) -> Self {
        Self {
            info,
            source: None,
            run: Box::new(IntoSystem::into_system(run)),
            availability: None,
            reason: None,
        }
    }

    /// The operation declared by `A`, with its availability and reason systems.
    pub fn of<A: Operation>() -> Self {
        Self {
            info: OperationInfo::of::<A>(),
            source: Some(TypeId::of::<A>()),
            run: A::run(),
            availability: A::availability().map(|system| system as BoxedSystem<_, _>),
            reason: A::unavailable_reason().map(|system| system as BoxedSystem<_, _>),
        }
    }

    /// Sets the read-only system that reports whether the operation can run with the arguments it
    /// receives.
    pub fn with_availability<M, S>(mut self, availability: S) -> Self
    where
        S: IntoSystem<Input, bool, M, System: ReadOnlySystem>,
    {
        self.availability = Some(Box::new(IntoSystem::into_system(availability)));
        self
    }

    /// Sets the read-only system that says why the operation cannot run, asked only while it is
    /// unavailable.
    pub fn with_reason<M, S>(mut self, reason: S) -> Self
    where
        S: IntoSystem<Input, Option<String>, M, System: ReadOnlySystem>,
    {
        self.reason = Some(Box::new(IntoSystem::into_system(reason)));
        self
    }
}

/// Registers operations on an [`App`]. Works before or after
/// [`OperationsPlugin`](crate::OperationsPlugin) is added.
///
/// Registering an id that another operation is registered under replaces it and logs a warning.
/// To replace one on purpose, register through [`OperationsWorldExt`], which returns the replaced
/// operation instead.
pub trait OperationsAppExt {
    /// Registers `A`.
    fn register_operation<A: Operation>(&mut self) -> &mut Self;

    /// Registers the operation described by `registration`.
    fn register_operation_with(&mut self, registration: OperationRegistration) -> &mut Self;
}

impl OperationsAppExt for App {
    fn register_operation<A: Operation>(&mut self) -> &mut Self {
        register_and_warn(self.world_mut(), OperationRegistration::of::<A>());
        self
    }

    fn register_operation_with(&mut self, registration: OperationRegistration) -> &mut Self {
        register_and_warn(self.world_mut(), registration);
        self
    }
}

/// Registers, checks and runs operations on a [`World`].
///
/// Registering an id that is already registered replaces that operation, unregisters its systems
/// and returns its [`OperationInfo`]. An operation cannot run itself directly from its own run
/// system, which returns [`OperationError::Recursive`]; queue the run through [`Commands`].
pub trait OperationsWorldExt {
    /// Registers `A`, returning the operation it replaced.
    fn register_operation<A: Operation>(&mut self) -> Option<OperationInfo>;

    /// Registers the operation described by `registration`, returning the operation it replaced.
    fn register_operation_with(
        &mut self,
        registration: OperationRegistration,
    ) -> Option<OperationInfo>;

    /// Removes the operation registered under `id` and unregisters its systems. Returns whether
    /// it was registered.
    fn unregister_operation(&mut self, id: &str) -> bool;

    /// Runs `A` with no arguments. See [`run_operation_by_id_with`](Self::run_operation_by_id_with).
    fn run_operation<A: Operation>(&mut self) -> Result<OperationResult, OperationError>;

    /// Runs `A` with `args`. See [`run_operation_by_id_with`](Self::run_operation_by_id_with).
    fn run_operation_with<A: Operation>(
        &mut self,
        args: OperationArgs,
    ) -> Result<OperationResult, OperationError>;

    /// Runs the operation registered under `id` with no arguments.
    /// See [`run_operation_by_id_with`](Self::run_operation_by_id_with).
    fn run_operation_by_id(&mut self, id: &str) -> Result<OperationResult, OperationError>;

    /// Runs the operation registered under `id` with `args`, then triggers [`OperationRan`]. It
    /// does not run when `args` do not match its parameters or it is unavailable.
    fn run_operation_by_id_with(
        &mut self,
        id: &str,
        args: OperationArgs,
    ) -> Result<OperationResult, OperationError>;

    /// Returns whether the operation registered under `id` can run right now with no arguments.
    /// See [`is_operation_available_with`](Self::is_operation_available_with).
    fn is_operation_available(&mut self, id: &str) -> Result<bool, OperationError>;

    /// Returns whether the operation registered under `id` can run right now with `args`.
    /// Arguments that do not match its parameters return [`OperationError::Argument`].
    fn is_operation_available_with(
        &mut self,
        id: &str,
        args: OperationArgs,
    ) -> Result<bool, OperationError>;

    /// Returns why the operation registered under `id` cannot run right now with `args`, or `None`
    /// when it can or gives no reason.
    fn operation_unavailable_reason(
        &mut self,
        id: &str,
        args: OperationArgs,
    ) -> Result<Option<String>, OperationError>;
}

impl OperationsWorldExt for World {
    fn register_operation<A: Operation>(&mut self) -> Option<OperationInfo> {
        register(self, OperationRegistration::of::<A>()).map(|(info, _)| info)
    }

    fn register_operation_with(
        &mut self,
        registration: OperationRegistration,
    ) -> Option<OperationInfo> {
        register(self, registration).map(|(info, _)| info)
    }

    fn unregister_operation(&mut self, id: &str) -> bool {
        let removed = self
            .get_resource_mut::<Operations>()
            .and_then(|mut operations| operations.remove(id));
        match removed {
            Some(entry) => {
                free_systems(self, entry);
                true
            }
            None => false,
        }
    }

    fn run_operation<A: Operation>(&mut self) -> Result<OperationResult, OperationError> {
        self.run_operation_by_id_with(A::ID, OperationArgs::new())
    }

    fn run_operation_with<A: Operation>(
        &mut self,
        args: OperationArgs,
    ) -> Result<OperationResult, OperationError> {
        self.run_operation_by_id_with(A::ID, args)
    }

    fn run_operation_by_id(&mut self, id: &str) -> Result<OperationResult, OperationError> {
        self.run_operation_by_id_with(id, OperationArgs::new())
    }

    fn run_operation_by_id_with(
        &mut self,
        id: &str,
        mut args: OperationArgs,
    ) -> Result<OperationResult, OperationError> {
        let Checked {
            id,
            undo,
            run,
            available,
            running,
            ..
        } = checked(self, id, &mut args)?;
        if !check_available(self, || id.clone(), available, &args)? {
            return Err(OperationError::Unavailable(id));
        }
        running.fetch_add(1, Ordering::Relaxed);
        let guard = Running(running);
        let result = self.run_system_with(run, &args);
        let depth = guard.0.load(Ordering::Relaxed);
        drop(guard);
        let result = match result {
            Ok(result) => result,
            Err(RegisteredSystemError::Skipped(source)) => {
                return Err(OperationError::Skipped { id, source });
            }
            Err(RegisteredSystemError::SystemMissing(_)) if depth > 1 => {
                return Err(OperationError::Recursive(id));
            }
            Err(RegisteredSystemError::SystemMissing(_)) => {
                return Err(OperationError::Poisoned(id));
            }
            Err(source) => return Err(OperationError::Run { id, source }),
        };
        self.trigger(OperationRan {
            id,
            args,
            undo,
            result,
        });
        Ok(result)
    }

    fn is_operation_available(&mut self, id: &str) -> Result<bool, OperationError> {
        self.is_operation_available_with(id, OperationArgs::new())
    }

    fn is_operation_available_with(
        &mut self,
        id: &str,
        mut args: OperationArgs,
    ) -> Result<bool, OperationError> {
        let Checked { id, available, .. } = checked(self, id, &mut args)?;
        check_available(self, || id.clone(), available, &args)
    }

    fn operation_unavailable_reason(
        &mut self,
        id: &str,
        mut args: OperationArgs,
    ) -> Result<Option<String>, OperationError> {
        let checked = checked(self, id, &mut args)?;
        if check_available(self, || checked.id.clone(), checked.available, &args)? {
            return Ok(None);
        }
        let Some(reason) = checked.reason else {
            return Ok(None);
        };
        match self.run_system_with(reason, &args) {
            Ok(reason) => Ok(reason),
            Err(RegisteredSystemError::Skipped(_)) => Ok(None),
            Err(source) => Err(OperationError::Reason {
                id: checked.id,
                source,
            }),
        }
    }
}

struct Running(Arc<AtomicUsize>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn register(
    world: &mut World,
    registration: OperationRegistration,
) -> Option<(OperationInfo, bool)> {
    let OperationRegistration {
        info,
        source,
        run,
        availability,
        reason,
    } = registration;
    let run = world.register_boxed_system(run);
    let available = availability.map(|system| world.register_boxed_system(system));
    let reason = reason.map(|system| world.register_boxed_system(system));
    let replaced = world
        .get_resource_or_init::<Operations>()
        .insert(OperationEntry {
            info,
            source,
            run,
            available,
            reason,
            running: Arc::new(AtomicUsize::new(0)),
        })?;
    let same = source.is_some() && replaced.source == source;
    let info = replaced.info.clone();
    free_systems(world, replaced);
    Some((info, same))
}

fn register_and_warn(world: &mut World, registration: OperationRegistration) {
    if let Some((replaced, false)) = register(world, registration) {
        warn!(
            "operation `{}` replaces an operation registered earlier under the same id",
            replaced.id()
        );
    }
}

fn free_systems(world: &mut World, entry: OperationEntry) {
    world.unregister_system(entry.run).ok();
    if let Some(available) = entry.available {
        world.unregister_system(available).ok();
    }
    if let Some(reason) = entry.reason {
        world.unregister_system(reason).ok();
    }
}

fn lookup<'w>(world: &'w World, id: &str) -> Result<&'w OperationEntry, OperationError> {
    world
        .get_resource::<Operations>()
        .and_then(|operations| operations.entry(id))
        .ok_or_else(|| OperationError::Unknown(Cow::Owned(id.into())))
}

struct Checked {
    id: Cow<'static, str>,
    undo: OperationUndo,
    run: SystemId<Input, OperationResult>,
    available: Option<SystemId<Input, bool>>,
    reason: Option<SystemId<Input, Option<String>>>,
    running: Arc<AtomicUsize>,
}

fn checked(world: &World, id: &str, args: &mut OperationArgs) -> Result<Checked, OperationError> {
    let entry = lookup(world, id)?;
    let id = entry.info.id_cow().clone();
    if let Err((name, problem)) = args.check(entry.info.parameters()) {
        return Err(OperationError::Argument { id, name, problem });
    }
    Ok(Checked {
        id,
        undo: entry.info.undo(),
        run: entry.run,
        available: entry.available,
        reason: entry.reason,
        running: entry.running.clone(),
    })
}

#[cfg(feature = "ui")]
pub(crate) fn checked_args(
    world: &World,
    id: &str,
    args: &OperationArgs,
) -> Result<OperationArgs, OperationError> {
    let mut args = args.clone();
    checked(world, id, &mut args)?;
    Ok(args)
}

#[cfg(feature = "ui")]
pub(crate) fn available_with_checked(world: &mut World, id: &str, args: &OperationArgs) -> bool {
    let Ok(available) = lookup(world, id).map(|entry| entry.available) else {
        return false;
    };
    check_available(world, || Cow::Owned(id.into()), available, args).unwrap_or(false)
}

#[cfg(feature = "ui")]
pub(crate) fn reason_with_checked(
    world: &mut World,
    id: &str,
    args: &OperationArgs,
) -> Option<String> {
    let reason = lookup(world, id).ok()?.reason?;
    world.run_system_with(reason, args).ok().flatten()
}

fn check_available(
    world: &mut World,
    id: impl FnOnce() -> Cow<'static, str>,
    available: Option<SystemId<Input, bool>>,
    args: &OperationArgs,
) -> Result<bool, OperationError> {
    let Some(available) = available else {
        return Ok(true);
    };
    match world.run_system_with(available, args) {
        Ok(available) => Ok(available),
        Err(RegisteredSystemError::Skipped(_)) => Ok(false),
        Err(source) => Err(OperationError::Availability { id: id(), source }),
    }
}

/// Queues operations to run from [`Commands`], which is how a run system chains other operations.
///
/// An operation that cannot run is logged, and only a failing system reaches the error handler.
pub trait OperationsCommandsExt {
    /// Queues `A` to run with no arguments.
    fn run_operation<A: Operation>(&mut self);

    /// Queues `A` to run with `args`.
    fn run_operation_with<A: Operation>(&mut self, args: OperationArgs);

    /// Queues the operation registered under `id` to run with no arguments.
    fn run_operation_by_id(&mut self, id: impl Into<Cow<'static, str>>);

    /// Queues the operation registered under `id` to run with `args`.
    fn run_operation_by_id_with(&mut self, id: impl Into<Cow<'static, str>>, args: OperationArgs);
}

impl OperationsCommandsExt for Commands<'_, '_> {
    fn run_operation<A: Operation>(&mut self) {
        self.run_operation_by_id_with(A::ID, OperationArgs::new());
    }

    fn run_operation_with<A: Operation>(&mut self, args: OperationArgs) {
        self.run_operation_by_id_with(A::ID, args);
    }

    fn run_operation_by_id(&mut self, id: impl Into<Cow<'static, str>>) {
        self.run_operation_by_id_with(id, OperationArgs::new());
    }

    fn run_operation_by_id_with(&mut self, id: impl Into<Cow<'static, str>>, args: OperationArgs) {
        let id = id.into();
        self.queue(move |world: &mut World| run_queued(world, &id, args));
    }
}

fn run_queued(world: &mut World, id: &str, args: OperationArgs) -> Result<(), OperationError> {
    match world.run_operation_by_id_with(id, args) {
        Ok(_) => Ok(()),
        Err(OperationError::Unavailable(id)) => {
            debug!("operation `{id}` is not available");
            Ok(())
        }
        Err(
            error @ (OperationError::Skipped { .. }
            | OperationError::Unknown(_)
            | OperationError::Argument { .. }),
        ) => {
            warn!("{error}");
            Ok(())
        }
        Err(error) => Err(error),
    }
}
