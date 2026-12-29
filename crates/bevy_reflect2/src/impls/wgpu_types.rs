#[cfg(feature = "serde")]
use crate::serde::{ReflectDeserialize, ReflectSerialize};
use crate::{self as bevy_reflect2, impl_reflect};

impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::wgpu_types::TextureFormat
);
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::wgpu_types::BlendState
);
