use alloc::{borrow::Cow, boxed::Box, string::String};

use bevy_ecs::system::{BoxedReadOnlySystem, BoxedSystem, InRef, IntoSystem, ReadOnlySystem};

use crate::OperationArgs;

/// A named operation that tools can run by its [`ID`](Operation::ID).
///
/// Register it with [`register_operation`](crate::OperationsAppExt::register_operation).
pub trait Operation: 'static {
    /// Unique dotted id, such as `"scene.entity.duplicate"`.
    const ID: &'static str;
    /// Short name shown in buttons and menus. Static text, not localized yet.
    const LABEL: &'static str;
    /// Longer text that says what the operation does. Static text, not localized yet.
    const DESCRIPTION: &'static str = "";
    /// The arguments this operation accepts. Arguments are checked against them before each run.
    const PARAMETERS: &'static [OperationParam] = &[];
    /// How a run relates to the undo history. Defaults to [`OperationUndo::Recorded`], so an
    /// operation that declares nothing cannot make undo pass over a real change.
    const UNDO: OperationUndo = OperationUndo::Recorded;

    /// The system that runs the operation, built with [`operation_system`].
    fn run() -> OperationSystem;

    /// The system that reports whether the operation can run with the checked arguments it is
    /// given, built with [`availability_system`]. `None`, the default, means always available.
    fn availability() -> Option<AvailabilitySystem> {
        None
    }

    /// The system that says in a few words why the operation cannot run, such as "Time is not
    /// paused", built with [`reason_system`]. Asked only while unavailable. Defaults to `None`.
    fn unavailable_reason() -> Option<ReasonSystem> {
        None
    }
}

/// How a run of an operation relates to the undo history. An undo system reads it to decide
/// whether a run gets an undo step.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OperationUndo {
    /// The run changes what the user is editing, and an undo step should reverse it.
    #[default]
    Recorded,
    /// The run changes nothing the user is editing, such as moving the view camera or opening a
    /// panel, and undo passes over it.
    Skipped,
}

/// A system that runs an operation with its [`OperationArgs`] and returns an [`OperationResult`].
pub type OperationSystem = BoxedSystem<InRef<'static, OperationArgs>, OperationResult>;

/// A read-only system that returns whether an operation can run with the [`OperationArgs`] it
/// receives.
pub type AvailabilitySystem = BoxedReadOnlySystem<InRef<'static, OperationArgs>, bool>;

/// A read-only system that returns why an operation cannot run with the [`OperationArgs`] it
/// receives.
pub type ReasonSystem = BoxedReadOnlySystem<InRef<'static, OperationArgs>, Option<String>>;

/// Turns a function or closure that takes [`InRef<OperationArgs>`](InRef) into an
/// [`OperationSystem`].
pub fn operation_system<M>(
    system: impl IntoSystem<InRef<'static, OperationArgs>, OperationResult, M>,
) -> OperationSystem {
    Box::new(IntoSystem::into_system(system))
}

/// Turns a read-only function or closure that takes [`InRef<OperationArgs>`](InRef) into an
/// [`AvailabilitySystem`].
pub fn availability_system<M, S>(system: S) -> AvailabilitySystem
where
    S: IntoSystem<InRef<'static, OperationArgs>, bool, M, System: ReadOnlySystem>,
{
    Box::new(IntoSystem::into_system(system))
}

/// Turns a read-only function or closure that takes [`InRef<OperationArgs>`](InRef) into a
/// [`ReasonSystem`].
pub fn reason_system<M, S>(system: S) -> ReasonSystem
where
    S: IntoSystem<InRef<'static, OperationArgs>, Option<String>, M, System: ReadOnlySystem>,
{
    Box::new(IntoSystem::into_system(system))
}

/// What a run of an operation did.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OperationResult {
    /// The operation ran to completion.
    Finished,
    /// The operation decided not to make any change.
    Canceled,
}

/// The kind of value an [`OperationParam`] expects.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OperationValueKind {
    /// A [`bool`].
    Bool,
    /// An [`i64`].
    Int,
    /// An [`f64`]. An [`Int`](OperationValueKind::Int) argument is accepted and converted.
    Float,
    /// A [`String`](alloc::string::String).
    String,
    /// An [`Entity`](bevy_ecs::entity::Entity).
    Entity,
}

/// One declared parameter of an operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationParam {
    pub(crate) name: Cow<'static, str>,
    kind: OperationValueKind,
    description: Cow<'static, str>,
    required: bool,
}

impl OperationParam {
    /// Creates an optional parameter. Pass `""` for no description.
    pub const fn new(
        name: &'static str,
        kind: OperationValueKind,
        description: &'static str,
    ) -> Self {
        Self {
            name: Cow::Borrowed(name),
            kind,
            description: Cow::Borrowed(description),
            required: false,
        }
    }

    /// Creates an optional parameter from text built at runtime.
    pub fn owned(
        name: impl Into<Cow<'static, str>>,
        kind: OperationValueKind,
        description: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            name: name.into(),
            kind,
            description: description.into(),
            required: false,
        }
    }

    /// Marks the parameter as required.
    pub const fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// The argument name used in [`OperationArgs`].
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The kind of value expected.
    pub const fn kind(&self) -> OperationValueKind {
        self.kind
    }

    /// What the parameter does.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Whether a run without this argument is rejected.
    pub const fn is_required(&self) -> bool {
        self.required
    }
}
