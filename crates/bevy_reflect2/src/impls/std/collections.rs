use crate::{
    self as bevy_reflect2, impl_reflect,
    kind::{impl_reflect_map, impl_reflect_set},
};
use core::hash::{BuildHasher, Hash};
use std::collections::{HashMap, HashSet};

impl_reflect!(
    #[reflect(Clone, Debug, Default)]
    #[full_type_path = "std::collections::hash_map::RandomState"]
    std::hash::RandomState
);

impl_reflect_map!(
    impl<K, V, S> for HashMap<K, V, S>,
    type_path: ("std::collections", "HashMap"),
    key: K,
    value: V,
    remove: remove,
    where K: Eq + Hash, S: BuildHasher + Default
);

impl_reflect_set!(
    impl<T, S> for HashSet<T, S>,
    type_path: ("std::collections", "HashSet"),
    value: T,
    remove: remove,
    where T: Eq + Hash, S: BuildHasher + Default
);

#[cfg(test)]
mod tests {
    use crate::{type_registry::TypeRegistry, Reflect, Typed};
    use alloc::{boxed::Box, string::String};
    use core::any::TypeId;
    use std::{
        collections::{HashMap, HashSet},
        hash::RandomState,
    };

    #[test]
    fn hash_map() {
        assert_eq!(
            HashMap::<u32, f64>::TYPE.type_path().full(),
            "std::collections::HashMap<u32, f64, std::collections::hash_map::RandomState>"
        );
        assert_eq!(
            HashMap::<u32, f64>::TYPE.type_path().short(),
            "HashMap<u32, f64, RandomState>"
        );

        let mut a = HashMap::new();
        a.insert(0usize, 1.23_f64);
        let b = a.clone();
        let mut c = HashMap::new();
        c.insert(0usize, 3.21_f64);
        let a = &mut a as &mut dyn Reflect;
        assert_eq!(a.reflect_partial_eq(&b).ok(), Some(true));
        assert_eq!(a.reflect_partial_eq(&c).ok(), Some(false));
        assert!(a.reflect_hash().ok().is_none());

        let map = a.map_mut().unwrap();
        map.insert(Box::new(1usize), Box::new(2.0f64)).unwrap();
        assert_eq!(map.get(&1usize).unwrap().downcast_ref::<f64>(), Some(&2.0));
        assert_eq!(
            map.remove(&0usize).unwrap().downcast_ref::<f64>(),
            Some(&1.23)
        );
        let clone = a.reflect_clone().unwrap();
        assert_eq!(
            clone.downcast_ref::<HashMap<usize, f64>>(),
            Some(&HashMap::from_iter([(1, 2.0)]))
        );
        let default = HashMap::<usize, f64>::TYPE.default().unwrap();
        assert!(default
            .downcast_ref::<HashMap<usize, f64>>()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn hash_set() {
        let mut value = HashSet::from([1u32, 2]);
        let reflect = &mut value as &mut dyn Reflect;
        let set = reflect.set_mut().unwrap();
        assert!(set.insert(Box::new(3u32)).unwrap());
        assert!(set.remove(&1u32));
        assert_eq!(set.len(), 2);
        assert_eq!(
            reflect.reflect_partial_eq(&HashSet::from([2u32, 3])).ok(),
            Some(true)
        );
        let clone = reflect.reflect_clone().unwrap();
        assert_eq!(
            clone.downcast_ref::<HashSet<u32>>(),
            Some(&HashSet::from([2, 3]))
        );
    }

    #[test]
    fn hash_map_registration() {
        let mut registry = TypeRegistry::empty();
        registry.register::<HashMap<u32, String>>();
        assert!(registry.contains(TypeId::of::<u32>()));
        assert!(registry.contains(TypeId::of::<String>()));
        assert!(registry.contains(TypeId::of::<RandomState>()));
    }
}
