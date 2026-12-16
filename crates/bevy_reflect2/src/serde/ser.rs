use super::{
    is_option,
    path::{PathMessage, Segment, ValuePath},
    ReflectSerialize,
};
use crate::{
    kind::FieldKind, kind::Kind, kind::KindRef, kind::Primitive, kind::StructKind,
    type_registry::TypeRegistry, Reflect, Type,
};
use ::serde::{
    ser::{
        Error as _, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant,
        SerializeTuple, SerializeTupleStruct, SerializeTupleVariant,
    },
    Serialize, Serializer,
};
use alloc::{boxed::Box, string::String};
use core::any::TypeId;

/// Overrides how some values are serialized by [`ReflectSerializer`] and [`TypedReflectSerializer`]
/// (ex: values that should be serialized as a stable reference, like handles to assets).
///
/// Every value is passed to [`try_serialize`](Self::try_serialize) (before its
/// [`ReflectSerialize`] type data is used), including values nested in other values.
pub trait ReflectSerializerProcessor {
    /// Returns a replacement for `value` to serialize instead, `Ok(None)` to serialize `value`
    /// normally, or an error message if `value` can't be serialized.
    fn try_serialize<'a>(
        &self,
        value: &'a dyn Reflect,
        registry: &TypeRegistry,
    ) -> Result<Option<Box<dyn erased_serde::Serialize + 'a>>, String>;
}

/// Serializes a reflected value of any type, along with its type path.
/// [`ReflectDeserializer`](super::ReflectDeserializer).
pub struct ReflectSerializer<'a> {
    value: &'a dyn Reflect,
    registry: &'a TypeRegistry,
    processor: Option<&'a dyn ReflectSerializerProcessor>,
}

impl<'a> ReflectSerializer<'a> {
    /// Creates a serializer for `value`, which uses `registry` to find [`ReflectSerialize`] type
    /// data.
    pub fn new(value: &'a dyn Reflect, registry: &'a TypeRegistry) -> Self {
        Self {
            value,
            registry,
            processor: None,
        }
    }

    /// Creates a serializer that uses `processor` to override how values are serialized (see
    /// [`ReflectSerializerProcessor`]).
    pub fn with_processor(
        value: &'a dyn Reflect,
        registry: &'a TypeRegistry,
        processor: &'a dyn ReflectSerializerProcessor,
    ) -> Self {
        Self {
            value,
            registry,
            processor: Some(processor),
        }
    }
}

impl Serialize for ReflectSerializer<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let path = ValuePath::Root(self.value.ty());
        ValueSerializer::new(self.value, self.registry, self.processor, &path)
            .serialize_with_type_path(serializer)
    }
}

/// Serializes a reflected value without its type, which must be known to deserialize it (with
/// [`TypedReflectDeserializer`](super::TypedReflectDeserializer)).
pub struct TypedReflectSerializer<'a> {
    value: &'a dyn Reflect,
    registry: &'a TypeRegistry,
    processor: Option<&'a dyn ReflectSerializerProcessor>,
}

impl<'a> TypedReflectSerializer<'a> {
    /// Creates a serializer for `value`, which uses `registry` to find [`ReflectSerialize`] type
    /// data.
    pub fn new(value: &'a dyn Reflect, registry: &'a TypeRegistry) -> Self {
        Self {
            value,
            registry,
            processor: None,
        }
    }

    /// Creates a serializer that uses `processor` to override how values are serialized (see
    /// [`ReflectSerializerProcessor`]).
    pub fn with_processor(
        value: &'a dyn Reflect,
        registry: &'a TypeRegistry,
        processor: &'a dyn ReflectSerializerProcessor,
    ) -> Self {
        Self {
            value,
            registry,
            processor: Some(processor),
        }
    }
}

impl Serialize for TypedReflectSerializer<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let path = ValuePath::Root(self.value.ty());
        ValueSerializer::new(self.value, self.registry, self.processor, &path).serialize(serializer)
    }
}

