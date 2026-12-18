use crate::{Reflect, Type};
use core::fmt::{self, Display, Formatter};

/// The location of a value that is being (de)serialized, used in error messages. For example:
/// `Scene.entities[2].name`.
///
/// Each nested value adds a node on the stack that points to its parent, so tracking the location
/// doesn't allocate, and it is only formatted when an error occurs.
#[derive(Clone, Copy)]
pub(super) enum ValuePath<'a> {
    /// The value being (de)serialized.
    Root(&'static Type),
    Child {
        parent: &'a ValuePath<'a>,
        segment: Segment<'a>,
    },
}

/// A step from a value to a value that it contains.
#[derive(Clone, Copy)]
pub(super) enum Segment<'a> {
    /// A field of a struct or enum variant. Partial path example: `.name` or `.0`. Full path example: `root.struct.name`.
    Field(&'static str),
    /// The active variant of an enum. Partial path example: `::Some`. Full path example: `root.option::Some`.
    Variant(&'static str),
    /// An item of a list, array, or set. Partial path example: `[2]`. Full path example: `root.array[2]`.
    Index(usize),
    /// A key of a map, before it is known. Partial path example: `[<key>]`. Full path example: `root.map[<key>]`.
    MapKey,
    /// The value of a map entry. Partial path example:`["some key"]`. Full path example: `root.map["some key"]`.
    MapValue(&'a dyn Reflect),
}

impl<'a> ValuePath<'a> {
    pub(super) fn child(&'a self, segment: Segment<'a>) -> ValuePath<'a> {
        ValuePath::Child {
            parent: self,
            segment,
        }
    }
}

impl Display for ValuePath<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            ValuePath::Root(ty) => f.write_str(ty.type_path().short()),
            ValuePath::Child { parent, segment } => {
                parent.fmt(f)?;
                match segment {
                    Segment::Field(name) => write!(f, ".{name}"),
                    Segment::Variant(name) => write!(f, "::{name}"),
                    Segment::Index(index) => write!(f, "[{index}]"),
                    Segment::MapKey => f.write_str("[<key>]"),
                    Segment::MapValue(key) => write!(f, "[{key:?}]"),
                }
            }
        }
    }
}

/// An error message for the value at `path`.
pub(super) struct PathMessage<'a, M> {
    pub(super) path: &'a ValuePath<'a>,
    pub(super) message: M,
}

impl<'a, M> PathMessage<'a, M> {
    pub(super) fn new(path: &'a ValuePath<'a>, message: M) -> Self {
        Self { path, message }
    }
}

impl<M: Display> Display for PathMessage<'_, M> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at `{}`)", self.message, self.path)
    }
}
