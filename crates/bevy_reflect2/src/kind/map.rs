use crate::{Reflect, TypeRef};
use alloc::boxed::Box;
use bevy_ptr::{Ptr, PtrMut};

/// Describes a collection of key-value pairs with unique keys (ex: `HashMap<K, V>`).
///
/// Unsafe code relies on `cast_map_access` being valid for the described type, so this can only be
/// constructed using [`Map::new`].
#[derive(Debug)]
pub struct Map {
    key: TypeRef,
    value: TypeRef,
    cast_map_access: fn(*const u8) -> *const dyn MapAccess,
}

impl Map {
    /// Create a new map definition.
    ///
    /// # Safety
    ///
    /// `key` and `value` must be the types of every key and value in the map, and `cast_map_access`
    /// must cast pointers to the map to its [`MapAccess`] implementation (see [`cast_map_access`]).
    pub const unsafe fn new(
        key: TypeRef,
        value: TypeRef,
        cast_map_access: fn(*const u8) -> *const dyn MapAccess,
    ) -> Self {
        Self {
            key,
            value,
            cast_map_access,
        }
    }

    /// The type of each key in the map.
    #[inline]
    pub const fn key(&self) -> TypeRef {
        self.key
    }

    /// The type of each value in the map.
    #[inline]
    pub const fn value(&self) -> TypeRef {
        self.value
    }

    /// Casts the given `map_ptr` of this type to a [`MapAccess`] reference.
    ///
    /// # Safety
    ///
    /// Caller must ensure that `map_ptr` is a valid, initialized value that matches this [`Map`].
    pub unsafe fn map_access<'a>(&self, map_ptr: Ptr<'a>) -> &'a dyn MapAccess {
        // SAFETY: Caller guarantees that ptr matches the type defined in this `Map`, and `Map::new`
        // guarantees that the cast_map_access implementation is valid
        unsafe { &*(self.cast_map_access)(map_ptr.as_ptr()) }
    }

    /// Casts the given `map_ptr` of this type to a mutable [`MapAccess`] reference.
    ///
    /// # Safety
    ///
    /// Caller must ensure that `map_ptr` is a valid, initialized value that matches this [`Map`].
    pub unsafe fn map_access_mut<'a>(&self, map_ptr: PtrMut<'a>) -> &'a mut dyn MapAccess {
        // SAFETY: Caller guarantees that ptr matches the type defined in this `Map`, and `Map::new`
        // guarantees that the cast_map_access implementation is valid
        unsafe { &mut *(self.cast_map_access)(map_ptr.as_ptr()).cast_mut() }
    }
}

/// A key-value pair that was rejected by [`MapAccess::insert`] because one of them did not match
/// the map's types.
pub type RejectedEntry = (Box<dyn Reflect>, Box<dyn Reflect>);

/// Type-erased access to a map.
///
/// Keys passed in for lookup must have the exact type of [`Map::key`], otherwise the lookup fails.
///
/// # Safety
///
/// Every key and value returned by this trait (and every value removed from the map) must have the
/// types described by [`Map::key`] and [`Map::value`].
#[expect(
    clippy::len_without_is_empty,
    reason = "`is_empty` is provided by `impl dyn MapAccess`"
)]
pub unsafe trait MapAccess: 'static {
    /// Returns the number of items in the map.
    fn len(&self) -> usize;
    /// Returns a reference to the value in the map whose key is equal to `key` (if it exists).
    fn get(&self, key: &dyn Reflect) -> Option<&dyn Reflect>;
    /// Returns a mutable reference to the value in the map whose key is equal to `key` (if it exists).
    fn get_mut(&mut self, key: &dyn Reflect) -> Option<&mut dyn Reflect>;
    /// Returns an iterator over references to the key-value pairs in the map.
    fn iter(&self) -> Box<dyn Iterator<Item = (&dyn Reflect, &dyn Reflect)> + '_>;
    /// Returns an iterator over references to the key-value pairs in the map, with mutable access to the values.
    fn iter_mut(&mut self) -> Box<dyn Iterator<Item = (&dyn Reflect, &mut dyn Reflect)> + '_>;
    /// Inserts a key-value pair, returning the previous value for the key (if it exists). If the key
    /// or value does not match the map's types, both are returned in an `Err`.
    fn insert(
        &mut self,
        key: Box<dyn Reflect>,
        value: Box<dyn Reflect>,
    ) -> Result<Option<Box<dyn Reflect>>, RejectedEntry>;
    /// Removes `key` from the map, returning its value (if it exists).
    fn remove(&mut self, key: &dyn Reflect) -> Option<Box<dyn Reflect>>;
    /// Clears all items in the map, resulting in an empty map.
    fn clear(&mut self);
    /// Retains only the entries for which `f` returns `true`.
    fn retain(&mut self, f: &mut dyn FnMut(&dyn Reflect, &mut dyn Reflect) -> bool);
}

/// Casts the given pointer to a [`MapAccess`] pointer.
pub fn cast_map_access<M: MapAccess>(ptr: *const u8) -> *const dyn MapAccess {
    ptr.cast::<M>() as *const dyn MapAccess
}

impl dyn MapAccess {
    /// Returns `true` if there are no items in the map. Otherwise returns `false`.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns `true` if the map contains an item whose key is equal to `key`. Otherwise returns `false`.
    #[inline]
    pub fn contains_key(&self, key: &dyn Reflect) -> bool {
        self.get(key).is_some()
    }
}

