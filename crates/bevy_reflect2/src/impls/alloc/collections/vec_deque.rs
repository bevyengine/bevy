use crate::{kind::impl_reflect_list, kind::ListAccess, Reflect, Type, Typed};
use alloc::{boxed::Box, collections::VecDeque};
use core::{mem::MaybeUninit, ptr::NonNull};

// SAFETY: every item is a `T`, and inserted values are type checked
unsafe impl<T: Typed> ListAccess for VecDeque<T> {
    fn item(&self) -> &'static Type {
        T::TYPE
    }

    fn len(&self) -> usize {
        VecDeque::len(self)
    }

    fn get(&self, index: usize) -> Option<&dyn Reflect> {
        VecDeque::get(self, index).map(|value| value as &dyn Reflect)
    }

    fn get_mut(&mut self, index: usize) -> Option<&mut dyn Reflect> {
        VecDeque::get_mut(self, index).map(|value| value as &mut dyn Reflect)
    }

    fn insert(&mut self, index: usize, value: Box<dyn Reflect>) -> Result<(), Box<dyn Reflect>> {
        VecDeque::insert(self, index, value.take::<T>()?);
        Ok(())
    }

    unsafe fn push_with(&mut self, func: &mut dyn FnMut(NonNull<u8>) -> bool) -> bool {
        // `VecDeque` has no stable way to initialize its spare capacity in place, so the item is
        // initialized on the stack and then moved in
        let mut slot = MaybeUninit::<T>::uninit();
        if !func(NonNull::from(&mut slot).cast::<u8>()) {
            return false;
        }
        // SAFETY: the caller guarantees that `func` only returns `true` if it initialized `slot`
        // with a `T`
        VecDeque::push_back(self, unsafe { slot.assume_init() });
        true
    }

    fn reserve(&mut self, additional: usize) {
        VecDeque::reserve(self, additional);
    }

    fn remove(&mut self, index: usize) -> Option<Box<dyn Reflect>> {
        VecDeque::remove(self, index).map(|value| Box::new(value) as Box<dyn Reflect>)
    }

    fn swap(&mut self, a: usize, b: usize) {
        VecDeque::swap(self, a, b);
    }
}

impl_reflect_list!(
    impl<T> for VecDeque<T>,
    type_path: ("alloc::collections", "VecDeque"),
    item: T
);

#[cfg(test)]
mod tests {
    use crate::{Reflect, Typed};
    use alloc::{boxed::Box, collections::VecDeque, format};

    #[test]
    fn vec_deque() {
        assert_eq!(
            VecDeque::<u32>::TYPE.type_path().full(),
            "alloc::collections::VecDeque<u32>"
        );
        let mut value = VecDeque::from([1u32, 2]);
        let reflect = &mut value as &mut dyn Reflect;
        {
            let list = reflect.list_mut().unwrap();
            list.push(Box::new(3u32)).unwrap();
            list.insert(0, Box::new(0u32)).unwrap();
            assert_eq!(list.remove(1).unwrap().downcast_ref::<u32>(), Some(&1));
            assert!(list.remove(10).is_none());
        }
        assert_eq!(format!("{reflect:?}"), "[0, 2, 3]");
        assert_eq!(
            reflect
                .reflect_partial_eq(&VecDeque::from([0u32, 2, 3]))
                .ok(),
            Some(true)
        );
        let clone = reflect.reflect_clone().unwrap();
        assert_eq!(
            clone.downcast_ref::<VecDeque<u32>>(),
            Some(&VecDeque::from([0, 2, 3]))
        );
    }
}
