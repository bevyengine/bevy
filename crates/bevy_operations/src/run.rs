//! Registering operations on an [`App`] or [`World`], and running them from a [`World`] or from
//! [`Commands`].

use alloc::{borrow::Cow, string::String};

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
    atomic::{AtomicBool, Ordering},
    Arc,
};
use log::{debug, warn};
use thiserror::Error;

use crate::{
    args::{ArgumentProblem, OperationArgs},
    operation::{
        AvailabilitySystem, Operation, OperationInput, OperationOutcome, OperationSystem,
        ReasonSystem,
    },
    registry::{OperationEntry, OperationInfo, Operations},
};

/// Triggered after an operation ran and the commands it queued were applied. An operation that
/// runs others, directly or through [`Commands`], triggers theirs before its own.
///
/// Not triggered when the operation did not run, such as when it was unavailable or its
/// arguments were rejected. See [`OperationError`].
#[derive(Event, Clone, Debug, PartialEq)]
pub struct OperationRan {
    /// The id of the operation that ran.
    pub id: Cow<'static, str>,
    /// The arguments it ran with, after they were checked against its
    /// [`OperationParam`](crate::operation::OperationParam)s and defaults were filled in.
    pub args: OperationArgs,
    /// What its [`OperationSystem`] returned.
    pub outcome: OperationOutcome,
}

