use crate::{Reflect, TypeRef};
use alloc::boxed::Box;
use bevy_ptr::{Ptr, PtrMut};

/// Describes a collection of unique values (ex: `HashSet<T>`).
///
/// Unsafe code relies on `cast_set_access` being valid for the described type, so this can only be
/// constructed using [`Set::new`].
#[derive(Debug)]
pub struct Set {
    value: TypeRef,
    cast_set_access: fn(*const u8) -> *const dyn SetAccess,
}

impl Set {
    /// Create a new set definition.
    ///
    /// # Safety
    ///
    /// `value` must be the type of every value in the set, and `cast_set_access` must cast pointers
    /// to the set to its [`SetAccess`] implementation (see [`cast_set_access`]).
    pub const unsafe fn new(
        value: TypeRef,
        cast_set_access: fn(*const u8) -> *const dyn SetAccess,
    ) -> Self {
        Self {
            value,
            cast_set_access,
        }
    }

    /// The type of each value in the set.
    #[inline]
    pub const fn value(&self) -> TypeRef {
        self.value
    }

    /// Casts the given `set_ptr` of this type to a [`SetAccess`] reference.
    ///
    /// # Safety
    ///
    /// Caller must ensure that `set_ptr` is a valid, initialized value that matches this [`Set`].
    pub unsafe fn set_access<'a>(&self, set_ptr: Ptr<'a>) -> &'a dyn SetAccess {
        // SAFETY: Caller guarantees that ptr matches the type defined in this `Set`, and `Set::new`
        // guarantees that the cast_set_access implementation is valid
        unsafe { &*(self.cast_set_access)(set_ptr.as_ptr()) }
    }

    /// Casts the given `set_ptr` of this type to a mutable [`SetAccess`] reference.
    ///
    /// # Safety
    ///
    /// Caller must ensure that `set_ptr` is a valid, initialized value that matches this [`Set`].
    pub unsafe fn set_access_mut<'a>(&self, set_ptr: PtrMut<'a>) -> &'a mut dyn SetAccess {
        // SAFETY: Caller guarantees that ptr matches the type defined in this `Set`, and `Set::new`
        // guarantees that the cast_set_access implementation is valid
        unsafe { &mut *(self.cast_set_access)(set_ptr.as_ptr()).cast_mut() }
    }
}

/// Type-erased access to a set.
///
/// Values passed in for lookup must have the exact type of [`Set::value`], otherwise the lookup fails.
///
/// # Safety
///
/// Every value returned by this trait must have the type described by [`Set::value`].
#[expect(
    clippy::len_without_is_empty,
    reason = "`is_empty` is provided by `impl dyn SetAccess`"
)]
pub unsafe trait SetAccess: 'static {
    /// Returns the number of items in the set.
    fn len(&self) -> usize;
    /// Returns a reference to the value in the set that is equal to `value` (if it exists).
    fn get(&self, value: &dyn Reflect) -> Option<&dyn Reflect>;
    /// Returns an iterator over the values in this set.
    fn iter(&self) -> Box<dyn Iterator<Item = &dyn Reflect> + '_>;
    /// Inserts `value`, returning `true` if it was not already present. If `value` does not match
    /// the set's type, it is returned in an `Err`.
    fn insert(&mut self, value: Box<dyn Reflect>) -> Result<bool, Box<dyn Reflect>>;
    /// Removes `value` from the set, returning `true` if it was present.
    fn remove(&mut self, value: &dyn Reflect) -> bool;
    /// Clears all values in the set, resulting in an empty set.
    fn clear(&mut self);
    /// Retains only the values for which `f` returns `true`.
    fn retain(&mut self, f: &mut dyn FnMut(&dyn Reflect) -> bool);
}

/// Casts the given pointer to a [`SetAccess`] pointer.
pub fn cast_set_access<S: SetAccess>(ptr: *const u8) -> *const dyn SetAccess {
    ptr.cast::<S>() as *const dyn SetAccess
}

impl dyn SetAccess {
    /// Returns `true` if there are no items in the set. Otherwise returns `false`.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns `true` if the set contains an item equal to `value`. Otherwise returns `false`.
    #[inline]
    pub fn contains(&self, value: &dyn Reflect) -> bool {
        self.get(value).is_some()
    }
}

/// Implements [`SetAccess`], [`Typed`](crate::Typed), and
/// [`GetTypeRegistration`](crate::type_registry::GetTypeRegistration) for a set type.
///
/// The set must have inherent `len`, `get`, `iter`, `insert`, `clear`, `retain`, and `$remove`
/// methods, and implement [`Default`].
macro_rules! impl_reflect_set {
    (
        impl<$($param:ident),*> for $ty:ty,
        type_path: ($module:literal, $ident:literal),
        value: $value:ty,
        remove: $remove:ident
        $(, where $($bounds:tt)*)?
    ) => {
        $crate::type_path::impl_generic_type_path!(
            impl<$($param),*> for $ty, $module, $ident $(, where $($bounds)*)?
        );

        // SAFETY: every value is a `$value`. Inserted values are type checked.
        unsafe impl<$($param),*> $crate::kind::SetAccess for $ty
        where
            $($param: $crate::Typed,)*
            $($($bounds)*)?
        {
            fn len(&self) -> usize {
                <$ty>::len(self)
            }

            fn get(&self, value: &dyn $crate::Reflect) -> Option<&dyn $crate::Reflect> {
                <$ty>::get(self, value.downcast_ref::<$value>()?)
                    .map(|value| value as &dyn $crate::Reflect)
            }

            fn iter(
                &self,
            ) -> $crate::__macro_exports::Box<dyn Iterator<Item = &dyn $crate::Reflect> + '_> {
                $crate::__macro_exports::Box::new(
                    <$ty>::iter(self).map(|value| value as &dyn $crate::Reflect),
                )
            }

            fn insert(
                &mut self,
                value: $crate::__macro_exports::Box<dyn $crate::Reflect>,
            ) -> Result<bool, $crate::__macro_exports::Box<dyn $crate::Reflect>> {
                Ok(<$ty>::insert(self, value.take::<$value>()?))
            }

            fn remove(&mut self, value: &dyn $crate::Reflect) -> bool {
                value
                    .downcast_ref::<$value>()
                    .is_some_and(|value| <$ty>::$remove(self, value))
            }

            fn clear(&mut self) {
                <$ty>::clear(self);
            }

            fn retain(&mut self, f: &mut dyn FnMut(&dyn $crate::Reflect) -> bool) {
                <$ty>::retain(self, |value| f(value));
            }
        }

        // SAFETY: `Self` implements `SetAccess` for `$value` values, and the layout and vtable are
        // derived from `Self`
        unsafe impl<$($param),*> $crate::Typed for $ty
        where
            $($param: $crate::Typed,)*
            $($($bounds)*)?
        {
            // SAFETY: `Self` implements `SetAccess` with this value type
            const TYPE: &'static $crate::Type = &unsafe {
                $crate::Type::new(
                    ::core::any::TypeId::of::<Self>(),
                    $crate::kind::Kind::Set($crate::kind::Set::new(
                        $crate::TypeRef($crate::Type::of::<$value>),
                        $crate::kind::cast_set_access::<Self>,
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

pub(crate) use impl_reflect_set;
