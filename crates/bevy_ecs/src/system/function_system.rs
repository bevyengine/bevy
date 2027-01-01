use crate::{
    change_detection::{CheckChangeTicks, Tick},
    error::{BevyError, Result},
    prelude::FromWorld,
    schedule::{InternedSystemSet, SystemSet},
    system::{
        check_system_change_tick, FromInput, ReadOnlySystemParam, System, SystemAccess, SystemIn,
        SystemInput, SystemParam, SystemParamAccessConflict, SystemParamExclusivity,
        SystemParamItem,
    },
    world::{unsafe_world_cell::UnsafeWorldCell, DeferredWorld, World, WorldId},
};

use alloc::{borrow::Cow, format, string::String, vec, vec::Vec};
use bevy_utils::prelude::DebugName;
use core::{marker::PhantomData, mem::DropGuard};
use variadics_please::all_tuples;

#[cfg(feature = "trace")]
use tracing::{info_span, Span};

#[cfg(feature = "trace")]
use alloc::string::ToString as _;

use super::{
    IntoSystem, ReadOnlySystem, RunSystemError, SystemParamBuilder, SystemParamValidationError,
    SystemStateFlags,
};

/// The metadata of a [`System`].
#[derive(Clone)]
pub struct SystemMeta {
    pub(crate) name: DebugName,
    // NOTE: this must be kept private. making a SystemMeta non-send is irreversible to prevent
    // SystemParams from overriding each other
    flags: SystemStateFlags,
    /// Present when a `DeferredWorld` registered access to the world queue.
    /// Stores whether the last run left commands in that queue.
    pub(super) deferred_world: Option<bool>,
    pub(crate) last_run: Tick,
    #[cfg(feature = "trace")]
    pub(crate) system_span: Span,
    #[cfg(feature = "trace")]
    pub(crate) commands_span: Span,
}

impl SystemMeta {
    pub(crate) fn new<T>() -> Self {
        let name = DebugName::type_name::<T>();
        Self {
            // These spans are initialized during plugin build, so we set the parent to `None` to prevent
            // them from being children of the span that is measuring the plugin build time.
            #[cfg(feature = "trace")]
            system_span: info_span!(parent: None, "system", name = name.clone().to_string()),
            #[cfg(feature = "trace")]
            commands_span: info_span!(parent: None, "system_commands", name = name.clone().to_string()),
            name,
            flags: SystemStateFlags::empty(),
            deferred_world: None,
            last_run: Tick::new(0),
        }
    }

    /// Returns the system's name
    #[inline]
    pub fn name(&self) -> &DebugName {
        &self.name
    }

    /// Returns the system's state flags
    pub fn flags(&self) -> SystemStateFlags {
        self.flags
    }

    /// Sets the name of this system.
    ///
    /// Useful to give closure systems more readable and unique names for debugging and tracing.
    #[inline]
    pub fn set_name(&mut self, new_name: impl Into<Cow<'static, str>>) {
        let new_name: Cow<'static, str> = new_name.into();
        #[cfg(feature = "trace")]
        {
            let name = new_name.as_ref();
            self.system_span = info_span!(parent: None, "system", name = name);
            self.commands_span = info_span!(parent: None, "system_commands", name = name);
        }
        self.name = new_name.into();
    }

    /// Gets the last time this system was run.
    #[inline]
    pub fn get_last_run(&self) -> Tick {
        self.last_run
    }

    /// Sets the last time this system was run.
    #[inline]
    pub fn set_last_run(&mut self, last_run: Tick) {
        self.last_run = last_run;
    }

    /// Returns true if the system is [`Send`].
    #[inline]
    pub fn is_send(&self) -> bool {
        !self.flags.intersects(SystemStateFlags::NON_SEND)
    }

    /// Sets the system to be not [`Send`].
    ///
    /// This is irreversible.
    #[inline]
    pub fn set_non_send(&mut self) {
        self.flags |= SystemStateFlags::NON_SEND;
    }

    /// Returns true if the system has deferred [`SystemParam`]'s
    #[inline]
    pub fn has_deferred(&self) -> bool {
        self.flags.intersects(SystemStateFlags::DEFERRED)
    }

    /// Marks the system as having deferred buffers like [`Commands`](`super::Commands`)
    /// This lets the scheduler insert [`ApplyDeferred`](`crate::prelude::ApplyDeferred`) systems automatically.
    #[inline]
    pub fn set_has_deferred(&mut self) {
        self.flags |= SystemStateFlags::DEFERRED;
    }
}

// TODO: Actually use this in FunctionSystem. We should probably only do this once Systems are constructed using a World reference
// (to avoid the need for unwrapping to retrieve SystemMeta)
/// Holds on to persistent state required to drive [`SystemParam`] for a [`System`].
///
/// This is a powerful and convenient tool for working with exclusive world access,
/// allowing you to fetch data from the [`World`] as if you were running a [`System`].
/// However, simply calling `world::run_system(my_system)` using a [`World::run_system`](World::run_system)
/// can be significantly simpler and ensures that change detection and command flushing work as expected.
///
/// Borrow-checking is handled for you, allowing you to mutably access multiple compatible system parameters at once,
/// and arbitrary system parameters (like [`MessageWriter`](crate::message::MessageWriter)) can be conveniently fetched.
///
/// For an alternative approach to split mutable access to the world, see [`World::resource_scope`].
///
/// # Warning
///
/// [`SystemState`] values created can be cached to improve performance,
/// and *must* be cached and reused in order for system parameters that rely on local state to work correctly.
/// These include:
/// - [`Added`](crate::query::Added), [`Changed`](crate::query::Changed) and [`Spawned`](crate::query::Spawned) query filters
/// - [`Local`](crate::system::Local) variables that hold state
/// - [`MessageReader`](crate::message::MessageReader) system parameters, which rely on a [`Local`](crate::system::Local) to track which messages have been seen
///
/// Note that this is automatically handled for you when using a [`World::run_system`](World::run_system).
///
/// # Example
///
/// Basic usage:
/// ```
/// # use bevy_ecs::prelude::*;
/// # use bevy_ecs::system::SystemState;
/// #
/// # #[derive(Message)]
/// # struct MyMessage;
/// # #[derive(Resource)]
/// # struct MyResource(u32);
/// #
/// # #[derive(Component)]
/// # struct MyComponent;
/// #
/// // Work directly on the `World`
/// let mut world = World::new();
/// world.init_resource::<Messages<MyMessage>>();
///
/// // Construct a `SystemState` struct, passing in a tuple of `SystemParam`
/// // as if you were writing an ordinary system.
/// let mut system_state: SystemState<(
///     MessageWriter<MyMessage>,
///     Option<ResMut<MyResource>>,
///     Query<&MyComponent>,
/// )> = SystemState::new(&mut world);
///
/// // Use system_state.get_mut(&mut world) and unpack your system parameters into variables!
/// // system_state.get(&world) provides read-only versions of your system parameters instead.
/// let (message_writer, maybe_resource, query) = system_state.get_mut(&mut world).unwrap();
///
/// // If you are using `Commands`, you can choose when you want to apply them to the world.
/// // You need to manually call `.apply(world)` on the `SystemState` to apply them.
/// ```
/// Caching:
/// ```
/// # use bevy_ecs::prelude::*;
/// # use bevy_ecs::system::SystemState;
/// # use bevy_ecs::message::Messages;
/// #
/// # #[derive(Message)]
/// # struct MyMessage;
/// #[derive(Resource)]
/// struct CachedSystemState {
///     message_state: SystemState<MessageReader<'static, 'static, MyMessage>>,
/// }
///
/// // Create and store a system state once
/// let mut world = World::new();
/// world.init_resource::<Messages<MyMessage>>();
/// let initial_state: SystemState<MessageReader<MyMessage>> = SystemState::new(&mut world);
///
/// // The system state is cached in a resource
/// world.insert_resource(CachedSystemState {
///     message_state: initial_state,
/// });
///
/// // Later, fetch the cached system state, saving on overhead
/// world.resource_scope(|world, mut cached_state: Mut<CachedSystemState>| {
///     let mut message_reader = cached_state.message_state.get_mut(world).unwrap();
///
///     for message in message_reader.read() {
///         println!("Hello World!");
///     }
/// });
/// ```
/// Exclusive System:
/// ```
/// # use bevy_ecs::prelude::*;
/// # use bevy_ecs::system::SystemState;
/// #
/// # #[derive(Message)]
/// # struct MyMessage;
/// #
/// fn exclusive_system(world: &mut World, system_state: &mut SystemState<MessageReader<MyMessage>>) {
///     let mut message_reader = system_state.get_mut(world).unwrap();
///
///     for message in message_reader.read() {
///         println!("Hello World!");
///     }
/// }
/// ```
pub struct SystemState<Param: SystemParam + 'static> {
    meta: SystemMeta,
    param_state: Param::State,
    world_id: WorldId,
}