/// Why an operation could not be found, checked or run, returned by the methods of
/// [`OperationsWorldExt`].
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
    /// The operation's [`run_if`](Operation::run_if) condition returned false or was skipped.
    #[error("operation `{0}` is not available")]
    Unavailable(Cow<'static, str>),
    /// The operation was run directly from its own run system. Bevy cannot run a registered
    /// system from inside itself, so chain the run through [`OperationsCommandsExt`] instead: the
    /// queued run is applied once the run system has returned, and then it runs.
    #[error("operation `{0}` is already running; queue the run through `Commands` to chain it")]
    Recursive(Cow<'static, str>),
    /// One of the operation's systems, its run system, condition or reason system, panicked
    /// earlier and was lost with it, as happens to any registered system that panics. Every later
    /// call that needs the lost system returns this until the operation is registered again with
    /// [`replace_operation`](OperationsWorldExt::replace_operation).
    #[error("operation `{0}` cannot be used after one of its systems panicked")]
    Poisoned(Cow<'static, str>),
    /// The [`run_if`](Operation::run_if) condition failed.
    #[error("checking availability of operation `{id}` failed: {source}")]
    Availability {
        /// The operation id.
        id: Cow<'static, str>,
        /// The underlying error.
        source: RegisteredSystemError<OperationInput, bool>,
    },
    /// The unavailable reason system failed.
    #[error("asking why operation `{id}` is unavailable failed: {source}")]
    Reason {
        /// The operation id.
        id: Cow<'static, str>,
        /// The underlying error.
        source: RegisteredSystemError<OperationInput, Option<String>>,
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
        source: RegisteredSystemError<OperationInput, OperationOutcome>,
    },
}

/// Returned when an operation is registered under an id that another operation already has.
/// Nothing is registered. Use [`replace_operation`](OperationsWorldExt::replace_operation) to
/// replace the existing operation on purpose.
#[derive(Error, Clone, Debug, PartialEq, Eq)]
#[error("an operation is already registered with id `{id}`")]
pub struct DuplicateOperationError {
    /// The id that is already taken.
    pub id: Cow<'static, str>,
}

/// An operation described at runtime, for
/// [`register_operation_with`](OperationsWorldExt::register_operation_with): its
/// [`OperationInfo`], its [`OperationSystem`] and, optionally, its [`AvailabilitySystem`] and
/// [`ReasonSystem`]. [`of`](Self::of) builds one from an [`Operation`].
pub struct OperationRegistration {
    info: OperationInfo,
    system: OperationSystem,
    run_if: Option<AvailabilitySystem>,
    reason: Option<ReasonSystem>,
}

impl OperationRegistration {
    /// An operation described by `info` that runs `system` and is always available.
    pub fn new<M>(
        info: OperationInfo,
        system: impl IntoSystem<OperationInput, OperationOutcome, M>,
    ) -> Self {
        Self {
            info,
            system: OperationSystem::new(system),
            run_if: None,
            reason: None,
        }
    }

    /// The operation declared by `O`, with its [`run_if`](Operation::run_if) condition and reason
    /// system.
    pub fn of<O: Operation>() -> Self {
        Self {
            info: OperationInfo::of::<O>(),
            system: O::system(),
            run_if: O::run_if(),
            reason: O::unavailable_reason(),
        }
    }

    /// Sets the read-only condition that decides whether the operation can run right now. See
    /// [`Operation::run_if`].
    pub fn run_if<M, S>(mut self, condition: S) -> Self
    where
        S: IntoSystem<OperationInput, bool, M, System: ReadOnlySystem>,
    {
        self.run_if = Some(AvailabilitySystem::new(condition));
        self
    }

    /// Sets the read-only system that says why the operation cannot run. See
    /// [`Operation::unavailable_reason`].
    pub fn with_reason<M, S>(mut self, reason: S) -> Self
    where
        S: IntoSystem<OperationInput, Option<String>, M, System: ReadOnlySystem>,
    {
        self.reason = Some(ReasonSystem::new(reason));
        self
    }

    /// The info of the operation this registers.
    pub fn info(&self) -> &OperationInfo {
        &self.info
    }
}

/// Registers operations on an [`App`]. Works before or after
/// [`OperationsPlugin`](crate::OperationsPlugin) is added.
///
/// Registering is a setup step, so like adding a plugin twice, registering an id that another
/// operation already has is a bug and panics. Use [`replace_operation`](Self::replace_operation)
/// to replace an operation on purpose, or the methods of [`OperationsWorldExt`] to handle a
/// taken id as a [`DuplicateOperationError`].
pub trait OperationsAppExt {
    /// Registers `O`.
    ///
    /// # Panics
    ///
    /// Panics if an operation is already registered under [`O::ID`](Operation::ID).
    fn register_operation<O: Operation>(&mut self) -> &mut Self;

    /// Registers the operation described by `registration`.
    ///
    /// # Panics
    ///
    /// Panics if an operation is already registered under its id.
    fn register_operation_with(&mut self, registration: OperationRegistration) -> &mut Self;

    /// Registers `O`, replacing the operation registered under its id, if any.
    fn replace_operation<O: Operation>(&mut self) -> &mut Self;

    /// Registers the operation described by `registration`, replacing the operation registered
    /// under its id, if any.
    fn replace_operation_with(&mut self, registration: OperationRegistration) -> &mut Self;
}

impl OperationsAppExt for App {
    #[track_caller]
    fn register_operation<O: Operation>(&mut self) -> &mut Self {
        self.register_operation_with(OperationRegistration::of::<O>())
    }

    #[track_caller]
    fn register_operation_with(&mut self, registration: OperationRegistration) -> &mut Self {
        if let Err(error) = self.world_mut().register_operation_with(registration) {
            panic!("{error}. Use `replace_operation` to replace it on purpose");
        }
        self
    }

    fn replace_operation<O: Operation>(&mut self) -> &mut Self {
        self.world_mut().replace_operation::<O>();
        self
    }

    fn replace_operation_with(&mut self, registration: OperationRegistration) -> &mut Self {
        self.world_mut().replace_operation_with(registration);
        self
    }
}

/// Registers, checks and runs operations on a [`World`].
///
/// Registering stores the operation's [`OperationInfo`] in the [`Operations`] resource and its
/// systems in the world. Unregistering or replacing an operation removes its systems again.
///
/// An operation cannot run itself directly from its own run system, which returns
/// [`OperationError::Recursive`]. Queue the run through [`OperationsCommandsExt`] instead. The
/// queued run is applied after the run system has returned, while the commands it queued are
/// applied, so it runs like any other.
pub trait OperationsWorldExt {
    /// Registers `O`, or returns an error and registers nothing if its id is taken.
    fn register_operation<O: Operation>(&mut self) -> Result<(), DuplicateOperationError>;

    /// Registers the operation described by `registration`, or returns an error and registers
    /// nothing if its id is taken.
    fn register_operation_with(
        &mut self,
        registration: OperationRegistration,
    ) -> Result<(), DuplicateOperationError>;

    /// Registers `O`, replacing the operation registered under its id. Returns the info of the
    /// replaced operation, or `None` if the id was free. The replacement keeps its place in
    /// [`Operations::iter`].
    fn replace_operation<O: Operation>(&mut self) -> Option<OperationInfo>;

    /// Registers the operation described by `registration`, replacing the operation registered
    /// under its id. See [`replace_operation`](Self::replace_operation).
    fn replace_operation_with(
        &mut self,
        registration: OperationRegistration,
    ) -> Option<OperationInfo>;

    /// Removes the operation registered under `id`, unregisters its systems and returns its info.
    /// Returns [`OperationError::Unknown`] if nothing is registered under `id`.
    fn unregister_operation(&mut self, id: &str) -> Result<OperationInfo, OperationError>;

    /// Runs `O` with no arguments. See [`run_operation_by_id_with`](Self::run_operation_by_id_with).
    fn run_operation<O: Operation>(&mut self) -> Result<OperationOutcome, OperationError>;

    /// Runs `O` with `args`. See [`run_operation_by_id_with`](Self::run_operation_by_id_with).
    fn run_operation_with<O: Operation>(
        &mut self,
        args: OperationArgs,
    ) -> Result<OperationOutcome, OperationError>;

    /// Runs the operation registered under `id` with no arguments.
    /// See [`run_operation_by_id_with`](Self::run_operation_by_id_with).
    fn run_operation_by_id(&mut self, id: &str) -> Result<OperationOutcome, OperationError>;

    /// Runs the operation registered under `id` with `args`, applies the commands it queued, then
    /// triggers [`OperationRan`]. It does not run when `args` do not match its parameters or it
    /// is unavailable.
    fn run_operation_by_id_with(
        &mut self,
        id: &str,
        args: OperationArgs,
    ) -> Result<OperationOutcome, OperationError>;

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
    /// when it can or gives no reason. Runs its [`ReasonSystem`] only while it is unavailable.
    fn operation_unavailable_reason(
        &mut self,
        id: &str,
        args: OperationArgs,
    ) -> Result<Option<String>, OperationError>;
}

impl OperationsWorldExt for World {
    fn register_operation<O: Operation>(&mut self) -> Result<(), DuplicateOperationError> {
        self.register_operation_with(OperationRegistration::of::<O>())
    }

    fn register_operation_with(
        &mut self,
        registration: OperationRegistration,
    ) -> Result<(), DuplicateOperationError> {
        let taken = self
            .get_resource::<Operations>()
            .is_some_and(|operations| operations.contains(registration.info.id()));
        if taken {
            return Err(DuplicateOperationError {
                id: registration.info.id,
            });
        }
        let entry = register_systems(self, registration);
        self.get_resource_or_init::<Operations>().insert(entry);
        Ok(())
    }

    fn replace_operation<O: Operation>(&mut self) -> Option<OperationInfo> {
        self.replace_operation_with(OperationRegistration::of::<O>())
    }

    fn replace_operation_with(
        &mut self,
        registration: OperationRegistration,
    ) -> Option<OperationInfo> {
        let entry = register_systems(self, registration);
        let replaced = self.get_resource_or_init::<Operations>().insert(entry)?;
        Some(unregister_systems(self, replaced))
    }

    fn unregister_operation(&mut self, id: &str) -> Result<OperationInfo, OperationError> {
        let removed = self
            .get_resource_mut::<Operations>()
            .and_then(|mut operations| operations.remove(id))
            .ok_or_else(|| OperationError::Unknown(Cow::Owned(id.into())))?;
        Ok(unregister_systems(self, removed))
    }

    fn run_operation<O: Operation>(&mut self) -> Result<OperationOutcome, OperationError> {
        self.run_operation_by_id_with(O::ID, OperationArgs::new())
    }

    fn run_operation_with<O: Operation>(
        &mut self,
        args: OperationArgs,
    ) -> Result<OperationOutcome, OperationError> {
        self.run_operation_by_id_with(O::ID, args)
    }

    fn run_operation_by_id(&mut self, id: &str) -> Result<OperationOutcome, OperationError> {
        self.run_operation_by_id_with(id, OperationArgs::new())
    }

    fn run_operation_by_id_with(
        &mut self,
        id: &str,
        mut args: OperationArgs,
    ) -> Result<OperationOutcome, OperationError> {
        let Checked {
            id,
            run,
            available,
            running,
            ..
        } = checked(self, id, &mut args)?;
        if !check_available(self, || id.clone(), available, &args)? {
            return Err(OperationError::Unavailable(id));
        }
        let guard = RunningGuard::set(running);
        let outcome = self.run_system_with(run, &args);
        let was_running = guard.was_running;
        drop(guard);
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(RegisteredSystemError::Skipped(source)) => {
                return Err(OperationError::Skipped { id, source });
            }
            Err(RegisteredSystemError::SystemMissing(_)) if was_running => {
                return Err(OperationError::Recursive(id));
            }
            Err(RegisteredSystemError::SystemMissing(_)) => {
                return Err(OperationError::Poisoned(id));
            }
            Err(source) => return Err(OperationError::Run { id, source }),
        };
        self.trigger(OperationRan { id, args, outcome });
        Ok(outcome)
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
        ask_reason(self, || checked.id.clone(), checked.reason, &args)
    }
}

/// Marks an operation as running for as long as it lives.
///
/// Created right before an operation's run system runs and dropped right after, including when
/// the run system panics and unwinds. See [`OperationEntry::running`] for what the flag is for.
struct RunningGuard {
    running: Arc<AtomicBool>,
    /// The value of the flag before this guard set it, restored on drop.
    was_running: bool,
}

impl RunningGuard {
    /// Sets `running` and returns a guard that puts back its previous value on drop.
    fn set(running: Arc<AtomicBool>) -> Self {
        let was_running = running.swap(true, Ordering::Relaxed);
        Self {
            running,
            was_running,
        }
    }
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.running.store(self.was_running, Ordering::Relaxed);
    }
}

