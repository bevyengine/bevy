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
//! Types by default are (de)serialized based on their reflection data (specifically, their [`Kind`](crate::kind::Kind)).
//! The only derive necessary is `#[derive(Reflect)]`.
//!
//! Types with [`ReflectSerialize`] / [`ReflectDeserialize`] type data (ex: registered with
//! `#[reflect(Serialize, Deserialize)]`) use their `serde` implementations directly. This is pattern
//! is generally not needed or recommended. Only use it in cases where you definitely need a custom
//! serialized format.
//!
//! [Ignored fields](crate::kind::Struct::ignored_fields) are not serialized, and are initialized with
//! their default when deserializing (see `#[reflect(ignore, default)]`).
//!
//! # Missing fields
//!
//! Fields that are missing from a struct or enum variant are filled in with the field's
//! `#[reflect(default)]` / `#[reflect(default(custom_fn))]` override, if it has one. Otherwise they
//! fail to deserialize (except [`Option`] fields, which are `None`), like serde's derives.
//!
//! Deserializers created with
//! [`with_missing_field_defaults`](TypedReflectDeserializer::with_missing_field_defaults) also fall
//! back to the default of the field's type (registered with `#[reflect(Default)]`) for fields
//! without an override. Missing fields without any default still fail.
//!
//! ```
//! # use bevy_reflect2::{serde::TypedReflectDeserializer, Reflect, type_registry::TypeRegistry};
//! # use serde::de::DeserializeSeed;
//! #[derive(Reflect, Debug, PartialEq)]
//! struct Settings {
//!     // Uses `u32`'s default (`0`), since missing field defaults are enabled below
//!     volume: u32,
//!     // Always used when the field is missing
//!     #[reflect(default(|| 60))]
//!     fps: u32,
//! }
//!
//! let registry = TypeRegistry::new();
//! let mut deserializer = serde_json::Deserializer::from_str("{}");
//! let value = TypedReflectDeserializer::of::<Settings>(&registry)
//!     .with_missing_field_defaults()
//!     .deserialize(&mut deserializer)
//!     .unwrap();
//! assert_eq!(value.take::<Settings>().ok(), Some(Settings { volume: 0, fps: 60 }));
//! ```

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

use crate::{kind::Enum, Type};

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
