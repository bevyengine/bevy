//! Named, reflected arguments for a run of an operation, and how they are checked.

use alloc::{borrow::Cow, boxed::Box, string::String, vec::Vec};

use bevy_platform::sync::Arc;
use bevy_reflect::{PartialReflect, Reflect};
use thiserror::Error;

use crate::operation::OperationParam;

/// Named arguments for a run of an [`Operation`](crate::operation::Operation), kept in insertion
/// order.
///
/// Values are stored as reflected values, so any type that implements
/// [`Reflect`] can be passed. Before a run, the arguments are checked
/// against the operation's [`OperationParam`]s: every name must be declared, every value must be
/// of the declared type, and every required parameter must be present. A missing parameter that
/// has a default is added with its default value. A concrete value of any other type is
/// rejected. A dynamic value, such as a
/// [`DynamicStruct`](bevy_reflect::structs::DynamicStruct) built from data, is converted into the
/// declared type with [`FromReflect`](bevy_reflect::FromReflect) during the check, so the
/// operation's systems can read every argument with [`get`](Self::get). Fields the dynamic value
/// leaves out take whatever `FromReflect` gives them, such as the values of the type's
/// [`Default`] when it reflects `Default`.
///
/// Cloning is cheap: values are shared, not copied. Two sets of arguments are equal when they
/// have the same names, in any order, and
/// [`reflect_partial_eq`](PartialReflect::reflect_partial_eq) says the values under each name are
/// equal.
///
/// ```
/// # use bevy_operations::args::OperationArgs;
/// let args = OperationArgs::new().with("count", 3_i64).with("relative", true);
/// assert_eq!(args.get::<i64>("count"), Some(&3));
/// assert_eq!(args.get::<bool>("relative"), Some(&true));
/// assert_eq!(args.get::<f64>("count"), None);
/// assert_eq!(*args.required::<i64>("count"), 3);
/// ```
#[derive(Clone, Debug, Default)]
pub struct OperationArgs {
    values: Vec<(Cow<'static, str>, Arc<dyn PartialReflect>)>,
}

impl OperationArgs {
    /// Creates an empty set of arguments.
    pub const fn new() -> Self {
        Self { values: Vec::new() }
    }

    /// Returns these arguments with `name` set to `value`.
    pub fn with(mut self, name: impl Into<Cow<'static, str>>, value: impl PartialReflect) -> Self {
        self.set(name, value);
        self
    }

    /// Sets `name` to `value`, keeping its position if it was already set.
    pub fn set(&mut self, name: impl Into<Cow<'static, str>>, value: impl PartialReflect) {
        self.set_reflect(name, Box::new(value));
    }

    /// Sets `name` to a boxed reflected value, such as a dynamic value built from data, keeping
    /// its position if it was already set.
    pub fn set_reflect(
        &mut self,
        name: impl Into<Cow<'static, str>>,
        value: Box<dyn PartialReflect>,
    ) {
        let name = name.into();
        let value = Arc::from(value);
        match self.values.iter_mut().find(|(key, _)| *key == name) {
            Some((_, slot)) => *slot = value,
            None => self.values.push((name, value)),
        }
    }

    /// Returns the value of `name` if it is set and is a `T`.
    pub fn get<T: Reflect>(&self, name: &str) -> Option<&T> {
        self.get_reflect(name)?.try_downcast_ref::<T>()
    }

    /// Returns the value of `name` as a reflected value.
    pub fn get_reflect(&self, name: &str) -> Option<&dyn PartialReflect> {
        self.values
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| &**value)
    }

    /// Returns the value of `name` as a `T`, for a required parameter of that type or one with a
    /// default, which the arguments were checked against before the run.
    ///
    /// # Panics
    ///
    /// Panics if `name` is not set or is not a `T`. Use [`get`](Self::get) where that can happen.
    /// A panic inside an operation's system leaves that operation unusable until it is replaced
    /// with [`replace_operation`](crate::run::OperationsWorldExt::replace_operation), see
    /// [`OperationError::Poisoned`](crate::run::OperationError::Poisoned).
    pub fn required<T: Reflect>(&self, name: &str) -> &T {
        match self.get(name) {
            Some(value) => value,
            None => panic!(
                "argument `{name}` is missing or is not a `{}`",
                core::any::type_name::<T>()
            ),
        }
    }

    /// Iterates over the arguments in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &dyn PartialReflect)> {
        self.values
            .iter()
            .map(|(key, value)| (key.as_ref(), &**value))
    }

    /// The number of arguments.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Returns true if there are no arguments.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Checks these arguments against `parameters`, turns dynamic values into the declared types
    /// and adds the default value of every missing parameter that has one. Returns the name of the
    /// first argument that does not match and what is wrong with it.
    pub(crate) fn check(
        &mut self,
        parameters: &[OperationParam],
    ) -> Result<(), (Cow<'static, str>, ArgumentProblem)> {
        for (name, value) in &mut self.values {
            let Some(parameter) = parameters.iter().find(|p| p.name() == name) else {
                return Err((name.clone(), ArgumentProblem::Undeclared));
            };
            let expected = parameter.type_info().type_id();
            let reflected: &dyn PartialReflect = &**value;
            let declared = reflected
                .try_as_reflect()
                .is_some_and(|value| value.as_any().type_id() == expected);
            if declared {
                continue;
            }
            let converted = if reflected.is_dynamic() {
                parameter.convert(reflected)
            } else {
                None
            };
            match converted {
                Some(converted) => *value = converted,
                None => {
                    let problem = ArgumentProblem::WrongType {
                        expected: parameter.type_path(),
                        found: reflected.reflect_type_path().into(),
                    };
                    return Err((name.clone(), problem));
                }
            }
        }
        for parameter in parameters {
            if self.get_reflect(parameter.name()).is_some() {
                continue;
            }
            if let Some(default) = parameter.default_value() {
                let value = Arc::from(default.into_partial_reflect());
                self.values.push((parameter.name.clone(), value));
            } else if parameter.is_required() {
                return Err((parameter.name.clone(), ArgumentProblem::Missing));
            }
        }
        Ok(())
    }
}

impl PartialEq for OperationArgs {
    fn eq(&self, other: &Self) -> bool {
        self.values.len() == other.values.len()
            && self.values.iter().all(|(name, value)| {
                other.values.iter().any(|(other_name, other_value)| {
                    name == other_name
                        && (Arc::ptr_eq(value, other_value)
                            || (**value).reflect_partial_eq(&**other_value) == Some(true))
                })
            })
    }
}

/// Why an argument in [`OperationArgs`] does not match the [`OperationParam`]s an operation
/// declares. Reported in [`OperationError::Argument`](crate::run::OperationError::Argument).
#[derive(Error, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ArgumentProblem {
    /// The operation declares no parameter with this name.
    #[error("the operation declares no parameter with this name")]
    Undeclared,
    /// The value is not of the declared type and is not a dynamic value that converts into it.
    #[error("expected `{expected}`, found `{found}`")]
    WrongType {
        /// The type path the parameter declares.
        expected: &'static str,
        /// The type path of the value passed.
        found: String,
    },
    /// A required argument was not passed.
    #[error("the argument is required")]
    Missing,
}
