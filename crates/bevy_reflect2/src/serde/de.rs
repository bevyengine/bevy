use super::{
    is_option,
    path::{PathMessage, Segment, ValuePath},
    ReflectDeserialize,
};
use crate::{
    builtin::move_box_into, kind::Array, kind::Enum, kind::FieldKind, kind::Kind, kind::List,
    kind::Map, kind::Primitive, kind::Set, kind::Struct, kind::StructField, kind::StructKind,
    kind::UncoveredBytes, kind::Variant, ty::initialize_ignored_fields,
    type_registry::TypeRegistration, type_registry::TypeRegistry, Reflect, Type, TypeRef, Typed,
};
use ::serde::de::{
    DeserializeSeed, Deserializer, EnumAccess, Error as _, MapAccess, SeqAccess, VariantAccess,
    Visitor,
};
use alloc::{boxed::Box, string::String, vec::Vec};
use bevy_platform::{
    collections::HashMap,
    hash::NoOpHash,
    sync::{PoisonError, RwLock},
};
use bevy_ptr::PtrMut;
use core::{
    any::TypeId,
    fmt::{self, Formatter},
    marker::PhantomData,
    mem::{self, DropGuard},
    ptr::{self, NonNull},
};

/// Overrides how values of some types are deserialized by [`ReflectDeserializer`] and
/// [`TypedReflectDeserializer`] (ex: values that need context to be created, like handles to
/// assets that need to be loaded).
///
/// Every value is checked with [`handles`](Self::handles) (before its
/// [`ReflectDeserialize`] type data is used), including values nested in other values.
///
/// Processors take `&self`, so processors that need to mutate state while deserializing should
/// use interior mutability (ex: a `RefCell`).
pub trait ReflectDeserializerProcessor {
    /// Returns whether this processor deserializes values of `ty` (with
    /// [`deserialize`](Self::deserialize)), instead of the default deserialization.
    fn handles(&self, ty: &'static Type, registry: &TypeRegistry) -> bool;

    /// Deserializes a value of `ty`, which [`handles`](Self::handles) returned `true` for. The
    /// returned value must be a value of `ty`.
    fn deserialize<'de>(
        &self,
        ty: &'static Type,
        registry: &TypeRegistry,
        deserializer: &mut dyn erased_serde::Deserializer<'de>,
    ) -> Result<Box<dyn Reflect>, erased_serde::Error>;
}

/// Deserializes a reflected value of any type that is registered in the [`TypeRegistry`], from a
/// map with a single entry of its type path and value (as serialized by
/// [`ReflectSerializer`](super::ReflectSerializer)).
///
/// The value is constructed as its concrete type (ex: `value.take::<MyType>()` succeeds). Only the
/// type itself, and types without a structural representation (ex: [primitives] with
/// [`ReflectDeserialize`]), need to be registered. Built-in primitives (ex: `f32` or `String`)
/// don't need to be registered. See the [module documentation](super) for how values are
/// deserialized.
///
/// [primitives]: crate::kind::Kind::Primitive
pub struct ReflectDeserializer<'a> {
    registry: &'a TypeRegistry,
    processor: Option<&'a dyn ReflectDeserializerProcessor>,
    missing_field_defaults: bool,
}

impl<'a> ReflectDeserializer<'a> {
    /// Creates a deserializer that finds types (and their [`ReflectDeserialize`] type data) in
    /// `registry`.
    pub fn new(registry: &'a TypeRegistry) -> Self {
        Self {
            registry,
            processor: None,
            missing_field_defaults: false,
        }
    }

    /// Creates a deserializer that uses `processor` to deserialize the values it
    /// [handles](ReflectDeserializerProcessor::handles).
    pub fn with_processor(
        registry: &'a TypeRegistry,
        processor: &'a dyn ReflectDeserializerProcessor,
    ) -> Self {
        Self {
            registry,
            processor: Some(processor),
            missing_field_defaults: false,
        }
    }

    /// Fills in fields that are missing from a struct or enum variant with the `#[reflect(Default)]` of the
    /// field's type (if it has one), when the field itself has no `#[reflect(default)]` override (see the
    /// [module documentation](super#missing-fields)).
    ///
    /// Note that enabling this could violate invariants of a type (and intentions of the types' author),
    /// as it provides default values the types' author did not explicitly opt into.
    pub fn with_missing_field_defaults(mut self) -> Self {
        self.missing_field_defaults = true;
        self
    }
}

impl<'de> DeserializeSeed<'de> for ReflectDeserializer<'_> {
    type Value = Box<dyn Reflect>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(UntypedVisitor {
            registry: self.registry,
            processor: self.processor,
            missing_field_defaults: self.missing_field_defaults,
        })
    }
}

/// Deserializes a reflected value of a known type (as serialized by
/// [`TypedReflectSerializer`](super::TypedReflectSerializer)).
///
/// The value is constructed as its concrete type (ex: `value.take::<MyType>()` succeeds). Types
/// without a structural representation (ex: [primitives] with [`ReflectDeserialize`]) need to be
/// registered in the [`TypeRegistry`], but other types (including this type and built-in
/// primitives, like `f32` or `String`) don't. See the [module documentation](super) for how values
/// are deserialized.
///
/// [primitives]: crate::kind::Kind::Primitive
pub struct TypedReflectDeserializer<'a> {
    ty: &'static Type,
    registry: &'a TypeRegistry,
    processor: Option<&'a dyn ReflectDeserializerProcessor>,
    missing_field_defaults: bool,
}

impl<'a> TypedReflectDeserializer<'a> {
    /// Creates a deserializer for values of `ty`, which uses `registry` to find
    /// [`ReflectDeserialize`] type data.
    pub fn new(ty: &'static Type, registry: &'a TypeRegistry) -> Self {
        Self {
            ty,
            registry,
            processor: None,
            missing_field_defaults: false,
        }
    }

    /// Creates a deserializer for values of `T`.
    pub fn of<T: Typed>(registry: &'a TypeRegistry) -> Self {
        Self::new(T::TYPE, registry)
    }

    /// Creates a deserializer for values of `ty` that uses `processor` to deserialize the values
    /// it [handles](ReflectDeserializerProcessor::handles).
    pub fn with_processor(
        ty: &'static Type,
        registry: &'a TypeRegistry,
        processor: &'a dyn ReflectDeserializerProcessor,
    ) -> Self {
        Self {
            ty,
            registry,
            processor: Some(processor),
            missing_field_defaults: false,
        }
    }

    /// Fills in fields that are missing from a struct or enum variant with the default of the
    /// field's type (if it has one), when the field has no `#[reflect(default)]` override (see the
    /// [module documentation](super#missing-fields)).
    ///
    /// Note that enabling this could violate invariants of a type (and intentions of the types' author),
    /// as it provides default values the types' author did not explicitly opt into.
    pub fn with_missing_field_defaults(mut self) -> Self {
        self.missing_field_defaults = true;
        self
    }
}

impl<'de> DeserializeSeed<'de> for TypedReflectDeserializer<'_> {
    type Value = Box<dyn Reflect>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        let path = ValuePath::Root(self.ty);
        ValueSeed::new(
            self.ty,
            self.registry,
            self.processor,
            self.missing_field_defaults,
            &path,
        )
        .deserialize(deserializer)
    }
}

/// Deserializes a value of `ty`, which is located at `path`.
#[derive(Clone, Copy)]
struct ValueSeed<'a> {
    ty: &'static Type,
    /// The [`ReflectDeserialize`] type data of `ty`. It is looked up when the seed is created, so
    /// that collections can look it up once for all of their items (see [`Self::at`]).
    reflect_deserialize: Option<&'a ReflectDeserialize>,
    registry: &'a TypeRegistry,
    processor: Option<&'a dyn ReflectDeserializerProcessor>,
    /// Whether missing fields are filled in with their defaults (see [`MissingField`]).
    missing_field_defaults: bool,
    path: &'a ValuePath<'a>,
}

