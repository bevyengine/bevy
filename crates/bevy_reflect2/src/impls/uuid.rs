#[cfg(feature = "serde")]
use crate::serde::{ReflectDeserialize, ReflectSerialize};
use crate::{self as bevy_reflect2, impl_reflect};

impl_reflect!(
    #[reflect(
        Default,
        Clone,
        Debug,
        PartialEq,
        PartialOrd,
        Hash,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::uuid::Uuid
);

impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        PartialEq,
        Hash,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::uuid::NonNilUuid
);
