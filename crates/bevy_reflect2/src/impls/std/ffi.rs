#[cfg(all(feature = "serde", any(unix, windows)))]
use crate::serde::{ReflectDeserialize, ReflectSerialize};
use crate::{self as bevy_reflect2, impl_reflect};

// `serde` only implements `Serialize` and `Deserialize` for `OsString` on unix and windows
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Hash,
        PartialEq,
        PartialOrd,
        #[cfg(all(feature = "serde", any(unix, windows)))] Serialize,
        #[cfg(all(feature = "serde", any(unix, windows)))] Deserialize,
    )]
    ::std::ffi::OsString
);
