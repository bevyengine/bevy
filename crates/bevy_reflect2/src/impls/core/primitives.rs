#[cfg(feature = "serde")]
use crate::serde::{ReflectDeserialize, ReflectSerialize};
use crate::{
    self as bevy_reflect2, impl_reflect, kind::Kind, type_path::TypePath, type_path::TypePathStr,
    type_registry::GetTypeRegistration, type_registry::TypeRegistration, type_vtable::TypeVTable,
    Type, Typed,
};
use core::{alloc::Layout, any::TypeId};

impl_reflect!(
    #[reflect(
        primitive = Bool,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    bool
);
impl_reflect!(
    #[reflect(
        primitive = Char,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    char
);
impl_reflect!(
    #[reflect(
        primitive = Int,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    u8
);
impl_reflect!(
    #[reflect(
        primitive = Int,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    u16
);
impl_reflect!(
    #[reflect(
        primitive = Int,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    u32
);
impl_reflect!(
    #[reflect(
        primitive = Int,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    u64
);
impl_reflect!(
    #[reflect(
        primitive = Int,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    u128
);
impl_reflect!(
    #[reflect(
        primitive = Int,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    usize
);
impl_reflect!(
    #[reflect(
        primitive = Int,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    i8
);
impl_reflect!(
    #[reflect(
        primitive = Int,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    i16
);
impl_reflect!(
    #[reflect(
        primitive = Int,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    i32
);
impl_reflect!(
    #[reflect(
        primitive = Int,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    i64
);
impl_reflect!(
    #[reflect(
        primitive = Int,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    i128
);
impl_reflect!(
    #[reflect(
        primitive = Int,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    isize
);
impl_reflect!(
    #[reflect(
        primitive = Float,
        Clone,
        Debug,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    f32
);
impl_reflect!(
    #[reflect(
        primitive = Float,
        Clone,
        Debug,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    f64
);
impl_reflect!(
    #[reflect(
        primitive = Unit,
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    #[full_type_path = "()"]
    ()
);

impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
    )]
    #[full_type_path = "&str"]
    &'static str
);

// SAFETY: every item of `[T; N]` is a `T`, laid out contiguously with a stride of `size_of::<T>()`
unsafe impl<T: Typed, const N: usize> Typed for [T; N] {
    // SAFETY: `[T; N]` stores `N` contiguous `T` values, each `size_of::<T>()` bytes apart
    const TYPE: &'static Type = &unsafe {
        Type::new(
            TypeId::of::<Self>(),
            Kind::Array(crate::kind::Array::new(
                crate::TypeRef(Type::of::<T>),
                N,
                size_of::<T>(),
            )),
            Some(Layout::new::<Self>()),
            TypeVTable::new::<Self>(),
            // Arrays have no type identifier, crate, or module
            TypePath::new(
                TypePathStr::Lazy(<Self as crate::type_path::GenericTypePath>::type_path),
                TypePathStr::Lazy(<Self as crate::type_path::GenericTypePath>::short_type_path),
                "",
                None,
                None,
            ),
        )
    };
}

impl<T: Typed, const N: usize> crate::type_path::GenericTypePath for [T; N] {
    fn type_path() -> &'static str {
        static CELL: crate::type_path::GenericTypePathCell =
            crate::type_path::GenericTypePathCell::new();
        CELL.get_or_insert(TypeId::of::<Self>(), || {
            alloc::format!("[{}; {N}]", T::TYPE.type_path().full())
        })
    }

    fn short_type_path() -> &'static str {
        static CELL: crate::type_path::GenericTypePathCell =
            crate::type_path::GenericTypePathCell::new();
        CELL.get_or_insert(TypeId::of::<Self>(), || {
            alloc::format!("[{}; {N}]", T::TYPE.type_path().short())
        })
    }
}

impl<T: Typed + GetTypeRegistration, const N: usize> GetTypeRegistration for [T; N] {
    fn get_type_registration() -> TypeRegistration {
        TypeRegistration::of::<Self>()
    }

    fn register_type_dependencies(registry: &mut crate::type_registry::TypeRegistry) {
        registry.register::<T>();
    }
}

#[cfg(test)]
mod tests {
    use crate::{Reflect, Typed};
    use alloc::string::{String, ToString};

