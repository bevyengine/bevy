pub mod access;
pub use access::*;

mod error;
pub use error::*;

mod parse;
pub use parse::ParseError;
use parse::PathParser;

use crate::{PartialReflect, Reflect};
use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::fmt;
use derive_more::derive::From;
use thiserror::Error;

type PathResult<'a, T> = Result<T, ReflectPathError<'a>>;

/// An error returned from a failed path string query.
#[derive(Error, Debug, PartialEq, Eq)]
pub enum ReflectPathError<'a> {
    /// An error caused by trying to access a path that's not able to be accessed,
    /// see [`AccessError`] for details.
    #[error(transparent)]
    InvalidAccess(AccessError<'a>),

    /// An error that occurs when a type cannot downcast to a given type.
    #[error("Can't downcast result of access to the given type")]
    InvalidDowncast,

    /// An error caused by an invalid path string that couldn't be parsed.
    #[error("Encountered an error at offset {offset} while parsing `{path}`: {error}")]
    ParseError {
        /// Position in `path`.
        offset: usize,
        /// The path that the error occurred in.
        path: &'a str,
        /// The underlying error.
        error: ParseError<'a>,
    },
}

impl<'a> From<AccessError<'a>> for ReflectPathError<'a> {
    fn from(value: AccessError<'a>) -> Self {
        ReflectPathError::InvalidAccess(value)
    }
}

/// Something that can be interpreted as a reflection path in [`GetPath`].
pub trait ReflectPath<'a>: Sized {
    /// Gets a reference to the specified element on the given [`Reflect`] object.
    ///
    /// See [`GetPath::reflect_path`] for more details,
    /// see [`element`](Self::element) if you want a typed return value.
    fn reflect_element(self, root: &dyn PartialReflect) -> PathResult<'a, &dyn PartialReflect>;

    /// Gets a mutable reference to the specified element on the given [`Reflect`] object.
    ///
    /// See [`GetPath::reflect_path_mut`] for more details.
    fn reflect_element_mut(
        self,
        root: &mut dyn PartialReflect,
    ) -> PathResult<'a, &mut dyn PartialReflect>;

    /// Gets a `&T` to the specified element on the given [`Reflect`] object.
    ///
    /// See [`GetPath::path`] for more details.
    fn element<T: Reflect>(self, root: &dyn PartialReflect) -> PathResult<'a, &T> {
        self.reflect_element(root).and_then(|p| {
            p.try_downcast_ref::<T>()
                .ok_or(ReflectPathError::InvalidDowncast)
        })
    }

    /// Gets a `&mut T` to the specified element on the given [`Reflect`] object.
    ///
    /// See [`GetPath::path_mut`] for more details.
    fn element_mut<T: Reflect>(self, root: &mut dyn PartialReflect) -> PathResult<'a, &mut T> {
        self.reflect_element_mut(root).and_then(|p| {
            p.try_downcast_mut::<T>()
                .ok_or(ReflectPathError::InvalidDowncast)
        })
    }
}

