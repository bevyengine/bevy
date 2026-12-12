//! [`serde`] serialization and deserialization of reflected values.
//!
//! [`TypedReflectSerializer`] / [`TypedReflectDeserializer`] (de)serialize a value of a known type,
//! and [`ReflectSerializer`] / [`ReflectDeserializer`] (de)serialize a value of any type that is
//! registered in a [`TypeRegistry`](crate::type_registry::TypeRegistry):
//!
//! ```
//! # use bevy_reflect2::{
//! #     serde::{ReflectDeserializer, ReflectSerializer},
//! #     Reflect, type_registry::TypeRegistry, Typed,
//! # };
//! # use serde::de::DeserializeSeed;
//! #[derive(Reflect, Debug, PartialEq)]
//! struct Player {
//!     name: String,
//!     health: Option<u32>,
//! }
//!
//! let mut registry = TypeRegistry::new();
//! registry.register::<Player>();
//!
//! let player = Player {
//!     name: String::from("Alice"),
//!     health: Some(100),
//! };
//! let json = serde_json::to_string(&ReflectSerializer::new(&player, &registry)).unwrap();
//! let type_path = Player::TYPE.type_path().full();
//! // `{"my_crate::Player":{"name":"Alice","health":100}}`
//! assert_eq!(
//!     json,
//!     format!(r#"{{"{type_path}":{{"name":"Alice","health":100}}}}"#)
//! );
//!
//! let mut deserializer = serde_json::Deserializer::from_str(&json);
//! let value = ReflectDeserializer::new(&registry)
//!     .deserialize(&mut deserializer)
//!     .unwrap();
//! assert_eq!(value.take::<Player>().ok(), Some(player));
//! ```
//!
//! Types with [`ReflectSerialize`] / [`ReflectDeserialize`] type data (ex: registered with
//! `#[reflect(Serialize, Deserialize)]`) use their `serde` implementations. Other types are
//! (de)serialized based on their [`Kind`](crate::kind::Kind), matching the data model of
//! `#[derive(Serialize, Deserialize)]`:
//!
//! [Ignored fields](crate::kind::Struct::ignored_fields) are not serialized, and are initialized with
//! their default when deserializing (see `#[reflect(ignore, default)]`).

mod de;
mod path;
mod ser;
#[cfg(test)]
mod tests;
mod type_data;

pub use de::*;
pub use ser::*;
pub use type_data::*;

/// Re-exported for implementing [`ReflectSerializerProcessor`] and
/// [`ReflectDeserializerProcessor`].
pub use erased_serde;

use crate::{kind::Enum, kind::Struct, Type};
use alloc::boxed::Box;
use bevy_platform::{
    collections::HashMap,
    hash::NoOpHash,
    sync::{PoisonError, RwLock},
};
use core::any::TypeId;

/// Returns whether `ty` (whose kind is `enum_type`) is an [`Option`], which uses serde's `Option`
/// instead of an enum.
// TODO: this could be avoided if we either (1) had the concept of "generic type identity" or (2)
// had a `Type::is_option` flag (which seems like overkill) or (3) had static type paths for generic types
// (3) is the ideal long term solution, but it requires unstable Rust features
fn is_option(ty: &Type, enum_type: &Enum) -> bool {
    // Checking the variants first is much cheaper than checking the type path (which is built at
    // runtime for generic types), and rules out almost every other enum
    let [none, some] = enum_type.variants() else {
        return false;
    };
    if none.name != "None" || some.name != "Some" || some.fields.len() != 1 {
        return false;
    }
    let type_path = ty.type_path();
    type_path.type_ident() == "Option" && type_path.module_path() == Some("core::option")
}

/// Leaked lists of names, for serde APIs that require `&'static [&'static str]` (ex: the field
/// names of a struct). The reflected type information doesn't store these lists, so they are
/// created (and leaked) once for each type the first time they are needed.
///
/// Each kind of list has its own map, so that they can be keyed by [`TypeId`] alone, which is
/// already a hash ([`NoOpHash`]).
type NamesMap<T> = RwLock<HashMap<TypeId, &'static T, NoOpHash>>;

fn cached<T: ?Sized>(
    map: &NamesMap<T>,
    type_id: TypeId,
    create: impl FnOnce() -> &'static T,
) -> &'static T {
    if let Some(names) = map
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&type_id)
    {
        return names;
    }
    map.write()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(type_id)
        .or_insert_with(create)
}

static STRUCT_FIELD_NAMES: NamesMap<[&'static str]> = RwLock::new(HashMap::with_hasher(NoOpHash));

/// The names of the reflected fields of the struct `ty`.
fn struct_field_names(ty: &Type, struct_type: &'static Struct) -> &'static [&'static str] {
    cached(&STRUCT_FIELD_NAMES, ty.type_id(), || {
        Box::leak(
            struct_type
                .fields()
                .iter()
                .map(|field| field.name)
                .collect(),
        )
    })
}

static VARIANT_NAMES: NamesMap<[&'static str]> = RwLock::new(HashMap::with_hasher(NoOpHash));

/// The names of the variants of the enum `ty`.
fn variant_names(ty: &Type, enum_type: &'static Enum) -> &'static [&'static str] {
    cached(&VARIANT_NAMES, ty.type_id(), || {
        Box::leak(
            enum_type
                .variants()
                .iter()
                .map(|variant| variant.name)
                .collect(),
        )
    })
}

static VARIANT_FIELD_NAMES: NamesMap<[&'static [&'static str]]> =
    RwLock::new(HashMap::with_hasher(NoOpHash));

/// The names of the reflected fields of the variant at `index` of the enum `ty`.
fn variant_field_names(
    ty: &Type,
    enum_type: &'static Enum,
    index: usize,
) -> &'static [&'static str] {
    let variants = cached(&VARIANT_FIELD_NAMES, ty.type_id(), || {
        Box::leak(
            enum_type
                .variants()
                .iter()
                .map(|variant| -> &'static [&'static str] {
                    Box::leak(variant.fields.iter().map(|field| field.name).collect())
                })
                .collect(),
        )
    });
    variants[index]
}
