use crate::{self as bevy_reflect2, impl_reflect};

impl_reflect!(
    #[reflect(Clone)]
    ::core::ops::Range<T: Clone>
);
impl_reflect!(
    #[reflect(Clone)]
    ::core::ops::RangeInclusive<T: Clone>
);
impl_reflect!(
    #[reflect(Clone)]
    ::core::ops::RangeFrom<T: Clone>
);
impl_reflect!(
    #[reflect(Clone)]
    ::core::ops::RangeTo<T: Clone>
);
impl_reflect!(
    #[reflect(Clone)]
    ::core::ops::RangeToInclusive<T: Clone>
);
impl_reflect!(
    #[reflect(Clone)]
    ::core::ops::RangeFull
);
impl_reflect!(
    #[reflect(Clone)]
    ::core::ops::Bound<T: Clone>
);
