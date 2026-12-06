use alloc::{borrow::Cow, string::String, vec::Vec};
use core::any::TypeId;

use bevy_ecs::{
    resource::Resource,
    system::{InRef, SystemId},
};
use bevy_platform::{
    collections::HashMap,
    sync::{atomic::AtomicUsize, Arc},
};

use crate::{Operation, OperationArgs, OperationParam, OperationResult, OperationUndo};

/// The registered operations, in registration order.
///
/// Add operations with [`register_operation`](crate::OperationsAppExt::register_operation)
/// or [`register_operation_with`](crate::OperationsAppExt::register_operation_with).
#[derive(Resource, Default)]
pub struct Operations {
    entries: Vec<OperationEntry>,
    index: HashMap<Cow<'static, str>, usize>,
}

/// The descriptive part of a registered operation, for menus and listings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationInfo {
    id: Cow<'static, str>,
    label: Cow<'static, str>,
    description: Cow<'static, str>,
    parameters: Cow<'static, [OperationParam]>,
    undo: OperationUndo,
}

impl OperationInfo {
    /// Creates info with an empty description, no parameters and [`OperationUndo::Recorded`].
    pub fn new(id: impl Into<Cow<'static, str>>, label: impl Into<Cow<'static, str>>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: Cow::Borrowed(""),
            parameters: Cow::Borrowed(&[]),
            undo: OperationUndo::Recorded,
        }
    }

    /// The info declared by `A`.
    pub fn of<A: Operation>() -> Self {
        Self::new(A::ID, A::LABEL)
            .with_description(A::DESCRIPTION)
            .with_parameters(A::PARAMETERS)
            .with_undo(A::UNDO)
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

    /// Sets how a run relates to the undo history.
    pub fn with_undo(mut self, undo: OperationUndo) -> Self {
        self.undo = undo;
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

    /// How a run relates to the undo history.
    pub fn undo(&self) -> OperationUndo {
        self.undo
    }

    pub(crate) fn id_cow(&self) -> &Cow<'static, str> {
        &self.id
    }
}

pub(crate) type Input = InRef<'static, OperationArgs>;

pub(crate) struct OperationEntry {
    pub(crate) info: OperationInfo,
    pub(crate) source: Option<TypeId>,
    pub(crate) run: SystemId<Input, OperationResult>,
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
        self.index.contains_key(id)
    }

    /// Iterates over the registered operations in registration order.
    pub fn iter(&self) -> impl Iterator<Item = &OperationInfo> {
        self.entries.iter().map(|entry| &entry.info)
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
        self.index.get(id).map(|&index| &self.entries[index])
    }

    pub(crate) fn insert(&mut self, entry: OperationEntry) -> Option<OperationEntry> {
        match self.index.get(entry.info.id()) {
            Some(&index) => Some(core::mem::replace(&mut self.entries[index], entry)),
            None => {
                self.index
                    .insert(entry.info.id_cow().clone(), self.entries.len());
                self.entries.push(entry);
                None
            }
        }
    }

    pub(crate) fn remove(&mut self, id: &str) -> Option<OperationEntry> {
        let index = self.index.remove(id)?;
        let entry = self.entries.remove(index);
        for (position, moved) in self.entries.iter().enumerate().skip(index) {
            if let Some(slot) = self.index.get_mut(moved.info.id()) {
                *slot = position;
            }
        }
        Some(entry)
    }
}
