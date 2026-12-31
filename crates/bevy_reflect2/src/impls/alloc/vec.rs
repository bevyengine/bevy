use crate::{kind::impl_reflect_list, kind::ListAccess, Reflect, Type, Typed};
use alloc::{boxed::Box, vec::Vec};
use core::ptr::NonNull;

// SAFETY: every item is a `T`, and inserted values are type checked
unsafe impl<T: Typed> ListAccess for Vec<T> {
    fn item(&self) -> &'static Type {
        T::TYPE
    }

    fn len(&self) -> usize {
        Vec::len(self)
    }

    fn get(&self, index: usize) -> Option<&dyn Reflect> {
        <[T]>::get(self, index).map(|value| value as &dyn Reflect)
    }

    fn get_mut(&mut self, index: usize) -> Option<&mut dyn Reflect> {
        <[T]>::get_mut(self, index).map(|value| value as &mut dyn Reflect)
    }

    fn insert(&mut self, index: usize, value: Box<dyn Reflect>) -> Result<(), Box<dyn Reflect>> {
        Vec::insert(self, index, value.take::<T>()?);
        Ok(())
    }

    unsafe fn push_with(&mut self, func: &mut dyn FnMut(NonNull<u8>) -> bool) -> bool {
        Vec::reserve(self, 1);
        let slot = NonNull::from(&mut Vec::spare_capacity_mut(self)[0]).cast::<u8>();
        if !func(slot) {
            return false;
        }
        // SAFETY: the caller guarantees that `func` only returns `true` if it initialized `slot`,
        // the first item of the spare capacity, with a `T`
        unsafe { Vec::set_len(self, Vec::len(self) + 1) };
        true
    }

    fn reserve(&mut self, additional: usize) {
        Vec::reserve(self, additional);
    }

    fn remove(&mut self, index: usize) -> Option<Box<dyn Reflect>> {
        (index < Vec::len(self)).then(|| Box::new(Vec::remove(self, index)) as Box<dyn Reflect>)
    }

    fn swap(&mut self, a: usize, b: usize) {
        <[T]>::swap(self, a, b);
    }
}

impl_reflect_list!(
    impl<T> for Vec<T>,
    type_path: ("alloc::vec", "Vec"),
    item: T
);

#[cfg(test)]
mod tests {
    use crate::{kind::Kind, type_registry::TypeRegistry, Reflect, Typed};
    use alloc::{boxed::Box, format, string::String, vec, vec::Vec};
    use core::any::TypeId;

    #[test]
    fn vec_type_info() {
        assert_eq!(Vec::<u32>::TYPE.type_path().full(), "alloc::vec::Vec<u32>");
        assert_eq!(Vec::<u32>::TYPE.type_path().short(), "Vec<u32>");
        assert_eq!(Vec::<u32>::TYPE.type_path().type_ident(), "Vec");
        assert_eq!(
            Vec::<u32>::TYPE.type_path().module_path(),
            Some("alloc::vec")
        );
        assert_eq!(Vec::<u32>::TYPE.type_path().crate_name(), Some("alloc"));
        assert_eq!(
            Vec::<Vec<String>>::TYPE.type_path().short(),
            "Vec<Vec<String>>"
        );
        let Kind::List(list_type) = Vec::<u32>::TYPE.kind() else {
            panic!("expected list kind");
        };
        assert_eq!(list_type.item().get().type_id(), TypeId::of::<u32>());
    }