impl<'a> ValueSeed<'a> {
    #[inline]
    fn new(
        ty: &'static Type,
        registry: &'a TypeRegistry,
        processor: Option<&'a dyn ReflectDeserializerProcessor>,
        missing_field_defaults: bool,
        path: &'a ValuePath<'a>,
    ) -> Self {
        Self {
            ty,
            reflect_deserialize: registry.get_type_data::<ReflectDeserialize>(ty.type_id()),
            registry,
            processor,
            missing_field_defaults,
            path,
        }
    }

    /// Returns a seed for a value of `ty`, which is contained in this value at `path`.
    #[inline]
    fn child<'b>(&self, ty: TypeRef, path: &'b ValuePath<'b>) -> ValueSeed<'b>
    where
        'a: 'b,
    {
        ValueSeed::new(
            ty.get(),
            self.registry,
            self.processor,
            self.missing_field_defaults,
            path,
        )
    }

    /// Returns this seed for a value of the same type at `path`. Collections use this to create a
    /// seed for each item from a single seed of the item type.
    #[inline]
    fn at<'b>(self, path: &'b ValuePath<'b>) -> ValueSeed<'b>
    where
        'a: 'b,
    {
        ValueSeed { path, ..self }
    }

    fn error<E: ::serde::de::Error>(&self, message: impl fmt::Display) -> E {
        E::custom(PathMessage::new(self.path, message))
    }

    /// Writes the description of this value for [`Visitor::expecting`].
    fn expecting(&self, f: &mut Formatter<'_>, description: &str) -> fmt::Result {
        write!(
            f,
            "{description} for `{}` (at `{}`)",
            self.ty.type_path().full(),
            self.path
        )
    }
}

impl ValueSeed<'_> {
    /// Returns whether the processor deserializes values of this type.
    fn is_processed(&self) -> bool {
        self.processor
            .is_some_and(|processor| processor.handles(self.ty, self.registry))
    }

    /// Deserializes a value into a box, using the processor (if `processed`, the result of
    /// [`ValueSeed::is_processed`]) or [`ReflectDeserialize`]. Other values are deserialized in
    /// place (see [`ValueSeed::deserialize_into`]).
    fn deserialize_boxed<'de, D: Deserializer<'de>>(
        self,
        deserializer: D,
        processed: bool,
    ) -> Result<Box<dyn Reflect>, D::Error> {
        let ty = self.ty;
        if processed {
            let processor = self.processor.expect("processed values have a processor");
            let mut deserializer = <dyn erased_serde::Deserializer>::erase(deserializer);
            let value = processor
                .deserialize(ty, self.registry, &mut deserializer)
                .map_err(|error| self.error::<D::Error>(error))?;
            if value.ty().type_id() != ty.type_id() {
                return Err(self.error(format_args!(
                    "the deserializer processor returned a value of the wrong type (`{}`)",
                    value.ty().type_path().full()
                )));
            }
            return Ok(value);
        }
        let reflect_deserialize = self
            .reflect_deserialize
            .expect("only processed values and values with `ReflectDeserialize` are boxed");
        self.check_reflect_deserialize(reflect_deserialize)?;
        reflect_deserialize
            .deserialize(deserializer)
            .map_err(|error| self.error(error))
    }

    /// Returns an error if `reflect_deserialize` was not created for this type. Type data can be
    /// registered for the wrong type, so this must be checked before deserializing with it.
    fn check_reflect_deserialize<E: ::serde::de::Error>(
        &self,
        reflect_deserialize: &ReflectDeserialize,
    ) -> Result<(), E> {
        if reflect_deserialize.type_id() == self.ty.type_id() {
            return Ok(());
        }
        Err(self.error(format_args!(
            "the `ReflectDeserialize` type data of `{}` was created for a different type",
            self.ty.type_path().full()
        )))
    }

    /// Deserializes a value of this type into `dst`.
    ///
    /// If this returns `Ok`, `dst` holds a valid value of this type. Otherwise (or if this panics),
    /// `dst` doesn't hold a value that needs to be dropped: anything written to it was already
    /// dropped.
    ///
    /// # Safety
    ///
    /// `dst` must be valid for writes of a value of this type, and aligned for it. Any existing
    /// value at `dst` is overwritten without being dropped.
    unsafe fn deserialize_into<'de, D: Deserializer<'de>>(
        self,
        deserializer: D,
        dst: NonNull<u8>,
    ) -> Result<(), D::Error> {
        let ty = self.ty;
        if self.is_processed() {
            let value = self.deserialize_boxed(deserializer, true)?;
            // SAFETY: `deserialize_boxed` type checks processed values, and the caller guarantees
            // that `dst` is valid for writes of this type
            unsafe { move_box_into(value, dst.as_ptr()) };
            return Ok(());
        }
        // Built-in primitives always use their `Deserialize` implementation (like their
        // `ReflectDeserialize` type data would), so they call it directly, without type erasure.
        // This doesn't require them to be registered, like serializing them.
        let deserializer = match ty.kind() {
            Kind::Primitive(primitive) => {
                // SAFETY: the caller guarantees that `dst` is valid for writes of this type
                let result =
                    unsafe { deserialize_builtin_primitive(ty, primitive, deserializer, dst) };
                match result {
                    Ok(result) => return result.map_err(|error| self.error(error)),
                    Err(deserializer) => deserializer,
                }
            }
            _ => deserializer,
        };
        if let Some(reflect_deserialize) = self.reflect_deserialize {
            // Only checked here, since the fast path above doesn't use the type data
            self.check_reflect_deserialize(reflect_deserialize)?;
            // SAFETY: `reflect_deserialize` was checked to be created for this type, and the caller
            // guarantees that `dst` is valid for writes of it
            return unsafe { reflect_deserialize.deserialize_into(deserializer, dst.as_ptr()) }
                .map_err(|error| self.error(error));
        }
        // The name is only computed for the kinds that pass it to serde, since it is built at
        // runtime for generic types
        let name = || ty.type_path().type_ident();
        match ty.kind() {
            Kind::Struct(struct_type) => {
                let name = name();
                if struct_type
                    .ignored_fields()
                    .iter()
                    .any(|field| field.vtable.default.is_none())
                {
                    return Err(self.error(
                        "the struct can't be constructed, since it has an ignored field without a \
                         default (add `#[reflect(ignore, default)]`)",
                    ));
                }
                // SAFETY: the caller guarantees that `dst` is valid for writes of this type, which
                // is `struct_type`, and every ignored field was checked to have a default
                let visitor = unsafe { StructVisitor::new(self, struct_type, dst) };
                let len = struct_type.fields().len();
                match (struct_type.struct_kind(), struct_type.field_kind()) {
                    (StructKind::Tuple, _) => deserializer.deserialize_tuple(len, visitor),
                    (_, FieldKind::Named) => deserializer.deserialize_struct(
                        name,
                        struct_field_names(ty, struct_type),
                        visitor,
                    ),
                    // Like serde, only structs with exactly one field (including ignored fields)
                    // are newtypes
                    (_, FieldKind::Unnamed) if len == 1 && !struct_type.has_ignored_fields() => {
                        deserializer.deserialize_newtype_struct(name, visitor)
                    }
                    (_, FieldKind::Unnamed) => {
                        deserializer.deserialize_tuple_struct(name, len, visitor)
                    }
                    (_, FieldKind::Unit) => deserializer.deserialize_unit_struct(name, visitor),
                }
                .map(Initialized::keep)
            }
            Kind::Enum(enum_type) if is_option(ty, enum_type) => {
                // SAFETY: the caller guarantees that `dst` is valid for writes of this type, which
                // is `enum_type`'s type
                let visitor = unsafe { OptionVisitor::new(self, enum_type, dst) };
                deserializer
                    .deserialize_option(visitor)
                    .map(Initialized::keep)
            }
            Kind::Enum(enum_type) => {
                // SAFETY: the caller guarantees that `dst` is valid for writes of this type, which
                // is `enum_type`'s type
                let visitor = unsafe { EnumVisitor::new(self, enum_type, dst) };
                deserializer
                    .deserialize_enum(name(), variant_names(ty, enum_type), visitor)
                    .map(Initialized::keep)
            }
            Kind::List(list_type) => {
                // SAFETY: the caller guarantees that `dst` is valid for writes of this type
                let mut collection = unsafe { DefaultCollection::new(&self, dst) }?;
                deserializer.deserialize_seq(ListVisitor {
                    seed: self,
                    list_type,
                    value: collection.value(),
                })?;
                collection.finish();
                Ok(())
            }
            Kind::Set(set_type) => {
                // SAFETY: the caller guarantees that `dst` is valid for writes of this type
                let mut collection = unsafe { DefaultCollection::new(&self, dst) }?;
                deserializer.deserialize_seq(SetVisitor {
                    seed: self,
                    set_type,
                    value: collection.value(),
                })?;
                collection.finish();
                Ok(())
            }
            Kind::Map(map_type) => {
                // SAFETY: the caller guarantees that `dst` is valid for writes of this type
                let mut collection = unsafe { DefaultCollection::new(&self, dst) }?;
                deserializer.deserialize_map(MapVisitor {
                    seed: self,
                    map_type,
                    value: collection.value(),
                })?;
                collection.finish();
                Ok(())
            }
            Kind::Array(array_type) => {
                // SAFETY: the caller guarantees that `dst` is valid for writes of this type, which
                // is `array_type`'s type
                let visitor = unsafe { ArrayVisitor::new(self, array_type, dst) };
                deserializer
                    .deserialize_tuple(array_type.len(), visitor)
                    .map(Initialized::keep)
            }
            Kind::Pointer(pointer_type) => {
                let pointee = match pointer_type.pointee() {
                    Some(pointee) => self.child(pointee, self.path).deserialize(deserializer)?,
                    // The type of the value is only known at runtime (ex: `Box<dyn MyTrait>`), so
                    // it is stored along with its type path
                    None => deserializer.deserialize_map(UntypedVisitor {
                        registry: self.registry,
                        processor: self.processor,
                        missing_field_defaults: self.missing_field_defaults,
                    })?,
                };
                // SAFETY: the caller guarantees that `dst` is valid for writes of this type, which
                // is `pointer_type`'s type
                unsafe { pointer_type.wrap_into(pointee, dst.as_ptr()) }.map_err(|pointee| {
                    self.error(format_args!(
                        "`{}` can't be created from a `{}` (trait objects can't be created from \
                         reflected values)",
                        ty.type_path().full(),
                        pointee.ty().type_path().full()
                    ))
                })
            }
            Kind::Primitive(_) => Err(self.error(format_args!(
                "`{}` can't be deserialized, since it doesn't have `ReflectDeserialize` type data \
                 (ex: from `#[reflect(Deserialize)]`) in the type registry",
                ty.type_path().full()
            ))),
        }
    }
}

