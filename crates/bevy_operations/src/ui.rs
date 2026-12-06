use alloc::{borrow::Cow, string::String, vec::Vec};
use core::{
    fmt,
    hash::{BuildHasher, Hash, Hasher},
};

use bevy_app::{App, MainScheduleOrder, PostUpdate};
use bevy_ecs::{
    change_detection::{DetectChanges, Ref, Tick},
    component::Component,
    entity::Entity,
    lifecycle::{Insert, Remove},
    observer::On,
    query::{Has, QueryState, With},
    schedule::{
        common_conditions::any_with_component, IntoScheduleConfigs, ScheduleLabel, SystemSet,
    },
    system::{Commands, Local, Query},
    world::{EntityWorldMut, World},
};
use bevy_platform::{
    collections::{HashMap, HashSet},
    hash::FixedHasher,
};
use bevy_ui::InteractionDisabled;
use bevy_ui_widgets::{Activate, MenuItemCheckbox, ValueChange};
use log::warn;

use crate::{
    run::{available_with_checked, checked_args, reason_with_checked},
    Operation, OperationArgs, OperationError, OperationValue, Operations, OperationsCommandsExt,
    OperationsWorldExt,
};

/// Runs an operation when the widget it is on emits [`Activate`], as buttons and menu items do,
/// or [`ValueChange<bool>`] as a [`MenuItemCheckbox`]. Other widgets are disabled and enabled by
/// it but need their own way to run the operation.
///
/// While the operation cannot run with [`args`](Self::args), the binding adds
/// [`InteractionDisabled`] and an [`OperationUnavailableReason`]. It removes only an
/// [`InteractionDisabled`] it added and nobody inserted again since, so the app's own stays.
#[derive(Component, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct RunOperation {
    /// The id of the operation to run.
    pub id: Cow<'static, str>,
    /// The arguments to run it with.
    pub args: OperationArgs,
}

impl RunOperation {
    /// Runs `A` with no arguments.
    pub fn new<A: Operation>() -> Self {
        Self::by_id(A::ID)
    }

    /// Runs the operation registered under `id` with no arguments.
    pub fn by_id(id: impl Into<Cow<'static, str>>) -> Self {
        Self {
            id: id.into(),
            args: OperationArgs::new(),
        }
    }

    /// Sets the arguments to run the operation with.
    pub fn with_args(mut self, args: OperationArgs) -> Self {
        self.args = args;
        self
    }
}

/// Why the operation bound with [`RunOperation`] cannot run right now, for a styling layer to
/// show. Present only while the binding cannot run.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OperationUnavailableReason {
    /// The reason the operation gives, such as "Time is not paused".
    Given(String),
    /// No operation is registered under the binding's id.
    UnknownOperation,
    /// The binding's arguments do not match the operation's parameters.
    InvalidArguments(String),
}

impl fmt::Display for OperationUnavailableReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Given(reason) | Self::InvalidArguments(reason) => f.write_str(reason),
            Self::UnknownOperation => f.write_str("No operation is registered under this id"),
        }
    }
}

/// The schedule that keeps [`RunOperation`] widgets in step with their operations. It runs after
/// [`Update`](bevy_app::Update) and before [`PostUpdate`], so widget state is final for the frame
/// before layout, styling and picking read it.
#[derive(ScheduleLabel, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SyncOperationBindings;

/// The system in [`SyncOperationBindings`] that disables and enables [`RunOperation`] widgets.
///
/// Availability can depend on anything in the world, so it is checked every frame while anything
/// is bound: once per distinct operation and arguments pair, plus its reason while unavailable.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RunOperationSystems;

#[derive(Component)]
struct DisabledByOperation(Tick);

fn owns_disabled(
    marker: Option<&DisabledByOperation>,
    disabled: Option<&Ref<InteractionDisabled>>,
) -> bool {
    matches!((marker, disabled), (Some(marker), Some(disabled)) if disabled.last_changed() == marker.0)
}

