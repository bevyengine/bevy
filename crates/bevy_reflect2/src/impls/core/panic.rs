use crate::{self as bevy_reflect2, impl_reflect};
use core::panic::Location;

impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, PartialOrd)]
    #[full_type_path = "&core::panic::Location"]
    &'static Location<'static>
);