impl<'a> ReflectPath<'a> for &'a str {
    fn reflect_element(self, mut root: &dyn PartialReflect) -> PathResult<'a, &dyn PartialReflect> {
        let mut parser = PathParser::new(self);
        while let Some(res) = parser.next_borrowed() {
            let (access, offset) = res.map_err(|(err, offset)| parser.to_error(offset, err))?;
            root = access.element(root, Some(offset))?;
        }
        Ok(root)
    }
    fn reflect_element_mut(
        self,
        mut root: &mut dyn PartialReflect,
    ) -> PathResult<'a, &mut dyn PartialReflect> {
        let mut parser = PathParser::new(self);
        while let Some(res) = parser.next_borrowed() {
            let (access, offset) = res.map_err(|(err, offset)| parser.to_error(offset, err))?;
            root = access.element_mut(root, Some(offset))?;
        }
        Ok(root)
    }
}
/// A trait which allows nested [`Reflect`] values to be retrieved with path strings.
///
/// Using these functions repeatedly with the same string requires parsing the string every time.
/// To avoid this cost, it's recommended to construct a [`ParsedPath`] instead.
///
/// # Syntax
///
/// ## Structs
///
/// Field paths for [`Struct`] elements use the standard Rust field access syntax of
/// dot and field name: `.field_name`.
///
/// Additionally, struct fields may be accessed by their index within the struct's definition.
/// This is accomplished by using the hash symbol (`#`) in place of the standard dot: `#0`.
///
/// Accessing a struct's field by index can speed up fetches at runtime due to the removed
/// need for string matching.
/// And while this can be more performant, it's best to keep in mind the tradeoffs when
/// utilizing such optimizations.
/// For example, this can result in fairly fragile code as the string paths will need to be
/// kept in sync with the struct definitions since the order of fields could be easily changed.
/// Because of this, storing these kinds of paths in persistent storage (i.e. game assets)
/// is strongly discouraged.
///
/// Note that a leading dot (`.`) or hash (`#`) token is implied for the first item in a path,
/// and may therefore be omitted.
///
/// Additionally, an empty path may be used to get the struct itself.
///
/// ### Example
/// ```
/// # use bevy_reflect::{GetPath, Reflect};
/// #[derive(Reflect, PartialEq, Debug)]
/// struct MyStruct {
///   value: u32
/// }
///
/// let my_struct = MyStruct { value: 123 };
/// // Access via field name
/// assert_eq!(my_struct.path::<u32>(".value").unwrap(), &123);
/// // Access via field index
/// assert_eq!(my_struct.path::<u32>("#0").unwrap(), &123);
/// // Access self
/// assert_eq!(*my_struct.path::<MyStruct>("").unwrap(), my_struct);
/// ```
///
/// ## Tuples and Tuple Structs
///
/// [`Tuple`] and [`TupleStruct`] elements also follow a conventional Rust syntax.
/// Fields are accessed with a dot and the field index: `.0`.
///
/// Note that a leading dot (`.`) token is implied for the first item in a path,
/// and may therefore be omitted.
///
/// ### Example
/// ```
/// # use bevy_reflect::{GetPath, Reflect};
/// #[derive(Reflect)]
/// struct MyTupleStruct(u32);
///
/// let my_tuple_struct = MyTupleStruct(123);
/// assert_eq!(my_tuple_struct.path::<u32>(".0").unwrap(), &123);
/// ```
///
/// ## Lists and Arrays
///
/// [`List`] and [`Array`] elements are accessed with brackets: `[0]`.
///
/// ### Example
/// ```
/// # use bevy_reflect::{GetPath};
/// let my_list: Vec<u32> = vec![1, 2, 3];
/// assert_eq!(my_list.path::<u32>("[2]").unwrap(), &3);
/// ```
///
/// ## Maps and Sets
///
/// [`Map`] and [`Set`] elements are accessed by a quoted key in brackets: `["key"]`.
/// Integer keys are quoted too, like `["42"]` or `["-1"]`.
///
/// Supported key types are `String`, `Cow<'static, str>`, and the primitive integers.
/// Set elements can't be accessed mutably.
///
/// The only allowed escapes in a key are `\"` and `\\`.
/// Any other character, including unicode and newlines, is written directly,
/// since the path is an ordinary Rust string.
/// Any other backslash sequence is an error.
///
/// ### Example
/// ```
/// # use bevy_reflect::GetPath;
/// # use std::collections::HashMap;
/// let names = HashMap::from([(String::from("alice"), 1_u32)]);
/// assert_eq!(names.path::<u32>(r#"["alice"]"#).unwrap(), &1);
///
/// let ids = HashMap::from([(7_u64, 2_u32)]);
/// assert_eq!(ids.path::<u32>(r#"["7"]"#).unwrap(), &2);
/// ```
///
/// ## Enums
///
/// Pathing for [`Enum`] elements works a bit differently than in normal Rust.
/// Usually, you would need to pattern match an enum, branching off on the desired variants.
/// Paths used by this trait do not have any pattern matching capabilities;
/// instead, they assume the variant is already known ahead of time.
///
/// The syntax used, therefore, depends on the variant being accessed:
/// - Struct variants use the struct syntax (outlined above)
/// - Tuple variants use the tuple syntax (outlined above)
/// - Unit variants have no fields to access
///
/// If the variant cannot be known ahead of time, the path will need to be split up
/// and proper enum pattern matching will need to be handled manually.
///
/// ### Example
/// ```
/// # use bevy_reflect::{GetPath, Reflect};
/// #[derive(Reflect)]
/// enum MyEnum {
///   Unit,
///   Tuple(bool),
///   Struct {
///     value: u32
///   }
/// }
///
/// let tuple_variant = MyEnum::Tuple(true);
/// assert_eq!(tuple_variant.path::<bool>(".0").unwrap(), &true);
///
/// let struct_variant = MyEnum::Struct { value: 123 };
/// // Access via field name
/// assert_eq!(struct_variant.path::<u32>(".value").unwrap(), &123);
/// // Access via field index
/// assert_eq!(struct_variant.path::<u32>("#0").unwrap(), &123);
///
/// // Error: Expected struct variant
/// assert!(matches!(tuple_variant.path::<u32>(".value"), Err(_)));
/// ```
///
/// # Chaining
///
/// Using the aforementioned syntax, path items may be chained one after another
/// to create a full path to a nested element.
///
/// ## Example
/// ```
/// # use bevy_reflect::{GetPath, Reflect};
/// #[derive(Reflect)]
/// struct MyStruct {
///   value: Vec<Option<u32>>
/// }
///
/// let my_struct = MyStruct {
///   value: vec![None, None, Some(123)],
/// };
/// assert_eq!(
///   my_struct.path::<u32>(".value[2].0").unwrap(),
///   &123,
/// );
/// ```
///
/// [`Struct`]: crate::structs::Struct
/// [`Tuple`]: crate::tuple::Tuple
/// [`TupleStruct`]: crate::tuple_struct::TupleStruct
/// [`List`]: crate::list::List
/// [`Array`]: crate::array::Array
/// [`Map`]: crate::map::Map
/// [`Set`]: crate::set::Set
/// [`Enum`]: crate::enums::Enum
#[diagnostic::on_unimplemented(
    message = "`{Self}` does not implement `GetPath` so cannot be accessed by reflection path",
    note = "consider annotating `{Self}` with `#[derive(Reflect)]`"
)]
pub trait GetPath: PartialReflect {
    /// Returns a reference to the value specified by `path`.
    ///
    /// To retrieve a statically typed reference, use
    /// [`path`][GetPath::path].
    fn reflect_path<'p>(&self, path: impl ReflectPath<'p>) -> PathResult<'p, &dyn PartialReflect> {
        path.reflect_element(self.as_partial_reflect())
    }

    /// Returns a mutable reference to the value specified by `path`.
    ///
    /// To retrieve a statically typed mutable reference, use
    /// [`path_mut`][GetPath::path_mut].
    fn reflect_path_mut<'p>(
        &mut self,
        path: impl ReflectPath<'p>,
    ) -> PathResult<'p, &mut dyn PartialReflect> {
        path.reflect_element_mut(self.as_partial_reflect_mut())
    }

    /// Returns a statically typed reference to the value specified by `path`.
    ///
    /// This will automatically handle downcasting to type `T`.
    /// The downcast will fail if this value is not of type `T`
    /// (which may be the case when using dynamic types like [`DynamicStruct`]).
    ///
    /// [`DynamicStruct`]: crate::structs::DynamicStruct
    fn path<'p, T: Reflect>(&self, path: impl ReflectPath<'p>) -> PathResult<'p, &T> {
        path.element(self.as_partial_reflect())
    }

    /// Returns a statically typed mutable reference to the value specified by `path`.
    ///
    /// This will automatically handle downcasting to type `T`.
    /// The downcast will fail if this value is not of type `T`
    /// (which may be the case when using dynamic types like [`DynamicStruct`]).
    ///
    /// [`DynamicStruct`]: crate::structs::DynamicStruct
    fn path_mut<'p, T: Reflect>(&mut self, path: impl ReflectPath<'p>) -> PathResult<'p, &mut T> {
        path.element_mut(self.as_partial_reflect_mut())
    }
}

