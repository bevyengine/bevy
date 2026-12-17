use crate::{kind::impl_reflect_list, kind::ListAccess, Reflect, Type, Typed};
use alloc::boxed::Box;
use core::ptr::NonNull;
use smallvec::{Array, SmallVec};

// SAFETY: every item is an `A::Item`, and inserted values are type checked
unsafe impl<A: Array + Typed> ListAccess for SmallVec<A>
where
    A::Item: Typed,
{
    fn item(&self) -> &'static Type {
        A::Item::TYPE
    }

    fn len(&self) -> usize {
        SmallVec::len(self)
    }

    fn get(&self, index: usize) -> Option<&dyn Reflect> {
        <[A::Item]>::get(self, index).map(|value| value as &dyn Reflect)
    }

    fn get_mut(&mut self, index: usize) -> Option<&mut dyn Reflect> {
        <[A::Item]>::get_mut(self, index).map(|value| value as &mut dyn Reflect)
    }

    fn insert(&mut self, index: usize, value: Box<dyn Reflect>) -> Result<(), Box<dyn Reflect>> {
        SmallVec::insert(self, index, value.take::<A::Item>()?);
        Ok(())
    }

    unsafe fn push_with(&mut self, func: &mut dyn FnMut(NonNull<u8>) -> bool) -> bool {
        SmallVec::reserve(self, 1);
        let len = SmallVec::len(self);
        // SAFETY: capacity was reserved for at least one more item, so `len` is in bounds of the
        // allocation
        let slot = unsafe { SmallVec::as_mut_ptr(self).add(len) };
        // SAFETY: `slot` is derived from a non-null pointer
        if !func(unsafe { NonNull::new_unchecked(slot) }.cast::<u8>()) {
            return false;
        }
        // SAFETY: the caller guarantees that `func` only returns `true` if it initialized `slot`,
        // the first item of the spare capacity, with an `A::Item`
        unsafe { SmallVec::set_len(self, len + 1) };
        true
    }

    fn reserve(&mut self, additional: usize) {
        SmallVec::reserve(self, additional);
    }

    fn remove(&mut self, index: usize) -> Option<Box<dyn Reflect>> {
        (index < SmallVec::len(self))
            .then(|| Box::new(SmallVec::remove(self, index)) as Box<dyn Reflect>)
    }

    fn swap(&mut self, a: usize, b: usize) {
        <[A::Item]>::swap(self, a, b);
    }
}

impl_reflect_list!(
    impl<A> for SmallVec<A>,
    type_path: ("smallvec", "SmallVec"),
    item: A::Item,
    where A: Array, A::Item: Typed
);

#[cfg(test)]
mod tests {
    use crate::{type_registry::TypeRegistry, Reflect, Typed};
    use alloc::{boxed::Box, format};
    use core::any::TypeId;
    use smallvec::{smallvec, SmallVec};

    #[test]
    fn small_vec() {
        assert_eq!(
            SmallVec::<[u32; 2]>::TYPE.type_path().full(),
            "smallvec::SmallVec<[u32; 2]>"
        );
        let mut value: SmallVec<[u32; 2]> = smallvec![1, 2];
        let reflect = &mut value as &mut dyn Reflect;
        reflect.list_mut().unwrap().push(Box::new(3u32)).unwrap();
        assert_eq!(format!("{reflect:?}"), "[1, 2, 3]");
        let clone = reflect.reflect_clone().unwrap();
        assert_eq!(clone.downcast_ref::<SmallVec<[u32; 2]>>(), Some(&value));

        let mut registry = TypeRegistry::empty();
        registry.register::<SmallVec<[u32; 2]>>();
        assert!(registry.contains(TypeId::of::<u32>()));
    }
}
