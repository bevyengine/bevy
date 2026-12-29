#[cfg(feature = "serde")]
use crate::serde::{ReflectDeserialize, ReflectSerialize};
use crate::{self as bevy_reflect2, impl_reflect};

impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::core::num::NonZeroI128
);
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::core::num::NonZeroU128
);
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::core::num::NonZeroIsize
);
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::core::num::NonZeroUsize
);
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::core::num::NonZeroI64
);
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::core::num::NonZeroU64
);
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::core::num::NonZeroU32
);
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::core::num::NonZeroI32
);
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::core::num::NonZeroI16
);
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::core::num::NonZeroU16
);
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::core::num::NonZeroU8
);
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::core::num::NonZeroI8
);
impl_reflect!(
    #[reflect(Clone)]
    ::core::num::Wrapping<T: Clone>
);
impl_reflect!(
    #[reflect(Clone)]
    ::core::num::Saturating<T: Clone>
);

#[cfg(test)]
mod tests {
    use crate::{Reflect, Typed};
    use core::num::{NonZero, Wrapping};

    #[test]
    fn nonzero_usize() {
        let a = &NonZero::<usize>::new(42).unwrap() as &dyn Reflect;
        let b = &NonZero::<usize>::new(42).unwrap() as &dyn Reflect;
        assert_eq!(a.reflect_partial_eq(b).ok(), Some(true));
        let clone = a.reflect_clone().unwrap();
        assert_eq!(
            clone.take::<NonZero<usize>>().ok(),
            NonZero::<usize>::new(42)
        );
    }

    #[test]
    fn wrapping_type_path() {
        assert_eq!(
            Wrapping::<u32>::TYPE.type_path().full(),
            "core::num::Wrapping<u32>"
        );
        assert_eq!(Wrapping::<u32>::TYPE.type_path().short(), "Wrapping<u32>");
        assert_eq!(Wrapping::<u32>::TYPE.type_path().type_ident(), "Wrapping");
        assert_eq!(
            Wrapping::<u32>::TYPE.type_path().module_path(),
            Some("core::num")
        );
        assert_eq!(Wrapping::<u32>::TYPE.type_path().crate_name(), Some("core"));
    }
}
