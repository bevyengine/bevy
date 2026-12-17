#[cfg(feature = "serde")]
use crate::serde::{ReflectDeserialize, ReflectSerialize};
use crate::{
    self as bevy_reflect2, impl_reflect, kind::Kind, kind::List, kind::ListAccess,
    type_path::GenericTypePath, type_path::GenericTypePathCell, type_path::TypePath,
    type_registry::GetTypeRegistration, type_registry::TypeRegistration,
    type_registry::TypeRegistry, type_vtable::TypeVTable, Reflect, Type, TypeRef, Typed,
};
use alloc::{borrow::Cow, boxed::Box, vec::Vec};
use core::{alloc::Layout, any::TypeId, ptr::NonNull};

impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    #[full_type_path = "alloc::borrow::Cow<str>"]
    Cow<'static, str>
);

// SAFETY: every item is a `T`, and inserted values are type checked
unsafe impl<T: Typed + Clone> ListAccess for Cow<'static, [T]> {
    fn item(&self) -> &'static Type {
        T::TYPE
    }

    fn len(&self) -> usize {
        <[T]>::len(self)
    }

    fn get(&self, index: usize) -> Option<&dyn Reflect> {
        <[T]>::get(self, index).map(|value| value as &dyn Reflect)
    }

    fn get_mut(&mut self, index: usize) -> Option<&mut dyn Reflect> {
        <[T]>::get_mut(self.to_mut(), index).map(|value| value as &mut dyn Reflect)
    }

    fn insert(&mut self, index: usize, value: Box<dyn Reflect>) -> Result<(), Box<dyn Reflect>> {
        self.to_mut().insert(index, value.take::<T>()?);
        Ok(())
    }

    unsafe fn push_with(&mut self, func: &mut dyn FnMut(NonNull<u8>) -> bool) -> bool {
        // SAFETY: the caller upholds the `push_with` contract, which is the same for `Vec<T>`
        unsafe { <Vec<T> as ListAccess>::push_with(self.to_mut(), func) }
    }

    fn reserve(&mut self, additional: usize) {
        // Reserving is only a hint, so avoid cloning borrowed values just to reserve
        if let Cow::Owned(vec) = self {
            vec.reserve(additional);
        }
    }

    fn remove(&mut self, index: usize) -> Option<Box<dyn Reflect>> {
        (index < <[T]>::len(self))
            .then(|| Box::new(self.to_mut().remove(index)) as Box<dyn Reflect>)
    }

    fn swap(&mut self, a: usize, b: usize) {
        <[T]>::swap(self.to_mut(), a, b);
    }
}

// SAFETY: `Cow<'static, [T]>` implements `ListAccess` for `T` items, and the layout and vtable are
// derived from `Self`
unsafe impl<T: Typed + Clone> Typed for Cow<'static, [T]> {
    // SAFETY: `Self` implements `ListAccess` with this item type
    const TYPE: &'static Type = &unsafe {
        Type::new(
            TypeId::of::<Self>(),
            Kind::List(List::new(
                TypeRef(Type::of::<T>),
                crate::kind::cast_list_access::<Self>,
            )),
            Some(Layout::new::<Self>()),
            TypeVTable {
                set_default: Some(crate::type_vtable::set_default::<Self>),
                clone: Some(crate::type_vtable::clone::<Self>),
                ..TypeVTable::new::<Self>()
            },
            TypePath::generic::<Self>("alloc::borrow", "Cow"),
        )
    };
}

impl<T: Typed + Clone> GenericTypePath for Cow<'static, [T]> {
    fn type_path() -> &'static str {
        static CELL: GenericTypePathCell = GenericTypePathCell::new();
        CELL.get_or_insert(TypeId::of::<Self>(), || {
            alloc::format!("alloc::borrow::Cow<[{}]>", T::TYPE.type_path().full())
        })
    }

    fn short_type_path() -> &'static str {
        static CELL: GenericTypePathCell = GenericTypePathCell::new();
        CELL.get_or_insert(TypeId::of::<Self>(), || {
            alloc::format!("Cow<[{}]>", T::TYPE.type_path().short())
        })
    }
}

impl<T: Typed + Clone + GetTypeRegistration> GetTypeRegistration for Cow<'static, [T]> {
    fn get_type_registration() -> TypeRegistration {
        TypeRegistration::of::<Self>()
    }

    fn register_type_dependencies(registry: &mut TypeRegistry) {
        registry.register::<T>();
    }
}

#[cfg(test)]
mod tests {
    use crate::{Reflect, Typed};
    use alloc::{borrow::Cow, boxed::Box, format};

    #[test]
    fn cow_str() {
        let value: Cow<'static, str> = Cow::Borrowed("hello");
        let reflect = &value as &dyn Reflect;
        assert_eq!(reflect.ty().type_path().full(), "alloc::borrow::Cow<str>");
        assert_eq!(reflect.ty().type_path().short(), "Cow<str>");
        assert_eq!(reflect.ty().type_path().type_ident(), "Cow");
        assert_eq!(
            reflect.ty().type_path().module_path(),
            Some("alloc::borrow")
        );
        let owned: Cow<'static, str> = Cow::Owned("hello".into());
        assert_eq!(reflect.reflect_partial_eq(&owned).ok(), Some(true));
        assert_eq!(format!("{reflect:?}"), "\"hello\"");
    }

    #[test]
    fn cow_slice() {
        static ITEMS: [u32; 2] = [1, 2];
        let mut value: Cow<'static, [u32]> = Cow::Borrowed(&ITEMS);
        assert_eq!(
            <Cow<'static, [u32]>>::TYPE.type_path().full(),
            "alloc::borrow::Cow<[u32]>"
        );
        let reflect = &mut value as &mut dyn Reflect;
        assert_eq!(reflect.list_ref().unwrap().len(), 2);
        reflect.list_mut().unwrap().push(Box::new(3u32)).unwrap();
        assert_eq!(format!("{reflect:?}"), "[1, 2, 3]");
        assert!(matches!(value, Cow::Owned(_)));
    }
}
