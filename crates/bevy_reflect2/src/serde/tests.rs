use super::{
    ReflectDeserialize, ReflectDeserializer, ReflectSerialize, ReflectSerializer,
    TypedReflectDeserializer, TypedReflectSerializer,
};
use crate::{self as bevy_reflect2, type_registry::TypeRegistry, Reflect, Typed};
use ::serde::{de::DeserializeSeed, Deserialize, Serialize};
use alloc::{
    boxed::Box,
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::any::TypeId;

// These types derive both `Reflect` and serde's traits, without registering `ReflectSerialize` /
// `ReflectDeserialize`. Reflection-driven (de)serialization must match serde's derives exactly.

#[derive(Reflect, Serialize, Deserialize, Debug, PartialEq)]
struct Data {
    unit: Unit,
    newtype: Newtype,
    tuple_struct: TupleStruct,
    nested: Nested,
    enums: Vec<Enum>,
    some: Option<u32>,
    none: Option<u32>,
    nested_option: Option<Option<i8>>,
    array: [u16; 3],
    nested_vec: Vec<Vec<i64>>,
    float: f32,
    character: char,
    #[reflect(ignore, default)]
    #[serde(skip)]
    ignored: u32,
}

#[derive(Reflect, Serialize, Deserialize, Debug, PartialEq)]
struct Unit;

#[derive(Reflect, Serialize, Deserialize, Debug, PartialEq)]
struct Newtype(u32);

#[derive(Reflect, Serialize, Deserialize, Debug, PartialEq)]
struct TupleStruct(u8, f64);

#[derive(Reflect, Serialize, Deserialize, Debug, PartialEq)]
struct Nested {
    flag: bool,
}

#[derive(Reflect, Serialize, Deserialize, Debug, PartialEq)]
enum Enum {
    Unit,
    Newtype(u32),
    Tuple(u8, String),
    Struct { a: String },
}

fn data() -> Data {
    Data {
        unit: Unit,
        newtype: Newtype(1),
        tuple_struct: TupleStruct(2, 3.5),
        nested: Nested { flag: true },
        enums: vec![
            Enum::Unit,
            Enum::Newtype(5),
            Enum::Tuple(6, String::from("seven")),
            Enum::Struct {
                a: String::from("eight"),
            },
        ],
        some: Some(9),
        none: None,
        nested_option: Some(None),
        array: [10, 11, 12],
        nested_vec: vec![vec![13, -14], vec![]],
        float: 15.5,
        character: 'c',
        ignored: 0,
    }
}

/// Registers `Data`, which also registers the types of its fields.
fn registry() -> TypeRegistry {
    let mut registry = TypeRegistry::new();
    registry.register::<Data>();
    registry.register::<Owned>();
    registry
}

fn deserialize_json(
    seed: impl for<'de> DeserializeSeed<'de, Value = Box<dyn Reflect>>,
    json: &str,
) -> Result<Box<dyn Reflect>, serde_json::Error> {
    seed.deserialize(&mut serde_json::Deserializer::from_str(json))
}

#[test]
fn matches_serde_json() {
    let registry = registry();
    let data = data();
    let json = serde_json::to_string(&TypedReflectSerializer::new(&data, &registry)).unwrap();
    assert_eq!(json, serde_json::to_string(&data).unwrap());

    // JSON can't distinguish `Some(None)` from `None`, so this compares against serde's result
    // instead of `data`
    let value = deserialize_json(TypedReflectDeserializer::of::<Data>(&registry), &json).unwrap();
    let expected = serde_json::from_str::<Data>(&json).unwrap();
    assert_eq!(expected.nested_option, None);
    assert_eq!(value.take::<Data>().ok(), Some(expected));
}

#[test]
fn matches_serde_ron() {
    let registry = registry();
    let data = data();
    let ron = ron::to_string(&TypedReflectSerializer::new(&data, &registry)).unwrap();
    assert_eq!(ron, ron::to_string(&data).unwrap());

    let mut deserializer = ron::Deserializer::from_str(&ron).unwrap();
    let value = TypedReflectDeserializer::of::<Data>(&registry)
        .deserialize(&mut deserializer)
        .unwrap();
    assert_eq!(value.take::<Data>().ok(), Some(data));
}

#[test]
fn matches_serde_postcard() {
    // postcard is not self-describing, so structs are sequences, and variants are indices
    let registry = registry();
    let data = data();
    let bytes = postcard::to_allocvec(&TypedReflectSerializer::new(&data, &registry)).unwrap();
    assert_eq!(bytes, postcard::to_allocvec(&data).unwrap());

    let mut deserializer = postcard::Deserializer::from_bytes(&bytes);
    let value = TypedReflectDeserializer::of::<Data>(&registry)
        .deserialize(&mut deserializer)
        .unwrap();
    assert_eq!(value.take::<Data>().ok(), Some(data));
}

#[test]
fn untyped() {
    let mut registry = TypeRegistry::new();
    let value = Newtype(1);
    let json = serde_json::to_string(&ReflectSerializer::new(&value, &registry)).unwrap();
    assert_eq!(json, r#"{"bevy_reflect2::serde::tests::Newtype":1}"#);

    // The type must be registered to find it by its type path
    let error = deserialize_json(ReflectDeserializer::new(&registry), &json).unwrap_err();
    assert!(error.to_string().contains(
        "no type with the type path `bevy_reflect2::serde::tests::Newtype` is registered"
    ));

    registry.register::<Newtype>();
    let value = deserialize_json(ReflectDeserializer::new(&registry), &json).unwrap();
    assert_eq!(value.take::<Newtype>().ok(), Some(Newtype(1)));
}

/// Serialized with its own `serde` implementations, as a string like `"20C"`.
#[derive(Reflect, Debug, PartialEq)]
#[reflect(Serialize, Deserialize)]
struct Celsius(f32);

impl Serialize for Celsius {
    fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!("{}C", self.0))
    }
}

