use bevy_ecs::template::OptionTemplate;
use bevy_platform::sync::atomic::AtomicU64;
use bevy_platform::sync::atomic::Ordering;

/// This is used by the [`bsn!`](crate::bsn) macro to generate compile-time only references to symbols. Currently this is used
/// to add IDE support for nested type names, as it allows us to pass the input Ident from the input to the output code.
pub const fn touch_type<T>() {}

/// This is used by the [`bsn!`](crate::bsn) derive to work around [this Rust limitation](https://github.com/rust-lang/rust/issues/86935).
/// A fix is implemented and on track for stabilization. If it is ever implemented, we can remove this.
pub type PathResolveHelper<T> = T;

/// A BSN field being patched by `Some(...)` or `Option::Some(...)`.
#[doc(hidden)]
pub struct SomeField<'a, T>(pub &'a mut T);

macro_rules! impl_some_field {
    ($option:ident) => {
        impl<T> SomeField<'_, $option<T>> {
            pub fn patch(self, patch: impl FnOnce(&mut T))
            where
                T: Default,
            {
                let mut value = T::default();
                patch(&mut value);
                *self.0 = $option::Some(value);
            }

            pub fn set(self, value: T) {
                *self.0 = $option::Some(value);
            }

            pub fn set_and_patch(self, mut value: T, patch: impl FnOnce(&mut T)) {
                patch(&mut value);
                *self.0 = $option::Some(value);
            }

            pub fn variant<V>(self, variant: impl FnOnce(T) -> V, patch: impl FnOnce(&mut T))
            where
                T: Default,
                $option<T>: From<V>,
            {
                patch_variant(self.0, variant, patch);
            }

            pub fn variant_with<V>(
                self,
                value: T,
                variant: impl FnOnce(T) -> V,
                patch: impl FnOnce(&mut T),
            ) where
                $option<T>: From<V>,
            {
                patch_variant_with(self.0, value, variant, patch);
            }
        }
    };
}
impl_some_field!(Option);
impl_some_field!(OptionTemplate);

/// Fallback for user-defined enums named `Option`.
#[doc(hidden)]
pub trait SomeFieldFallback<T> {
    fn variant<I: Default, V>(self, variant: impl FnOnce(I) -> V, patch: impl FnOnce(&mut I))
    where
        T: From<V>;

    fn variant_with<I, V>(self, value: I, variant: impl FnOnce(I) -> V, patch: impl FnOnce(&mut I))
    where
        T: From<V>;
}

impl<T> SomeFieldFallback<T> for SomeField<'_, T> {
    fn variant<I: Default, V>(self, variant: impl FnOnce(I) -> V, patch: impl FnOnce(&mut I))
    where
        T: From<V>,
    {
        patch_variant(self.0, variant, patch);
    }

    fn variant_with<I, V>(self, value: I, variant: impl FnOnce(I) -> V, patch: impl FnOnce(&mut I))
    where
        T: From<V>,
    {
        patch_variant_with(self.0, value, variant, patch);
    }
}

/// Infers a variant's payload from the destination field, including its template override.
fn patch_variant<T: Default, V, D: From<V>>(
    destination: &mut D,
    variant: impl FnOnce(T) -> V,
    patch: impl FnOnce(&mut T),
) {
    patch_variant_with(destination, T::default(), variant, patch);
}

fn patch_variant_with<T, V, D: From<V>>(
    destination: &mut D,
    mut value: T,
    variant: impl FnOnce(T) -> V,
    patch: impl FnOnce(&mut T),
) {
    patch(&mut value);
    *destination = variant(value).into();
}

/// A counter meant to be stored in a `static` to differentiate multiple evaluations of the expression returned by [`bsn!`](crate::bsn)
///
/// Required for named entity references
pub struct CallCounter(AtomicU64);

impl CallCounter {
    /// Creates a new counter starting at 0
    #[expect(
        clippy::new_without_default,
        reason = "Needs to be a associated const fn for use in static"
    )]
    pub const fn new() -> Self {
        Self(AtomicU64::new(0))
    }
    /// Get the current count and then increment this counter by 1
    pub fn increment(&self) -> u64 {
        self.0.fetch_add(1, Ordering::Relaxed)
    }
}
