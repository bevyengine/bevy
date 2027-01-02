use crate::kind::{impl_reflect_map, impl_reflect_set};
use core::hash::{BuildHasher, Hash};
use indexmap::{IndexMap, IndexSet};

// `shift_remove` preserves the order of the remaining entries
impl_reflect_map!(
    impl<K, V, S> for IndexMap<K, V, S>,
    type_path: ("indexmap", "IndexMap"),
    key: K,
    value: V,
    remove: shift_remove,
    where K: Eq + Hash, S: BuildHasher + Default
);

impl_reflect_set!(
    impl<T, S> for IndexSet<T, S>,
    type_path: ("indexmap", "IndexSet"),
    value: T,
    remove: shift_remove,
    where T: Eq + Hash, S: BuildHasher + Default
);

#[cfg(test)]
mod tests {
    use crate::{Reflect, Typed};
    use alloc::{boxed::Box, format, vec::Vec};
    use bevy_platform::hash::FixedHasher;

    type IndexMap<K, V> = indexmap::IndexMap<K, V, FixedHasher>;
    type IndexSet<T> = indexmap::IndexSet<T, FixedHasher>;

    #[test]
    fn index_map() {
        assert_eq!(
            IndexMap::<u32, f32>::TYPE.type_path().full(),
            "indexmap::IndexMap<u32, f32, bevy_platform::hash::FixedHasher>"
        );
        let mut value = IndexMap::<u32, f32>::default();
        let reflect = &mut value as &mut dyn Reflect;
        {
            let map = reflect.map_mut().unwrap();
            for key in [3u32, 1, 2] {
                map.insert(Box::new(key), Box::new(key as f32)).unwrap();
            }
            assert!(map.remove(&3u32).is_some());
            map.insert(Box::new(0u32), Box::new(0.0f32)).unwrap();
        }
        // Insertion order is preserved
        assert_eq!(format!("{reflect:?}"), "{1: 1.0, 2: 2.0, 0: 0.0}");
        let clone = reflect.reflect_clone().unwrap();
        let keys = clone
            .downcast_ref::<IndexMap<u32, f32>>()
            .unwrap()
            .keys()
            .copied()
            .collect::<Vec<_>>();
        assert_eq!(keys, [1, 2, 0]);
    }

    #[test]
    fn index_set() {
        let mut value = IndexSet::<u32>::default();
        let reflect = &mut value as &mut dyn Reflect;
        {
            let set = reflect.set_mut().unwrap();
            for item in [3u32, 1, 2] {
                set.insert(Box::new(item)).unwrap();
            }
            assert!(set.remove(&3u32));
        }
        assert_eq!(format!("{reflect:?}"), "{1, 2}");
    }
}