// Implement `GetPath` for `dyn Reflect`
impl<T: Reflect + ?Sized> GetPath for T {}

/// An [`Access`] combined with an `offset` for more helpful error reporting.
#[derive(Clone, Debug, PartialEq, PartialOrd, Ord, Eq, Hash, Reflect)]
#[reflect(Clone, Debug, PartialEq, PartialOrd, Hash)]
pub struct OffsetAccess {
    /// The [`Access`] itself.
    pub access: Access<'static>,
    /// A character offset in the string the path was parsed from.
    ///
    /// Generally, this is `None` when the access wasn't parsed from a string.
    pub offset: Option<usize>,
}

impl From<Access<'static>> for OffsetAccess {
    fn from(access: Access<'static>) -> Self {
        OffsetAccess {
            access,
            offset: None,
        }
    }
}

/// A pre-parsed path to an element within a type.
///
/// This struct can be constructed manually from its [`Access`]es or with
/// the [parse](ParsedPath::parse) method.
///
/// This struct may be used like [`GetPath`] but removes the cost of parsing the path
/// string at each element access.
///
/// It's recommended to use this in place of [`GetPath`] when the path string is
/// unlikely to be changed and will be accessed repeatedly.
///
/// ## Examples
///
/// Parsing a [`&'static str`](str):
/// ```
/// # use bevy_reflect::ParsedPath;
/// let my_static_string: &'static str = "bar#0.1[2].0";
/// // Breakdown:
/// //   "bar" - Access struct field named "bar"
/// //   "#0" - Access struct field at index 0
/// //   ".1" - Access tuple struct field at index 1
/// //   "[2]" - Access list element at index 2
/// //   ".0" - Access tuple variant field at index 0
/// let my_path = ParsedPath::parse_static(my_static_string);
/// ```
/// Parsing a non-static [`&str`](str):
/// ```
/// # use bevy_reflect::ParsedPath;
/// let my_string = String::from("bar#0.1[2].0");
/// // Breakdown:
/// //   "bar" - Access struct field named "bar"
/// //   "#0" - Access struct field at index 0
/// //   ".1" - Access tuple struct field at index 1
/// //   "[2]" - Access list element at index 2
/// //   ".0" - Access tuple variant field at index 0
/// let my_path = ParsedPath::parse(&my_string);
/// ```
/// Manually constructing a [`ParsedPath`]:
/// ```
/// # use std::borrow::Cow;
/// # use bevy_reflect::access::Access;
/// # use bevy_reflect::ParsedPath;
/// let path_elements = [
///     Access::Field(Cow::Borrowed("bar")),
///     Access::FieldIndex(0),
///     Access::TupleIndex(1),
///     Access::ListIndex(2),
///     Access::TupleIndex(1),
/// ];
/// let my_path = ParsedPath::from(path_elements);
/// ```
#[derive(Clone, Debug, PartialEq, PartialOrd, Ord, Eq, Hash, From, Reflect)]
#[reflect(Clone, Debug, PartialEq, PartialOrd, Hash)]
pub struct ParsedPath(
    /// This is a vector of pre-parsed [`OffsetAccess`]es.
    pub Vec<OffsetAccess>,
);