impl<'de> DeserializeSeed<'de> for ValueSeed<'_> {
    type Value = Box<dyn Reflect>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        let ty = self.ty;
        let processed = self.is_processed();
        // Values with `ReflectDeserialize` are boxed directly by their type data, which is faster
        // than allocating a box here and deserializing into it
        if processed || self.reflect_deserialize.is_some() {
            return self.deserialize_boxed(deserializer, processed);
        }
        let dst = ty.alloc().ok_or_else(|| {
            self.error(format_args!(
                "`{}` can't be deserialized, since it is unsized",
                ty.type_path().full()
            ))
        })?;
        // SAFETY: `dst` was allocated with `Type::alloc`, and is only deallocated if it doesn't
        // hold a value (`deserialize_into` failed or panicked)
        let dealloc = DropGuard::new((), |()| unsafe { ty.dealloc(dst) });
        // SAFETY: `dst` is a new allocation of `ty`
        unsafe { self.deserialize_into(deserializer, dst) }?;
        DropGuard::dismiss(dealloc);
        // SAFETY: `dst` was allocated with `Type::alloc`, and `deserialize_into` initialized it
        Ok(unsafe { ty.box_from_raw(dst) })
    }
}

/// Deserializes a value of `ty` into `dst` with its [`Deserialize`](::serde::Deserialize)
/// implementation, if `ty` is one of the built-in [`Primitive`] types (ex: `f32` or `String`).
/// Otherwise, returns the deserializer in an `Err`.
///
/// Built-in primitives always use their `Deserialize` implementations, even if they don't have
/// [`ReflectDeserialize`] type data in the registry. This is equivalent to deserializing them with
/// their type data (which always uses the `Deserialize` implementation), but avoids its type
/// erasure.
///
/// # Safety
///
/// `dst` must be valid for writes of a value of `ty`, and aligned for it. Any existing value at
/// `dst` is overwritten without being dropped.
unsafe fn deserialize_builtin_primitive<'de, D: Deserializer<'de>>(
    ty: &Type,
    primitive: &Primitive,
    deserializer: D,
    dst: NonNull<u8>,
) -> Result<Result<(), D::Error>, D> {
    let type_id = ty.type_id();
    macro_rules! deserialize {
        ($($primitive:ty),*) => {
            $(
                if type_id == TypeId::of::<$primitive>() {
                    return Ok(<$primitive as ::serde::Deserialize>::deserialize(deserializer).map(
                        |value| {
                            // SAFETY: `ty` is `$primitive`, and the caller guarantees that `dst`
                            // is valid for writes of it
                            unsafe { dst.cast::<$primitive>().write(value) }
                        },
                    ));
                }
            )*
        };
    }
    match primitive {
        Primitive::Float => {
            deserialize!(f32, f64);
        }
        Primitive::Int => {
            deserialize!(u32, i32, u64, i64, usize, isize, u8, i8, u16, i16, u128, i128);
        }
        Primitive::Bool => {
            deserialize!(bool);
        }
        Primitive::Char => {
            deserialize!(char);
        }
        Primitive::String => {
            deserialize!(String);
        }
        Primitive::Unit | Primitive::Never | Primitive::Opaque => {}
    }
    Err(deserializer)
}

/// Deserializes a value of `seed`'s type into `dst` (see [`ValueSeed::deserialize_into`]).
struct PlaceSeed<'a> {
    // SAFETY NOTE: this should only ever be constructed with PlaceSeed::new
    seed: ValueSeed<'a>,
    // SAFETY NOTE: this should only ever be constructed with PlaceSeed::new
    dst: NonNull<u8>,
}

impl<'a> PlaceSeed<'a> {
    /// # Safety
    ///
    /// `dst` must be valid for writes of a value of `seed`'s type, and aligned for it, until the
    /// seed is used.
    unsafe fn new(seed: ValueSeed<'a>, dst: NonNull<u8>) -> Self {
        Self { seed, dst }
    }
}

