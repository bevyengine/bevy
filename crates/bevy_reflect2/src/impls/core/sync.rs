#[cfg(all(feature = "serde", feature = "std"))]
use crate::serde::{ReflectDeserialize, ReflectSerialize};
use crate::{self as bevy_reflect2, impl_reflect};
use core::sync::atomic::{
    AtomicBool, AtomicI16, AtomicI32, AtomicI64, AtomicI8, AtomicIsize, AtomicU16, AtomicU32,
    AtomicU64, AtomicU8, AtomicUsize, Ordering,
};

#[rustfmt::skip]
macro_rules! impl_atomic {
    ($ty:ident, $primitive:ident) => {
        // Atomics don't implement `Clone`, so they are cloned by loading their current value
        impl_reflect!(
            #[reflect(
                primitive = $primitive,
                Clone(|value| $ty::new(value.load(Ordering::SeqCst))),
                Debug,
                Default,
                #[cfg(all(feature = "serde", feature = "std"))] Serialize,
                #[cfg(all(feature = "serde", feature = "std"))] Deserialize,
            )]
            ::core::sync::atomic::$ty
        );
    };
}

impl_atomic!(AtomicBool, Bool);
impl_atomic!(AtomicU8, Int);
impl_atomic!(AtomicU16, Int);
impl_atomic!(AtomicU32, Int);
impl_atomic!(AtomicU64, Int);
impl_atomic!(AtomicUsize, Int);
impl_atomic!(AtomicI8, Int);
impl_atomic!(AtomicI16, Int);
impl_atomic!(AtomicI32, Int);
impl_atomic!(AtomicI64, Int);
impl_atomic!(AtomicIsize, Int);

#[cfg(test)]
mod tests {
    use crate::{Reflect, Typed};
    use core::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn atomic_clone_and_debug() {
        let value = AtomicU32::new(5);
        let reflect = &value as &dyn Reflect;
        let clone = reflect.reflect_clone().unwrap();
        assert_eq!(
            clone
                .downcast_ref::<AtomicU32>()
                .unwrap()
                .load(Ordering::SeqCst),
            5
        );
        assert_eq!(alloc::format!("{reflect:?}"), "5");
        assert_eq!(
            AtomicU32::TYPE.type_path().full(),
            "core::sync::atomic::AtomicU32"
        );
    }
}