/// Serializes `value`, which is located at `path`.
#[derive(Clone, Copy)]
struct ValueSerializer<'a> {
    value: &'a dyn Reflect,
    /// The type of `value`.
    ty: &'static Type,
    /// The [`ReflectSerialize`] type data of the type of `value`, if it was already looked up.
    /// Collections look it up once for all of their items (see [`ItemSerializers`]). Otherwise, it
    /// is looked up when the value is serialized, unless the value is a built-in primitive (see
    /// [`serialize_builtin_primitive`]).
    reflect_serialize: Option<Option<&'a ReflectSerialize>>,
    registry: &'a TypeRegistry,
    processor: Option<&'a dyn ReflectSerializerProcessor>,
    path: &'a ValuePath<'a>,
}

impl<'a> ValueSerializer<'a> {
    #[inline]
    fn new(
        value: &'a dyn Reflect,
        registry: &'a TypeRegistry,
        processor: Option<&'a dyn ReflectSerializerProcessor>,
        path: &'a ValuePath<'a>,
    ) -> Self {
        let ty = value.ty();
        Self {
            value,
            ty,
            reflect_serialize: None,
            registry,
            processor,
            path,
        }
    }

    /// Returns a serializer for `value`, which is contained in this value at `path`.
    #[inline]
    fn child<'b>(&self, value: &'b dyn Reflect, path: &'b ValuePath<'b>) -> ValueSerializer<'b>
    where
        'a: 'b,
    {
        ValueSerializer::new(value, self.registry, self.processor, path)
    }

    /// Returns a helper that creates serializers for the items of this collection.
    #[inline]
    fn items(&self) -> ItemSerializers<'a> {
        ItemSerializers {
            registry: self.registry,
            processor: self.processor,
            cached: None,
        }
    }

    /// Serializes this value along with its type path, as a map with a single entry.
    fn serialize_with_type_path<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(self.ty.type_path().full(), self)?;
        map.end()
    }
}