pub(crate) fn build(app: &mut App) {
    app.init_schedule(SyncOperationBindings);
    if let Some(mut order) = app.world_mut().get_resource_mut::<MainScheduleOrder>() {
        order.insert_before(PostUpdate, SyncOperationBindings);
    }
    app.add_observer(run_on_activate)
        .add_observer(run_on_menu_check)
        .add_observer(disable_on_bind)
        .add_observer(clear_on_unbind)
        .add_systems(
            SyncOperationBindings,
            sync_operation_bindings
                .run_if(any_with_component::<RunOperation>)
                .in_set(RunOperationSystems),
        );
}

fn run_on_activate(activate: On<Activate>, bindings: Query<&RunOperation>, mut commands: Commands) {
    if let Ok(binding) = bindings.get(activate.entity) {
        commands.run_operation_by_id_with(binding.id.clone(), binding.args.clone());
    }
}

fn run_on_menu_check(
    change: On<ValueChange<bool>>,
    bindings: Query<&RunOperation, With<MenuItemCheckbox>>,
    mut commands: Commands,
) {
    if let Ok(binding) = bindings.get(change.source) {
        commands.run_operation_by_id_with(binding.id.clone(), binding.args.clone());
    }
}

fn disable(entity: &mut EntityWorldMut) {
    entity.insert(InteractionDisabled);
    if let Some(tick) = entity
        .get_ref::<InteractionDisabled>()
        .map(|disabled| disabled.last_changed())
    {
        entity.insert(DisabledByOperation(tick));
    }
}

fn disable_on_bind(insert: On<Insert<RunOperation>>, mut commands: Commands) {
    let entity = insert.entity;
    commands.queue(move |world: &mut World| {
        let Some(binding) = world.get::<RunOperation>(entity).cloned() else {
            return;
        };
        if world.get::<InteractionDisabled>(entity).is_some() {
            return;
        }
        let available = world
            .is_operation_available_with(&binding.id, binding.args)
            .unwrap_or(false);
        if !available && let Ok(mut entity) = world.get_entity_mut(entity) {
            disable(&mut entity);
        }
    });
}

fn clear_on_unbind(
    remove: On<Remove<RunOperation>>,
    bound: Query<(
        Option<&DisabledByOperation>,
        Option<Ref<InteractionDisabled>>,
        Has<OperationUnavailableReason>,
    )>,
    mut commands: Commands,
) {
    let entity = remove.entity;
    let Ok((marker, disabled, reason)) = bound.get(entity) else {
        return;
    };
    let mut entity = commands.entity(entity);
    if owns_disabled(marker, disabled.as_ref()) {
        entity.try_remove::<InteractionDisabled>();
    }
    if marker.is_some() {
        entity.try_remove::<DisabledByOperation>();
    }
    if reason {
        entity.try_remove::<OperationUnavailableReason>();
    }
}

enum Checked {
    Args(OperationArgs),
    Unknown,
    Invalid(String),
}

struct Pair {
    id: Cow<'static, str>,
    args: OperationArgs,
    checked: Checked,
    used: bool,
    available: bool,
    reason: Option<OperationUnavailableReason>,
}

impl Pair {
    fn check(&mut self, world: &World, warned: &mut HashSet<Cow<'static, str>>) {
        self.checked = match checked_args(world, &self.id, &self.args) {
            Ok(args) => {
                warned.remove(&self.id);
                Checked::Args(args)
            }
            Err(OperationError::Unknown(_)) => {
                if warned.insert(self.id.clone()) {
                    warn!(
                        "a widget is bound to operation `{}`, which is not registered",
                        self.id
                    );
                }
                Checked::Unknown
            }
            Err(error) => {
                if !matches!(self.checked, Checked::Invalid(_)) {
                    warn!("a widget is bound with invalid arguments: {error}");
                }
                Checked::Invalid(alloc::format!("{error}"))
            }
        };
    }

    fn update(&mut self, world: &mut World) {
        match &self.checked {
            Checked::Args(args) => {
                self.available = available_with_checked(world, &self.id, args);
                let reason = if self.available {
                    None
                } else {
                    reason_with_checked(world, &self.id, args)
                        .map(OperationUnavailableReason::Given)
                };
                if self.reason != reason {
                    self.reason = reason;
                }
            }
            Checked::Unknown => {
                self.available = false;
                if self.reason != Some(OperationUnavailableReason::UnknownOperation) {
                    self.reason = Some(OperationUnavailableReason::UnknownOperation);
                }
            }
            Checked::Invalid(problem) => {
                self.available = false;
                if !matches!(
                    &self.reason,
                    Some(OperationUnavailableReason::InvalidArguments(shown)) if shown == problem
                ) {
                    self.reason = Some(OperationUnavailableReason::InvalidArguments(
                        problem.clone(),
                    ));
                }
            }
        }
    }
}

