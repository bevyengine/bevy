use crate::{self as bevy_reflect2, impl_reflect};

impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, PartialOrd)]
    ::bevy_platform::time::Instant
);