impl PlaceSeed<'_> {
    /// Moves `value`, which must be a value of the seed's type, to the destination.
    fn write_box(self, value: Box<dyn Reflect>) -> Initialized {
        assert_eq!(
            value.ty().type_id(),
            self.seed.ty.type_id(),
            "a value of the wrong type was written to a `PlaceSeed`"
        );
        // SAFETY: `PlaceSeed::new` guarantees that `dst` is valid for writes of the seed's type,
        // and `value` was checked to have that type
        unsafe { move_box_into(value, self.dst.as_ptr()) };
        // SAFETY: `value` was moved to `dst`, which `PlaceSeed::new` guarantees is only used by
        // this seed
        unsafe { Initialized::new(self.seed.ty, self.dst) }
    }

    /// Initializes a field (named `name`) that is missing from its struct or variant. This writes
    /// `field_default` (the field's `#[reflect(default)]` override) if there is one, or else the
    /// default of the field's type if missing fields are filled in with defaults. Otherwise, this
    /// behaves like serde's derives (see [`MissingField`]).
    fn missing<E: ::serde::de::Error>(
        self,
        name: &'static str,
        field_default: Option<unsafe fn(*mut u8)>,
    ) -> Result<Initialized, E> {
        let set_default = field_default.or_else(|| {
            self.seed
                .missing_field_defaults
                .then_some(self.seed.ty.vtable().set_default)
                .flatten()
        });
        if let Some(set_default) = set_default {
            // SAFETY: `PlaceSeed::new` guarantees that `dst` is valid for writes of the seed's
            // type, and `set_default` is the `default` of a field of that type (which
            // `Struct::new` / `Enum::new` guarantee writes values of the field's type) or the
            // `set_default` of the type
            unsafe { set_default(self.dst.as_ptr()) };
            // SAFETY: the default was written to `dst`, which `PlaceSeed::new` guarantees is only
            // used by this seed
            return Ok(unsafe { Initialized::new(self.seed.ty, self.dst) });
        }
        // Errors from values deserialized by a processor or `ReflectDeserialize` are already
        // annotated with the field's path
        let path = (self.seed.reflect_deserialize.is_none() && !self.seed.is_processed())
            .then_some(self.seed.path);
        self.deserialize(MissingField::new(path, name))
    }
}

impl<'de> DeserializeSeed<'de> for PlaceSeed<'_> {
    /// The value in the destination, which the caller keeps once it takes ownership of it. A
    /// format can still fail after the seed returns (ex: while reading what follows an item), and
    /// the value is dropped when it does.
    type Value = Initialized;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Initialized, D::Error> {
        // SAFETY: `PlaceSeed::new` guarantees that `dst` is valid for writes of the type
        unsafe { self.seed.deserialize_into(deserializer, self.dst) }?;
        // SAFETY: the value was deserialized into `dst`, which `PlaceSeed::new` guarantees is only
        // used by this seed
        Ok(unsafe { Initialized::new(self.seed.ty, self.dst) })
    }
}

/// Deserializes a field that is missing from a map, like serde's derived implementations: values
/// that are deserialized as options (ex: [`Option`]) are `None`, and other values fail with a
/// "missing field" error. Used when a missing field has no default to fill it in with (see
/// [`PlaceSeed::missing`]).
struct MissingField<'a, E> {
    /// The path of the field, which the error is annotated with (or `None` if the caller annotates
    /// it).
    path: Option<&'a ValuePath<'a>>,
    name: &'static str,
    error: PhantomData<fn() -> E>,
}

impl<'a, E> MissingField<'a, E> {
    fn new(path: Option<&'a ValuePath<'a>>, name: &'static str) -> Self {
        Self {
            path,
            name,
            error: PhantomData,
        }
    }
}

impl<'de, E: ::serde::de::Error> Deserializer<'de> for MissingField<'_, E> {
    type Error = E;

    fn deserialize_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, E> {
        let message = format_args!("missing field `{}`", self.name);
        Err(match self.path {
            Some(path) => E::custom(PathMessage::new(path, message)),
            None => E::custom(message),
        })
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, E> {
        visitor.visit_none()
    }

    ::serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit
        unit_struct newtype_struct seq tuple tuple_struct map struct enum identifier ignored_any
    }
}

/// A value that a visitor initialized in its destination, which is returned as the visitor's
/// [`Visitor::Value`].
///
/// A deserializer can still fail after the visitor returns (ex: `serde_json` fails if a sequence has
/// more items than the visitor read), and it drops the visitor's value when it does. So the value
/// in the destination is dropped if this is dropped, and only kept by [`Initialized::keep`].
#[must_use = "the value is dropped unless `Initialized::keep` is called"]
struct Initialized {
    ty: &'static Type,
    dst: NonNull<u8>,
}

impl Initialized {
    /// # Safety
    ///
    /// `dst` must hold a valid value of `ty`, which is owned by the returned [`Initialized`] (it is
    /// not used again if it is dropped).
    unsafe fn new(ty: &'static Type, dst: NonNull<u8>) -> Self {
        Self { ty, dst }
    }

    /// Keeps the value in the destination.
    fn keep(self) {
        mem::forget(self);
    }
}

impl Drop for Initialized {
    fn drop(&mut self) {
        // SAFETY: `Initialized::new` guarantees that `dst` holds a valid value of `ty`, which is
        // owned by `self`
        unsafe { ptr::drop_in_place(self.ty.as_reflect_ptr(self.dst.as_ptr()).cast_mut()) };
    }
}

/// The default value of a collection written to a destination, which deserialized items are
/// inserted into. The value is dropped if deserialization fails (or panics) before
/// [`DefaultCollection::finish`] is called.
struct DefaultCollection {
    ty: &'static Type,
    dst: NonNull<u8>,
}

impl DefaultCollection {
    /// Writes the default value of `seed`'s type to `dst`.
    ///
    /// # Safety
    ///
    /// `dst` must be valid for writes of a value of `seed`'s type, and aligned for it, until the
    /// returned value is finished or dropped.
    unsafe fn new<E: ::serde::de::Error>(
        seed: &ValueSeed<'_>,
        dst: NonNull<u8>,
    ) -> Result<Self, E> {
        let set_default = seed.ty.vtable().set_default.ok_or_else(|| {
            seed.error(format_args!(
                "`{}` can't be deserialized, since it has no default value to insert items into",
                seed.ty.type_path().full()
            ))
        })?;
        // SAFETY: the caller guarantees that `dst` is valid for writes of the type, and
        // `set_default` was registered for it
        unsafe { set_default(dst.as_ptr()) };
        Ok(Self { ty: seed.ty, dst })
    }

    /// Returns the collection.
    fn value(&mut self) -> &mut dyn Reflect {
        // SAFETY: `dst` holds a value of `ty` (written in `new`) until this is finished or
        // dropped, and it is exclusively borrowed through `self`
        unsafe { self.ty.as_reflect_mut(PtrMut::new(self.dst)) }
    }

    /// Keeps the collection in the destination.
    fn finish(self) {
        mem::forget(self);
    }
}

impl Drop for DefaultCollection {
    fn drop(&mut self) {
        // SAFETY: `dst` holds a value of `ty` (written in `new`), which is no longer used
        unsafe { ptr::drop_in_place(self.ty.as_reflect_ptr(self.dst.as_ptr()).cast_mut()) };
    }
}

/// Deserializes a map with a single entry of a type path and a value of that type.
struct UntypedVisitor<'a> {
    registry: &'a TypeRegistry,
    processor: Option<&'a dyn ReflectDeserializerProcessor>,
    missing_field_defaults: bool,
}

impl<'de> Visitor<'de> for UntypedVisitor<'_> {
    type Value = Box<dyn Reflect>;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a map with a single entry of a type path and a value of that type")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let ty = map
            .next_key_seed(TypePathSeed {
                registry: self.registry,
            })?
            .ok_or_else(|| A::Error::invalid_length(0, &self))?;
        let path = ValuePath::Root(ty);
        let value = map.next_value_seed(ValueSeed::new(
            ty,
            self.registry,
            self.processor,
            self.missing_field_defaults,
            &path,
        ))?;
        if map.next_key::<::serde::de::IgnoredAny>()?.is_some() {
            return Err(A::Error::invalid_length(2, &self));
        }
        Ok(value)
    }
}