impl ParsedPath {
    /// Create a new, empty [`ParsedPath`]. This path won't perform any accesses, returning a
    /// top-level value unchanged.
    ///
    /// # Example
    /// ```
    /// # use bevy_reflect::{ParsedPath, Reflect, ReflectPath};
    ///
    /// #[derive(Debug, PartialEq, Reflect)]
    /// struct Player(f64, u32);
    ///
    /// let player = Player(0.0, 1);
    ///
    /// let empty_path = ParsedPath::empty();
    /// assert_eq!(empty_path.element::<bool>(&true).unwrap(), &true);
    /// assert_eq!(empty_path.element::<Player>(&player).unwrap(), &player);
    /// ```
    pub const fn empty() -> Self {
        Self(Vec::new())
    }

    /// Parses a [`ParsedPath`] from a string.
    ///
    /// Returns an error if the string does not represent a valid path to an element.
    ///
    /// The exact format for path strings can be found in the documentation for [`GetPath`].
    /// In short, though, a path consists of one or more chained accessor strings.
    /// These are:
    /// - Named field access (`.field`)
    /// - Unnamed field access (`.1`)
    /// - Field index access (`#0`)
    /// - Sequence access (`[2]`)
    ///
    /// [`OffsetAccess::offset`] will be `Some` for paths parsed by this method.
    ///
    /// # Example
    /// ```
    /// # use bevy_reflect::{ParsedPath, Reflect, ReflectPath};
    /// #[derive(Reflect)]
    /// struct Player {
    ///   inventory: Inventory,
    /// }
    ///
    /// #[derive(Reflect)]
    /// struct Inventory {
    ///   item: Item,
    /// }
    ///
    /// #[derive(Reflect)]
    /// struct Item(f32, Vec<Option<u32>>);
    ///
    /// let player = Player {
    ///   inventory: Inventory {
    ///     item: Item(3.14, vec![None, None, Some(123)])
    ///   },
    /// };
    ///
    /// let parsed_path = ParsedPath::parse("inventory#0.1[2].0").unwrap();
    /// // Breakdown:
    /// //   "inventory" - Access struct field named "inventory"
    /// //   "#0" - Access struct field at index 0
    /// //   ".1" - Access tuple struct field at index 1
    /// //   "[2]" - Access list element at index 2
    /// //   ".0" - Access tuple variant field at index 0
    ///
    /// assert_eq!(parsed_path.element::<u32>(&player).unwrap(), &123);
    /// ```
    pub fn parse(string: &str) -> PathResult<'_, Self> {
        PathParser::parse_owned(string).map(Self)
    }

    /// Similar to [`Self::parse`] but only works on `&'static str`
    /// and does not allocate per named field.
    ///
    /// [`OffsetAccess::offset`] will be `Some` for paths parsed by this method.
    pub fn parse_static(string: &'static str) -> PathResult<'static, Self> {
        PathParser::parse_static(string).map(Self)
    }

    /// Append a field access to the end of the path.
    ///
    /// [`OffsetAccess::offset`] will be `None` for the added access.
    pub fn push_field(&mut self, field: impl Into<Cow<'static, str>>) -> &mut Self {
        self.0.push(OffsetAccess {
            access: Access::Field(field.into()),
            offset: None,
        });
        self
    }

    /// Similar to [`Self::push_field`] but only works on `&'static str`
    /// and does not allocate.
    ///
    /// [`OffsetAccess::offset`] will be `None` for the added access.
    pub fn push_field_static(&mut self, field: &'static str) -> &mut Self {
        self.0.push(OffsetAccess {
            access: Access::Field(Cow::Borrowed(field)),
            offset: None,
        });
        self
    }

    /// Append a field index access to the end of the path.
    ///
    /// [`OffsetAccess::offset`] will be `None` for the added access.
    pub fn push_field_index(&mut self, idx: usize) -> &mut Self {
        self.0.push(OffsetAccess {
            access: Access::FieldIndex(idx),
            offset: None,
        });
        self
    }

    /// Append a list access to the end of the path.
    ///
    /// [`OffsetAccess::offset`] will be `None` for the added access.
    pub fn push_list_index(&mut self, idx: usize) -> &mut Self {
        self.0.push(OffsetAccess {
            access: Access::ListIndex(idx),
            offset: None,
        });
        self
    }

    /// Append a tuple index access to the end of the path.
    ///
    /// [`OffsetAccess::offset`] will be `None` for the added access.
    pub fn push_tuple_index(&mut self, idx: usize) -> &mut Self {
        self.0.push(OffsetAccess {
            access: Access::TupleIndex(idx),
            offset: None,
        });
        self
    }

    /// Join two paths, chaining their accesses. This will produce a new [`ParsedPath`] that
    /// performs the accesses of this path and then the other path in order.
    ///
    /// # Example
    /// ```
    /// # use bevy_reflect::{ParsedPath, Reflect, ReflectPath};
    /// #[derive(Reflect)]
    /// struct Player {
    ///   inventory: Inventory,
    /// }
    ///
    /// #[derive(Reflect)]
    /// struct Inventory {
    ///   item: Item,
    /// }
    ///
    /// #[derive(Clone, Debug, PartialEq, Reflect)]
    /// struct Item(f32, Vec<Option<u32>>);
    ///
    /// let item = Item(3.14, vec![None, None, Some(123)]);
    ///
    /// let player = Player {
    ///   inventory: Inventory {
    ///     item: item.clone(),
    ///   },
    /// };
    ///
    /// let first_path = ParsedPath::parse(".inventory#0").unwrap();
    /// let second_path = ParsedPath::parse(".1[2].0").unwrap();
    ///
    /// let joined_path = first_path.join(&second_path);
    ///
    /// assert_eq!(first_path.element::<Item>(&player).unwrap(), &item);
    /// assert_eq!(second_path.element::<u32>(&item).unwrap(), &123);
    /// assert_eq!(joined_path.element::<u32>(&player).unwrap(), &123);
    /// ```
    pub fn join(&self, other: &Self) -> ParsedPath {
        ParsedPath(self.0.iter().chain(other.0.iter()).cloned().collect())
    }
}