// Allow closure arguments to be inferred.
// For a closure to be used as a `SystemParamFunction`, it needs to be generic in any `'w` or `'s` lifetimes.
// Rust will only infer a closure to be generic over lifetimes if it's passed to a function with a Fn constraint.
// So, generate a function for each arity with an explicit `FnMut` constraint to enable higher-order lifetimes,
// along with a regular `SystemParamFunction` constraint to allow the system to be built.
macro_rules! impl_build_system {
    ($(#[$meta:meta])* $($param: ident),*) => {
        $(#[$meta])*
        impl<$($param: SystemParam),*> SystemState<($($param,)*)> {
            /// Create a [`FunctionSystem`] from a [`SystemState`].
            /// This method signature allows type inference of closure parameters for a system with no input.
            /// You can use [`SystemState::build_system_with_input()`] if you have input, or [`SystemState::build_any_system()`] if you don't need type inference.
            #[inline]
            pub fn build_system<
                InnerOut: IntoResult<Out>,
                Out,
                Marker,
                F: FnMut($(SystemParamItem<$param>),*) -> InnerOut
                    + SystemParamFunction<Marker, In = (), Out = InnerOut, Param = ($($param,)*)>
            >
            (
                self,
                func: F,
            ) -> FunctionSystem<Marker, (), Out, F>
            {
                self.build_any_system(func)
            }

            /// Create a [`FunctionSystem`] from a [`SystemState`].
            /// This method signature allows type inference of closure parameters for a system with input.
            /// You can use [`SystemState::build_system()`] if you have no input, or [`SystemState::build_any_system()`] if you don't need type inference.
            #[inline]
            pub fn build_system_with_input<
                InnerIn: SystemInput + FromInput<In>,
                In: SystemInput,
                InnerOut: IntoResult<Out>,
                Out,
                Marker,
                F: FnMut(InnerIn, $(SystemParamItem<$param>),*) -> InnerOut
                    + SystemParamFunction<Marker, In = InnerIn, Out = InnerOut, Param = ($($param,)*)>
            >
            (
                self,
                func: F,
            ) -> FunctionSystem<Marker, In, Out, F> {
                self.build_any_system(func)
            }
        }
    }
}

all_tuples!(
    #[doc(fake_variadic)]
    impl_build_system,
    0,
    16,
    P
);

impl<Param: SystemParam> SystemState<Param> {
    /// Creates a new [`SystemState`] with default state.
    #[track_caller]
    pub fn new(world: &mut World) -> Self {
        let mut meta = SystemMeta::new::<Param>();
        meta.last_run = world.change_tick().relative_to(Tick::MAX);
        let param_state = Param::init_state(world);
        // We need to call `init_access` to ensure there are no panics from conflicts within `Param`,
        // even though we don't use the calculated access.
        init_param_or_panic::<Param>(&param_state, &mut meta, world.into());
        Self {
            meta,
            param_state,
            world_id: world.id(),
        }
    }

    /// Create a [`SystemState`] from a [`SystemParamBuilder`]
    pub(crate) fn from_builder(world: &mut World, builder: impl SystemParamBuilder<Param>) -> Self {
        let mut meta = SystemMeta::new::<Param>();
        meta.last_run = world.change_tick().relative_to(Tick::MAX);
        let param_state = builder.build(world);
        // We need to call `init_access` to ensure there are no panics from conflicts within `Param`,
        // even though we don't use the calculated access.
        init_param_or_panic::<Param>(&param_state, &mut meta, world.into());
        Self {
            meta,
            param_state,
            world_id: world.id(),
        }
    }

    /// Create a [`FunctionSystem`] from a [`SystemState`].
    /// This method signature allows any system function, but the compiler will not perform type inference on closure parameters.
    /// You can use [`SystemState::build_system()`] or [`SystemState::build_system_with_input()`] to get type inference on parameters.
    #[inline]
    pub fn build_any_system<Marker, In, Out, F>(self, func: F) -> FunctionSystem<Marker, In, Out, F>
    where
        In: SystemInput,
        F: SystemParamFunction<Marker, In: FromInput<In>, Out: IntoResult<Out>, Param = Param>,
    {
        FunctionSystem::new(
            func,
            self.meta,
            Some(FunctionSystemState {
                param: self.param_state,
                world_id: self.world_id,
            }),
        )
    }

    /// Gets the metadata for this instance.
    #[inline]
    pub fn meta(&self) -> &SystemMeta {
        &self.meta
    }

    /// Gets the metadata for this instance.
    #[inline]
    pub fn meta_mut(&mut self) -> &mut SystemMeta {
        &mut self.meta
    }

    /// Retrieve the [`SystemParam`] values. This can only be called when all parameters are read-only.
    ///
    /// Returns an error if system parameter validation fails.
    #[inline]
    pub fn get<'w, 's>(
        &'s mut self,
        world: &'w World,
    ) -> Result<SystemParamItem<'w, 's, Param>, SystemParamValidationError>
    where
        Param: ReadOnlySystemParam,
    {
        self.validate_world(world.id());
        // SAFETY: Param is read-only and doesn't allow mutable access to World.
        // It also matches the World this SystemState was created with.
        unsafe { self.get_unchecked(world.as_unsafe_world_cell_readonly()) }
    }

    /// Retrieve the mutable [`SystemParam`] values.
    ///
    /// Returns an error if system parameter validation fails.
    #[inline]
    #[track_caller]
    pub fn get_mut<'w, 's>(
        &'s mut self,
        world: &'w mut World,
    ) -> Result<SystemParamItem<'w, 's, Param>, SystemParamValidationError> {
        self.validate_world(world.id());
        // SAFETY: World is uniquely borrowed and matches the World this SystemState was created with.
        unsafe { self.get_unchecked(world.as_unsafe_world_cell()) }
    }

    /// Applies all state queued up for [`SystemParam`] values. For example, this will apply commands queued up
    /// by a [`Commands`](`super::Commands`) parameter to the given [`World`].
    /// This function should be called manually after the values returned by [`SystemState::get`] and [`SystemState::get_mut`]
    /// are finished being used.
    pub fn apply(&mut self, world: &mut World) {
        Param::apply(&mut self.param_state, &self.meta, world);
    }

    /// Returns `true` if `world_id` matches the [`World`] that was used to call [`SystemState::new`].
    /// Otherwise, this returns false.
    #[inline]
    pub fn matches_world(&self, world_id: WorldId) -> bool {
        self.world_id == world_id
    }

    /// Asserts that the [`SystemState`] matches the provided world.
    #[inline]
    #[track_caller]
    fn validate_world(&self, world_id: WorldId) {
        #[inline(never)]
        #[track_caller]
        #[cold]
        fn panic_mismatched(this: WorldId, other: WorldId) -> ! {
            panic!("Encountered a mismatched World. This SystemState was created from {this:?}, but a method was called using {other:?}.");
        }

        if !self.matches_world(world_id) {
            panic_mismatched(self.world_id, world_id);
        }
    }

    /// Retrieve the [`SystemParam`] values.
    ///
    /// Returns an error if system parameter validation fails.
    ///
    /// # Safety
    /// This call might access any of the input parameters in a way that violates Rust's mutability rules. Make sure the data
    /// access is safe in the context of global [`World`] access. The passed-in [`World`] _must_ be the [`World`] the [`SystemState`] was
    /// created with.
    #[inline]
    #[track_caller]
    pub unsafe fn get_unchecked<'w, 's>(
        &'s mut self,
        world: UnsafeWorldCell<'w>,
    ) -> Result<SystemParamItem<'w, 's, Param>, SystemParamValidationError> {
        let change_tick = world.increment_change_tick();
        // SAFETY: The invariants are upheld by the caller.
        unsafe { self.fetch(world, change_tick) }
    }

    /// # Safety
    /// This call might access any of the input parameters in a way that violates Rust's mutability rules. Make sure the data
    /// access is safe in the context of global [`World`] access. The passed-in [`World`] _must_ be the [`World`] the [`SystemState`] was
    /// created with.
    #[inline]
    #[track_caller]
    unsafe fn fetch<'w, 's>(
        &'s mut self,
        world: UnsafeWorldCell<'w>,
        change_tick: Tick,
    ) -> Result<SystemParamItem<'w, 's, Param>, SystemParamValidationError> {
        // SAFETY: The invariants are upheld by the caller.
        let param =
            unsafe { Param::get_param(&mut self.param_state, &self.meta, world, change_tick) }?;
        self.meta.last_run = change_tick;
        Ok(param)
    }

    /// Returns a reference to the current system param states.
    pub fn param_state(&self) -> &Param::State {
        &self.param_state
    }

    /// Returns a mutable reference to the current system param states.
    /// Marked as unsafe because modifying the system states may result in violation to certain
    /// assumptions made by the [`SystemParam`]. Use with care.
    ///
    /// # Safety
    /// Modifying the system param states may have unintended consequences.
    /// The param state is generally considered to be owned by the [`SystemParam`]. Modifications
    /// should respect any invariants as required by the [`SystemParam`].
    /// For example, modifying the system state of [`ResMut`](crate::system::ResMut) will obviously create issues.
    pub unsafe fn param_state_mut(&mut self) -> &mut Param::State {
        &mut self.param_state
    }
}

impl<Param: SystemParam> FromWorld for SystemState<Param> {
    fn from_world(world: &mut World) -> Self {
        Self::new(world)
    }
}

/// The [`System`] counter part of an ordinary function.
///
/// You get this by calling [`IntoSystem::into_system`]  on a function that only accepts
/// [`SystemParam`]s. The output of the system becomes the functions return type, while the input
/// becomes the functions first parameter or `()` if no such parameter exists.
///
/// [`FunctionSystem`] must be `.initialized` before they can be run.
///
/// The [`Clone`] implementation for [`FunctionSystem`] returns a new instance which
/// is NOT initialized. The cloned system must also be `.initialized` before it can be run.
pub struct FunctionSystem<Marker, In, Out, F>
where
    F: SystemParamFunction<Marker>,
{
    func: F,
    #[cfg(feature = "hotpatching")]
    current_ptr: subsecond::HotFnPtr,
    state: Option<FunctionSystemState<F::Param>>,
    system_meta: SystemMeta,
    /// Runtime fallback for taking a different change ticking approach for exclusive systems
    /// when [`SystemParam::EXCLUSIVITY`] is [`SystemParamExclusivity::Dynamic`]; external users
    /// should use [`SystemAccess::is_exclusive`] via [`System::initialize`] instead.
    is_exclusive: bool,
    // NOTE: PhantomData<fn()-> T> gives this safe Send/Sync impls
    marker: PhantomData<fn(In) -> (Marker, Out)>,
}

/// The state of a [`FunctionSystem`], which must be initialized with
/// [`System::initialize`] before the system can be run. A panic will occur if
/// the system is run without being initialized.
struct FunctionSystemState<P: SystemParam> {
    /// The cached state of the system's [`SystemParam`]s.
    param: P::State,
    /// The id of the [`World`] this system was initialized with. If the world
    /// passed to [`System::run_unsafe`] does not match
    /// this id, a panic will occur.
    world_id: WorldId,
}

impl<Marker, In, Out, F> FunctionSystem<Marker, In, Out, F>
where
    F: SystemParamFunction<Marker>,
{
    #[inline]
    fn new(func: F, system_meta: SystemMeta, state: Option<FunctionSystemState<F::Param>>) -> Self {
        Self {
            func,
            #[cfg(feature = "hotpatching")]
            current_ptr: subsecond::HotFn::current(<F as SystemParamFunction<Marker>>::run)
                .ptr_address(),
            state,
            system_meta,
            is_exclusive: false,
            marker: PhantomData,
        }
    }

    /// Return this system with a new name.
    ///
    /// Useful to give closure systems more readable and unique names for debugging and tracing.
    ///
    /// # Example
    ///
    /// ```
    /// # use bevy_utils::DebugName;
    /// # use bevy_ecs::prelude::*;
    /// # use bevy_ecs::system::{RunSystemOnce, SystemName};
    /// # let mut world = World::new();
    /// let function = |name: SystemName| {
    ///     assert_eq!(name.name(), DebugName::borrowed("system name"));
    /// };
    /// let system = IntoSystem::into_system(function).with_name("system name");
    /// let name = world.run_system_once(system).unwrap();
    /// ```
    pub fn with_name(mut self, new_name: impl Into<Cow<'static, str>>) -> Self {
        self.system_meta.set_name(new_name.into());
        self
    }
}

// De-initializes the cloned system.
impl<Marker, In, Out, F> Clone for FunctionSystem<Marker, In, Out, F>
where
    F: SystemParamFunction<Marker> + Clone,
{
    fn clone(&self) -> Self {
        Self {
            func: self.func.clone(),
            #[cfg(feature = "hotpatching")]
            current_ptr: subsecond::HotFn::current(<F as SystemParamFunction<Marker>>::run)
                .ptr_address(),
            state: None,
            system_meta: SystemMeta::new::<F>(),
            is_exclusive: false,
            marker: PhantomData,
        }
    }
}

/// Registers any [`World`] access used by the given [`SystemParam`].
///
/// This method will panic with a descriptive message if [`SystemParam::init_access`] returns [`Err`].
fn init_param_or_panic<P: SystemParam>(
    state: &P::State,
    system_meta: &mut SystemMeta,
    world: UnsafeWorldCell,
) -> SystemAccess {
    let mut access = SystemAccess::default();
    system_meta.deferred_world = None;
    P::init_access(state, system_meta, &mut access).unwrap_or_else(|err2| {
        if DebugName::ENABLED {
            // Find the other conflicting parameter.
            // By initializing `access` with the access of the later parameter,
            // the earlier one will detect the conflict instead.
            let mut access = err2.access.clone();
            let err1 = P::init_access(state, system_meta, &mut access).err();
            panic_for_param_conflict(system_meta.name(), world, err1, err2);
        }
        // The ordinary panic message includes multiple `DebugName`s,
        // each of which would be replaced with an "Enable the debug feature" message.
        // Don't even bother calling `init_access` again if we can't use the parameter name.
        panic_for_param_conflict_no_debug(err2);
    });
    debug_assert!(
        match P::EXCLUSIVITY {
            SystemParamExclusivity::Always => access.is_exclusive(),
            SystemParamExclusivity::Never => !access.is_exclusive(),
            SystemParamExclusivity::Dynamic => true,
        },
        "`SystemParam::EXCLUSIVITY` ({:?}) does not match `SystemAccess::is_exclusive()` ({}) for system `{}`",
        P::EXCLUSIVITY,
        access.is_exclusive(),
        system_meta.name(),
    );
    access
}

/// Formats a helpful panic message for conflicting [`SystemParam`] access.
///
/// This is separate from [`init_param_or_panic`] so that it is not monomorphized for each [`SystemParam`] type.
#[cold]
fn panic_for_param_conflict(
    system_name: &DebugName,
    world: UnsafeWorldCell<'_>,
    err1: Option<SystemParamAccessConflict>,
    err2: SystemParamAccessConflict,
) -> ! {
    let err1 =
        err1.expect("System param with internal access conflict must always report a conflict");

    let conflicts = err1.access.get_conflicts(&err2.access);
    let mut accesses = conflicts.format_conflict_list(world);
    // Access list may be empty (if access to all components requested)
    if !accesses.is_empty() {
        accesses.insert_str(0, " on component(s) ");
    }

    let code = if let Some(code) = err1.code
        && Some(code) == err2.code
    {
        code
    } else if err1.access.is_exclusive() || err2.access.is_exclusive() {
        "B0008"
    } else {
        "B0007"
    };
    let code_lower = code.to_ascii_lowercase();

    // Check if both parameters were the same.
    // Only consider parameters duplicates if the name *and* access matches.
    // Just checking the name will give false positives with nested queries.
    let remove_duplicate = (err1.param == err2.param && err1.access == err2.access)
        .then_some(DebugName::borrowed("Removing the duplicate parameter"));

    let mut suggestions = err1
        .suggestions
        .iter()
        .chain(&err2.suggestions)
        .collect::<Vec<_>>();
    // Remove duplicate suggestions so that we don't suggest "Using `Without<T>`" twice for conflicting queries.
    suggestions.sort_by_key(|s| &***s);
    suggestions.dedup();

    let suggestions = suggestions
        .into_iter()
        .chain(&remove_duplicate)
        .map(|s| format!("* {s}\n"))
        .collect::<String>();

    panic!(
        concat!(
            "error[{}]: `{}` and `{}` parameters in system `{}` conflict{}.\n",
            "Consider:\n",
            "{}",
            "* Merging conflicting parameters into a `ParamSet`\n",
            "See: https://bevy.org/learn/errors/{}",
        ),
        code,
        err1.param.shortname(),
        err2.param.shortname(),
        system_name,
        accesses,
        suggestions,
        code_lower,
    );
}

/// Formats a simple panic message for conflicting [`SystemParam`] access when debug strings are not available.
///
/// This is separate from [`init_param_or_panic`] so that it is not monomorphized for each [`SystemParam`] type.
#[cold]
fn panic_for_param_conflict_no_debug(err2: SystemParamAccessConflict) -> ! {
    let code = err2.code.unwrap_or("B0007");
    let code_lower = code.to_ascii_lowercase();
    panic!(
        concat!(
            "error[{}]: System parameter access conflict.\n",
            "Enable the `debug` feature to see the system and parameter names.\n",
            "See: https://bevy.org/learn/errors/{}"
        ),
        code, code_lower
    );
}

/// A marker type used to distinguish regular function systems from exclusive function systems.
#[doc(hidden)]
pub struct IsFunctionSystem;

impl<Marker, In, Out, F> IntoSystem<In, Out, (IsFunctionSystem, Marker)> for F
where
    Marker: 'static,
    In: SystemInput + 'static,
    Out: 'static,
    F: SystemParamFunction<Marker, In: FromInput<In>, Out: IntoResult<Out>>,
{
    type System = FunctionSystem<Marker, In, Out, F>;
    fn into_system(func: Self) -> Self::System {
        FunctionSystem::new(func, SystemMeta::new::<F>(), None)
    }
}

/// A type that may be converted to the output of a [`System`].
/// This is used to allow systems to return either a plain value or a [`Result`].
pub trait IntoResult<Out>: Sized {
    /// Converts this type into the system output type.
    fn into_result(self) -> Result<Out, RunSystemError>;
}

impl<T> IntoResult<T> for T {
    fn into_result(self) -> Result<T, RunSystemError> {
        Ok(self)
    }
}

impl<T> IntoResult<T> for Result<T, RunSystemError> {
    fn into_result(self) -> Result<T, RunSystemError> {
        self
    }
}

impl<T> IntoResult<T> for Result<T, BevyError> {
    fn into_result(self) -> Result<T, RunSystemError> {
        Ok(self?)
    }
}

// The `!` impl can't be generic in `Out`, since that would overlap with
// `impl<T> IntoResult<T> for T` when `T` = `!`.
// Use explicit impls for `()` and `bool` so diverging functions
// can be used for systems and conditions.
impl IntoResult<()> for ! {
    fn into_result(self) -> Result<(), RunSystemError> {
        self
    }
}

impl IntoResult<bool> for ! {
    fn into_result(self) -> Result<bool, RunSystemError> {
        self
    }
}

impl<Marker, In, Out, F> FunctionSystem<Marker, In, Out, F>
where
    F: SystemParamFunction<Marker>,
{
    /// Message shown when a system isn't initialized
    // When lines get too long, rustfmt can sometimes refuse to format them.
    // Work around this by storing the message separately.
    const ERROR_UNINITIALIZED: &'static str =
        "System's state was not found. Did you forget to initialize this system before running it?";
}

impl<Marker, In, Out, F> System for FunctionSystem<Marker, In, Out, F>
where
    Marker: 'static,
    In: SystemInput + 'static,
    Out: 'static,
    F: SystemParamFunction<Marker, In: FromInput<In>, Out: IntoResult<Out>>,
{
    type In = In;
    type Out = Out;

    #[inline]
    fn name(&self) -> DebugName {
        self.system_meta.name.clone()
    }

    #[inline]
    fn flags(&self) -> SystemStateFlags {
        self.system_meta.flags
    }

    #[inline]
    unsafe fn run_unsafe(
        &mut self,
        input: SystemIn<'_, Self>,
        world: UnsafeWorldCell,
    ) -> Result<Self::Out, RunSystemError> {
        #[cfg(feature = "trace")]
        let _span_guard = self.system_meta.system_span.enter();

        let input = F::In::from_inner(input);

        let state = self.state.as_mut().expect(Self::ERROR_UNINITIALIZED);
        assert_eq!(state.world_id, world.id(), "Encountered a mismatched World. A System cannot be used with Worlds other than the one it was initialized with.");

        // Avoid eagerly loading `self.is_exclusive` when `F::Param::EXCLUSIVITY` is known statically.
        let is_exclusive = match F::Param::EXCLUSIVITY {
            SystemParamExclusivity::Always => true,
            SystemParamExclusivity::Never => false,
            SystemParamExclusivity::Dynamic => self.is_exclusive,
        };

        let (change_tick, _guard) = if is_exclusive {
            // SAFETY:
            // - If `F::Param::EXCLUSIVITY` is `SystemParamExclusivity::Always`, `F::Param`'s
            //   safety contract guarantees that `init_access` registered `SystemAccess::Exclusive`.
            // - Otherwise, `self.is_exclusive` was computed from `SystemAccess::is_exclusive`
            //   in `initialize`.
            // - Therefore, this exclusive system has sole access to the world.
            let exclusive_world = unsafe { world.world_mut() };
            let change_tick = exclusive_world.change_tick();
            let previous_tick = exclusive_world.last_change_tick();
            exclusive_world.last_change_tick = self.system_meta.last_run;

            (
                change_tick,
                // This guard is used by exclusive systems to temporarily set the world's
                // last change tick to the system's last run tick, and then restore it
                // when the system finishes running, regardless of whether the system
                // completes successfully or panics.
                // By setting the change tick in the drop impl, we ensure that
                // the change tick gets reset even if a panic occurs during the scope.
                Some(DropGuard::new((), move |()| {
                    // SAFETY: The guard was only created under exclusive access to
                    // the world, and nothing else is accessing the world mutably
                    // when this drop occurs.
                    let world = unsafe { world.world_mut() };
                    world.last_change_tick = previous_tick;
                })),
            )
        } else {
            (world.increment_change_tick(), None)
        };

        // SAFETY:
        // - The above assert ensures the world matches.
        // - All world accesses used by `F::Param` have been registered, so the caller
        //   will ensure that there are no data access conflicts.
        let params = unsafe {
            F::Param::get_param(&mut state.param, &self.system_meta, world, change_tick)
        }?;

        #[cfg(feature = "hotpatching")]
        let out = {
            let mut hot_fn = subsecond::HotFn::current(<F as SystemParamFunction<Marker>>::run);
            // SAFETY:
            // - pointer used to call is from the current jump table
            unsafe {
                hot_fn
                    .try_call_with_ptr(self.current_ptr, (&mut self.func, input, params))
                    .expect("Error calling hotpatched system. Run a full rebuild")
            }
        };
        #[cfg(not(feature = "hotpatching"))]
        let out = self.func.run(input, params);

        if is_exclusive {
            // SAFETY: The system has exclusive access to the world.
            let world = unsafe { world.world_mut() };
            world.flush();
            self.system_meta.last_run = world.increment_change_tick();
        } else {
            self.system_meta.last_run = change_tick;
        }
        if let Some(pending) = &mut self.system_meta.deferred_world {
            // SAFETY: Only `DeferredWorld` sets this flag, after registering
            // write access to the entire world. Its borrow has now ended.
            *pending = !unsafe { world.command_queue_is_empty() };
        }
        IntoResult::into_result(out)
    }

    #[inline]
    fn refresh_hotpatch(&mut self) {
        #[cfg(feature = "hotpatching")]
        {
            let new = subsecond::HotFn::current(F::run).ptr_address();
            if new != self.current_ptr {
                log::debug!("system {} hotpatched", self.name());
            }
            self.current_ptr = new;
        }
    }

    #[inline]
    fn has_pending_deferred(&mut self, world_has_commands: bool) -> bool {
        if !self.system_meta.has_deferred() {
            return false;
        }
        let state = &mut self.state.as_mut().expect(Self::ERROR_UNINITIALIZED).param;
        let world_has_commands =
            world_has_commands || self.system_meta.deferred_world == Some(true);
        F::Param::has_pending_deferred(state, world_has_commands)
    }

    #[inline]
    fn apply_deferred(&mut self, world: &mut World) {
        let param_state = &mut self.state.as_mut().expect(Self::ERROR_UNINITIALIZED).param;
        F::Param::apply(param_state, &self.system_meta, world);
        if let Some(pending) = &mut self.system_meta.deferred_world {
            *pending = !world.command_queue_is_empty();
        }
    }

    #[inline]
    fn queue_deferred(&mut self, world: DeferredWorld) {
        let param_state = &mut self.state.as_mut().expect(Self::ERROR_UNINITIALIZED).param;
        F::Param::queue(param_state, &self.system_meta, world);
    }

    #[inline]
    fn initialize(&mut self, world: &mut World) -> SystemAccess {
        if let Some(state) = &self.state {
            assert_eq!(
                state.world_id,
                world.id(),
                "System built with a different world than the one it was added to.",
            );
        }
        let state = self.state.get_or_insert_with(|| FunctionSystemState {
            param: F::Param::init_state(world),
            world_id: world.id(),
        });
        #[cfg(feature = "trace")]
        {
            // Only a schedule's own span becomes the parent, never e.g. the "plugin build" span.
            let parent = Span::current();
            if parent.metadata().is_some_and(|m| m.name() == "schedule") {
                let name = self.system_meta.name.clone().to_string();
                self.system_meta.system_span = info_span!(parent: &parent, "system", name = name);
            }
        }
        self.system_meta.last_run = world.change_tick().relative_to(Tick::MAX);
        let access =
            init_param_or_panic::<F::Param>(&state.param, &mut self.system_meta, world.into());
        self.is_exclusive = access.is_exclusive();
        access
    }

    #[inline]
    fn check_change_tick(&mut self, check: CheckChangeTicks) {
        check_system_change_tick(
            &mut self.system_meta.last_run,
            check,
            self.system_meta.name.clone(),
        );
    }

    fn default_system_sets(&self) -> Vec<InternedSystemSet> {
        let set = crate::schedule::SystemTypeSet::<F>::new();
        vec![set.intern()]
    }

    fn get_last_run(&self) -> Tick {
        self.system_meta.last_run
    }

    fn set_last_run(&mut self, last_run: Tick) {
        self.system_meta.last_run = last_run;
    }
}

// SAFETY: `F`'s param is [`ReadOnlySystemParam`], so this system will only read from the world.
unsafe impl<Marker, In, Out, F> ReadOnlySystem for FunctionSystem<Marker, In, Out, F>
where
    Marker: 'static,
    In: SystemInput + 'static,
    Out: 'static,
    F: SystemParamFunction<
        Marker,
        In: FromInput<In>,
        Out: IntoResult<Out>,
        Param: ReadOnlySystemParam,
    >,
{
}

/// A trait implemented for all functions that can be used as [`System`]s.
///
/// This trait can be useful for making your own systems which accept other systems,
/// sometimes called higher order systems.
///
/// This should be used in combination with [`ParamSet`] when calling other systems
/// within your system.
/// Using [`ParamSet`] in this case avoids [`SystemParam`] collisions.
///
/// # Example
///
/// To create something like [`PipeSystem`], but in entirely safe code.
///
/// ```
/// use std::num::ParseIntError;
///
/// use bevy_ecs::prelude::*;
/// use bevy_ecs::system::StaticSystemInput;
///
/// /// Pipe creates a new system which calls `a`, then calls `b` with the output of `a`
/// pub fn pipe<A, B, AMarker, BMarker>(
///     mut a: A,
///     mut b: B,
/// ) -> impl FnMut(StaticSystemInput<A::In>, ParamSet<(A::Param, B::Param)>) -> B::Out
/// where
///     // We need A and B to be systems, add those bounds
///     A: SystemParamFunction<AMarker>,
///     B: SystemParamFunction<BMarker>,
///     for<'a> B::In: SystemInput<Inner<'a> = A::Out>,
/// {
///     // The type of `params` is inferred based on the return of this function above
///     move |StaticSystemInput(a_in), mut params| {
///         let shared = a.run(a_in, params.p0());
///         b.run(shared, params.p1())
///     }
/// }
///
/// // Usage example for `pipe`:
/// fn main() {
///     let mut world = World::default();
///     world.insert_resource(Message("42".to_string()));
///
///     // pipe the `parse_message_system`'s output into the `filter_system`s input.
///     // Type annotations should only needed when using `StaticSystemInput` as input
///     // AND the input type isn't constrained by nearby code.
///     let mut piped_system = IntoSystem::<(), Option<usize>, _>::into_system(pipe(parse_message, filter));
///     piped_system.initialize(&mut world);
///     assert_eq!(piped_system.run((), &mut world).unwrap(), Some(42));
/// }
///
/// #[derive(Resource)]
/// struct Message(String);
///
/// fn parse_message(message: Res<Message>) -> Result<usize, ParseIntError> {
///     message.0.parse::<usize>()
/// }
///
/// fn filter(In(result): In<Result<usize, ParseIntError>>) -> Option<usize> {
///     result.ok().filter(|&n| n < 100)
/// }
/// ```
/// [`PipeSystem`]: crate::system::PipeSystem
/// [`ParamSet`]: crate::system::ParamSet
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a valid system",
    label = "invalid system"
)]
pub trait SystemParamFunction<Marker>: Send + Sync + 'static {
    /// The input type of this system. See [`System::In`].
    type In: SystemInput;
    /// The return type of this system. See [`System::Out`].
    type Out;

    /// The [`SystemParam`]/s used by this system to access the [`World`].
    type Param: SystemParam;

    /// Executes this system once. See [`System::run`] or [`System::run_unsafe`].
    fn run(
        &mut self,
        input: <Self::In as SystemInput>::Inner<'_>,
        param_value: SystemParamItem<Self::Param>,
    ) -> Self::Out;
}

