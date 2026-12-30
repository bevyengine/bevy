use crate::kind::{impl_reflect_map, impl_reflect_set};
use core::hash::{BuildHasher, Hash};
use hashbrown::{HashMap, HashSet};

impl_reflect_map!(
    impl<K, V, S> for HashMap<K, V, S>,
    type_path: ("hashbrown::hash_map", "HashMap"),
    key: K,
    value: V,
    remove: remove,
    where K: Eq + Hash, S: BuildHasher + Default
);

impl_reflect_set!(
    impl<T, S> for HashSet<T, S>,
    type_path: ("hashbrown::hash_set", "HashSet"),
    value: T,
    remove: remove,
    where T: Eq + Hash, S: BuildHasher + Default
);

#[cfg(test)]
mod tests {
    use crate::{Reflect, Typed};
    use alloc::boxed::Box;

    // We specify `foldhash::fast::RandomState` directly here since without the `default-hasher`
    // feature, hashbrown uses an empty enum to force users to specify their own
    type HashMap<K, V> = hashbrown::HashMap<K, V, foldhash::fast::FixedState>;
    type HashSet<T> = hashbrown::HashSet<T, foldhash::fast::FixedState>;

    #[test]
    fn hash_map() {
        assert_eq!(
            HashMap::<u32, f32>::TYPE.type_path().full(),
            "hashbrown::hash_map::HashMap<u32, f32, foldhash::fast::FixedState>"
        );
        let mut value = HashMap::<u32, f32>::default();
        let reflect = &mut value as &mut dyn Reflect;
        let map = reflect.map_mut().unwrap();
        map.insert(Box::new(1u32), Box::new(1.0f32)).unwrap();
        assert_eq!(map.get(&1u32).unwrap().downcast_ref::<f32>(), Some(&1.0));
        let clone = reflect.reflect_clone().unwrap();
        assert_eq!(clone.downcast_ref::<HashMap<u32, f32>>(), Some(&value));
    }

    #[test]
    fn hash_set() {
        let mut value = HashSet::<u32>::default();
        let reflect = &mut value as &mut dyn Reflect;
        assert!(reflect.set_mut().unwrap().insert(Box::new(1u32)).unwrap());
        assert_eq!(value.len(), 1);
    }
}
