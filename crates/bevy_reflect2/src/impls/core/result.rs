use crate::{self as bevy_reflect2, impl_reflect};

impl_reflect! {
    #[type_path = "core::result"]
    enum Result<T, E> {
        Ok(T),
        Err(E),
    }
}