/// A marker type used to distinguish function systems with and without input.
#[doc(hidden)]
pub struct HasSystemInput;

macro_rules! impl_system_function {
    ($($param: ident),*) => {
        #[allow(
            non_snake_case,
            reason = "Certain variable names are provided by the caller, not by us."
        )]
        impl<Out, Func, $($param: SystemParam),*> SystemParamFunction<fn($($param,)*) -> Out> for Func
        where
            Func: Send + Sync + 'static,
            for <'a> &'a mut Func:
                FnMut($($param),*) -> Out +
                FnMut($(SystemParamItem<$param>),*) -> Out,
            Out: 'static
        {
            type In = ();
            type Out = Out;
            type Param = ($($param,)*);
            #[inline]
            fn run(&mut self, _input: (), param_value: SystemParamItem< ($($param,)*)>) -> Out {
                // Yes, this is strange, but `rustc` fails to compile this impl
                // without using this function. It fails to recognize that `func`
                // is a function, potentially because of the multiple impls of `FnMut`
                fn call_inner<Out, $($param,)*>(
                    mut f: impl FnMut($($param,)*)->Out,
                    $($param: $param,)*
                )->Out{
                    f($($param,)*)
                }
                let ($($param,)*) = param_value;
                call_inner(self, $($param),*)
            }
        }

        #[allow(
            non_snake_case,
            reason = "Certain variable names are provided by the caller, not by us."
        )]
        impl<In, Out, Func, $($param: SystemParam),*> SystemParamFunction<(HasSystemInput, fn(In, $($param,)*) -> Out)> for Func
        where
            Func: Send + Sync + 'static,
            for <'a> &'a mut Func:
                FnMut(In, $($param),*) -> Out +
                FnMut(In::Param<'_>, $(SystemParamItem<$param>),*) -> Out,
            In: SystemInput + 'static,
            Out: 'static
        {
            type In = In;
            type Out = Out;
            type Param = ($($param,)*);
            #[inline]
            fn run(&mut self, input: In::Inner<'_>, param_value: SystemParamItem< ($($param,)*)>) -> Out {
                fn call_inner<In: SystemInput, Out, $($param,)*>(
                    _: PhantomData<In>,
                    mut f: impl FnMut(In::Param<'_>, $($param,)*)->Out,
                    input: In::Inner<'_>,
                    $($param: $param,)*
                )->Out{
                    f(In::wrap(input), $($param,)*)
                }
                let ($($param,)*) = param_value;
                call_inner(PhantomData::<In>, self, input, $($param),*)
            }
        }
    };
}