impl<'de> Deserialize<'de> for Celsius {
    fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        value
            .strip_suffix('C')
            .and_then(|value| value.parse().ok())
            .map(Celsius)
            .ok_or_else(|| ::serde::de::Error::custom("expected a temperature like `20C`"))
    }
}

#[derive(Reflect, Debug, PartialEq)]
struct Weather {
    temperature: Celsius,
}

#[test]
fn serde_type_data() {
    let weather = Weather {
        temperature: Celsius(20.0),
    };

    // Without its type data, `Celsius` is serialized structurally
    let mut registry = TypeRegistry::new();
    let json = serde_json::to_string(&TypedReflectSerializer::new(&weather, &registry)).unwrap();
    assert_eq!(json, r#"{"temperature":20.0}"#);

    registry.register::<Celsius>();
    let json = serde_json::to_string(&TypedReflectSerializer::new(&weather, &registry)).unwrap();
    assert_eq!(json, r#"{"temperature":"20C"}"#);
    let value =
        deserialize_json(TypedReflectDeserializer::of::<Weather>(&registry), &json).unwrap();
    assert_eq!(value.take::<Weather>().ok(), Some(weather));

    // Errors from `Deserialize` implementations include the location of the value
    let error = deserialize_json(
        TypedReflectDeserializer::of::<Weather>(&registry),
        r#"{"temperature":"hot"}"#,
    )
    .unwrap_err();
    assert!(error
        .to_string()
        .contains("expected a temperature like `20C` (at `Weather.temperature`)"));
}

#[derive(Reflect, Debug, PartialEq)]
struct Scene {
    players: Vec<Player>,
    state: State,
}

#[derive(Reflect, Debug, PartialEq)]
struct Player {
    name: String,
    score: u32,
}

#[derive(Reflect, Debug, PartialEq)]
enum State {
    Playing { round: u32 },
}

fn scene_error(json: &str) -> String {
    deserialize_json(
        TypedReflectDeserializer::of::<Scene>(&TypeRegistry::new()),
        json,
    )
    .unwrap_err()
    .to_string()
}

#[test]
fn error_locations() {
    let valid = r#"{
        "players": [{"name": "a", "score": 1}],
        "state": {"Playing": {"round": 3}}
    }"#;
    assert!(deserialize_json(
        TypedReflectDeserializer::of::<Scene>(&TypeRegistry::new()),
        valid
    )
    .is_ok());

    let error = scene_error(
        r#"{"players": [{"name": "a", "score": 1}, {"score": 2}], "state": {"Playing": {"round": 3}}}"#,
    );
    assert!(
        error.contains("missing field `name` (at `Scene.players[1]`)"),
        "{error}"
    );

    let error = scene_error(
        r#"{"players": [{"name": "a", "score": "x"}], "state": {"Playing": {"round": 3}}}"#,
    );
    assert!(error.contains("(at `Scene.players[0].score`)"), "{error}");

    let error = scene_error(r#"{"players": [], "state": {"Playing": {"round": 3, "extra": 4}}}"#);
    assert!(
        error.contains("unknown field `extra` (at `Scene.state::Playing`)"),
        "{error}"
    );

    let error = scene_error(r#"{"players": [], "state": {"Paused": {}}}"#);
    assert!(
        error.contains("unknown variant `Paused` (at `Scene.state`)"),
        "{error}"
    );
}

/// Opaque types are reflected as primitives.
#[derive(Reflect)]
#[reflect(opaque)]
struct Opaque;

#[derive(Reflect)]
struct HasOpaque {
    opaque: Opaque,
}

#[test]
fn primitives_require_serde_type_data() {
    let value = HasOpaque { opaque: Opaque };
    let error = serde_json::to_string(&TypedReflectSerializer::new(&value, &TypeRegistry::new()))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("`bevy_reflect2::serde::tests::Opaque` can't be serialized"),
        "{error}"
    );
    assert!(error.contains("(at `HasOpaque.opaque`)"), "{error}");

    let error = deserialize_json(
        TypedReflectDeserializer::of::<HasOpaque>(&TypeRegistry::new()),
        r#"{"opaque": null}"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("`bevy_reflect2::serde::tests::Opaque` can't be deserialized"),
        "{error}"
    );
}

#[derive(Reflect, Debug)]
struct NoDefault {
    value: u32,
    #[reflect(ignore)]
    _ignored: u32,
}

#[test]
fn ignored_fields_require_defaults() {
    let error = deserialize_json(
        TypedReflectDeserializer::of::<NoDefault>(&TypeRegistry::new()),
        r#"{"value": 1}"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("has an ignored field without a default"),
        "{error}"
    );
}

#[test]
fn collections_of_registered_types() {
    // Untyped values inside typed collections still round trip
    let registry = TypeRegistry::new();
    let values: Vec<Vec<Option<u8>>> = vec![vec![Some(1), None], vec![]];
    let json = serde_json::to_string(&TypedReflectSerializer::new(&values, &registry)).unwrap();
    assert_eq!(json, "[[1,null],[]]");
    let value = deserialize_json(
        TypedReflectDeserializer::new(<Vec<Vec<Option<u8>>>>::TYPE, &registry),
        &json,
    )
    .unwrap();
    assert_eq!(value.take::<Vec<Vec<Option<u8>>>>().ok(), Some(values));
}

#[test]
fn processors() {
    use super::{ReflectDeserializerProcessor, ReflectSerializerProcessor};
    use crate::Type;
    use core::cell::Cell;

    /// Stands in for a type that needs context to be (de)serialized, like a handle to an asset.
    #[derive(Reflect, Debug, PartialEq)]
    #[reflect(opaque)]
    struct Id(u32);

    #[derive(Reflect, Debug, PartialEq)]
    struct Holder {
        name: String,
        ids: Vec<Id>,
    }

    /// Serializes `Id`s as strings
    struct IdSerializer;

    impl ReflectSerializerProcessor for IdSerializer {
        fn try_serialize<'a>(
            &self,
            value: &'a dyn Reflect,
            _registry: &TypeRegistry,
        ) -> Result<Option<Box<dyn erased_serde::Serialize + 'a>>, String> {
            match value.downcast_ref::<Id>() {
                Some(Id(0)) => Err(String::from("ids can't be zero")),
                Some(id) => Ok(Some(Box::new(format!("id:{}", id.0)))),
                None => Ok(None),
            }
        }
    }

    /// Deserializes `Id`s from strings, counting how many it deserialized
    #[derive(Default)]
    struct IdDeserializer {
        count: Cell<usize>,
    }

    impl ReflectDeserializerProcessor for IdDeserializer {
        fn handles(&self, ty: &'static Type, _registry: &TypeRegistry) -> bool {
            ty.type_id() == TypeId::of::<Id>()
        }

        fn deserialize<'de>(
            &self,
            _ty: &'static Type,
            _registry: &TypeRegistry,
            deserializer: &mut dyn erased_serde::Deserializer<'de>,
        ) -> Result<Box<dyn Reflect>, erased_serde::Error> {
            use ::serde::de::Error;
            let value = String::deserialize(deserializer)?;
            let id = value
                .strip_prefix("id:")
                .and_then(|id| id.parse().ok())
                .ok_or_else(|| erased_serde::Error::custom("invalid id"))?;
            self.count.set(self.count.get() + 1);
            Ok(Box::new(Id(id)))
        }
    }

    let registry = TypeRegistry::new();
    let holder = Holder {
        name: String::from("a"),
        ids: vec![Id(1), Id(2)],
    };
    let json = serde_json::to_string(&TypedReflectSerializer::with_processor(
        &holder,
        &registry,
        &IdSerializer,
    ))
    .unwrap();
    assert_eq!(json, r#"{"name":"a","ids":["id:1","id:2"]}"#);

    let processor = IdDeserializer::default();
    let mut deserializer = serde_json::Deserializer::from_str(&json);
    let value = TypedReflectDeserializer::with_processor(Holder::TYPE, &registry, &processor)
        .deserialize(&mut deserializer)
        .unwrap();
    assert_eq!(value.take::<Holder>().ok(), Some(holder));
    assert_eq!(processor.count.get(), 2);

    // Processor errors include the location of the value
    let invalid = Holder {
        name: String::from("a"),
        ids: vec![Id(0)],
    };
    let error = serde_json::to_string(&TypedReflectSerializer::with_processor(
        &invalid,
        &registry,
        &IdSerializer,
    ))
    .unwrap_err();
    assert!(error.to_string().contains("ids can't be zero"));

    // Without a processor, the opaque type can't be (de)serialized
    assert!(serde_json::to_string(&TypedReflectSerializer::new(&invalid, &registry)).is_err());
}