struct Binding {
    entity: Entity,
    hash: u64,
    index: usize,
    disabled: bool,
    owned: bool,
    marked: bool,
}

#[derive(Default)]
struct SyncState {
    pairs: HashMap<u64, Vec<Pair>>,
    bindings: Vec<Binding>,
    warned: HashSet<Cow<'static, str>>,
    operations_changed: Option<Tick>,
}

type BindingData = (
    Entity,
    &'static RunOperation,
    Option<Ref<'static, InteractionDisabled>>,
    Option<&'static DisabledByOperation>,
);

fn pair_hash(id: &str, args: &OperationArgs) -> u64 {
    let mut hasher = FixedHasher.build_hasher();
    id.hash(&mut hasher);
    for (name, value) in args.iter() {
        name.hash(&mut hasher);
        match value {
            OperationValue::Bool(value) => value.hash(&mut hasher),
            OperationValue::Int(value) => value.hash(&mut hasher),
            OperationValue::Float(value) => value.to_bits().hash(&mut hasher),
            OperationValue::String(value) => value.hash(&mut hasher),
            OperationValue::Entity(value) => value.hash(&mut hasher),
        }
    }
    hasher.finish()
}

fn sync_operation_bindings(
    world: &mut World,
    bindings: &mut QueryState<BindingData>,
    mut state: Local<SyncState>,
) {
    let state = &mut *state;
    let operations_changed = world
        .get_resource_ref::<Operations>()
        .map(|operations| operations.last_changed());
    let recheck = operations_changed != state.operations_changed;
    state.operations_changed = operations_changed;

    state.pairs.retain(|_, pairs| {
        pairs.retain(|pair| pair.used);
        !pairs.is_empty()
    });
    for pair in state.pairs.values_mut().flatten() {
        pair.used = false;
        if recheck {
            pair.check(world, &mut state.warned);
        }
    }

    state.bindings.clear();
    for (entity, binding, disabled, marker) in bindings.iter(world) {
        let hash = pair_hash(&binding.id, &binding.args);
        let pairs = state.pairs.entry(hash).or_default();
        let index = match pairs
            .iter()
            .position(|pair| pair.id == binding.id && pair.args == binding.args)
        {
            Some(index) => index,
            None => {
                let mut pair = Pair {
                    id: binding.id.clone(),
                    args: binding.args.clone(),
                    checked: Checked::Unknown,
                    used: false,
                    available: false,
                    reason: None,
                };
                pair.check(world, &mut state.warned);
                pairs.push(pair);
                pairs.len() - 1
            }
        };
        pairs[index].used = true;
        state.bindings.push(Binding {
            entity,
            hash,
            index,
            disabled: disabled.is_some(),
            owned: owns_disabled(marker, disabled.as_ref()),
            marked: marker.is_some(),
        });
    }

    for pair in state.pairs.values_mut().flatten() {
        if pair.used {
            pair.update(world);
        }
    }

    for binding in &state.bindings {
        let pair = &state.pairs[&binding.hash][binding.index];
        let Ok(mut entity) = world.get_entity_mut(binding.entity) else {
            continue;
        };
        if pair.available {
            if binding.owned {
                entity.remove::<(InteractionDisabled, DisabledByOperation)>();
            } else if binding.marked {
                entity.remove::<DisabledByOperation>();
            }
        } else if !binding.disabled {
            disable(&mut entity);
        } else if binding.marked && !binding.owned {
            entity.remove::<DisabledByOperation>();
        }
        if entity.get::<OperationUnavailableReason>() != pair.reason.as_ref() {
            match &pair.reason {
                Some(reason) => {
                    entity.insert(reason.clone());
                }
                None => {
                    entity.remove::<OperationUnavailableReason>();
                }
            }
        }
    }
}