impl<'a> ReflectPath<'a> for &'a ParsedPath {
    fn reflect_element(self, mut root: &dyn PartialReflect) -> PathResult<'a, &dyn PartialReflect> {
        for OffsetAccess { access, offset } in &self.0 {
            root = access.element(root, *offset)?;
        }
        Ok(root)
    }
    fn reflect_element_mut(
        self,
        mut root: &mut dyn PartialReflect,
    ) -> PathResult<'a, &mut dyn PartialReflect> {
        for OffsetAccess { access, offset } in &self.0 {
            root = access.element_mut(root, *offset)?;
        }
        Ok(root)
    }
}

impl<const N: usize> From<[OffsetAccess; N]> for ParsedPath {
    fn from(value: [OffsetAccess; N]) -> Self {
        ParsedPath(value.to_vec())
    }
}

impl From<Vec<Access<'static>>> for ParsedPath {
    fn from(value: Vec<Access<'static>>) -> Self {
        ParsedPath(
            value
                .into_iter()
                .map(|access| OffsetAccess {
                    access,
                    offset: None,
                })
                .collect(),
        )
    }
}

impl<const N: usize> From<[Access<'static>; N]> for ParsedPath {
    fn from(value: [Access<'static>; N]) -> Self {
        value.to_vec().into()
    }
}

impl<'a> TryFrom<&'a str> for ParsedPath {
    type Error = ReflectPathError<'a>;
    fn try_from(value: &'a str) -> Result<Self, Self::Error> {
        ParsedPath::parse(value)
    }
}

impl fmt::Display for ParsedPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for OffsetAccess { access, .. } in &self.0 {
            write!(f, "{access}")?;
        }
        Ok(())
    }
}

impl core::ops::Index<usize> for ParsedPath {
    type Output = OffsetAccess;
    fn index(&self, index: usize) -> &Self::Output {
        &self.0[index]
    }
}

impl core::ops::IndexMut<usize> for ParsedPath {
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        &mut self.0[index]
    }
}

#[cfg(test)]
#[expect(
    clippy::approx_constant,
    reason = "We don't need the exact value of Pi here."
)]
mod tests {
    use super::*;
    use crate::{enums::VariantType, *};
    use alloc::{
        collections::BTreeMap,
        string::{String, ToString},
        vec,
    };
    use bevy_platform::collections::{HashMap, HashSet};

    #[derive(Reflect, PartialEq, Debug)]
    struct A {
        w: usize,
        x: B,
        y: Vec<C>,
        z: D,
        unit_variant: F,
        tuple_variant: F,
        struct_variant: F,
        array: [i32; 3],
        tuple: (bool, f32),
    }

    #[derive(Reflect, PartialEq, Debug)]
    struct B {
        foo: usize,
        łørđ: C,
    }

    #[derive(Reflect, PartialEq, Debug)]
    struct C {
        mосква: f32,
    }

    #[derive(Reflect, PartialEq, Debug)]
    struct D(E);

    #[derive(Reflect, PartialEq, Debug)]
    struct E(f32, usize);

    #[derive(Reflect, PartialEq, Debug)]
    enum F {
        Unit,
        Tuple(u32, u32),
        Şķràźÿ { 東京: char },
    }

    fn a_sample() -> A {
        A {
            w: 1,
            x: B {
                foo: 10,
                łørđ: C { mосква: 3.14 },
            },
            y: vec![C { mосква: 1.0 }, C { mосква: 2.0 }],
            z: D(E(10.0, 42)),
            unit_variant: F::Unit,
            tuple_variant: F::Tuple(123, 321),
            struct_variant: F::Şķràźÿ { 東京: 'm' },
            array: [86, 75, 309],
            tuple: (true, 1.23),
        }
    }

    fn offset(access: Access<'static>, offset: usize) -> OffsetAccess {
        OffsetAccess {
            access,
            offset: Some(offset),
        }
    }

