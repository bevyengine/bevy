use crate::{self as bevy_reflect2, impl_reflect};

impl_reflect!(
    #[reflect(Clone)]
    ::alloc::collections::BinaryHeap<T: Clone>
);