/// Deserializes a type path, and returns the registered type with that path.
struct TypePathSeed<'a> {
    registry: &'a TypeRegistry,
}

impl<'de> DeserializeSeed<'de> for TypePathSeed<'_> {
    type Value = &'static Type;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de> Visitor<'de> for TypePathSeed<'_> {
    type Value = &'static Type;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("the type path of a registered type")
    }

    fn visit_str<E: ::serde::de::Error>(self, type_path: &str) -> Result<Self::Value, E> {
        self.registry
            .get_with_type_path(type_path)
            .map(TypeRegistration::ty)
            .ok_or_else(|| {
                E::custom(format_args!(
                    "no type with the type path `{type_path}` is registered in the type registry"
                ))
            })
    }
}

/// The reflected fields of a struct or enum variant.
#[derive(Clone, Copy)]
enum Fields {
    Struct(&'static Struct),
    Variant(&'static Variant),
}

impl Fields {
    fn len(self) -> usize {
        match self {
            Fields::Struct(struct_type) => struct_type.fields().len(),
            Fields::Variant(variant) => variant.fields.len(),
        }
    }

    fn index(self, name: &str) -> Option<usize> {
        match self {
            Fields::Struct(struct_type) => struct_type.field_index(name),
            Fields::Variant(variant) => variant.field_index(name),
        }
    }
}

/// Deserializes the reflected fields of a struct directly into its destination, from a sequence
/// (in declaration order) or a map (by field name or index, in any order). Ignored fields are
/// initialized with their defaults.
struct StructVisitor<'a> {
    // SAFETY NOTE: this should only ever be constructed with StructVisitor::new
    seed: ValueSeed<'a>,
    // SAFETY NOTE: this should only ever be constructed with StructVisitor::new
    struct_type: &'static Struct,
    // SAFETY NOTE: this should only ever be constructed with StructVisitor::new
    dst: NonNull<u8>,
}

impl<'a> StructVisitor<'a> {
    /// # Safety
    ///
    /// - `struct_type` must be the [`Kind`] of `seed`'s type.
    /// - `dst` must be valid for writes of a value of `seed`'s type, and aligned for it, until the
    ///   visitor is used.
    /// - Every ignored field of `struct_type` must have a `default` function.
    unsafe fn new(seed: ValueSeed<'a>, struct_type: &'static Struct, dst: NonNull<u8>) -> Self {
        Self {
            seed,
            struct_type,
            dst,
        }
    }

    fn fields(&self) -> Fields {
        Fields::Struct(self.struct_type)
    }

    /// Initializes the fields of the struct in declaration order, by calling `func` with the
    /// index of each field and a seed that deserializes it into place. `func` returns `Ok(false)`
    /// if it ran out of values.
    fn initialize_in_order<E: ::serde::de::Error>(
        &self,
        mut func: impl FnMut(usize, PlaceSeed<'_>) -> Result<bool, E>,
    ) -> Result<Initialized, E> {
        let mut index = 0;
        let mut result = Ok(());
        let initialize_field = |field: &StructField, field_ptr: NonNull<u8>| {
            let path = self.seed.path.child(Segment::Field(field.name));
            // SAFETY: `initialize_struct_raw` passes a pointer to the field, which is valid for
            // writes of the field's type
            let seed = unsafe { PlaceSeed::new(self.seed.child(field.ty, &path), field_ptr) };
            match func(index, seed) {
                Ok(true) => {
                    index += 1;
                    true
                }
                Ok(false) => {
                    result = Err(E::invalid_length(index, self));
                    false
                }
                Err(error) => {
                    result = Err(error);
                    false
                }
            }
        };
        // SAFETY:
        // 1) `StructVisitor::new` guarantees that the type is `struct_type`, a struct.
        // 2) The type is sized, since `dst` is valid for writes of it.
        // 3) `StructVisitor::new` guarantees that `dst` is valid for writes of the type.
        // 4) `initialize_field` only returns `true` if the `PlaceSeed` deserialized the field into
        //    place, which is a value of the field's type. A `PlaceSeed` doesn't read the previous
        //    value.
        // 5) `StructVisitor::new` guarantees that every ignored field has a default.
        // 6) `uncovered_initialized` is `false`.
        let initialized = unsafe {
            self.seed
                .ty
                .initialize_struct_raw(self.dst, false, initialize_field)
        };
        debug_assert_eq!(initialized, result.is_ok());
        result?;
        // SAFETY: the struct was initialized in `dst`, which `StructVisitor::new` guarantees is
        // only used by this visitor
        Ok(unsafe { Initialized::new(self.seed.ty, self.dst) })
    }
}

impl<'de> Visitor<'de> for StructVisitor<'_> {
    type Value = Initialized;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.seed.expecting(f, "the fields of a struct")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Initialized, A::Error> {
        self.initialize_in_order(|_, seed| {
            Ok(seq
                .next_element_seed(seed)?
                .map(Initialized::keep)
                .is_some())
        })
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Initialized, A::Error> {
        let fields = self.struct_type.fields();
        if self.struct_type.uncovered_bytes() == UncoveredBytes::Zeroed {
            let size = self.seed.ty.layout().expect("the struct is sized").size();
            // SAFETY: `StructVisitor::new` guarantees that `dst` is valid for writes of the type.
            // No field has been written yet.
            unsafe { self.dst.as_ptr().write_bytes(0, size) };
        }
        // Fields can be in any order, so the initialized fields are tracked individually
        let mut partial = PartialStruct {
            fields,
            dst: self.dst,
            initialized: FieldSet::new(fields.len()),
        };
        while let Some(index) = map.next_key_seed(FieldNameSeed {
            seed: self.seed,
            fields: self.fields(),
        })? {
            let field = &fields[index];
            if partial.initialized.contains(index) {
                return Err(self
                    .seed
                    .error(format_args!("duplicate field `{}`", field.name)));
            }
            let path = self.seed.path.child(Segment::Field(field.name));
            // SAFETY: `StructVisitor::new` guarantees that `dst` is valid for writes of the type,
            // and `Struct::new` guarantees that `field.offset` is the offset of the field in it.
            // The field isn't initialized, so it can be overwritten.
            let seed = unsafe {
                PlaceSeed::new(
                    self.seed.child(field.ty, &path),
                    self.dst.byte_add(field.offset),
                )
            };
            map.next_value_seed(seed)?.keep();
            partial.initialized.insert(index);
        }
        for (index, field) in fields.iter().enumerate() {
            if partial.initialized.contains(index) {
                continue;
            }
            let path = self.seed.path.child(Segment::Field(field.name));
            // SAFETY: `StructVisitor::new` guarantees that `dst` is valid for writes of the type,
            // and `Struct::new` guarantees that `field.offset` is the offset of the field in it.
            // The field isn't initialized, so it can be overwritten.
            let seed = unsafe {
                PlaceSeed::new(
                    self.seed.child(field.ty, &path),
                    self.dst.byte_add(field.offset),
                )
            };
            seed.missing(field.name, field.default)?.keep();
            partial.initialized.insert(index);
        }
        // SAFETY: `StructVisitor::new` guarantees that `dst` is valid for writes of the type, and
        // that every ignored field has a default
        unsafe { initialize_ignored_fields(self.struct_type, self.dst) };
        // Every field and the uncovered bytes are initialized, so `dst` holds a valid value
        partial.finish();
        // SAFETY: the struct was initialized in `dst`, which `StructVisitor::new` guarantees is
        // only used by this visitor
        Ok(unsafe { Initialized::new(self.seed.ty, self.dst) })
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Initialized, D::Error> {
        if self.struct_type.fields().len() != 1 {
            return Err(D::Error::invalid_type(
                ::serde::de::Unexpected::NewtypeStruct,
                &self,
            ));
        }
        let mut deserializer = Some(deserializer);
        self.initialize_in_order(|_, seed| {
            let deserializer = deserializer.take().expect("newtype structs have one field");
            seed.deserialize(deserializer).map(|value| {
                value.keep();
                true
            })
        })
    }

    fn visit_unit<E: ::serde::de::Error>(self) -> Result<Initialized, E> {
        if !self.struct_type.fields().is_empty() {
            return Err(E::invalid_type(::serde::de::Unexpected::Unit, &self));
        }
        // There are no reflected fields, so this only initializes the uncovered bytes and the
        // ignored fields
        self.initialize_in_order(|_, _| unreachable!("the struct has no reflected fields"))
    }
}

/// The fields of a struct that were deserialized into place in any order (see
/// [`StructVisitor::visit_map`]). If deserialization fails (or panics), the initialized fields are
/// dropped.
struct PartialStruct {
    fields: &'static [StructField],
    dst: NonNull<u8>,
    initialized: FieldSet,
}

impl PartialStruct {
    /// Keeps the initialized fields, which are now owned by the struct.
    fn finish(mut self) {
        // No fields are dropped, but the set of initialized fields is (it can be allocated)
        self.fields = &[];
    }
}

impl Drop for PartialStruct {
    fn drop(&mut self) {
        for (index, field) in self.fields.iter().enumerate().rev() {
            if !self.initialized.contains(index) {
                continue;
            }
            // SAFETY: `dst` is valid for writes of the struct, and `Struct::new` guarantees that
            // `field.offset` is the offset of the field in it
            let field_ptr = unsafe { self.dst.byte_add(field.offset) };
            let reflect_ptr = field.ty.get().as_reflect_ptr(field_ptr.as_ptr());
            // SAFETY: the field was initialized with a value of its type, and is owned by `dst`
            unsafe { ptr::drop_in_place(reflect_ptr.cast_mut()) };
        }
    }
}

/// A set of field indices. Structs with up to 64 fields don't allocate.
enum FieldSet {
    Small(u64),
    Large(Vec<bool>),
}

impl FieldSet {
    fn new(len: usize) -> Self {
        if len <= 64 {
            FieldSet::Small(0)
        } else {
            FieldSet::Large(alloc::vec![false; len])
        }
    }

    fn contains(&self, index: usize) -> bool {
        match self {
            FieldSet::Small(bits) => bits & (1 << index) != 0,
            FieldSet::Large(flags) => flags[index],
        }
    }

    fn insert(&mut self, index: usize) {
        match self {
            FieldSet::Small(bits) => *bits |= 1 << index,
            FieldSet::Large(flags) => flags[index] = true,
        }
    }
}

/// Deserializes the name or index of a field, and returns its index.
struct FieldNameSeed<'a> {
    seed: ValueSeed<'a>,
    fields: Fields,
}

impl<'de> DeserializeSeed<'de> for FieldNameSeed<'_> {
    type Value = usize;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_identifier(self)
    }
}

