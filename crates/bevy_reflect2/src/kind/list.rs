use crate::{builtin::move_box_into, Reflect, Type, TypeRef};
use alloc::boxed::Box;
use bevy_ptr::{Ptr, PtrMut};
use core::ptr::NonNull;

/// Describes a grow-able, ordered sequence of items (ex: `Vec<T>`).
///
/// Unsafe code relies on `cast_list_access` being valid for the described type, so this can only be
/// constructed using [`List::new`].
#[derive(Debug)]
pub struct List {
    item: TypeRef,
    cast_list_access: fn(*const u8) -> *const dyn ListAccess,
}

impl List {
    /// Create a new list definition.
    ///
    /// # Safety
    ///
    /// `item` must be the type of every item in the list, and `cast_list_access` must cast pointers
    /// to the list to its [`ListAccess`] implementation (see [`cast_list_access`]).
    pub const unsafe fn new(
        item: TypeRef,
        cast_list_access: fn(*const u8) -> *const dyn ListAccess,
    ) -> Self {
        Self {
            item,
            cast_list_access,
        }
    }

    /// The type of each item in the list.
    #[inline]
    pub const fn item(&self) -> TypeRef {
        self.item
    }

    /// Casts the given `list_ptr` of this type to a [`ListAccess`] reference.
    ///
    /// # Safety
    ///
    /// Caller must ensure that `list_ptr` is a valid, initialized value that matches this [`List`].
    pub unsafe fn list_access<'a>(&self, list_ptr: Ptr<'a>) -> &'a dyn ListAccess {
        // SAFETY: Caller guarantees that ptr matches the type defined in this `List`, and `List::new`
        // guarantees that the cast_list_access implementation is valid
        unsafe { &*(self.cast_list_access)(list_ptr.as_ptr()) }
    }

    /// Casts the given `list_ptr` of this type to a mutable [`ListAccess`] reference.
    ///
    /// # Safety
    ///
    /// Caller must ensure that `list_ptr` is a valid, initialized value that matches this [`List`].
    pub unsafe fn list_access_mut<'a>(&self, list_ptr: PtrMut<'a>) -> &'a mut dyn ListAccess {
        // SAFETY: Caller guarantees that ptr matches the type defined in this `List`, and `List::new`
        // guarantees that the cast_list_access implementation is valid
        unsafe { &mut *(self.cast_list_access)(list_ptr.as_ptr()).cast_mut() }
    }
}

/// Type-erased access to a list.
///
/// Values passed into the list are type checked: if a value does not match [`List::item`], it is
/// returned in an `Err`.
///
/// # Safety
///
/// [`ListAccess::item`] must return [`List::item`], and every value returned by
/// [`ListAccess::get`] / [`ListAccess::get_mut`] (and every value removed from the list) must have
/// that type.
#[expect(
    clippy::len_without_is_empty,
    reason = "`is_empty` is provided by `impl dyn ListAccess`"
)]
pub unsafe trait ListAccess: 'static {
    /// Returns the type of each item in the list ([`List::item`]).
    fn item(&self) -> &'static Type;
    /// Returns the number of items in the list.
    fn len(&self) -> usize;
    /// Returns a reference to the value in the list at the `index`, if it exists. Otherwise returns [`None`].
    fn get(&self, index: usize) -> Option<&dyn Reflect>;
    /// Returns a mutable reference to the value in the list at the `index`, if it exists.
    /// Otherwise returns [`None`].
    fn get_mut(&mut self, index: usize) -> Option<&mut dyn Reflect>;
    /// Inserts `value` at `index`, shifting all items after it.
    ///
    /// # Panics
    ///
    /// Panics if `index > len`.
    fn insert(&mut self, index: usize, value: Box<dyn Reflect>) -> Result<(), Box<dyn Reflect>>;
    /// Appends an item to the _back_ of the list, which `func` initializes in place. `func` is
    /// given a pointer that is valid for writes of a value of [`List::item`], and returns whether
    /// it initialized it. If it returns `false` (or panics), the list is unchanged.
    ///
    /// Returns the result of `func`.
    ///
    /// # Safety
    ///
    /// `func` must only return `true` if it wrote a valid value of [`List::item`] to the pointer.
    /// It must not read or drop the previous value at the pointer, which may be uninitialized.
    unsafe fn push_with(&mut self, func: &mut dyn FnMut(NonNull<u8>) -> bool) -> bool;
    /// Reserves capacity for at least `additional` more items, if the list supports it. This is
    /// only a hint, so it may do nothing.
    fn reserve(&mut self, additional: usize);
    /// Removes and returns the item at `index`, shifting all items after it. Returns `None` if
    /// `index` is out of bounds.
    fn remove(&mut self, index: usize) -> Option<Box<dyn Reflect>>;
    /// Swaps the items at indices `a` and `b`. If `a == b`, the list is unchanged.
    ///
    /// # Panics
    ///
    /// Panics if `a` or `b` are out of bounds.
    fn swap(&mut self, a: usize, b: usize);
}

