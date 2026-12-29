#[cfg(feature = "serde")]
use crate::serde::{ReflectDeserialize, ReflectSerialize};
use crate::{self as bevy_reflect2, impl_reflect};
use alloc::borrow::Cow;
use std::path::Path;

impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::std::path::PathBuf
);

impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, PartialOrd, #[cfg(feature = "serde")] Serialize)]
    #[full_type_path = "&std::path::Path"]
    &'static Path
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
    #[full_type_path = "alloc::borrow::Cow<std::path::Path>"]
    Cow<'static, Path>
);