impl<'de> Visitor<'de> for FieldNameSeed<'_> {
    type Value = usize;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.seed.expecting(f, "a field name")
    }

    fn visit_str<E: ::serde::de::Error>(self, name: &str) -> Result<Self::Value, E> {
        self.fields
            .index(name)
            .ok_or_else(|| self.seed.error(format_args!("unknown field `{name}`")))
    }

    fn visit_bytes<E: ::serde::de::Error>(self, name: &[u8]) -> Result<Self::Value, E> {
        let name = core::str::from_utf8(name)
            .map_err(|_| E::invalid_value(::serde::de::Unexpected::Bytes(name), &self))?;
        self.visit_str(name)
    }

    fn visit_u64<E: ::serde::de::Error>(self, index: u64) -> Result<Self::Value, E> {
        usize::try_from(index)
            .ok()
            .filter(|index| *index < self.fields.len())
            .ok_or_else(|| self.seed.error(format_args!("unknown field index {index}")))
    }
}

/// Deserializes an enum directly into its destination.
struct EnumVisitor<'a> {
    // SAFETY NOTE: this should only ever be constructed with EnumVisitor::new
    seed: ValueSeed<'a>,
    // SAFETY NOTE: this should only ever be constructed with EnumVisitor::new
    enum_type: &'static Enum,
    // SAFETY NOTE: this should only ever be constructed with EnumVisitor::new
    dst: NonNull<u8>,
}

impl<'a> EnumVisitor<'a> {
    /// # Safety
    ///
    /// - `enum_type` must be the [`Kind`] of `seed`'s type.
    /// - `dst` must be valid for writes of a value of `seed`'s type, and aligned for it, until the
    ///   visitor is used.
    unsafe fn new(seed: ValueSeed<'a>, enum_type: &'static Enum, dst: NonNull<u8>) -> Self {
        Self {
            seed,
            enum_type,
            dst,
        }
    }
}

impl<'de> Visitor<'de> for EnumVisitor<'_> {
    type Value = Initialized;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.seed.expecting(f, "an enum")
    }

    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<Initialized, A::Error> {
        let (index, variant_access) = data.variant_seed(VariantNameSeed {
            seed: self.seed,
            enum_type: self.enum_type,
        })?;
        let variant = &self.enum_type.variants()[index];
        let path = self.seed.path.child(Segment::Variant(variant.name));
        let seed = ValueSeed {
            path: &path,
            ..self.seed
        };
        // SAFETY: `EnumVisitor::new` guarantees that `variant` is a variant of the type of `seed`,
        // and that `dst` is valid for writes of it
        let visitor = unsafe { VariantVisitor::new(seed, variant, self.dst) }?;
        match variant.field_kind {
            FieldKind::Unit => {
                variant_access.unit_variant()?;
                visitor.initialize(|_, _| unreachable!("unit variants have no fields"))
            }
            // Like serde, only variants with exactly one field (including ignored fields) are
            // newtypes
            FieldKind::Unnamed
                if variant.fields.len() == 1 && variant.ignored_fields.is_empty() =>
            {
                let mut variant_access = Some(variant_access);
                visitor.initialize(|_, seed| {
                    let variant_access = variant_access.take().expect("the variant has one field");
                    variant_access.newtype_variant_seed(seed).map(|value| {
                        value.keep();
                        true
                    })
                })
            }
            FieldKind::Unnamed => variant_access.tuple_variant(variant.fields.len(), visitor),
            FieldKind::Named => variant_access.struct_variant(
                variant_field_names(self.seed.ty, self.enum_type, index),
                visitor,
            ),
        }
    }
}

/// Initializes a variant of an enum directly into its destination, from its reflected fields
/// (from a sequence in declaration order, or a map by field name or index). Ignored fields are
/// initialized with their defaults.
///
/// Fields are written to the variant in declaration order (see
/// [`Variant::initialize_variant_raw`]), so fields from a map that are out of order are
/// deserialized into boxes until they are needed.
struct VariantVisitor<'a> {
    // SAFETY NOTE: this should only ever be constructed with VariantVisitor::new
    /// The seed of the enum, at the path of the variant.
    seed: ValueSeed<'a>,
    // SAFETY NOTE: this should only ever be constructed with VariantVisitor::new
    variant: &'static Variant,
    // SAFETY NOTE: this should only ever be constructed with VariantVisitor::new
    dst: NonNull<u8>,
}