trait Shape: Reflect {}

crate::impl_reflect_pointee!(dyn Shape);

impl Shape for Nested {}

#[derive(Reflect)]
struct Pointers {
    boxed: Box<Nested>,
    shared: bevy_platform::sync::Arc<Vec<u32>>,
    shape: Box<dyn Shape>,
}

#[test]
fn pointers() {
    let mut registry = TypeRegistry::new();
    registry.register::<Pointers>();
    registry.register::<Nested>();
    let value = Pointers {
        boxed: Box::new(Nested { flag: true }),
        shared: bevy_platform::sync::Arc::new(vec![1, 2]),
        shape: Box::new(Nested { flag: false }),
    };
    // Pointers are serialized like the value they point to. Trait objects store the type path of
    // their value, which is only known at runtime.
    let json = serde_json::to_string(&TypedReflectSerializer::new(&value, &registry)).unwrap();
    assert_eq!(
        json,
        r#"{"boxed":{"flag":true},"shared":[1,2],"shape":{"bevy_reflect2::serde::tests::Nested":{"flag":false}}}"#
    );

    // Sized pointees can be deserialized
    let boxed = deserialize_json(
        TypedReflectDeserializer::of::<Box<Nested>>(&registry),
        r#"{"flag":true}"#,
    )
    .unwrap();
    assert_eq!(
        boxed.take::<Box<Nested>>().ok(),
        Some(Box::new(Nested { flag: true }))
    );
    let shared = deserialize_json(
        TypedReflectDeserializer::of::<bevy_platform::sync::Arc<Vec<u32>>>(&registry),
        "[1,2]",
    )
    .unwrap();
    assert_eq!(
        *shared
            .take::<bevy_platform::sync::Arc<Vec<u32>>>()
            .ok()
            .unwrap(),
        vec![1, 2]
    );

    // Trait objects can't be created from reflected values
    let error = deserialize_json(TypedReflectDeserializer::of::<Pointers>(&registry), &json)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("trait objects can't be created from reflected values"),
        "{error}"
    );
}

