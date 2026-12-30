use crate::{self as bevy_reflect2, impl_reflect};

impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, PartialOrd)]
    ::core::any::TypeId
);

#[cfg(test)]
mod tests {
    use crate::Reflect;
    use core::any::TypeId;

    #[test]
    fn type_id() {
        let type_id = TypeId::of::<usize>();
        let reflect = &type_id as &dyn Reflect;
        assert_eq!(reflect.ty().type_path().full(), "core::any::TypeId");
        let clone = reflect.reflect_clone().unwrap();
        assert_eq!(clone.downcast_ref::<TypeId>(), Some(&type_id));
        assert_eq!(
            reflect.reflect_partial_eq(&TypeId::of::<usize>()).ok(),
            Some(true)
        );
    }
}
