//! The [`Operation`] trait, the systems an operation is made of and its declared parameters.

use alloc::{borrow::Cow, boxed::Box, string::String};
use core::fmt;

use bevy_ecs::system::{BoxedReadOnlySystem, BoxedSystem, InRef, IntoSystem, ReadOnlySystem};
use bevy_platform::sync::Arc;
use bevy_reflect::{FromReflect, PartialReflect, Reflect, TypeInfo, Typed};

use crate::args::OperationArgs;

/// The input every operation system receives: the checked [`OperationArgs`] of the run.
pub type OperationInput = InRef<'static, OperationArgs>;

/// A named operation that tools can run by its [`ID`](Operation::ID).
///
/// An operation is a small bundle of one-shot systems plus a description. Implementing the trait
/// does not register anything by itself. When the operation is registered with
/// [`register_operation`](crate::run::OperationsAppExt::register_operation), the systems returned
/// by [`run`](Operation::run), [`availability`](Operation::availability) and
/// [`unavailable_reason`](Operation::unavailable_reason) are boxed and added to the
/// [`World`](bevy_ecs::world::World) as registered systems, and an entry holding their
/// [`SystemId`](bevy_ecs::system::SystemId)s and the operation's
/// [`OperationInfo`](crate::registry::OperationInfo) goes into the
/// [`Operations`](crate::registry::Operations) resource under [`ID`](Operation::ID).
///
/// Running the operation by type or by id, through
/// [`OperationsWorldExt`](crate::run::OperationsWorldExt) or
/// [`OperationsCommandsExt`](crate::run::OperationsCommandsExt), looks the entry up and then:
///
/// 1. checks the [`OperationArgs`] against [`PARAMETERS`](Operation::PARAMETERS),
/// 2. runs the availability system, if there is one, and stops if it returns `false`,
/// 3. runs the run system and applies the commands it queued,
/// 4. triggers [`OperationRan`](crate::run::OperationRan) with the [`OperationOutcome`].
///
/// The reason system runs only when a caller asks why the operation is unavailable, through
/// [`operation_unavailable_reason`](crate::run::OperationsWorldExt::operation_unavailable_reason).
/// Every system receives the checked arguments as [`OperationInput`].
///
/// Unregistering or replacing the operation removes its systems from the world again.
///
/// ```
/// # use bevy_ecs::prelude::*;
/// # use bevy_operations::prelude::*;
/// #[derive(Resource)]
/// struct Score(u32);
///
/// struct ResetScore;
///
/// impl Operation for ResetScore {
///     const ID: &'static str = "game.score.reset";
///     const LABEL: &'static str = "Reset Score";
///
///     fn run() -> OperationSystem {
///         OperationSystem::new(|_: InRef<OperationArgs>, mut score: ResMut<Score>| {
///             score.0 = 0;
///             OperationOutcome::Finished
///         })
///     }
///
///     fn availability() -> Option<AvailabilitySystem> {
///         Some(AvailabilitySystem::new(
///             |_: InRef<OperationArgs>, score: Res<Score>| score.0 > 0,
///         ))
///     }
/// }
/// ```
pub trait Operation: 'static {
    /// Unique dotted id, such as `"scene.entity.duplicate"`.
    const ID: &'static str;
    /// Short name shown in buttons and menus. Static text, not localized yet.
    const LABEL: &'static str;
    /// Longer text that says what the operation does. Static text, not localized yet.
    const DESCRIPTION: &'static str = "";
    /// The arguments this operation accepts. The [`OperationArgs`] of every run are checked
    /// against them before any of its systems run.
    const PARAMETERS: &'static [OperationParam] = &[];

    /// The system that runs the operation.
    fn run() -> OperationSystem;

    /// The system that reports whether the operation can run with the checked arguments it is
    /// given. `None`, the default, means always available.
    fn availability() -> Option<AvailabilitySystem> {
        None
    }

    /// The system that says in a few words why the operation cannot run, such as "Time is not
    /// paused". Asked only while [`availability`](Operation::availability) returns `false`.
    /// Defaults to `None`.
    fn unavailable_reason() -> Option<ReasonSystem> {
        None
    }
}

/// The system that runs an operation with its [`OperationArgs`] and returns an
/// [`OperationOutcome`]. Returned by [`Operation::run`] or passed to
/// [`OperationRegistration::new`](crate::run::OperationRegistration::new).
pub struct OperationSystem(pub(crate) BoxedSystem<OperationInput, OperationOutcome>);

impl OperationSystem {
    /// Boxes a function or closure whose first parameter is [`InRef<OperationArgs>`](InRef).
    pub fn new<M>(system: impl IntoSystem<OperationInput, OperationOutcome, M>) -> Self {
        Self(Box::new(IntoSystem::into_system(system)))
    }
}