/// Fields that own heap allocations, so values that are dropped (or leaked) after a failed
/// deserialization are caught by Miri.
#[derive(Reflect, Serialize, Deserialize, Debug, PartialEq)]
struct Owned {
    name: String,
    list: Vec<String>,
    array: [String; 2],
    inner: OwnedInner,
    variant: OwnedEnum,
    maybe: Option<String>,
    #[reflect(ignore, default)]
    #[serde(skip)]
    ignored: Vec<u32>,
}

#[derive(Reflect, Serialize, Deserialize, Debug, PartialEq)]
enum OwnedEnum {
    Struct {
        first: String,
        second: Vec<String>,
        #[reflect(ignore, default)]
        #[serde(skip)]
        ignored: Vec<u32>,
    },
    Tuple(String, String),
    Newtype(String),
    Unit,
}

fn owned_struct_variant() -> OwnedEnum {
    OwnedEnum::Struct {
        first: String::from("f"),
        second: vec![String::from("s")],
        ignored: Vec::new(),
    }
}

#[derive(Reflect, Serialize, Deserialize, Debug, PartialEq)]
struct OwnedInner {
    text: String,
    number: u32,
}

fn owned() -> Owned {
    Owned {
        name: String::from("name"),
        list: vec![String::from("a"), String::from("b")],
        array: [String::from("c"), String::from("d")],
        inner: OwnedInner {
            text: String::from("e"),
            number: 1,
        },
        variant: owned_struct_variant(),
        maybe: Some(String::from("m")),
        ignored: Vec::new(),
    }
}

