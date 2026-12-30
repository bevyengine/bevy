use crate::kind::{impl_reflect_map, impl_reflect_set};
use bevy_platform::collections::{HashMap, HashSet};
use core::hash::{BuildHasher, Hash};

impl_reflect_map!(
    impl<K, V, S> for HashMap<K, V, S>,
    type_path: ("bevy_platform::collections", "HashMap"),
    key: K,
    value: V,
    remove: remove,
    where K: Eq + Hash, S: BuildHasher + Default
);

impl_reflect_set!(
    impl<T, S> for HashSet<T, S>,
    type_path: ("bevy_platform::collections", "HashSet"),
    value: T,
    remove: remove,
    where T: Eq + Hash, S: BuildHasher + Default
);

#[cfg(test)]
mod tests {
    use crate::{Reflect, Typed};
    use alloc::boxed::Box;
    use bevy_platform::collections::{HashMap, HashSet};

    #[test]
    fn hash_map() {
        assert_eq!(
            HashMap::<u32, f32>::TYPE.type_path().full(),
            "bevy_platform::collections::HashMap<u32, f32, bevy_platform::hash::FixedHasher>"
        );
        let mut a = HashMap::<usize, f64>::default();
        a.insert(0, 1.23);
        let b = a.clone();
        let mut c = HashMap::<usize, f64>::default();
        c.insert(0, 3.21);
        let a = &mut a as &mut dyn Reflect;
        assert_eq!(a.reflect_partial_eq(&b).ok(), Some(true));
        assert_eq!(a.reflect_partial_eq(&c).ok(), Some(false));
        let map = a.map_mut().unwrap();
        map.insert(Box::new(1usize), Box::new(2.0f64)).unwrap();
        map.retain(&mut |key, _| *key.downcast_ref::<usize>().unwrap() == 1);
        assert_eq!(map.len(), 1);
        let clone = a.reflect_clone().unwrap();
        assert_eq!(
            clone.downcast_ref::<HashMap<usize, f64>>().unwrap().len(),
            1
        );
    }

    #[test]
    fn hash_set() {
        let mut value = HashSet::<u32>::default();
        let reflect = &mut value as &mut dyn Reflect;
        let set = reflect.set_mut().unwrap();
        assert!(set.insert(Box::new(3u32)).unwrap());
        assert!(set.contains(&3u32));
        set.clear();
        assert!(set.is_empty());
    }
}