impl<'a> VariantVisitor<'a> {
    /// Returns an error if the variant can't be initialized, since it has an ignored field without
    /// a default.
    ///
    /// # Safety
    ///
    /// - `variant` must be a variant of `seed`'s type, which must be an enum.
    /// - `dst` must be valid for writes of a value of `seed`'s type, and aligned for it, until the
    ///   visitor is used.
    unsafe fn new<E: ::serde::de::Error>(
        seed: ValueSeed<'a>,
        variant: &'static Variant,
        dst: NonNull<u8>,
    ) -> Result<Self, E> {
        if variant.init.is_none() {
            return Err(seed.error(
                "the variant can't be constructed, since it has an ignored field without a default \
                 (add `#[reflect(ignore, default)]`)",
            ));
        }
        Ok(Self { seed, variant, dst })
    }

    /// Initializes the variant, by calling `func` with the index of each field (in declaration
    /// order) and a seed that deserializes it into place. `func` returns `Ok(false)` if it ran out
    /// of values.
    fn initialize<E: ::serde::de::Error>(
        &self,
        mut func: impl FnMut(usize, PlaceSeed<'_>) -> Result<bool, E>,
    ) -> Result<Initialized, E> {
        let mut result = Ok(());
        let initialize_field = |index: usize, field_ptr: NonNull<u8>| {
            let field = &self.variant.fields[index];
            let path = self.seed.path.child(Segment::Field(field.name));
            // SAFETY: `initialize_variant_raw` passes a pointer that is valid for writes of the
            // field at `index`
            let seed = unsafe { PlaceSeed::new(self.seed.child(field.ty, &path), field_ptr) };
            match func(index, seed) {
                Ok(true) => true,
                Ok(false) => {
                    result = Err(E::invalid_length(index, self));
                    false
                }
                Err(error) => {
                    result = Err(error);
                    false
                }
            }
        };
        // SAFETY:
        // 1) `VariantVisitor::new` checked that the variant has an `init` implementation.
        // 2) `VariantVisitor::new` guarantees that `dst` is valid for writes of the enum.
        // 3) `initialize_field` only returns `true` if the `PlaceSeed` deserialized the field into
        //    place, which is a value of the field's type. A `PlaceSeed` doesn't read the previous
        //    value.
        let initialized = unsafe {
            self.variant
                .initialize_variant_raw(self.dst, initialize_field)
        };
        debug_assert_eq!(initialized, result.is_ok());
        result?;
        // SAFETY: the enum was initialized in `dst`, which `VariantVisitor::new` guarantees is only
        // used by this visitor
        Ok(unsafe { Initialized::new(self.seed.ty, self.dst) })
    }

    fn field_name_seed(&self) -> FieldNameSeed<'a> {
        FieldNameSeed {
            seed: self.seed,
            fields: Fields::Variant(self.variant),
        }
    }

    fn duplicate_field<E: ::serde::de::Error>(&self, index: usize) -> E {
        self.seed.error(format_args!(
            "duplicate field `{}`",
            self.variant.fields[index].name
        ))
    }
}

impl<'de> Visitor<'de> for VariantVisitor<'_> {
    type Value = Initialized;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.seed.expecting(f, "the fields of an enum variant")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Initialized, A::Error> {
        self.initialize(|_, seed| {
            Ok(seq
                .next_element_seed(seed)?
                .map(Initialized::keep)
                .is_some())
        })
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Initialized, A::Error> {
        let fields = self.variant.fields;
        // Fields that appeared before they were needed, indexed by field. This is only allocated
        // if fields are out of order.
        let mut pending: Vec<Option<Box<dyn Reflect>>> = Vec::new();
        // Whether the map has no more entries, so it is not read again
        let mut exhausted = false;
        let initialized = self.initialize(|index, seed| {
            if let Some(value) = pending.get_mut(index).and_then(Option::take) {
                seed.write_box(value).keep();
                return Ok(true);
            }
            while !exhausted {
                let Some(key) = map.next_key_seed(self.field_name_seed())? else {
                    exhausted = true;
                    break;
                };
                if key == index {
                    map.next_value_seed(seed)?.keep();
                    return Ok(true);
                }
                // Fields before `index` were already written
                if key < index || pending.get(key).is_some_and(Option::is_some) {
                    return Err(self.duplicate_field(key));
                }
                let path = self.seed.path.child(Segment::Field(fields[key].name));
                let value = map.next_value_seed(self.seed.child(fields[key].ty, &path))?;
                if pending.is_empty() {
                    pending.resize_with(fields.len(), || None);
                }
                pending[key] = Some(value);
            }
            let field = &fields[index];
            seed.missing(field.name, field.default).map(|value| {
                value.keep();
                true
            })
        })?;
        // Every field was written, so any other entry is a duplicate. If there is one (or reading
        // it fails or panics), `initialized` drops the variant.
        if !exhausted && let Some(key) = map.next_key_seed(self.field_name_seed())? {
            return Err(self.duplicate_field(key));
        }
        Ok(initialized)
    }
}

/// Deserializes the name or index of a variant, and returns its index.
struct VariantNameSeed<'a> {
    seed: ValueSeed<'a>,
    enum_type: &'static Enum,
}

impl<'de> DeserializeSeed<'de> for VariantNameSeed<'_> {
    type Value = usize;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_identifier(self)
    }
}

impl<'de> Visitor<'de> for VariantNameSeed<'_> {
    type Value = usize;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.seed.expecting(f, "a variant name")
    }

    fn visit_str<E: ::serde::de::Error>(self, name: &str) -> Result<Self::Value, E> {
        self.enum_type
            .variant_index(name)
            .ok_or_else(|| self.seed.error(format_args!("unknown variant `{name}`")))
    }

    fn visit_bytes<E: ::serde::de::Error>(self, name: &[u8]) -> Result<Self::Value, E> {
        let name = core::str::from_utf8(name)
            .map_err(|_| E::invalid_value(::serde::de::Unexpected::Bytes(name), &self))?;
        self.visit_str(name)
    }

    fn visit_u64<E: ::serde::de::Error>(self, index: u64) -> Result<Self::Value, E> {
        usize::try_from(index)
            .ok()
            .filter(|index| *index < self.enum_type.variants().len())
            .ok_or_else(|| {
                self.seed
                    .error(format_args!("unknown variant index {index}"))
            })
    }
}

/// Deserializes an [`Option`] with serde's `Option` data model, directly into its destination.
struct OptionVisitor<'a> {
    // SAFETY NOTE: this should only ever be constructed with OptionVisitor::new
    seed: ValueSeed<'a>,
    // SAFETY NOTE: this should only ever be constructed with OptionVisitor::new
    enum_type: &'static Enum,
    // SAFETY NOTE: this should only ever be constructed with OptionVisitor::new
    dst: NonNull<u8>,
}

impl<'a> OptionVisitor<'a> {
    /// # Safety
    ///
    /// - `enum_type` must be the [`Kind`] of `seed`'s type, which must be an [`Option`].
    /// - `dst` must be valid for writes of a value of `seed`'s type, and aligned for it, until the
    ///   visitor is used.
    unsafe fn new(seed: ValueSeed<'a>, enum_type: &'static Enum, dst: NonNull<u8>) -> Self {
        Self {
            seed,
            enum_type,
            dst,
        }
    }