/// Adds the systems of `registration` to `world` and returns the entry that refers to them.
fn register_systems(world: &mut World, registration: OperationRegistration) -> OperationEntry {
    let OperationRegistration {
        info,
        system,
        run_if,
        reason,
    } = registration;
    let run = world.register_boxed_system(system.0);
    let available = run_if.map(|system| world.register_boxed_system(system.0 as BoxedSystem<_, _>));
    let reason = reason.map(|system| world.register_boxed_system(system.0 as BoxedSystem<_, _>));
    OperationEntry {
        info,
        run,
        available,
        reason,
        running: Arc::new(AtomicBool::new(false)),
    }
}

/// Removes the systems of `entry` from `world` and returns its info.
fn unregister_systems(world: &mut World, entry: OperationEntry) -> OperationInfo {
    world.unregister_system(entry.run).ok();
    if let Some(available) = entry.available {
        world.unregister_system(available).ok();
    }
    if let Some(reason) = entry.reason {
        world.unregister_system(reason).ok();
    }
    entry.info
}

fn lookup<'w>(world: &'w World, id: &str) -> Result<&'w OperationEntry, OperationError> {
    world
        .get_resource::<Operations>()
        .and_then(|operations| operations.entry(id))
        .ok_or_else(|| OperationError::Unknown(Cow::Owned(id.into())))
}