    fn access_field(field: &'static str) -> Access<'static> {
        Access::Field(field.into())
    }

    type StaticError = ReflectPathError<'static>;

    fn invalid_access(
        offset: usize,
        actual: ReflectKind,
        expected: ReflectKind,
        access: &'static str,
    ) -> StaticError {
        ReflectPathError::InvalidAccess(AccessError {
            kind: AccessErrorKind::IncompatibleTypes { actual, expected },
            access: ParsedPath::parse_static(access).unwrap()[1].access.clone(),
            offset: Some(offset),
        })
    }

    #[test]
    fn try_from() {
        assert_eq!(
            ParsedPath::try_from("w").unwrap().0,
            &[offset(access_field("w"), 1)]
        );

        let r = ParsedPath::try_from("w[");
        let matches = matches!(r, Err(ReflectPathError::ParseError { .. }));
        assert!(
            matches,
            "ParsedPath::try_from did not return a ParseError for \"w[\""
        );
    }

    #[test]
    fn parsed_path_parse() {
        assert_eq!(
            ParsedPath::parse("w").unwrap().0,
            &[offset(access_field("w"), 1)]
        );
        assert_eq!(
            ParsedPath::parse("x.foo").unwrap().0,
            &[offset(access_field("x"), 1), offset(access_field("foo"), 2)]
        );
        assert_eq!(
            ParsedPath::parse("x.łørđ.mосква").unwrap().0,
            &[
                offset(access_field("x"), 1),
                offset(access_field("łørđ"), 2),
                offset(access_field("mосква"), 10)
            ]
        );
        assert_eq!(
            ParsedPath::parse("y[1].mосква").unwrap().0,
            &[
                offset(access_field("y"), 1),
                offset(Access::ListIndex(1), 2),
                offset(access_field("mосква"), 5)
            ]
        );
        assert_eq!(
            ParsedPath::parse("z.0.1").unwrap().0,
            &[
                offset(access_field("z"), 1),
                offset(Access::TupleIndex(0), 2),
                offset(Access::TupleIndex(1), 4),
            ]
        );
        assert_eq!(
            ParsedPath::parse("x#0").unwrap().0,
            &[
                offset(access_field("x"), 1),
                offset(Access::FieldIndex(0), 2)
            ]
        );
        assert_eq!(
            ParsedPath::parse("x#0#1").unwrap().0,
            &[
                offset(access_field("x"), 1),
                offset(Access::FieldIndex(0), 2),
                offset(Access::FieldIndex(1), 4)
            ]
        );
    }

    #[test]
    fn parsed_path_get_field() {
        let a = a_sample();

        let b = ParsedPath::parse("w").unwrap();
        let c = ParsedPath::parse("x.foo").unwrap();
        let d = ParsedPath::parse("x.łørđ.mосква").unwrap();
        let e = ParsedPath::parse("y[1].mосква").unwrap();
        let f = ParsedPath::parse("z.0.1").unwrap();
        let g = ParsedPath::parse("x#0").unwrap();
        let h = ParsedPath::parse("x#1#0").unwrap();
        let i = ParsedPath::parse("unit_variant").unwrap();
        let j = ParsedPath::parse("tuple_variant.1").unwrap();
        let k = ParsedPath::parse("struct_variant.東京").unwrap();
        let l = ParsedPath::parse("struct_variant#0").unwrap();
        let m = ParsedPath::parse("array[2]").unwrap();
        let n = ParsedPath::parse("tuple.1").unwrap();

        for _ in 0..30 {
            assert_eq!(*b.element::<usize>(&a).unwrap(), 1);
            assert_eq!(*c.element::<usize>(&a).unwrap(), 10);
            assert_eq!(*d.element::<f32>(&a).unwrap(), 3.14);
            assert_eq!(*e.element::<f32>(&a).unwrap(), 2.0);
            assert_eq!(*f.element::<usize>(&a).unwrap(), 42);
            assert_eq!(*g.element::<usize>(&a).unwrap(), 10);
            assert_eq!(*h.element::<f32>(&a).unwrap(), 3.14);
            assert_eq!(*i.element::<F>(&a).unwrap(), F::Unit);
            assert_eq!(*j.element::<u32>(&a).unwrap(), 321);
            assert_eq!(*k.element::<char>(&a).unwrap(), 'm');
            assert_eq!(*l.element::<char>(&a).unwrap(), 'm');
            assert_eq!(*m.element::<i32>(&a).unwrap(), 309);
            assert_eq!(*n.element::<f32>(&a).unwrap(), 1.23);
        }
    }

    #[test]
    fn reflect_array_behaves_like_list() {
        #[derive(Reflect)]
        struct A {
            list: Vec<u8>,
            array: [u8; 10],
        }

        let a = A {
            list: vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
            array: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
        };

        assert_eq!(*a.path::<u8>("list[5]").unwrap(), 5);
        assert_eq!(*a.path::<u8>("array[5]").unwrap(), 5);
        assert_eq!(*a.path::<u8>("list[0]").unwrap(), 0);
        assert_eq!(*a.path::<u8>("array[0]").unwrap(), 0);
    }

    #[test]
    fn reflect_array_behaves_like_list_mut() {
        #[derive(Reflect)]
        struct A {
            list: Vec<u8>,
            array: [u8; 10],
        }

        let mut a = A {
            list: vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
            array: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
        };

        assert_eq!(*a.path_mut::<u8>("list[5]").unwrap(), 5);
        assert_eq!(*a.path_mut::<u8>("array[5]").unwrap(), 5);

        *a.path_mut::<u8>("list[5]").unwrap() = 10;
        *a.path_mut::<u8>("array[5]").unwrap() = 10;

        assert_eq!(*a.path_mut::<u8>("list[5]").unwrap(), 10);
        assert_eq!(*a.path_mut::<u8>("array[5]").unwrap(), 10);
    }

    #[test]
    fn reflect_path() {
        let mut a = a_sample();

        assert_eq!(*a.path::<A>("").unwrap(), a);
        assert_eq!(*a.path::<usize>("w").unwrap(), 1);
        assert_eq!(*a.path::<usize>("x.foo").unwrap(), 10);
        assert_eq!(*a.path::<f32>("x.łørđ.mосква").unwrap(), 3.14);
        assert_eq!(*a.path::<f32>("y[1].mосква").unwrap(), 2.0);
        assert_eq!(*a.path::<usize>("z.0.1").unwrap(), 42);
        assert_eq!(*a.path::<usize>("x#0").unwrap(), 10);
        assert_eq!(*a.path::<f32>("x#1#0").unwrap(), 3.14);

        assert_eq!(*a.path::<F>("unit_variant").unwrap(), F::Unit);
        assert_eq!(*a.path::<u32>("tuple_variant.1").unwrap(), 321);
        assert_eq!(*a.path::<char>("struct_variant.東京").unwrap(), 'm');
        assert_eq!(*a.path::<char>("struct_variant#0").unwrap(), 'm');

        assert_eq!(*a.path::<i32>("array[2]").unwrap(), 309);

        assert_eq!(*a.path::<f32>("tuple.1").unwrap(), 1.23);
        *a.path_mut::<f32>("tuple.1").unwrap() = 3.21;
        assert_eq!(*a.path::<f32>("tuple.1").unwrap(), 3.21);

        *a.path_mut::<f32>("y[1].mосква").unwrap() = 3.0;
        assert_eq!(a.y[1].mосква, 3.0);

        *a.path_mut::<u32>("tuple_variant.0").unwrap() = 1337;
        assert_eq!(a.tuple_variant, F::Tuple(1337, 321));

        assert_eq!(
            a.reflect_path("x.notreal").err().unwrap(),
            ReflectPathError::InvalidAccess(AccessError {
                kind: AccessErrorKind::MissingField(ReflectKind::Struct),
                access: access_field("notreal"),
                offset: Some(2),
            })
        );

        assert_eq!(
            a.reflect_path("unit_variant.0").err().unwrap(),
            ReflectPathError::InvalidAccess(AccessError {
                kind: AccessErrorKind::IncompatibleEnumVariantTypes {
                    actual: VariantType::Unit,
                    expected: VariantType::Tuple,
                },
                access: ParsedPath::parse_static("unit_variant.0").unwrap()[1]
                    .access
                    .clone(),
                offset: Some(13),
            })
        );
        assert_eq!(
            a.reflect_path("x[0]").err().unwrap(),
            invalid_access(2, ReflectKind::Struct, ReflectKind::List, "x[0]")
        );
        assert_eq!(
            a.reflect_path("y.x").err().unwrap(),
            invalid_access(2, ReflectKind::List, ReflectKind::Struct, "y.x")
        );
    }

    #[test]
    fn parse_key() {
        assert_eq!(
            ParsedPath::parse(r#"m["a.b[c]"].x"#).unwrap().0,
            &[
                offset(access_field("m"), 1),
                offset(Access::Key("a.b[c]".into()), 2),
                offset(access_field("x"), 12),
            ]
        );
        let path = ParsedPath::parse(r#"["q\"b\\"]"#).unwrap();
        assert_eq!(path.0, &[offset(Access::Key(r#"q"b\"#.into()), 1)]);
        assert_eq!(path, ParsedPath::parse(&path.to_string()).unwrap());
        assert!(ParsedPath::parse(r#"["abc]"#).is_err());
        assert!(ParsedPath::parse(r#"["a\n"]"#).is_err());
    }

    #[test]
    fn reflect_path_map() {
        #[derive(Reflect)]
        struct M {
            names: HashMap<String, C>,
            ids: HashMap<u32, u8>,
            signed: BTreeMap<i64, u8>,
            set: HashSet<String>,
        }

        let mut m = M {
            names: HashMap::from([
                ("a.b".into(), C { mосква: 1.0 }),
                ("q\"b\\".into(), C { mосква: 9.5 }),
                (String::new(), C { mосква: 4.5 }),
            ]),
            ids: HashMap::from([(7, 1)]),
            signed: BTreeMap::from([(-3, 2), (5, 3)]),
            set: HashSet::from(["x".into(), "\u{e9}t\u{e9}".into()]),
        };

        assert_eq!(*m.path::<f32>(r#"names["a.b"].mосква"#).unwrap(), 1.0);
        *m.path_mut::<f32>(r#"names["a.b"].mосква"#).unwrap() = 2.0;
        assert_eq!(m.names["a.b"].mосква, 2.0);
        assert_eq!(*m.path::<f32>(r#"names["q\"b\\"].mосква"#).unwrap(), 9.5);
        *m.path_mut::<f32>(r#"names["q\"b\\"].mосква"#).unwrap() = 10.5;
        assert_eq!(m.names["q\"b\\"].mосква, 10.5);
        assert_eq!(*m.path::<f32>(r#"names[""].mосква"#).unwrap(), 4.5);

        assert_eq!(*m.path::<u8>(r#"ids["7"]"#).unwrap(), 1);
        *m.path_mut::<u8>(r#"ids["7"]"#).unwrap() = 4;
        assert_eq!(m.ids[&7], 4);
        assert_eq!(*m.path::<u8>(r#"signed["5"]"#).unwrap(), 3);
        assert_eq!(*m.path::<u8>(r#"signed["-3"]"#).unwrap(), 2);

        assert_eq!(*m.path::<String>(r#"set["x"]"#).unwrap(), "x");
        assert_eq!(
            *m.path::<String>("set[\"\u{e9}t\u{e9}\"]").unwrap(),
            "\u{e9}t\u{e9}"
        );

        let u32_key = AccessErrorKind::InvalidKey {
            key_type: Some("u32"),
        };
        let not_struct = AccessErrorKind::IncompatibleTypes {
            expected: ReflectKind::Struct,
            actual: ReflectKind::Map,
        };
        let not_list = AccessErrorKind::IncompatibleTypes {
            expected: ReflectKind::List,
            actual: ReflectKind::Map,
        };
        for (path, kind) in [
            (
                r#"ids["8"]"#,
                AccessErrorKind::MissingField(ReflectKind::Map),
            ),
            (
                r#"names["b"]"#,
                AccessErrorKind::MissingField(ReflectKind::Map),
            ),
            (
                r#"set["y"]"#,
                AccessErrorKind::MissingField(ReflectKind::Set),
            ),
            ("ids[7]", not_list),
            (r#"ids["a"]"#, u32_key.clone()),
            (r#"ids["4294967296"]"#, u32_key),
            ("ids.x", not_struct),
        ] {
            let Err(ReflectPathError::InvalidAccess(error)) = m.reflect_path(path) else {
                panic!("expected an access error for {path}");
            };
            assert_eq!(error.kind, kind, "{path}");
        }
        assert_eq!(
            m.reflect_path(r#"ids["x"]"#).unwrap_err().to_string(),
            r#"Error accessing element with `["x"]` access(offset 4): The key in the path can't be converted to the map or set key type `u32`."#
        );
        assert_eq!(
            m.reflect_path_mut(r#"set["x"]"#).unwrap_err(),
            ReflectPathError::InvalidAccess(AccessError {
                kind: AccessErrorKind::MutableSetAccess,
                access: Access::Key("x".into()),
                offset: Some(4),
            })
        );

        let a = a_sample();
        assert_eq!(
            a.reflect_path(r#"y["k"]"#).err().unwrap(),
            invalid_access(2, ReflectKind::List, ReflectKind::Map, r#"y["k"]"#)
        );
        assert_eq!(*a.path::<f32>("y[1].mосква").unwrap(), 2.0);
    }

    #[test]
    fn accept_leading_tokens() {
        assert_eq!(
            ParsedPath::parse(".w").unwrap().0,
            &[offset(access_field("w"), 1)]
        );
        assert_eq!(
            ParsedPath::parse("#0.foo").unwrap().0,
            &[
                offset(Access::FieldIndex(0), 1),
                offset(access_field("foo"), 3)
            ]
        );
        assert_eq!(
            ParsedPath::parse(".5").unwrap().0,
            &[offset(Access::TupleIndex(5), 1)]
        );
        assert_eq!(
            ParsedPath::parse("[0].łørđ").unwrap().0,
            &[
                offset(Access::ListIndex(0), 1),
                offset(access_field("łørđ"), 4)
            ]
        );
    }

    #[test]
    fn reflect_path_str_parse_error_offsets() {
        let mut a = a_sample();

        for (path, expected_offset) in [
            ("x..", 2),
            ("x.", 2),
            ("y[badindex]", 2),
            ("y[0", 2),
            ("x]", 2),
            (r#"x["unclosed]"#, 2),
            (r#"x["a\n"]"#, 2),
            ("x.łørđ[", 10),
        ] {
            let expected = ParsedPath::parse(path).unwrap_err();
            assert!(
                matches!(
                    &expected,
                    ReflectPathError::ParseError {
                        offset,
                        path: err_path,
                        ..
                    } if *offset == expected_offset && *err_path == path
                ),
                "unexpected ParsedPath::parse error for {path:?}: {expected:?}"
            );
            assert_eq!(a.reflect_path(path).unwrap_err(), expected);
            assert_eq!(a.reflect_path_mut(path).unwrap_err(), expected);
        }
    }
}
