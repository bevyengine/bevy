use crate::{self as bevy_reflect2, impl_reflect};

impl_reflect!(
    #[reflect(Clone, Default)]
    ::bevy_platform::hash::NoOpHash
);
impl_reflect!(
    #[reflect(Clone, Debug, Default)]
    ::bevy_platform::hash::FixedHasher
);
impl_reflect!(
    #[reflect(Clone, Default)]
    ::bevy_platform::hash::PassHash
);
impl_reflect!(
    ::bevy_platform::hash::Hashed < T, H >
);