/// The read-only system that returns whether an operation can run with the [`OperationArgs`] it
/// receives. Returned by [`Operation::availability`].
pub struct AvailabilitySystem(pub(crate) BoxedReadOnlySystem<OperationInput, bool>);

impl AvailabilitySystem {
    /// Boxes a read-only function or closure whose first parameter is
    /// [`InRef<OperationArgs>`](InRef).
    pub fn new<M, S>(system: S) -> Self
    where
        S: IntoSystem<OperationInput, bool, M, System: ReadOnlySystem>,
    {
        Self(Box::new(IntoSystem::into_system(system)))
    }
}

/// The read-only system that returns why an operation cannot run with the [`OperationArgs`] it
/// receives, or `None` when it gives no reason. Returned by [`Operation::unavailable_reason`].
pub struct ReasonSystem(pub(crate) BoxedReadOnlySystem<OperationInput, Option<String>>);

impl ReasonSystem {
    /// Boxes a read-only function or closure whose first parameter is
    /// [`InRef<OperationArgs>`](InRef).
    pub fn new<M, S>(system: S) -> Self
    where
        S: IntoSystem<OperationInput, Option<String>, M, System: ReadOnlySystem>,
    {
        Self(Box::new(IntoSystem::into_system(system)))
    }
}

/// What a run of an operation reports back, returned by its [`OperationSystem`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OperationOutcome {
    /// The operation ran to completion.
    Finished,
    /// The operation stopped without finishing. Nothing is rolled back: changes it made and
    /// commands it queued before returning still apply, and
    /// [`OperationRan`](crate::run::OperationRan) is still triggered.
    Canceled,
}

/// One declared parameter of an [`Operation`], listed in [`Operation::PARAMETERS`] or
/// [`OperationInfo::with_parameters`](crate::registry::OperationInfo::with_parameters).
///
/// A parameter has a name and a value type. An argument passed under that name must be a value
/// of that type, or a dynamic value, such as a
/// [`DynamicStruct`](bevy_reflect::structs::DynamicStruct), that [`FromReflect`] converts into
/// one. A concrete value of another type is rejected, even one with the same fields. Fields a
/// dynamic value leaves out take whatever `FromReflect` gives them.
///
/// ```
/// # use bevy_operations::operation::OperationParam;
/// const PARAMETERS: &[OperationParam] = &[
///     OperationParam::new::<f32>("factor", "How much to scale by").required(),
///     OperationParam::new::<bool>("relative", ""),
/// ];
/// assert_eq!(PARAMETERS[0].type_path(), "f32");
/// ```
#[derive(Clone)]
pub struct OperationParam {
    name: Cow<'static, str>,
    description: Cow<'static, str>,
    required: bool,
    type_info: fn() -> &'static TypeInfo,
    from_reflect: fn(&dyn PartialReflect) -> Option<Arc<dyn PartialReflect>>,
}

fn from_reflect<T: FromReflect + Reflect>(
    value: &dyn PartialReflect,
) -> Option<Arc<dyn PartialReflect>> {
    let value: Box<dyn PartialReflect> = Box::new(T::from_reflect(value)?);
    Some(Arc::from(value))
}

impl OperationParam {
    /// Creates an optional parameter that takes a `T`. Pass `""` for no description.
    pub const fn new<T: FromReflect + Reflect + Typed>(
        name: &'static str,
        description: &'static str,
    ) -> Self {
        Self {
            name: Cow::Borrowed(name),
            description: Cow::Borrowed(description),
            required: false,
            type_info: T::type_info,
            from_reflect: from_reflect::<T>,
        }
    }

    /// Creates an optional parameter that takes a `T`, from text built at runtime.
    pub fn owned<T: FromReflect + Reflect + Typed>(
        name: impl Into<Cow<'static, str>>,
        description: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            required: false,
            type_info: T::type_info,
            from_reflect: from_reflect::<T>,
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

    /// What the parameter does.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Whether a run without this argument is rejected.
    pub const fn is_required(&self) -> bool {
        self.required
    }

    /// The reflected type information of the value type.
    pub fn type_info(&self) -> &'static TypeInfo {
        (self.type_info)()
    }

    /// The full type path of the value type, such as `"glam::Vec3"`.
    pub fn type_path(&self) -> &'static str {
        self.type_info().type_path()
    }

    /// Turns `value` into the declared type with [`FromReflect`], or returns `None`.
    pub(crate) fn convert(&self, value: &dyn PartialReflect) -> Option<Arc<dyn PartialReflect>> {
        (self.from_reflect)(value)
    }
}

impl fmt::Debug for OperationParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OperationParam")
            .field("name", &self.name)
            .field("type_path", &self.type_path())
            .field("required", &self.required)
            .field("description", &self.description)
            .finish()
    }
}

impl PartialEq for OperationParam {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.description == other.description
            && self.required == other.required
            && self.type_info().type_id() == other.type_info().type_id()
    }
}

impl Eq for OperationParam {}