impl Serialize for ValueSerializer<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let ty = self.ty;
        if let Some(processor) = self.processor
            && let Some(replacement) = processor
                .try_serialize(self.value, self.registry)
                .map_err(|error| S::Error::custom(PathMessage::new(self.path, error)))?
        {
            return erased_serde::serialize(&*replacement, serializer);
        }
        let serializer = match ty.kind() {
            Kind::Primitive(primitive) => {
                // SAFETY: `ty` is the type of `value`
                match unsafe { serialize_builtin_primitive(ty, primitive, self.value, serializer) }
                {
                    Ok(result) => return result,
                    Err(serializer) => serializer,
                }
            }
            _ => serializer,
        };
        let reflect_serialize = self.reflect_serialize.unwrap_or_else(|| {
            self.registry
                .get_type_data::<ReflectSerialize>(ty.type_id())
        });
        if let Some(reflect_serialize) = reflect_serialize {
            return reflect_serialize.serialize(self.value, serializer);
        }
        // The name is only computed for the kinds that pass it to serde, since it is built at
        // runtime for generic types
        let name = || ty.type_path().type_ident();
        match self.value.kind_ref() {
            KindRef::Struct(value) => {
                let name = name();
                let struct_type = value.struct_type();
                let len = struct_type.fields().len();
                match (struct_type.struct_kind(), struct_type.field_kind()) {
                    (StructKind::Tuple, _) => {
                        let mut tuple = serializer.serialize_tuple(len)?;
                        for (field, value) in value.iter() {
                            let path = self.path.child(Segment::Field(field.name));
                            tuple.serialize_element(&self.child(value, &path))?;
                        }
                        tuple.end()
                    }
                    (_, FieldKind::Named) => {
                        let mut state = serializer.serialize_struct(name, len)?;
                        for (field, value) in value.iter() {
                            let path = self.path.child(Segment::Field(field.name));
                            state.serialize_field(field.name, &self.child(value, &path))?;
                        }
                        state.end()
                    }
                    // Like serde, only structs with exactly one field (including ignored fields)
                    // are newtypes
                    (_, FieldKind::Unnamed) if len == 1 && !struct_type.has_ignored_fields() => {
                        let (field, value) = value.iter().next().expect("the struct has a field");
                        let path = self.path.child(Segment::Field(field.name));
                        serializer.serialize_newtype_struct(name, &self.child(value, &path))
                    }
                    (_, FieldKind::Unnamed) => {
                        let mut state = serializer.serialize_tuple_struct(name, len)?;
                        for (field, value) in value.iter() {
                            let path = self.path.child(Segment::Field(field.name));
                            state.serialize_field(&self.child(value, &path))?;
                        }
                        state.end()
                    }
                    (_, FieldKind::Unit) => serializer.serialize_unit_struct(name),
                }
            }
            KindRef::Enum(value) => {
                let variant = value.variant_type();
                let variant_path = self.path.child(Segment::Variant(variant.name));
                if is_option(ty, value.enum_type()) {
                    return match value.field(0) {
                        Some(inner) => {
                            let path = variant_path.child(Segment::Field(variant.fields[0].name));
                            serializer.serialize_some(&self.child(inner, &path))
                        }
                        None => serializer.serialize_none(),
                    };
                }
                let index = u32::try_from(value.variant()).map_err(|_| {
                    S::Error::custom(PathMessage::new(
                        self.path,
                        "the variant index exceeds `u32::MAX`",
                    ))
                })?;
                let name = name();
                let len = variant.fields.len();
                match variant.field_kind {
                    FieldKind::Unit => serializer.serialize_unit_variant(name, index, variant.name),
                    // Like serde, only variants with exactly one field (including ignored
                    // fields) are newtypes
                    FieldKind::Unnamed if len == 1 && variant.ignored_fields.is_empty() => {
                        let (field, value) = value.iter().next().expect("the variant has a field");
                        let path = variant_path.child(Segment::Field(field.name));
                        serializer.serialize_newtype_variant(
                            name,
                            index,
                            variant.name,
                            &self.child(value, &path),
                        )
                    }
                    FieldKind::Unnamed => {
                        let mut state =
                            serializer.serialize_tuple_variant(name, index, variant.name, len)?;
                        for (field, value) in value.iter() {
                            let path = variant_path.child(Segment::Field(field.name));
                            state.serialize_field(&self.child(value, &path))?;
                        }
                        state.end()
                    }
                    FieldKind::Named => {
                        let mut state =
                            serializer.serialize_struct_variant(name, index, variant.name, len)?;
                        for (field, value) in value.iter() {
                            let path = variant_path.child(Segment::Field(field.name));
                            state.serialize_field(field.name, &self.child(value, &path))?;
                        }
                        state.end()
                    }
                }
            }
            KindRef::List(value) => {
                let mut seq = serializer.serialize_seq(Some(value.len()))?;
                let mut items = self.items();
                for (index, item) in value.iter().enumerate() {
                    let path = self.path.child(Segment::Index(index));
                    seq.serialize_element(&items.get(item, &path))?;
                }
                seq.end()
            }
            KindRef::Array(value) => {
                let mut tuple = serializer.serialize_tuple(value.len())?;
                let mut items = self.items();
                for (index, item) in value.iter().enumerate() {
                    let path = self.path.child(Segment::Index(index));
                    tuple.serialize_element(&items.get(item, &path))?;
                }
                tuple.end()
            }
            KindRef::Set(value) => {
                let mut seq = serializer.serialize_seq(Some(value.len()))?;
                let mut items = self.items();
                for (index, item) in value.iter().enumerate() {
                    let path = self.path.child(Segment::Index(index));
                    seq.serialize_element(&items.get(item, &path))?;
                }
                seq.end()
            }
            KindRef::Map(value) => {
                let mut map = serializer.serialize_map(Some(value.len()))?;
                let (mut keys, mut values) = (self.items(), self.items());
                for (key, value) in value.iter() {
                    let key_path = self.path.child(Segment::MapKey);
                    map.serialize_key(&keys.get(key, &key_path))?;
                    let value_path = self.path.child(Segment::MapValue(key));
                    map.serialize_value(&values.get(value, &value_path))?;
                }
                map.end()
            }
            KindRef::Pointer(value) => {
                let pointee = self.child(value.get(), self.path);
                if value.pointer_type().pointee().is_some() {
                    pointee.serialize(serializer)
                } else {
                    // The type of the value is only known at runtime (ex: `Box<dyn MyTrait>`), so
                    // it is stored along with its type path
                    pointee.serialize_with_type_path(serializer)
                }
            }
            KindRef::Primitive(_) => Err(S::Error::custom(PathMessage::new(
                self.path,
                format_args!(
                    "`{}` can't be serialized, since it doesn't have `ReflectSerialize` type data \
                     (ex: from `#[reflect(Serialize)]`) in the type registry",
                    ty.type_path().full()
                ),
            ))),
        }
    }
}