/// What a run needs from an [`OperationEntry`], copied out so the world can be borrowed mutably.
struct Checked {
    id: Cow<'static, str>,
    run: SystemId<OperationInput, OperationOutcome>,
    available: Option<SystemId<OperationInput, bool>>,
    reason: Option<SystemId<OperationInput, Option<String>>>,
    running: Arc<AtomicBool>,
}

/// Looks up the operation registered under `id` and checks `args` against its parameters.
fn checked(world: &World, id: &str, args: &mut OperationArgs) -> Result<Checked, OperationError> {
    let entry = lookup(world, id)?;
    let id = entry.info.id.clone();
    if let Err((name, problem)) = args.check(entry.info.parameters()) {
        return Err(OperationError::Argument { id, name, problem });
    }
    Ok(Checked {
        id,
        run: entry.run,
        available: entry.available,
        reason: entry.reason,
        running: entry.running.clone(),
    })
}

/// Returns a copy of `args` checked against the parameters of the operation registered under
/// `id`.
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

/// Returns whether the operation registered under `id` can run with `args`, which were already
/// checked.
#[cfg(feature = "ui")]
pub(crate) fn available_with_checked(
    world: &mut World,
    id: &str,
    args: &OperationArgs,
) -> Result<bool, OperationError> {
    let available = lookup(world, id)?.available;
    check_available(world, || Cow::Owned(id.into()), available, args)
}

