//! The [`Operations`] resource and the [`OperationInfo`] that describes each registered operation.

use alloc::{borrow::Cow, string::String};

use bevy_ecs::{resource::Resource, system::SystemId};
use bevy_platform::{
    hash::FixedHasher,
    sync::{atomic::AtomicBool, Arc},
};
use indexmap::IndexMap;

use crate::operation::{Operation, OperationInput, OperationOutcome, OperationParam};

/// The registered operations, looked up by id and listed in registration order.
///
/// Add operations with [`register_operation`](crate::run::OperationsAppExt::register_operation)
/// or [`register_operation_with`](crate::run::OperationsAppExt::register_operation_with), and run
/// them with [`OperationsWorldExt`](crate::run::OperationsWorldExt) or
/// [`OperationsCommandsExt`](crate::run::OperationsCommandsExt). This resource only describes
/// them: each entry holds an [`OperationInfo`] and the
/// [`SystemId`]s of the operation's systems, which live in the
/// [`World`](bevy_ecs::world::World) as registered systems.
///
/// Entries are kept in an [`IndexMap`] so that menus, command lists and other listings built from
/// [`iter`](Self::iter) show operations in the order they were registered, while lookup by id
/// stays a hash lookup. It uses [`FixedHasher`], as the other `IndexMap`s in Bevy do.
#[derive(Resource, Default)]
pub struct Operations {
    entries: IndexMap<Cow<'static, str>, OperationEntry, FixedHasher>,
}

/// The descriptive part of a registered operation, for menus and listings. Built from an
/// [`Operation`] with [`of`](Self::of), or at runtime for an
/// [`OperationRegistration`](crate::run::OperationRegistration).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationInfo {
    pub(crate) id: Cow<'static, str>,
    label: Cow<'static, str>,
    description: Cow<'static, str>,
    parameters: Cow<'static, [OperationParam]>,
}

impl OperationInfo {
    /// Creates info with an empty description and no parameters.
    pub fn new(id: impl Into<Cow<'static, str>>, label: impl Into<Cow<'static, str>>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: Cow::Borrowed(""),
            parameters: Cow::Borrowed(&[]),
        }
    }

    /// The info declared by `O`: its [`ID`](Operation::ID), [`LABEL`](Operation::LABEL),
    /// [`DESCRIPTION`](Operation::DESCRIPTION) and [`PARAMETERS`](Operation::PARAMETERS).
    pub fn of<O: Operation>() -> Self {
        Self::new(O::ID, O::LABEL)
            .with_description(O::DESCRIPTION)
            .with_parameters(O::PARAMETERS)
    }

    /// Sets the description.
    pub fn with_description(mut self, description: impl Into<Cow<'static, str>>) -> Self {
        self.description = description.into();
        self
    }

    /// Sets the declared parameters.
    pub fn with_parameters(
        mut self,
        parameters: impl Into<Cow<'static, [OperationParam]>>,
    ) -> Self {
        self.parameters = parameters.into();
        self
    }

    /// The unique dotted id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The short name shown in buttons and menus.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The longer text that says what the operation does.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The arguments the operation accepts.
    pub fn parameters(&self) -> &[OperationParam] {
        &self.parameters
    }
}

/// A registered operation: its info and the ids of its registered systems.
pub(crate) struct OperationEntry {
    pub(crate) info: OperationInfo,
    pub(crate) run: SystemId<OperationInput, OperationOutcome>,
    pub(crate) available: Option<SystemId<OperationInput, bool>>,
    pub(crate) reason: Option<SystemId<OperationInput, Option<String>>>,
    /// Whether the run system is running right now.
    ///
    /// While a registered system runs, Bevy takes it out of the world and puts it back when the
    /// system returns. Running the same operation directly from inside its own run system
    /// therefore finds its system missing. A run that panicked leaves the system missing too,
    /// for good. Both show up as the same error from Bevy, and this flag tells them apart: a run
    /// that finds its system missing while the flag is set was started from inside the
    /// operation's own run and returns
    /// [`OperationError::Recursive`](crate::run::OperationError::Recursive), and one that finds
    /// it missing with the flag clear returns
    /// [`OperationError::Poisoned`](crate::run::OperationError::Poisoned).
    ///
    /// Every run sets the flag with a drop guard that remembers the previous value and restores
    /// it, also when the run unwinds from a panic. A run is always attempted, whatever the flag
    /// says, because Bevy puts the system back before it applies the commands the system queued.
    /// So a run of the operation queued through [`Commands`](bevy_ecs::system::Commands), or
    /// started by an observer those commands trigger, happens while the flag is still set but
    /// finds its system in place and runs. Restoring the previous value rather than clearing it
    /// keeps the flag set for the outer run once that nested run ends.
    ///
    /// The flag sits behind an [`Arc`] because the run system can unregister or replace its own
    /// operation, which drops this entry while the run that set the flag is still going. The
    /// guard holds its own handle, so it can always restore the flag. It is an [`AtomicBool`]
    /// rather than a `Cell<bool>` only because [`Operations`] is a [`Resource`] and must be
    /// `Sync`. It is only ever touched by the code that holds `&mut World`, so there is never a
    /// concurrent access and relaxed ordering is enough.
    pub(crate) running: Arc<AtomicBool>,
}

impl Operations {
    /// Returns the operation registered under `id`.
    pub fn get(&self, id: &str) -> Option<&OperationInfo> {
        self.entry(id).map(|entry| &entry.info)
    }

    /// Returns true if an operation is registered under `id`.
    pub fn contains(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    /// Iterates over the registered operations in registration order.
    pub fn iter(&self) -> impl Iterator<Item = &OperationInfo> {
        self.entries.values().map(|entry| &entry.info)
    }

    /// The number of registered operations.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns true if no operations are registered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn entry(&self, id: &str) -> Option<&OperationEntry> {
        self.entries.get(id)
    }

    /// Adds `entry`, or replaces the entry with the same id in place and returns it.
    pub(crate) fn insert(&mut self, entry: OperationEntry) -> Option<OperationEntry> {
        self.entries.insert(entry.info.id.clone(), entry)
    }

    /// Removes the entry registered under `id`, keeping the order of the rest.
    pub(crate) fn remove(&mut self, id: &str) -> Option<OperationEntry> {
        self.entries.shift_remove(id)
    }
}