    #[test]
    fn vec_access() {
        let mut value = vec![1u32, 2, 3];
        let reflect = &mut value as &mut dyn Reflect;
        {
            let list = reflect.list_ref().unwrap();
            assert_eq!(list.len(), 3);
            assert_eq!(list.get(0).unwrap().downcast_ref::<u32>(), Some(&1));
            assert!(list.get(3).is_none());
            let items = list
                .iter()
                .map(|item| *item.downcast_ref::<u32>().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(items, [1, 2, 3]);
        }
        {
            let list = reflect.list_mut().unwrap();
            list.push(Box::new(4u32)).unwrap();
            let rejected = list.push(Box::new(5u64)).unwrap_err();
            assert_eq!(rejected.downcast_ref::<u64>(), Some(&5));
            list.insert(0, Box::new(0u32)).unwrap();
            *list.get_mut(1).unwrap().downcast_mut::<u32>().unwrap() = 10;
            let removed = list.remove(2).unwrap();
            assert_eq!(removed.downcast_ref::<u32>(), Some(&2));
            assert!(list.remove(10).is_none());
            let popped = list.pop().unwrap();
            assert_eq!(popped.downcast_ref::<u32>(), Some(&4));
            list.swap(0, 2);
            list.swap(1, 1);
        }
        assert_eq!(value, [3, 10, 0]);
        (&mut value as &mut dyn Reflect).list_mut().unwrap().clear();
        assert!(value.is_empty());
        assert!((&mut value as &mut dyn Reflect)
            .list_mut()
            .unwrap()
            .pop()
            .is_none());
    }

    #[test]
    fn vec_push_moves_value() {
        // A heap-allocated item is moved into the list without being dropped
        let mut strings = vec![String::from("a")];
        let list = (&mut strings as &mut dyn Reflect).list_mut().unwrap();
        list.push(Box::new(String::from("b"))).unwrap();
        let rejected = list.push(Box::new(1u32)).unwrap_err();
        assert_eq!(rejected.downcast_ref::<u32>(), Some(&1));
        assert_eq!(strings, ["a", "b"]);

        // Zero-sized items have no allocation to free
        let mut units = vec![(), ()];
        let list = (&mut units as &mut dyn Reflect).list_mut().unwrap();
        list.push(Box::new(())).unwrap();
        assert_eq!(units.len(), 3);
    }

    #[test]
    fn vec_builtins() {
        let a = &vec![1, 2, 3] as &dyn Reflect;
        let b = &vec![1, 2, 3] as &dyn Reflect;
        let c = &vec![3, 2, 1] as &dyn Reflect;
        assert_eq!(a.reflect_partial_eq(b).ok(), Some(true));
        assert_eq!(a.reflect_partial_eq(c).ok(), Some(false));
        assert_eq!(a.reflect_partial_eq(&vec![1, 2]).ok(), Some(false));
        assert_eq!(
            a.reflect_partial_cmp(c).unwrap(),
            Some(core::cmp::Ordering::Less)
        );
        assert_eq!(
            a.reflect_partial_cmp(&vec![1, 2]).unwrap(),
            Some(core::cmp::Ordering::Greater)
        );
        assert_eq!(a.reflect_hash().ok(), b.reflect_hash().ok());
        assert_ne!(a.reflect_hash().ok(), c.reflect_hash().ok());
        assert_eq!(format!("{a:?}"), "[1, 2, 3]");
        let clone = a.reflect_clone().unwrap();
        assert_eq!(clone.downcast_ref::<Vec<i32>>(), Some(&vec![1, 2, 3]));
        let default = Vec::<i32>::TYPE.default().unwrap();
        assert_eq!(default.downcast_ref::<Vec<i32>>(), Some(&Vec::new()));
        // Floats can't be hashed
        assert!((&vec![1.0f32] as &dyn Reflect).reflect_hash().is_err());
    }

    #[test]
    fn vec_registration() {
        let mut registry = TypeRegistry::empty();
        registry.register::<Vec<Vec<u32>>>();
        assert!(registry.contains(TypeId::of::<Vec<Vec<u32>>>()));
        assert!(registry.contains(TypeId::of::<Vec<u32>>()));
        assert!(registry.contains(TypeId::of::<u32>()));
        assert!(registry
            .get_with_type_path("alloc::vec::Vec<u32>")
            .is_some());
    }

    #[test]
    #[should_panic]
    fn vec_swap_out_of_bounds() {
        let mut value = vec![1u32, 2, 3];
        (&mut value as &mut dyn Reflect)
            .list_mut()
            .unwrap()
            .swap(3, 0);
    }

    #[test]
    fn vec_push_with() {
        let mut value: Vec<String> = vec![String::from("a")];
        let list = (&mut value as &mut dyn Reflect).list_mut().unwrap();

        // SAFETY: the slot is initialized with a `String`, the item type
        let pushed = unsafe {
            list.push_with(&mut |slot| {
                slot.cast::<String>().write(String::from("b"));
                true
            })
        };
        assert!(pushed);

        // Declining to initialize the slot leaves the list unchanged
        // SAFETY: the slot is not initialized, and `false` is returned
        let pushed = unsafe { list.push_with(&mut |_| false) };
        assert!(!pushed);

        list.reserve(10);
        assert_eq!(value, [String::from("a"), String::from("b")]);
        assert!(value.capacity() >= 12);
    }
}