/// Returns the reason the operation registered under `id` gives for `args`, which were already
/// checked, without running its `run_if` condition again.
#[cfg(feature = "ui")]
pub(crate) fn reason_with_checked(
    world: &mut World,
    id: &str,
    args: &OperationArgs,
) -> Result<Option<String>, OperationError> {
    let reason = lookup(world, id)?.reason;
    ask_reason(world, || Cow::Owned(id.into()), reason, args)
}

/// Runs the `run_if` condition, if any. A skipped condition counts as unavailable.
fn check_available(
    world: &mut World,
    id: impl FnOnce() -> Cow<'static, str>,
    available: Option<SystemId<OperationInput, bool>>,
    args: &OperationArgs,
) -> Result<bool, OperationError> {
    let Some(available) = available else {
        return Ok(true);
    };
    match world.run_system_with(available, args) {
        Ok(available) => Ok(available),
        Err(RegisteredSystemError::Skipped(_)) => Ok(false),
        Err(RegisteredSystemError::SystemMissing(_)) => Err(OperationError::Poisoned(id())),
        Err(source) => Err(OperationError::Availability { id: id(), source }),
    }
}

/// Runs the reason system, if any. A skipped system gives no reason.
fn ask_reason(
    world: &mut World,
    id: impl FnOnce() -> Cow<'static, str>,
    reason: Option<SystemId<OperationInput, Option<String>>>,
    args: &OperationArgs,
) -> Result<Option<String>, OperationError> {
    let Some(reason) = reason else {
        return Ok(None);
    };
    match world.run_system_with(reason, args) {
        Ok(reason) => Ok(reason),
        Err(RegisteredSystemError::Skipped(_)) => Ok(None),
        Err(RegisteredSystemError::SystemMissing(_)) => Err(OperationError::Poisoned(id())),
        Err(source) => Err(OperationError::Reason { id: id(), source }),
    }
}

/// Queues operations to run from [`Commands`], which is how a run system chains other operations.
///
/// The queued run goes through [`OperationsWorldExt::run_operation_by_id_with`]. An unavailable
/// operation is skipped and logged at debug level. An unknown id, rejected arguments or a skipped
/// run system are logged as warnings. Any other [`OperationError`] goes to the error handler.
pub trait OperationsCommandsExt {
    /// Queues `O` to run with no arguments.
    fn run_operation<O: Operation>(&mut self);

    /// Queues `O` to run with `args`.
    fn run_operation_with<O: Operation>(&mut self, args: OperationArgs);

    /// Queues the operation registered under `id` to run with no arguments.
    fn run_operation_by_id(&mut self, id: impl Into<Cow<'static, str>>);

    /// Queues the operation registered under `id` to run with `args`.
    fn run_operation_by_id_with(&mut self, id: impl Into<Cow<'static, str>>, args: OperationArgs);
}

impl OperationsCommandsExt for Commands<'_, '_> {
    fn run_operation<O: Operation>(&mut self) {
        self.run_operation_by_id_with(O::ID, OperationArgs::new());
    }

    fn run_operation_with<O: Operation>(&mut self, args: OperationArgs) {
        self.run_operation_by_id_with(O::ID, args);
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