/// Implements [`MapAccess`], [`Typed`](crate::Typed), and
/// [`GetTypeRegistration`](crate::type_registry::GetTypeRegistration) for a map type.
///
/// The map must have inherent `len`, `get`, `get_mut`, `iter`, `iter_mut`, `insert`, `clear`,
/// `retain`, and `$remove` methods, and implement [`Default`].
macro_rules! impl_reflect_map {
    (
        impl<$($param:ident),*> for $ty:ty,
        type_path: ($module:literal, $ident:literal),
        key: $key:ty,
        value: $value:ty,
        remove: $remove:ident
        $(, where $($bounds:tt)*)?
    ) => {
        $crate::type_path::impl_generic_type_path!(
            impl<$($param),*> for $ty, $module, $ident $(, where $($bounds)*)?
        );

        // SAFETY: every key is a `$key` and every value is a `$value`. Inserted entries are type
        // checked.
        unsafe impl<$($param),*> $crate::kind::MapAccess for $ty
        where
            $($param: $crate::Typed,)*
            $($($bounds)*)?
        {
            fn len(&self) -> usize {
                <$ty>::len(self)
            }

            fn get(&self, key: &dyn $crate::Reflect) -> Option<&dyn $crate::Reflect> {
                <$ty>::get(self, key.downcast_ref::<$key>()?)
                    .map(|value| value as &dyn $crate::Reflect)
            }

            fn get_mut(&mut self, key: &dyn $crate::Reflect) -> Option<&mut dyn $crate::Reflect> {
                <$ty>::get_mut(self, key.downcast_ref::<$key>()?)
                    .map(|value| value as &mut dyn $crate::Reflect)
            }

            fn iter(
                &self,
            ) -> $crate::__macro_exports::Box<
                dyn Iterator<Item = (&dyn $crate::Reflect, &dyn $crate::Reflect)> + '_,
            > {
                $crate::__macro_exports::Box::new(<$ty>::iter(self).map(|(key, value)| {
                    (key as &dyn $crate::Reflect, value as &dyn $crate::Reflect)
                }))
            }

            fn iter_mut(
                &mut self,
            ) -> $crate::__macro_exports::Box<
                dyn Iterator<Item = (&dyn $crate::Reflect, &mut dyn $crate::Reflect)> + '_,
            > {
                $crate::__macro_exports::Box::new(<$ty>::iter_mut(self).map(|(key, value)| {
                    (key as &dyn $crate::Reflect, value as &mut dyn $crate::Reflect)
                }))
            }

            fn insert(
                &mut self,
                key: $crate::__macro_exports::Box<dyn $crate::Reflect>,
                value: $crate::__macro_exports::Box<dyn $crate::Reflect>,
            ) -> Result<Option<$crate::__macro_exports::Box<dyn $crate::Reflect>>, $crate::kind::RejectedEntry>
            {
                match (key.take::<$key>(), value.take::<$value>()) {
                    (Ok(key), Ok(value)) => Ok(<$ty>::insert(self, key, value).map(|old| {
                        $crate::__macro_exports::Box::new(old)
                            as $crate::__macro_exports::Box<dyn $crate::Reflect>
                    })),
                    (key, value) => Err((
                        key.map_or_else(|key| key, |key| $crate::__macro_exports::Box::new(key)),
                        value.map_or_else(|value| value, |value| $crate::__macro_exports::Box::new(value)),
                    )),
                }
            }

            fn remove(
                &mut self,
                key: &dyn $crate::Reflect,
            ) -> Option<$crate::__macro_exports::Box<dyn $crate::Reflect>> {
                <$ty>::$remove(self, key.downcast_ref::<$key>()?).map(|value| {
                    $crate::__macro_exports::Box::new(value)
                        as $crate::__macro_exports::Box<dyn $crate::Reflect>
                })
            }

            fn clear(&mut self) {
                <$ty>::clear(self);
            }

            fn retain(
                &mut self,
                f: &mut dyn FnMut(&dyn $crate::Reflect, &mut dyn $crate::Reflect) -> bool,
            ) {
                <$ty>::retain(self, |key, value| f(key, value));
            }
        }

        // SAFETY: `Self` implements `MapAccess` for `$key` keys and `$value` values, and the layout and
        // vtable are derived from `Self`
        unsafe impl<$($param),*> $crate::Typed for $ty
        where
            $($param: $crate::Typed,)*
            $($($bounds)*)?
        {
            // SAFETY: `Self` implements `MapAccess` with these key and value types
            const TYPE: &'static $crate::Type = &unsafe {
                $crate::Type::new(
                    ::core::any::TypeId::of::<Self>(),
                    $crate::kind::Kind::Map($crate::kind::Map::new(
                        $crate::TypeRef($crate::Type::of::<$key>),
                        $crate::TypeRef($crate::Type::of::<$value>),
                        $crate::kind::cast_map_access::<Self>,
                    )),
                    Some(::core::alloc::Layout::new::<Self>()),
                    $crate::type_vtable::TypeVTable {
                        set_default: Some($crate::type_vtable::set_default::<Self>),
                        ..$crate::type_vtable::TypeVTable::new::<Self>()
                    },
                    $crate::type_path::TypePath::generic::<Self>($module, $ident),
                )
            };
        }

        impl<$($param),*> $crate::type_registry::GetTypeRegistration for $ty
        where
            $($param: $crate::Typed + $crate::type_registry::GetTypeRegistration,)*
            $($($bounds)*)?
        {
            fn get_type_registration() -> $crate::type_registry::TypeRegistration {
                $crate::type_registry::TypeRegistration::of::<Self>()
            }

            fn register_type_dependencies(registry: &mut $crate::type_registry::TypeRegistry) {
                $(registry.register::<$param>();)*
            }
        }
    };
}

pub(crate) use impl_reflect_map;