    /// Initializes the variant `name`, calling `func` with a seed that deserializes its field (if
    /// it has one) into place.
    fn initialize<E: ::serde::de::Error>(
        &self,
        name: &'static str,
        func: impl FnMut(usize, PlaceSeed<'_>) -> Result<bool, E>,
    ) -> Result<Initialized, E> {
        let variant = self
            .enum_type
            .variant_index(name)
            .map(|index| &self.enum_type.variants()[index])
            .ok_or_else(|| {
                self.seed
                    .error(format_args!("`Option` has no `{name}` variant"))
            })?;
        let path = self.seed.path.child(Segment::Variant(name));
        let seed = ValueSeed {
            path: &path,
            ..self.seed
        };
        // SAFETY: `OptionVisitor::new` guarantees that `variant` is a variant of the type of
        // `seed`, and that `dst` is valid for writes of it
        unsafe { VariantVisitor::new(seed, variant, self.dst) }?.initialize(func)
    }
}

impl<'de> Visitor<'de> for OptionVisitor<'_> {
    type Value = Initialized;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.seed.expecting(f, "an option")
    }

    fn visit_none<E: ::serde::de::Error>(self) -> Result<Initialized, E> {
        self.initialize("None", |_, _| unreachable!("`None` has no fields"))
    }

    fn visit_unit<E: ::serde::de::Error>(self) -> Result<Initialized, E> {
        self.visit_none()
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Initialized, D::Error> {
        let mut deserializer = Some(deserializer);
        self.initialize("Some", |_, seed| {
            let deserializer = deserializer.take().expect("`Some` has one field");
            seed.deserialize(deserializer).map(|value| {
                value.keep();
                true
            })
        })
    }
}

/// Returns an error for an item that a collection rejected (which only happens if its reflected
/// type information is inconsistent).
fn rejected_item<E: ::serde::de::Error>(seed: &ValueSeed<'_>) -> E {
    seed.error("the collection rejected a deserialized item")
}

/// Returns how many items to reserve space for in a collection, given the `hint` from the
/// deserializer. Like serde's derived implementations, this reserves at most 1 MiB, so a hint from
/// untrusted input can't make the collection allocate a lot of memory before its items are read.
fn cautious_size_hint(hint: Option<usize>, item: &Type) -> usize {
    const MAX_PREALLOCATED_BYTES: usize = 1024 * 1024;
    let item_size = item.layout().map_or(1, |layout| layout.size().max(1));
    hint.unwrap_or(0).min(MAX_PREALLOCATED_BYTES / item_size)
}

struct ListVisitor<'a> {
    seed: ValueSeed<'a>,
    list_type: &'static List,
    /// The list that items are pushed to.
    value: &'a mut dyn Reflect,
}

impl<'de> Visitor<'de> for ListVisitor<'_> {
    type Value = ();

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.seed.expecting(f, "a sequence")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let list = self.value.list_mut().expect("the value is a list");
        let item_seed = self.seed.child(self.list_type.item(), self.seed.path);
        list.reserve(cautious_size_hint(seq.size_hint(), item_seed.ty));
        for index in 0.. {
            let path = self.seed.path.child(Segment::Index(index));
            // Whether an item was pushed, `false` at the end of the sequence
            let mut result = Ok(false);
            let mut push_item = |slot: NonNull<u8>| {
                // SAFETY: `push_with` passes a pointer that is valid for writes of the list's item
                // type, which is the type of `item_seed`
                let seed = unsafe { PlaceSeed::new(item_seed.at(&path), slot) };
                result = seq
                    .next_element_seed(seed)
                    .map(|item| item.map(Initialized::keep).is_some());
                matches!(result, Ok(true))
            };
            // SAFETY: `push_item` only returns `true` if the `PlaceSeed` deserialized an item into
            // the slot, which is a value of the item type. A `PlaceSeed` doesn't read the previous
            // value.
            unsafe { list.push_with(&mut push_item) };
            if !result? {
                break;
            }
        }
        Ok(())
    }
}

struct SetVisitor<'a> {
    seed: ValueSeed<'a>,
    set_type: &'static Set,
    /// The set that items are inserted into.
    value: &'a mut dyn Reflect,
}

impl<'de> Visitor<'de> for SetVisitor<'_> {
    type Value = ();

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.seed.expecting(f, "a sequence")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let set = self.value.set_mut().expect("the value is a set");
        let item_seed = self.seed.child(self.set_type.value(), self.seed.path);
        for index in 0.. {
            let path = self.seed.path.child(Segment::Index(index));
            let Some(item) = seq.next_element_seed(item_seed.at(&path))? else {
                break;
            };
            set.insert(item).map_err(|_| rejected_item(&self.seed))?;
        }
        Ok(())
    }
}

struct MapVisitor<'a> {
    seed: ValueSeed<'a>,
    map_type: &'static Map,
    /// The map that entries are inserted into.
    value: &'a mut dyn Reflect,
}

impl<'de> Visitor<'de> for MapVisitor<'_> {
    type Value = ();

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.seed.expecting(f, "a map")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
        let map = self.value.map_mut().expect("the value is a map");
        let key_path = self.seed.path.child(Segment::MapKey);
        let key_seed = self.seed.child(self.map_type.key(), &key_path);
        let value_seed = self.seed.child(self.map_type.value(), self.seed.path);
        while let Some(key) = access.next_key_seed(key_seed)? {
            let value = {
                let path = self.seed.path.child(Segment::MapValue(&*key));
                access.next_value_seed(value_seed.at(&path))?
            };
            map.insert(key, value)
                .map_err(|_| rejected_item(&self.seed))?;
        }
        Ok(())
    }
}

/// Deserializes the items of an array directly into its destination.
struct ArrayVisitor<'a> {
    // SAFETY NOTE: this should only ever be constructed with ArrayVisitor::new
    seed: ValueSeed<'a>,
    // SAFETY NOTE: this should only ever be constructed with ArrayVisitor::new
    array_type: &'static Array,
    // SAFETY NOTE: this should only ever be constructed with ArrayVisitor::new
    dst: NonNull<u8>,
}

impl<'a> ArrayVisitor<'a> {
    /// # Safety
    ///
    /// - `array_type` must be the [`Kind`] of `seed`'s type.
    /// - `dst` must be valid for writes of a value of `seed`'s type, and aligned for it, until the
    ///   visitor is used.
    unsafe fn new(seed: ValueSeed<'a>, array_type: &'static Array, dst: NonNull<u8>) -> Self {
        Self {
            seed,
            array_type,
            dst,
        }
    }
}

impl<'de> Visitor<'de> for ArrayVisitor<'_> {
    type Value = Initialized;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.seed.expecting(
            f,
            &alloc::format!("a tuple of {} items", self.array_type.len()),
        )
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let item_seed = self.seed.child(self.array_type.item(), self.seed.path);
        let mut result = Ok(());
        let initialize_item = |index: usize, _: &Type, item_ptr: NonNull<u8>| {
            let path = self.seed.path.child(Segment::Index(index));
            // SAFETY: `initialize_array_raw` passes a pointer to the item, which is valid for
            // writes of the item type
            let seed = unsafe { PlaceSeed::new(item_seed.at(&path), item_ptr) };
            match seq.next_element_seed(seed) {
                Ok(Some(item)) => {
                    item.keep();
                    true
                }
                Ok(None) => {
                    result = Err(A::Error::invalid_length(index, &self));
                    false
                }
                Err(error) => {
                    result = Err(error);
                    false
                }
            }
        };
        // SAFETY:
        // 1) `ArrayVisitor::new` guarantees that the type is `array_type`'s type, an array.
        // 2) `ArrayVisitor::new` guarantees that `dst` is valid for writes of the type.
        // 3) `initialize_item` only returns `true` if the `PlaceSeed` deserialized the item into
        //    place, which is a value of the item type. A `PlaceSeed` doesn't read the previous
        //    value.
        let initialized = unsafe { self.seed.ty.initialize_array_raw(self.dst, initialize_item) };
        debug_assert_eq!(initialized, result.is_ok());
        result?;
        // SAFETY: the array was initialized in `dst`, which `ArrayVisitor::new` guarantees is only
        // used by this visitor
        Ok(unsafe { Initialized::new(self.seed.ty, self.dst) })
    }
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
