use alloc::{borrow::Cow, string::String};
use core::any::TypeId;

use bevy_ecs::{
    resource::Resource,
    system::{InRef, SystemId},
};
use bevy_platform::{
    hash::FixedHasher,
    sync::{atomic::AtomicUsize, Arc},
};
use indexmap::IndexMap;

use crate::{Operation, OperationArgs, OperationOutcome, OperationParam};

/// The registered operations, looked up by id and listed in registration order.
///
/// Add operations with [`register_operation`](crate::OperationsAppExt::register_operation)
/// or [`register_operation_with`](crate::OperationsAppExt::register_operation_with).
///
/// Entries are kept in an [`IndexMap`] so that menus, command lists and other listings built from
/// [`iter`](Self::iter) show operations in the order they were registered, while lookup by id
/// stays a hash lookup. It uses [`FixedHasher`], as the other `IndexMap`s in Bevy do.
#[derive(Resource, Default)]
pub struct Operations {
    entries: IndexMap<Cow<'static, str>, OperationEntry, FixedHasher>,
}

/// The descriptive part of a registered operation, for menus and listings.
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

    /// The info declared by `O`.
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

pub(crate) type Input = InRef<'static, OperationArgs>;

pub(crate) struct OperationEntry {
    pub(crate) info: OperationInfo,
    pub(crate) source: Option<TypeId>,
    pub(crate) run: SystemId<Input, OperationOutcome>,
    pub(crate) available: Option<SystemId<Input, bool>>,
    pub(crate) reason: Option<SystemId<Input, Option<String>>>,
    pub(crate) running: Arc<AtomicUsize>,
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

    pub(crate) fn insert(&mut self, entry: OperationEntry) -> Option<OperationEntry> {
        self.entries.insert(entry.info.id.clone(), entry)
    }

    pub(crate) fn remove(&mut self, id: &str) -> Option<OperationEntry> {
        self.entries.shift_remove(id)
    }
}
