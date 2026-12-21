use crate::{type_registry::CreateTypeData, Reflect};
use ::serde::{
    de::DeserializeOwned, de::Error as _, ser::Error as _, Deserializer, Serialize, Serializer,
};
use alloc::boxed::Box;
use core::any::TypeId;

/// Type data that results in this crate's serde serializer impls serializing a type with its
/// [`Serialize`] implementation, instead of reflecting it. Registered with `#[reflect(Serialize)]`.
///
/// Types that don't register this are serialized structurally, based on their [`Kind`](crate::kind::Kind)
/// (see [`TypedReflectSerializer`](super::TypedReflectSerializer)), except
/// [primitives](crate::kind::Kind::Primitive), which require it.
#[derive(Clone)]
pub struct ReflectSerialize {
    get_serializable: for<'a> fn(&'a dyn Reflect) -> Option<&'a dyn erased_serde::Serialize>,
}

impl<T: Reflect + Serialize> CreateTypeData<T> for ReflectSerialize {
    fn create_type_data(_input: ()) -> Self {
        Self {
            get_serializable: |value| {
                value
                    .downcast_ref::<T>()
                    .map(|value| value as &dyn erased_serde::Serialize)
            },
        }
    }
}

impl ReflectSerialize {
    /// Returns `value` as a [`Serialize`] trait object, or `None` if it is not a value of the type
    /// this was created for.
    pub fn get_serializable<'a>(
        &self,
        value: &'a dyn Reflect,
    ) -> Option<&'a dyn erased_serde::Serialize> {
        (self.get_serializable)(value)
    }

    /// Serializes `value` with its [`Serialize`] implementation. Fails if it is not a value of the
    /// type this was created for.
    pub fn serialize<S: Serializer>(
        &self,
        value: &dyn Reflect,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let serializable = self.get_serializable(value).ok_or_else(|| {
            S::Error::custom(format_args!(
                "`ReflectSerialize` was used to serialize a value of the wrong type (`{}`)",
                value.ty().type_path().full()
            ))
        })?;
        erased_serde::serialize(serializable, serializer)
    }
}

/// Type data that results in this crate's serde deserializer deserializing a type with its
/// [`Deserialize`](::serde::Deserialize) implementation, instead of reflecting it.
/// Registered with `#[reflect(Deserialize)]`.
///
/// Types that don't register this are deserialized structurally, based on their
/// [`Kind`](crate::kind::Kind) (see [`TypedReflectDeserializer`](super::TypedReflectDeserializer)),
/// except [primitives](crate::kind::Kind::Primitive), which require it.
#[derive(Clone)]
pub struct ReflectDeserialize {
    /// The type this was created for.
    type_id: TypeId,
    deserialize: for<'de> fn(
        &mut dyn erased_serde::Deserializer<'de>,
    ) -> Result<Box<dyn Reflect>, erased_serde::Error>,
    /// # Safety
    ///
    /// The pointer must be valid for writes of the type this was created for.
    deserialize_into: for<'de> unsafe fn(
        &mut dyn erased_serde::Deserializer<'de>,
        *mut u8,
    ) -> Result<(), erased_serde::Error>,
}

impl<T: Reflect + DeserializeOwned> CreateTypeData<T> for ReflectDeserialize {
    fn create_type_data(_input: ()) -> Self {
        Self {
            type_id: TypeId::of::<T>(),
            deserialize: |deserializer| Ok(Box::new(erased_serde::deserialize::<T>(deserializer)?)),
            deserialize_into: |deserializer, dst| {
                let value = erased_serde::deserialize::<T>(deserializer)?;
                // SAFETY: the caller guarantees that `dst` is valid for writes of a `T`
                unsafe { dst.cast::<T>().write(value) };
                Ok(())
            },
        }
    }
}

impl ReflectDeserialize {
    /// Returns the [`TypeId`] of the type this was created for.
    ///
    /// Type data can be registered for a different type than the one it was created for (ex: with
    /// [`TypeRegistration::register_type_data`](crate::type_registry::TypeRegistration::register_type_data)),
    /// so this should be checked before using it to deserialize a value of a specific type.
    pub fn type_id(&self) -> TypeId {
        self.type_id
    }

    /// Deserializes a value of the type this was created for, with its
    /// [`Deserialize`](::serde::Deserialize) implementation.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        &self,
        deserializer: D,
    ) -> Result<Box<dyn Reflect>, D::Error> {
        let mut deserializer = <dyn erased_serde::Deserializer>::erase(deserializer);
        (self.deserialize)(&mut deserializer).map_err(D::Error::custom)
    }

    /// Like [`ReflectDeserialize::deserialize`], but writes the value to `dst` instead of
    /// allocating it. If deserialization fails, `dst` is not written to.
    ///
    /// # Safety
    ///
    /// `dst` must be valid for writes of a value of the type this was created for, and aligned for
    /// it. Any existing value at `dst` is overwritten without being dropped.
    pub unsafe fn deserialize_into<'de, D: Deserializer<'de>>(
        &self,
        deserializer: D,
        dst: *mut u8,
    ) -> Result<(), D::Error> {
        let mut deserializer = <dyn erased_serde::Deserializer>::erase(deserializer);
        // SAFETY: the caller guarantees that `dst` is valid for writes of the type
        unsafe { (self.deserialize_into)(&mut deserializer, dst) }.map_err(D::Error::custom)
    }
}