#[test]
fn in_place_fields_in_any_order() {
    // Fields from a map are deserialized into place in the order they appear
    let json = r#"{
        "maybe": "m",
        "variant": {"Struct": {"second": ["s"], "first": "f"}},
        "inner": {"number": 1, "text": "e"},
        "array": ["c", "d"],
        "list": ["a", "b"],
        "name": "name"
    }"#;
    let value = deserialize_json(TypedReflectDeserializer::of::<Owned>(&registry()), json).unwrap();
    assert_eq!(value.take::<Owned>().ok(), Some(owned()));
}

#[test]
fn in_place_failures_drop_initialized_fields() {
    let registry = registry();
    let error = |json: &str| {
        deserialize_json(TypedReflectDeserializer::of::<Owned>(&registry), json)
            .unwrap_err()
            .to_string()
    };

    // Each of these fails after some fields (and items) that own allocations were written
    let cases = [
        (
            r#"{"name":"x","list":["a"],"array":["c","d"],"inner":{"text":"e","number":"bad"}}"#,
            "(at `Owned.inner.number`)",
        ),
        (
            r#"{"name":"x","list":["a"],"array":["c","d"]}"#,
            "missing field `inner`",
        ),
        (r#"{"name":"x","name":"y"}"#, "duplicate field `name`"),
        (r#"{"name":"x","list":["a",1]}"#, "(at `Owned.list[1]`)"),
        (r#"{"name":"x","array":["c",1]}"#, "(at `Owned.array[1]`)"),
        (r#"{"name":"x","array":["c"]}"#, "invalid length 1"),
        (
            r#"{"inner":{"text":"e","number":1},"unknown":1}"#,
            "unknown field `unknown`",
        ),
    ];
    for (json, expected) in cases {
        let error = error(json);
        assert!(error.contains(expected), "{json}: {error}");
    }
}

#[test]
fn in_place_sequence_failures_drop_initialized_fields() {
    // postcard deserializes structs as sequences, which are initialized in declaration order
    let registry = registry();
    let bytes = postcard::to_allocvec(&owned()).unwrap();
    let value = TypedReflectDeserializer::of::<Owned>(&registry)
        .deserialize(&mut postcard::Deserializer::from_bytes(&bytes))
        .unwrap();
    assert_eq!(value.take::<Owned>().ok(), Some(owned()));

    // Truncating the input fails at every possible point, after some fields were written
    for len in 0..bytes.len() {
        let result = TypedReflectDeserializer::of::<Owned>(&registry)
            .deserialize(&mut postcard::Deserializer::from_bytes(&bytes[..len]));
        assert!(result.is_err(), "deserializing {len} bytes succeeded");
    }

    // The same, for every shape of enum variant
    let variants = [
        owned_struct_variant(),
        OwnedEnum::Tuple(String::from("a"), String::from("b")),
        OwnedEnum::Newtype(String::from("n")),
        OwnedEnum::Unit,
    ];
    for variant in variants {
        let bytes = postcard::to_allocvec(&variant).unwrap();
        let value = TypedReflectDeserializer::of::<OwnedEnum>(&registry)
            .deserialize(&mut postcard::Deserializer::from_bytes(&bytes))
            .unwrap();
        assert_eq!(value.take::<OwnedEnum>().ok(), Some(variant));
        for len in 0..bytes.len() {
            let result = TypedReflectDeserializer::of::<OwnedEnum>(&registry)
                .deserialize(&mut postcard::Deserializer::from_bytes(&bytes[..len]));
            assert!(result.is_err(), "deserializing {len} bytes succeeded");
        }
    }
}

#[test]
fn in_place_enums() {
    let registry = registry();
    let deserialize = |json: &str| {
        deserialize_json(TypedReflectDeserializer::of::<OwnedEnum>(&registry), json)
            .map(|value| value.take::<OwnedEnum>().ok().unwrap())
    };

    // Every shape of variant, with struct variant fields in either order
    let cases = [
        (
            r#"{"Struct":{"first":"f","second":["s"]}}"#,
            owned_struct_variant(),
        ),
        (
            r#"{"Struct":{"second":["s"],"first":"f"}}"#,
            owned_struct_variant(),
        ),
        (
            r#"{"Tuple":["a","b"]}"#,
            OwnedEnum::Tuple(String::from("a"), String::from("b")),
        ),
        (r#"{"Newtype":"n"}"#, OwnedEnum::Newtype(String::from("n"))),
        (r#""Unit""#, OwnedEnum::Unit),
    ];
    for (json, expected) in cases {
        assert_eq!(deserialize(json).unwrap(), expected, "{json}");
    }

    // Failures after some fields that own allocations were written or buffered
    let failures = [
        (
            r#"{"Struct":{"first":"f","second":[1]}}"#,
            "(at `OwnedEnum::Struct.second[0]`)",
        ),
        (
            r#"{"Struct":{"second":["s"],"first":1}}"#,
            "(at `OwnedEnum::Struct.first`)",
        ),
        (r#"{"Struct":{"second":["s"]}}"#, "missing field `first`"),
        (
            r#"{"Struct":{"first":"f","first":"g"}}"#,
            "duplicate field `first`",
        ),
        (
            r#"{"Struct":{"second":[],"second":[]}}"#,
            "duplicate field `second`",
        ),
        (
            r#"{"Struct":{"first":"f","second":[],"first":"g"}}"#,
            "duplicate field `first`",
        ),
        (
            r#"{"Struct":{"first":"f","other":1}}"#,
            "unknown field `other`",
        ),
        (r#"{"Tuple":["a",1]}"#, "(at `OwnedEnum::Tuple.1`)"),
        (r#"{"Tuple":["a"]}"#, "invalid length 1"),
        (r#"{"Newtype":1}"#, "(at `OwnedEnum::Newtype.0`)"),
        (r#"{"Other":1}"#, "unknown variant `Other`"),
    ];
    for (json, expected) in failures {
        let error = deserialize(json).unwrap_err().to_string();
        assert!(error.contains(expected), "{json}: {error}");
    }

    // `Option`s are deserialized in place too
    let option = |json: &str| {
        deserialize_json(
            TypedReflectDeserializer::of::<Option<String>>(&registry),
            json,
        )
    };
    assert_eq!(
        option(r#""a""#).unwrap().take::<Option<String>>().ok(),
        Some(Some(String::from("a")))
    );
    assert_eq!(
        option("null").unwrap().take::<Option<String>>().ok(),
        Some(None)
    );
    assert!(option("1").is_err());
}