/// Serializes `value` with its [`Serialize`] implementation, if `ty` is one of the built-in
/// [`Primitive`] types (ex: `f32` or `String`). Otherwise, returns the serializer in an `Err`.
///
/// Built-in primitives always use their `Serialize` implementations, even if they don't have
/// [`ReflectSerialize`] type data in the registry. This is equivalent to serializing them with
/// their type data (which always uses the `Serialize` implementation), but avoids looking it up
/// and its type erasure.
///
/// # Safety
///
/// `ty` must be the type of `value`.
unsafe fn serialize_builtin_primitive<S: Serializer>(
    ty: &Type,
    primitive: &Primitive,
    value: &dyn Reflect,
    serializer: S,
) -> Result<Result<S::Ok, S::Error>, S> {
    let type_id = ty.type_id();
    macro_rules! serialize {
        ($($primitive:ty),*) => {
            $(
                if type_id == TypeId::of::<$primitive>() {
                    // SAFETY: the caller guarantees that `ty`, which is `$primitive`, is the type
                    // of `value`
                    let value = unsafe { &*core::ptr::from_ref(value).cast::<$primitive>() };
                    return Ok(value.serialize(serializer));
                }
            )*
        };
    }
    match primitive {
        Primitive::Float => {
            serialize!(f32, f64);
        }
        Primitive::Int => {
            serialize!(u32, i32, u64, i64, usize, isize, u8, i8, u16, i16, u128, i128);
        }
        Primitive::Bool => {
            serialize!(bool);
        }
        Primitive::Char => {
            serialize!(char);
        }
        Primitive::String => {
            serialize!(String);
        }
        Primitive::Unit | Primitive::Never | Primitive::Opaque => {}
    }
    Err(serializer)
}

/// Creates serializers for the items of a collection. The items usually all have the same type, so
/// the [`ReflectSerialize`] type data of the previous item's type is reused if the next item has
/// the same type, instead of being looked up for every item.
struct ItemSerializers<'a> {
    registry: &'a TypeRegistry,
    processor: Option<&'a dyn ReflectSerializerProcessor>,
    cached: Option<(TypeId, Option<&'a ReflectSerialize>)>,
}

impl<'a> ItemSerializers<'a> {
    #[inline]
    fn get<'b>(&mut self, value: &'b dyn Reflect, path: &'b ValuePath<'b>) -> ValueSerializer<'b>
    where
        'a: 'b,
    {
        let ty = value.ty();
        let type_id = ty.type_id();
        let reflect_serialize = match self.cached {
            Some((cached_id, reflect_serialize)) if cached_id == type_id => reflect_serialize,
            _ => {
                let reflect_serialize = self.registry.get_type_data::<ReflectSerialize>(type_id);
                self.cached = Some((type_id, reflect_serialize));
                reflect_serialize
            }
        };
        ValueSerializer {
            value,
            ty,
            reflect_serialize: Some(reflect_serialize),
            registry: self.registry,
            processor: self.processor,
            path,
        }
    }
}
