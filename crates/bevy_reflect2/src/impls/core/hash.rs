use crate::{self as bevy_reflect2, impl_reflect};

impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default)]
    ::core::hash::BuildHasherDefault<H>
);
