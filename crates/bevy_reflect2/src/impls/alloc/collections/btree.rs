use crate::kind::{impl_reflect_map, impl_reflect_set};
use alloc::collections::{BTreeMap, BTreeSet};

impl_reflect_map!(
    impl<K, V> for BTreeMap<K, V>,
    type_path: ("alloc::collections", "BTreeMap"),
    key: K,
    value: V,
    remove: remove,
    where K: Ord
);

impl_reflect_set!(
    impl<T> for BTreeSet<T>,
    type_path: ("alloc::collections", "BTreeSet"),
    value: T,
    remove: remove,
    where T: Ord
);

#[cfg(test)]
mod tests {
    use crate::{kind::Kind, Reflect, Typed};
    use alloc::{
        boxed::Box,
        collections::{BTreeMap, BTreeSet},
        format,
        string::String,
        vec::Vec,
    };

    #[test]
    fn btree_map() {
        assert_eq!(
            BTreeMap::<u32, String>::TYPE.type_path().full(),
            "alloc::collections::BTreeMap<u32, alloc::string::String>"
        );
        let Kind::Map(map_type) = BTreeMap::<u32, String>::TYPE.kind() else {
            panic!("expected map kind");
        };
        assert_eq!(map_type.key().get().type_id(), u32::TYPE.type_id());
        assert_eq!(map_type.value().get().type_id(), String::TYPE.type_id());

        let mut value = BTreeMap::from([(1u32, 1.5f32), (2, 2.5)]);
        let reflect = &mut value as &mut dyn Reflect;
        {
            let map = reflect.map_ref().unwrap();
            assert_eq!(map.len(), 2);
            assert_eq!(map.get(&1u32).unwrap().downcast_ref::<f32>(), Some(&1.5));
            assert!(map.get(&3u32).is_none());
            // Keys of the wrong type are never found
            assert!(map.get(&1u64).is_none());
            let keys = map
                .iter()
                .map(|(key, _)| *key.downcast_ref::<u32>().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(keys, [1, 2]);
        }
        {
            let map = reflect.map_mut().unwrap();
            assert!(map
                .insert(Box::new(3u32), Box::new(3.5f32))
                .unwrap()
                .is_none());
            let old = map
                .insert(Box::new(1u32), Box::new(1.0f32))
                .unwrap()
                .unwrap();
            assert_eq!(old.downcast_ref::<f32>(), Some(&1.5));
            let (key, value) = map.insert(Box::new(4u32), Box::new(4u32)).unwrap_err();
            assert_eq!(key.downcast_ref::<u32>(), Some(&4));
            assert_eq!(value.downcast_ref::<u32>(), Some(&4));
            *map.get_mut(&2u32).unwrap().downcast_mut::<f32>().unwrap() = 20.0;
            for (_, value) in map.iter_mut() {
                *value.downcast_mut::<f32>().unwrap() += 1.0;
            }
            let removed = map.remove(&3u32).unwrap();
            assert_eq!(removed.downcast_ref::<f32>(), Some(&4.5));
            assert!(map.remove(&3u32).is_none());
        }
        assert_eq!(value, BTreeMap::from([(1, 2.0), (2, 21.0)]));

        let reflect = &mut value as &mut dyn Reflect;
        assert_eq!(format!("{reflect:?}"), "{1: 2.0, 2: 21.0}");
        assert_eq!(
            reflect
                .reflect_partial_eq(&BTreeMap::from([(2u32, 21.0f32), (1, 2.0)]))
                .ok(),
            Some(true)
        );
        assert_eq!(
            reflect
                .reflect_partial_eq(&BTreeMap::from([(1u32, 2.0f32)]))
                .ok(),
            Some(false)
        );
        let clone = reflect.reflect_clone().unwrap();
        assert_eq!(
            clone.downcast_ref::<BTreeMap<u32, f32>>(),
            Some(&BTreeMap::from([(1, 2.0), (2, 21.0)]))
        );
        reflect
            .map_mut()
            .unwrap()
            .retain(&mut |key, _| *key.downcast_ref::<u32>().unwrap() == 2);
        assert_eq!(value, BTreeMap::from([(2, 21.0)]));
        (&mut value as &mut dyn Reflect).map_mut().unwrap().clear();
        assert!(value.is_empty());
    }

    #[test]
    fn btree_set() {
        assert_eq!(
            BTreeSet::<u32>::TYPE.type_path().full(),
            "alloc::collections::BTreeSet<u32>"
        );
        let mut value = BTreeSet::from([1u32, 2]);
        let reflect = &mut value as &mut dyn Reflect;
        {
            let set = reflect.set_mut().unwrap();
            assert!(set.contains(&1u32));
            assert!(!set.contains(&1u64));
            assert!(set.insert(Box::new(3u32)).unwrap());
            assert!(!set.insert(Box::new(3u32)).unwrap());
            assert!(set.insert(Box::new(3u64)).is_err());
            assert!(set.remove(&1u32));
            assert!(!set.remove(&1u32));
            assert_eq!(set.get(&2u32).unwrap().downcast_ref::<u32>(), Some(&2));
        }
        assert_eq!(format!("{reflect:?}"), "{2, 3}");
        assert_eq!(
            reflect.reflect_partial_eq(&BTreeSet::from([3u32, 2])).ok(),
            Some(true)
        );
        assert_eq!(
            reflect.reflect_partial_eq(&BTreeSet::from([3u32])).ok(),
            Some(false)
        );
        let clone = reflect.reflect_clone().unwrap();
        assert_eq!(
            clone.downcast_ref::<BTreeSet<u32>>(),
            Some(&BTreeSet::from([2, 3]))
        );
        reflect
            .set_mut()
            .unwrap()
            .retain(&mut |value| *value.downcast_ref::<u32>().unwrap() == 3);
        assert_eq!(value, BTreeSet::from([3]));
    }
}