/// Casts the given pointer to a [`ListAccess`] pointer.
pub fn cast_list_access<L: ListAccess>(ptr: *const u8) -> *const dyn ListAccess {
    ptr.cast::<L>() as *const dyn ListAccess
}

impl dyn ListAccess {
    /// Returns `true` if there are no items in the list. Otherwise returns `false`.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns an iterator over references to all items in the list.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &dyn Reflect> {
        (0..self.len()).map(|index| self.get(index).expect("index is less than len"))
    }

    /// Appends `value` to the _back_ of the list. Returns `value` if it does not match [`List::item`].
    ///
    /// This is implemented on top of [`ListAccess::push_with`].
    pub fn push(&mut self, value: Box<dyn Reflect>) -> Result<(), Box<dyn Reflect>> {
        if value.ty().type_id() != self.item().type_id() {
            return Err(value);
        }
        let mut value = Some(value);
        // SAFETY: `value` has the list's item type, so moving it into the slot initializes it with
        // a valid item. The slot does not overlap `value`'s box.
        unsafe {
            self.push_with(&mut |slot| {
                let value = value.take().expect("`push_with` calls `func` at most once");
                move_box_into(value, slot.as_ptr());
                true
            });
        }
        Ok(())
    }

    /// Removes the _back_ element from the list and returns it, or [`None`] if it is empty.
    #[inline]
    pub fn pop(&mut self) -> Option<Box<dyn Reflect>> {
        let last = self.len().checked_sub(1)?;
        self.remove(last)
    }

    /// Clears all items in the list, resulting in an empty list. Items are removed (and dropped)
    /// back to front, so no items need to be shifted for vec-like lists.
    ///
    /// If this clear is in a "hot" path and you are clearing a large number of items, consider
    /// building a custom clear implementation and adding it to the [`TypeRegistry`](crate::type_registry::TypeRegistry).
    pub fn clear(&mut self) {
        while self.pop().is_some() {}
    }
}

/// Implements [`Typed`](crate::Typed) and [`GetTypeRegistration`](crate::type_registry::GetTypeRegistration) for a
/// list type that implements [`ListAccess`].
///
/// The list must implement [`Default`]. The [`ListAccess`] implementation should
/// call the list's inherent methods using `<$ty>::method` syntax, so the list must have inherent
/// versions of them, otherwise the call resolves to the access trait method itself.
macro_rules! impl_reflect_list {
    (
        impl<$($param:ident),*> for $ty:ty,
        type_path: ($module:literal, $ident:literal),
        item: $item:ty
        $(, where $($bounds:tt)*)?
    ) => {
        $crate::type_path::impl_generic_type_path!(
            impl<$($param),*> for $ty, $module, $ident $(, where $($bounds)*)?
        );

        // SAFETY: `Self` implements `ListAccess` for `$item` items, and the layout and vtable are
        // derived from `Self`
        unsafe impl<$($param),*> $crate::Typed for $ty
        where
            $($param: $crate::Typed,)*
            $($($bounds)*)?
        {
            // SAFETY: `Self` implements `ListAccess` with this item type
            const TYPE: &'static $crate::Type = &unsafe {
                $crate::Type::new(
                    ::core::any::TypeId::of::<Self>(),
                    $crate::kind::Kind::List($crate::kind::List::new(
                        $crate::TypeRef($crate::Type::of::<$item>),
                        $crate::kind::cast_list_access::<Self>,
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

pub(crate) use impl_reflect_list;
