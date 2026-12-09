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
/// [`register_operation`](crate::run::OperationsAppExt::register_operation), the systems built by
/// [`system`](Operation::system), [`run_if`](Operation::run_if) and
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
/// 1. checks the [`OperationArgs`] against [`PARAMETERS`](Operation::PARAMETERS) and fills in
///    defaults,
/// 2. runs the [`run_if`](Operation::run_if) condition, if there is one, and stops if it returns
///    `false`,
/// 3. runs the operation's system and applies the commands it queued,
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
///     fn system() -> OperationSystem {
///         OperationSystem::new(|_: InRef<OperationArgs>, mut score: ResMut<Score>| {
///             score.0 = 0;
///             OperationOutcome::Finished
///         })
///     }
///
///     fn run_if() -> Option<AvailabilitySystem> {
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

    /// Builds the system that does the work of the operation. It is called once, when the
    /// operation is registered, and does not run anything itself. The system it returns is
    /// registered in the world and runs each time the operation runs.
    fn system() -> OperationSystem;

    /// Builds the condition that decides whether the operation can run right now. `None`, the
    /// default, means it can always run.
    ///
    /// The condition is an ordinary read-only system, so besides the checked arguments it
    /// receives it can read anything in the world, such as resources or the results of a query.
    /// It runs before every run of the operation, which does not run when it returns `false`, and
    /// whenever a caller asks if the operation is available, such as a UI that disables a button.
    fn run_if() -> Option<AvailabilitySystem> {
        None
    }

    /// Builds the system that says in a few words why the operation cannot run, such as "Time is
    /// not paused". It runs only while [`run_if`](Operation::run_if) returns `false`. Defaults to
    /// `None`.
    fn unavailable_reason() -> Option<ReasonSystem> {
        None
    }
}

/// The system that runs an operation with its [`OperationArgs`] and returns an
/// [`OperationOutcome`]. Built by [`Operation::system`] or passed to
/// [`OperationRegistration::new`](crate::run::OperationRegistration::new).
pub struct OperationSystem(pub(crate) BoxedSystem<OperationInput, OperationOutcome>);

impl OperationSystem {
    /// Boxes a function or closure whose first parameter is [`InRef<OperationArgs>`](InRef).
    pub fn new<M>(system: impl IntoSystem<OperationInput, OperationOutcome, M>) -> Self {
        Self(Box::new(IntoSystem::into_system(system)))
    }
}

/// The read-only system that returns whether an operation can run with the [`OperationArgs`] it
/// receives and anything else it reads from the world. Built by [`Operation::run_if`] or passed to
/// [`OperationRegistration::run_if`](crate::run::OperationRegistration::run_if).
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
/// receives, or `None` when it gives no reason. Built by [`Operation::unavailable_reason`].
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
/// A parameter is required unless it is marked [`optional`](Self::optional) or built
/// [`with_default`](Self::with_default). A run that leaves out a required argument is rejected
/// with [`ArgumentProblem::Missing`](crate::args::ArgumentProblem::Missing). A missing optional
/// argument stays absent, and a missing argument that has a default is filled in before any of
/// the operation's systems run, so they can read it with
/// [`OperationArgs::required`](crate::args::OperationArgs::required).
///
/// ```
/// # use bevy_operations::operation::OperationParam;
/// const PARAMETERS: &[OperationParam] = &[
///     OperationParam::new::<f32>("factor", "How much to scale by"),
///     OperationParam::new::<bool>("relative", "").optional(),
///     OperationParam::with_default::<f32>("speed", "How fast to scale", &|| 1.0),
/// ];
/// assert_eq!(PARAMETERS[0].type_path(), "f32");
/// assert!(PARAMETERS[0].is_required());
/// assert!(PARAMETERS[1].is_optional());
/// assert!(PARAMETERS[2].has_default());
/// ```
#[derive(Clone)]
pub struct OperationParam {
    pub(crate) name: Cow<'static, str>,
    description: Cow<'static, str>,
    optional: bool,
    default: Option<&'static dyn DefaultValue>,
    type_info: fn() -> &'static TypeInfo,
    from_reflect: fn(&dyn PartialReflect) -> Option<Arc<dyn PartialReflect>>,
}

fn from_reflect<T: FromReflect + Reflect>(
    value: &dyn PartialReflect,
) -> Option<Arc<dyn PartialReflect>> {
    let value: Box<dyn PartialReflect> = Box::new(T::from_reflect(value)?);
    Some(Arc::from(value))
}

/// A function or closure that builds the default value of a parameter.
trait DefaultValue: Sync {
    fn value(&self) -> Box<dyn Reflect>;
}

impl<F, T> DefaultValue for F
where
    F: Fn() -> T + Sync,
    T: Reflect,
{
    fn value(&self) -> Box<dyn Reflect> {
        Box::new(self())
    }
}

impl OperationParam {
    /// Creates a required parameter that takes a `T`. Pass `""` for no description.
    pub const fn new<T: FromReflect + Reflect + Typed>(
        name: &'static str,
        description: &'static str,
    ) -> Self {
        Self {
            name: Cow::Borrowed(name),
            description: Cow::Borrowed(description),
            optional: false,
            default: None,
            type_info: T::type_info,
            from_reflect: from_reflect::<T>,
        }
    }

    /// Creates an optional parameter that takes a `T` and defaults to the value `default`
    /// returns. When a run leaves the argument out, it is set to a new default value before any
    /// of the operation's systems run.
    ///
    /// `default` is a reference to a function, or to a closure that captures nothing, such as
    /// `&|| 1.0`.
    pub const fn with_default<T: FromReflect + Reflect + Typed>(
        name: &'static str,
        description: &'static str,
        default: &'static (impl Fn() -> T + Sync),
    ) -> Self {
        Self {
            name: Cow::Borrowed(name),
            description: Cow::Borrowed(description),
            optional: true,
            default: Some(default),
            type_info: T::type_info,
            from_reflect: from_reflect::<T>,
        }
    }

    /// Creates a required parameter that takes a `T`, from text built at runtime.
    pub fn owned<T: FromReflect + Reflect + Typed>(
        name: impl Into<Cow<'static, str>>,
        description: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            optional: false,
            default: None,
            type_info: T::type_info,
            from_reflect: from_reflect::<T>,
        }
    }

    /// Marks the parameter as optional, so a run may leave the argument out.
    pub const fn optional(mut self) -> Self {
        self.optional = true;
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
        !self.optional
    }

    /// Whether a run may leave this argument out, because the parameter is optional or has a
    /// default.
    pub const fn is_optional(&self) -> bool {
        self.optional
    }

    /// Whether a missing argument is filled in with a default value.
    pub const fn has_default(&self) -> bool {
        self.default.is_some()
    }

    /// Builds a new default value, or returns `None` if the parameter has no default.
    pub fn default_value(&self) -> Option<Box<dyn Reflect>> {
        self.default.map(DefaultValue::value)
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
            .field("optional", &self.optional)
            .field("default", &self.default_value())
            .field("description", &self.description)
            .finish()
    }
}

/// Two parameters are equal when their names, descriptions, value types and whether they are
/// optional match, and both have no default or
/// [`reflect_partial_eq`](PartialReflect::reflect_partial_eq) says their default values are equal.
impl PartialEq for OperationParam {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.description == other.description
            && self.optional == other.optional
            && self.type_info().type_id() == other.type_info().type_id()
            && match (self.default_value(), other.default_value()) {
                (None, None) => true,
                (Some(a), Some(b)) => a.reflect_partial_eq(b.as_partial_reflect()) == Some(true),
                _ => false,
            }
    }
}