    #[test]
    fn primitive_builtins() {
        let a = &10u32 as &dyn Reflect;
        let b = &20u32 as &dyn Reflect;
        assert_eq!(a.reflect_partial_eq(&10u32).ok(), Some(true));
        assert_eq!(a.reflect_partial_eq(b).ok(), Some(false));
        assert_eq!(a.reflect_partial_eq(&10u64).ok(), Some(false));
        assert_eq!(
            a.reflect_partial_cmp(b).unwrap(),
            Some(core::cmp::Ordering::Less)
        );
        assert_eq!(
            a.reflect_hash().ok(),
            (&10u32 as &dyn Reflect).reflect_hash().ok()
        );
        assert_ne!(a.reflect_hash().ok(), b.reflect_hash().ok());
        assert_eq!(alloc::format!("{a:?}"), "10");
        assert_eq!(
            *a.reflect_clone().unwrap().downcast_ref::<u32>().unwrap(),
            10
        );
        assert!((&1.0f32 as &dyn Reflect).reflect_hash().is_err());
    }

    #[test]
    fn static_str() {
        let value: &'static str = "hello";
        let reflect = &value as &dyn Reflect;
        assert_eq!(reflect.ty().type_path().full(), "&str");
        assert_eq!(reflect.ty().type_path().short(), "&str");
        assert_eq!(reflect.ty().type_path().type_ident(), "str");
        assert_eq!(reflect.ty().type_path().crate_name(), None);
        assert_eq!(reflect.reflect_partial_eq(&"hello").ok(), Some(true));
        assert_eq!(alloc::format!("{reflect:?}"), "\"hello\"");
        let default = <&'static str>::TYPE.default().unwrap();
        assert_eq!(*default.downcast_ref::<&'static str>().unwrap(), "");
    }

    #[test]
    fn array() {
        let mut value = [1u32, 2, 3];
        assert_eq!(<[u32; 3]>::TYPE.type_path().full(), "[u32; 3]");
        let reflect = &mut value as &mut dyn Reflect;
        {
            let array = reflect.array_ref().unwrap();
            assert_eq!(array.len(), 3);
            assert_eq!(array.get(1).unwrap().downcast_ref::<u32>(), Some(&2));
            assert!(array.get(3).is_none());
            let items = array
                .iter()
                .map(|item| *item.downcast_ref::<u32>().unwrap())
                .collect::<alloc::vec::Vec<_>>();
            assert_eq!(items, [1, 2, 3]);
        }
        *reflect
            .array_mut()
            .unwrap()
            .get_mut(2)
            .unwrap()
            .downcast_mut::<u32>()
            .unwrap() = 10;
        assert_eq!(alloc::format!("{reflect:?}"), "[1, 2, 10]");
        assert_eq!(reflect.reflect_partial_eq(&[1u32, 2, 10]).ok(), Some(true));
        assert_eq!(reflect.reflect_partial_eq(&[1u32, 2, 11]).ok(), Some(false));
        assert_eq!(
            reflect.reflect_partial_cmp(&[1u32, 3, 0]).unwrap(),
            Some(core::cmp::Ordering::Less)
        );
        assert!(reflect.reflect_hash().is_ok());
        let clone = reflect.reflect_clone().unwrap();
        assert_eq!(clone.downcast_ref::<[u32; 3]>(), Some(&[1, 2, 10]));
        assert_eq!(value, [1, 2, 10]);
        {
            let mut array = (&mut value as &mut dyn Reflect).array_mut().unwrap();
            array.swap(0, 2);
            array.swap(1, 1);
        }
        assert_eq!(value, [10, 2, 1]);

        // Non-trivial items
        let mut strings = [String::from("a"), String::from("b"), String::from("c")];
        (&mut strings as &mut dyn Reflect)
            .array_mut()
            .unwrap()
            .swap(2, 0);
        assert_eq!(strings, ["c", "b", "a"]);

        // Zero-sized items
        let units = [(), ()];
        let array = (&units as &dyn Reflect).array_ref().unwrap();
        assert_eq!(array.iter().count(), 2);
        assert_eq!(
            "[(), ()]",
            alloc::format!("{:?}", &units as &dyn Reflect).to_string()
        );
    }

    #[test]
    #[should_panic]
    fn array_swap_out_of_bounds() {
        let mut value = [1u32, 2, 3];
        (&mut value as &mut dyn Reflect)
            .array_mut()
            .unwrap()
            .swap(0, 3);
    }
}
