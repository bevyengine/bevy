use crate::{self as bevy_reflect2, impl_reflect};

impl_reflect!(
    #[reflect(Clone, Debug, Default)]
    ::foldhash::fast::FixedState
);
impl_reflect!(
    #[reflect(Clone, Debug, Default)]
    ::foldhash::fast::RandomState
);
impl_reflect!(
    #[reflect(Clone, Debug, Default)]
    ::foldhash::quality::FixedState
);
impl_reflect!(
    #[reflect(Clone, Debug, Default)]
    ::foldhash::quality::RandomState
);