// Note that we rely on the highest impl to be <= the highest order of the tuple impls
// of `SystemParam` created.
all_tuples!(impl_system_function, 0, 16, F);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::Resource;

    #[test]
    fn into_system_type_id_consistency() {
        fn test<T, In: SystemInput, Out, Marker>(function: T)
        where
            T: IntoSystem<In, Out, Marker> + Copy,
        {
            fn reference_system() {}

            use core::any::TypeId;

            let system = IntoSystem::into_system(function);

            assert_eq!(
                system.system_type(),
                function.system_type_id(),
                "System::system_type should be consistent with IntoSystem::system_type_id"
            );

            assert_eq!(
                system.system_type(),
                TypeId::of::<T::System>(),
                "System::system_type should be consistent with TypeId::of::<T::System>()"
            );

            assert_ne!(
                system.system_type(),
                IntoSystem::into_system(reference_system).system_type(),
                "Different systems should have different TypeIds"
            );
        }

        fn function_system() {}

        test(function_system);
    }

    #[derive(Resource)]
    struct Counter(usize);

    #[derive(Resource, PartialEq, Eq, Debug)]
    struct Flushed(usize);

    #[test]
    fn regular_system_change_detection_and_ticks() {
        use crate::{
            change_detection::DetectChanges,
            system::{Res, SystemChangeTick},
        };

        fn regular_sys(counter: Res<Counter>, ticks: SystemChangeTick) -> (usize, bool, Tick) {
            (counter.0, counter.is_changed(), ticks.this_run())
        }

        let mut world = World::new();
        world.insert_resource(Counter(1));

        let mut system = IntoSystem::into_system(regular_sys);
        let access = system.initialize(&mut world);
        assert!(!access.is_exclusive());

        world.clear_trackers();
        let saved_last_tick = world.last_change_tick();
        // Queue a world command without flushing; a regular system must not call `world.flush()`.
        world.commands().insert_resource(Flushed(1));

        let (val, changed, this_run) = system
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert_eq!(val, 1);
        assert!(changed);
        assert_eq!(system.get_last_run(), this_run);
        assert_eq!(world.last_change_tick(), saved_last_tick);
        assert!(world.get_resource::<Flushed>().is_none());

        // Second run without mutating `Counter` should not see a change.
        let (val, changed, this_run) = system
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert_eq!(val, 1);
        assert!(!changed);
        assert_eq!(system.get_last_run(), this_run);
        assert_eq!(world.last_change_tick(), saved_last_tick);

        // Mutating `Counter` externally should be detected on the next run.
        world.resource_mut::<Counter>().0 = 2;
        let (val, changed, this_run) = system
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert_eq!(val, 2);
        assert!(changed);
        assert_eq!(system.get_last_run(), this_run);
        assert_eq!(world.last_change_tick(), saved_last_tick);
    }

    #[test]
    fn exclusive_system_change_detection_flush_and_mixed_tuples() {
        use crate::system::Local;

        fn world_first(world: &mut World, mut runs: Local<usize>) -> (bool, usize) {
            *runs += 1;
            let changed = world.is_resource_changed::<Counter>();
            world.commands().insert_resource(Flushed(*runs));
            (changed, *runs)
        }

        fn world_second(mut runs: Local<usize>, world: &mut World) -> (bool, usize) {
            *runs += 1;
            let changed = world.is_resource_changed::<Counter>();
            world.commands().insert_resource(Flushed(*runs + 10));
            (changed, *runs)
        }

        let mut world = World::new();
        world.insert_resource(Counter(1));

        let mut sys_first = IntoSystem::into_system(world_first);
        let mut sys_second = IntoSystem::into_system(world_second);
        assert!(sys_first.initialize(&mut world).is_exclusive());
        assert!(sys_second.initialize(&mut world).is_exclusive());

        world.clear_trackers();
        let saved_last_tick = world.last_change_tick();

        // First run detects initial resource insertion and flushes commands automatically.
        let (changed, runs) = sys_first
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert!(changed);
        assert_eq!(runs, 1);
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(1)));
        assert_eq!(world.last_change_tick(), saved_last_tick);

        let (changed, runs) = sys_second
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert!(changed);
        assert_eq!(runs, 1);
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(11)));
        assert_eq!(world.last_change_tick(), saved_last_tick);

        // Second run without mutation does not detect a change.
        let (changed, runs) = sys_first
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert!(!changed);
        assert_eq!(runs, 2);
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(2)));
        assert_eq!(world.last_change_tick(), saved_last_tick);

        let (changed, runs) = sys_second
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert!(!changed);
        assert_eq!(runs, 2);
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(12)));
        assert_eq!(world.last_change_tick(), saved_last_tick);

        // External mutation is detected by both systems on the next run.
        world.resource_mut::<Counter>().0 += 1;

        let (changed, _) = sys_first
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert!(changed);
        assert_eq!(world.last_change_tick(), saved_last_tick);

        let (changed, _) = sys_second
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert!(changed);
        assert_eq!(world.last_change_tick(), saved_last_tick);
    }

    #[test]
    #[cfg(feature = "std")]
    fn exclusive_system_restores_last_change_tick_on_panic() {
        use crate::system::{DynParamBuilder, DynSystemParam, ParamBuilder};

        fn panicking_exclusive(_world: &mut World) {
            panic!("intentional panic inside static exclusive system");
        }

        fn panicking_dyn_exclusive(mut param: DynSystemParam) {
            let _world = param.downcast_mut::<&mut World>().unwrap();
            panic!("intentional panic inside dynamic exclusive system");
        }

        let mut world = World::new();

        // Static exclusive system (`EXCLUSIVITY == Always`)
        let mut static_sys = IntoSystem::into_system(panicking_exclusive);
        assert!(static_sys.initialize(&mut world).is_exclusive());

        world.clear_trackers();
        let saved_last_tick = world.last_change_tick();
        assert_ne!(saved_last_tick, static_sys.get_last_run());

        let result = std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| {
            let _ = static_sys.run_without_applying_deferred((), &mut world);
        }));
        assert!(result.is_err());
        assert_eq!(world.last_change_tick(), saved_last_tick);

        // Dynamic exclusive system (`EXCLUSIVITY == Dynamic`, runtime `self.is_exclusive == true`)
        let mut dyn_sys = (DynParamBuilder::new::<&'static mut World>(ParamBuilder),)
            .build_state(&mut world)
            .build_system(panicking_dyn_exclusive);
        assert!(dyn_sys.initialize(&mut world).is_exclusive());

        world.clear_trackers();
        let saved_last_tick = world.last_change_tick();
        assert_ne!(saved_last_tick, dyn_sys.get_last_run());

        let result = std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| {
            let _ = dyn_sys.run_without_applying_deferred((), &mut world);
        }));
        assert!(result.is_err());
        assert_eq!(world.last_change_tick(), saved_last_tick);
    }

    #[test]
    fn dyn_system_param_regular_and_exclusive() {
        use crate::{
            change_detection::DetectChanges,
            system::{DynParamBuilder, DynSystemParam, ParamBuilder, Res},
        };

        fn dyn_regular(mut param: DynSystemParam) -> (usize, bool) {
            let counter = param.downcast_mut::<Res<Counter>>().unwrap();
            (counter.0, counter.is_changed())
        }

        fn dyn_exclusive(mut param: DynSystemParam) -> bool {
            let world = param.downcast_mut::<&mut World>().unwrap();
            let changed = world.is_resource_changed::<Counter>();
            world.commands().insert_resource(Flushed(42));
            changed
        }

        let mut world = World::new();
        world.insert_resource(Counter(10));

        // Regular DynSystemParam
        let mut regular_sys = (DynParamBuilder::new::<Res<'static, Counter>>(ParamBuilder),)
            .build_state(&mut world)
            .build_system(dyn_regular);
        assert!(!regular_sys.initialize(&mut world).is_exclusive());

        world.clear_trackers();
        let saved_last_tick = world.last_change_tick();

        let (val, changed) = regular_sys
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert_eq!(val, 10);
        assert!(changed);
        assert_eq!(world.last_change_tick(), saved_last_tick);

        let (val, changed) = regular_sys
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert_eq!(val, 10);
        assert!(!changed);

        // Exclusive DynSystemParam
        let mut exclusive_sys = (DynParamBuilder::new::<&'static mut World>(ParamBuilder),)
            .build_state(&mut world)
            .build_system(dyn_exclusive);
        assert!(exclusive_sys.initialize(&mut world).is_exclusive());

        world.clear_trackers();
        let saved_last_tick = world.last_change_tick();

        let changed = exclusive_sys
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert!(changed);
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(42)));
        assert_eq!(world.last_change_tick(), saved_last_tick);

        let changed = exclusive_sys
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert!(!changed);
        assert_eq!(world.last_change_tick(), saved_last_tick);

        world.resource_mut::<Counter>().0 = 20;
        let changed = exclusive_sys
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert!(changed);
        assert_eq!(world.last_change_tick(), saved_last_tick);
    }

    #[test]
    fn derived_system_param_regular_and_exclusive() {
        use crate::{
            change_detection::DetectChanges,
            system::{Local, Res},
        };

        #[derive(SystemParam)]
        struct DerivedRegular<'w, 's> {
            counter: Res<'w, Counter>,
            runs: Local<'s, usize>,
        }

        #[derive(SystemParam)]
        struct DerivedExclusive<'w, 's> {
            world: &'w mut World,
            runs: Local<'s, usize>,
        }

        fn regular_sys(mut param: DerivedRegular) -> (bool, usize) {
            *param.runs += 1;
            (param.counter.is_changed(), *param.runs)
        }

        fn exclusive_sys(mut param: DerivedExclusive) -> (bool, usize) {
            *param.runs += 1;
            let changed = param.world.is_resource_changed::<Counter>();
            param.world.commands().insert_resource(Flushed(*param.runs));
            (changed, *param.runs)
        }

        assert_eq!(
            DerivedRegular::<'static, 'static>::EXCLUSIVITY,
            SystemParamExclusivity::Never
        );
        assert_eq!(
            DerivedExclusive::<'static, 'static>::EXCLUSIVITY,
            SystemParamExclusivity::Always
        );

        let mut world = World::new();
        world.insert_resource(Counter(1));

        let mut regular = IntoSystem::into_system(regular_sys);
        let mut exclusive = IntoSystem::into_system(exclusive_sys);
        assert!(!regular.initialize(&mut world).is_exclusive());
        assert!(exclusive.initialize(&mut world).is_exclusive());

        world.clear_trackers();
        let saved_last_tick = world.last_change_tick();

        assert_eq!(
            regular
                .run_without_applying_deferred((), &mut world)
                .unwrap(),
            (true, 1)
        );
        assert_eq!(
            regular
                .run_without_applying_deferred((), &mut world)
                .unwrap(),
            (false, 2)
        );
        assert_eq!(world.last_change_tick(), saved_last_tick);

        assert_eq!(
            exclusive
                .run_without_applying_deferred((), &mut world)
                .unwrap(),
            (true, 1)
        );
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(1)));
        assert_eq!(world.last_change_tick(), saved_last_tick);

        assert_eq!(
            exclusive
                .run_without_applying_deferred((), &mut world)
                .unwrap(),
            (false, 2)
        );
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(2)));
        assert_eq!(world.last_change_tick(), saved_last_tick);
    }

    #[test]
    fn vec_exclusive_param_empty_vs_non_empty() {
        use crate::{
            change_detection::DetectChanges,
            system::{ParamBuilder, Res},
        };

        fn empty_vec_sys(worlds: Vec<&mut World>, counter: Res<Counter>) -> (usize, bool) {
            assert!(worlds.is_empty());
            (counter.0, counter.is_changed())
        }

        fn non_empty_vec_sys(mut worlds: Vec<&mut World>) -> bool {
            assert_eq!(worlds.len(), 1);
            let world = worlds.pop().unwrap();
            let changed = world.is_resource_changed::<Counter>();
            world.commands().insert_resource(Flushed(7));
            changed
        }

        let mut world = World::new();
        world.insert_resource(Counter(5));

        // Empty `Vec<&mut World>` does not request exclusive access and can coexist with `Res`.
        let mut empty_sys = (Vec::<ParamBuilder>::new(), ParamBuilder)
            .build_state(&mut world)
            .build_system(empty_vec_sys);
        assert!(!empty_sys.initialize(&mut world).is_exclusive());

        world.clear_trackers();
        world.commands().insert_resource(Flushed(1));
        let (val, changed) = empty_sys
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert_eq!(val, 5);
        assert!(changed);
        // Must not flush world commands since the system is non-exclusive.
        assert!(world.get_resource::<Flushed>().is_none());
        world.flush();
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(1)));

        // Non-empty `Vec<&mut World>` requests exclusive access and flushes world commands.
        let mut non_empty_sys = (vec![ParamBuilder],)
            .build_state(&mut world)
            .build_system(non_empty_vec_sys);
        assert!(non_empty_sys.initialize(&mut world).is_exclusive());

        let changed = non_empty_sys
            .run_without_applying_deferred((), &mut world)
            .unwrap();
        assert!(changed);
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(7)));
    }

    #[test]
    fn custom_exclusive_param_with_default_exclusivity() {
        struct CustomExclusive<'w>(&'w mut World);

        // SAFETY: Registers exclusive access via `try_extend_exclusive` and intentionally leaves
        // `EXCLUSIVITY` at its default `Dynamic` to verify runtime fallback for external params.
        unsafe impl SystemParam for CustomExclusive<'_> {
            type State = ();
            type Item<'world, 'state> = CustomExclusive<'world>;

            fn init_state(_world: &mut World) -> Self::State {}

            fn init_access(
                _state: &Self::State,
                system_meta: &mut SystemMeta,
                system_access: &mut SystemAccess,
            ) -> Result<(), SystemParamAccessConflict> {
                system_meta.set_non_send();
                system_access
                    .try_extend_exclusive()
                    .map_err(SystemParamAccessConflict::new::<Self>)
            }

            unsafe fn get_param<'world, 'state>(
                _state: &'state mut Self::State,
                _system_meta: &SystemMeta,
                world: UnsafeWorldCell<'world>,
                _change_tick: Tick,
            ) -> Result<Self::Item<'world, 'state>, SystemParamValidationError> {
                // SAFETY: Exclusive access to the world was registered in `init_access`.
                Ok(CustomExclusive(unsafe { world.world_mut() }))
            }
        }

        fn custom_exclusive_sys(param: CustomExclusive) -> bool {
            let changed = param.0.is_resource_changed::<Counter>();
            param.0.commands().insert_resource(Flushed(99));
            changed
        }

        assert_eq!(
            CustomExclusive::<'static>::EXCLUSIVITY,
            SystemParamExclusivity::Dynamic
        );

        let mut world = World::new();
        world.insert_resource(Counter(1));

        let mut system = IntoSystem::into_system(custom_exclusive_sys);
        assert!(system.initialize(&mut world).is_exclusive());

        world.clear_trackers();
        let saved_last_tick = world.last_change_tick();

        assert!(system
            .run_without_applying_deferred((), &mut world)
            .unwrap());
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(99)));
        assert_eq!(world.last_change_tick(), saved_last_tick);

        assert!(!system
            .run_without_applying_deferred((), &mut world)
            .unwrap());
        assert_eq!(world.last_change_tick(), saved_last_tick);
    }

    #[test]
    fn param_set_with_exclusive_world_change_detection_and_flush() {
        use crate::{
            change_detection::DetectChanges,
            system::{ParamSet, Res},
        };

        fn param_set_exclusive(
            mut params: ParamSet<(&mut World, Res<Counter>)>,
        ) -> (usize, bool, bool) {
            let (counter_val, res_changed) = {
                let counter = params.p1();
                (counter.0, counter.is_changed())
            };
            let world = params.p0();
            let world_changed = world.is_resource_changed::<Counter>();
            world.commands().insert_resource(Flushed(counter_val));
            (counter_val, res_changed, world_changed)
        }

        let mut world = World::new();
        world.insert_resource(Counter(3));

        let mut system = IntoSystem::into_system(param_set_exclusive);
        assert!(system.initialize(&mut world).is_exclusive());

        world.clear_trackers();
        let saved_last_tick = world.last_change_tick();

        assert_eq!(
            system
                .run_without_applying_deferred((), &mut world)
                .unwrap(),
            (3, true, true)
        );
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(3)));
        assert_eq!(world.last_change_tick(), saved_last_tick);

        // Second run without mutating `Counter` sees no changes via either `ParamSet` entry.
        assert_eq!(
            system
                .run_without_applying_deferred((), &mut world)
                .unwrap(),
            (3, false, false)
        );
        assert_eq!(world.last_change_tick(), saved_last_tick);

        // External mutation is detected via both `Res<Counter>` and `&mut World`.
        world.resource_mut::<Counter>().0 = 4;
        assert_eq!(
            system
                .run_without_applying_deferred((), &mut world)
                .unwrap(),
            (4, true, true)
        );
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(4)));
        assert_eq!(world.last_change_tick(), saved_last_tick);
    }

    #[test]
    fn smallvec_and_param_set_vec_exclusive_empty_vs_non_empty() {
        use crate::{
            change_detection::DetectChanges,
            system::{ParamBuilder, ParamSet, ParamSetBuilder, Res},
        };
        use smallvec::SmallVec;

        fn empty_smallvec_sys(
            worlds: SmallVec<[&mut World; 4]>,
            counter: Res<Counter>,
        ) -> (usize, bool) {
            assert!(worlds.is_empty());
            (counter.0, counter.is_changed())
        }

        fn non_empty_smallvec_sys(mut worlds: SmallVec<[&mut World; 4]>) -> bool {
            assert_eq!(worlds.len(), 1);
            let world = worlds.pop().unwrap();
            let changed = world.is_resource_changed::<Counter>();
            world.commands().insert_resource(Flushed(21));
            changed
        }

        fn empty_param_set_vec_sys(
            mut worlds: ParamSet<Vec<&mut World>>,
            counter: Res<Counter>,
        ) -> (usize, bool) {
            let mut count = 0;
            worlds.for_each(|_| count += 1);
            assert_eq!(count, 0);
            (counter.0, counter.is_changed())
        }

        fn non_empty_param_set_vec_sys(mut worlds: ParamSet<Vec<&mut World>>) -> bool {
            let changed = worlds.get_mut(0).is_resource_changed::<Counter>();
            worlds.get_mut(1).commands().insert_resource(Flushed(22));
            changed
        }

        let mut world = World::new();
        world.insert_resource(Counter(8));

        // Empty `SmallVec<[&mut World; 4]>` is non-exclusive and must not flush world commands.
        let mut empty_sv = (SmallVec::<[ParamBuilder; 4]>::new(), ParamBuilder)
            .build_state(&mut world)
            .build_system(empty_smallvec_sys);
        assert!(!empty_sv.initialize(&mut world).is_exclusive());

        world.clear_trackers();
        world.commands().insert_resource(Flushed(1));
        assert_eq!(
            empty_sv
                .run_without_applying_deferred((), &mut world)
                .unwrap(),
            (8, true)
        );
        assert!(world.get_resource::<Flushed>().is_none());
        world.flush();
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(1)));

        // Non-empty `SmallVec<[&mut World; 4]>` is exclusive and flushes world commands.
        let mut builders = SmallVec::<[ParamBuilder; 4]>::new();
        builders.push(ParamBuilder);
        let mut non_empty_sv = (builders,)
            .build_state(&mut world)
            .build_system(non_empty_smallvec_sys);
        assert!(non_empty_sv.initialize(&mut world).is_exclusive());
        assert!(non_empty_sv
            .run_without_applying_deferred((), &mut world)
            .unwrap());
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(21)));

        // Empty `ParamSet<Vec<&mut World>>` is non-exclusive and must not flush world commands.
        let mut empty_ps = (ParamSetBuilder(Vec::<ParamBuilder>::new()), ParamBuilder)
            .build_state(&mut world)
            .build_system(empty_param_set_vec_sys);
        assert!(!empty_ps.initialize(&mut world).is_exclusive());

        world.clear_trackers();
        world.commands().insert_resource(Flushed(2));
        assert_eq!(
            empty_ps
                .run_without_applying_deferred((), &mut world)
                .unwrap(),
            (8, true)
        );
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(21)));
        world.flush();
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(2)));

        // Non-empty `ParamSet<Vec<&mut World>>` is exclusive and flushes world commands.
        let mut non_empty_ps = (ParamSetBuilder(vec![ParamBuilder, ParamBuilder]),)
            .build_state(&mut world)
            .build_system(non_empty_param_set_vec_sys);
        assert!(non_empty_ps.initialize(&mut world).is_exclusive());
        assert!(non_empty_ps
            .run_without_applying_deferred((), &mut world)
            .unwrap());
        assert_eq!(world.get_resource::<Flushed>(), Some(&Flushed(22)));
    }

    #[test]
    fn exclusive_system_param_validation_failure_restores_tick_and_skips_flush() {
        struct AlwaysSkipped;

        // SAFETY: No world data is accessed.
        unsafe impl SystemParam for AlwaysSkipped {
            type State = ();
            type Item<'world, 'state> = Self;
            const EXCLUSIVITY: SystemParamExclusivity = SystemParamExclusivity::Never;

            fn init_state(_world: &mut World) -> Self::State {}

            fn init_access(
                _state: &Self::State,
                _system_meta: &mut SystemMeta,
                _system_access: &mut SystemAccess,
            ) -> Result<(), SystemParamAccessConflict> {
                Ok(())
            }

            unsafe fn get_param<'world, 'state>(
                _state: &'state mut Self::State,
                _system_meta: &SystemMeta,
                _world: UnsafeWorldCell<'world>,
                _change_tick: Tick,
            ) -> Result<Self::Item<'world, 'state>, SystemParamValidationError> {
                Err(SystemParamValidationError::skipped::<Self>(
                    "intentionally skipped",
                ))
            }
        }

        fn exclusive_with_skipped(_world: &mut World, _skipped: AlwaysSkipped) {
            unreachable!("system must not run when param validation fails");
        }

        let mut world = World::new();
        let mut system = IntoSystem::into_system(exclusive_with_skipped);
        assert!(system.initialize(&mut world).is_exclusive());

        world.clear_trackers();
        let saved_last_tick = world.last_change_tick();
        let saved_system_last_run = system.get_last_run();
        assert_ne!(saved_last_tick, saved_system_last_run);

        // Queue a world command before running; early `?` return in `get_param`
        // must restore `world.last_change_tick` and skip `world.flush()`.
        world.commands().insert_resource(Flushed(99));

        let err = system
            .run_without_applying_deferred((), &mut world)
            .unwrap_err();
        assert!(matches!(err, RunSystemError::Skipped(_)));
        assert_eq!(world.last_change_tick(), saved_last_tick);
        assert_eq!(system.get_last_run(), saved_system_last_run);
        assert!(world.get_resource::<Flushed>().is_none());
    }
}
