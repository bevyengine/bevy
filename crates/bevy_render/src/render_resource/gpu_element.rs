//! [`GpuElement`]: records that can be copied to a storage buffer as they are.

use alloc::vec::Vec;

use super::{
    encase::{internal::WriteInto, StorageBuffer},
    ShaderSize,
};
use bytemuck::Pod;

/// A record type whose Rust layout is byte-for-byte its shader layout, so a
/// `#[repr(C)]` value can be copied into a storage buffer as is.
///
/// Implemented for every [`Pod`] type that derives [`ShaderType`](super::ShaderType).
/// Nothing checks that on its own: call [`assert_gpu_layout!`](crate::assert_gpu_layout) for each record type.
pub trait GpuElement: Pod + ShaderSize + WriteInto {}

impl<T: Pod + ShaderSize + WriteInto> GpuElement for T {}

/// Panics if `T`'s bytes differ from its std430 (storage buffer) layout.
pub fn assert_std430_layout<T: GpuElement>() {
    // Distinct, nonzero bytes, so any moved field or padding changes the output.
    let pattern: Vec<u8> = (0..size_of::<T>()).map(|i| (i % 251) as u8 + 1).collect();
    let mut buffer = StorageBuffer::new(Vec::<u8>::new());
    buffer
        .write(&bytemuck::pod_read_unaligned::<T>(&pattern))
        .unwrap();
    assert!(
        buffer.into_inner() == pattern,
        "{} doesn't match its std430 layout: its fields are padded or placed differently in the shader",
        core::any::type_name::<T>(),
    );
}

/// Fails to compile if `T`'s size isn't its std430 array stride, e.g. for a bare `Vec3`.
pub const fn assert_std430_size<T: GpuElement>() {
    assert!(
        size_of::<[T; 2]>() as u64 == <[T; 2]>::SHADER_SIZE.get(),
        "size differs from the std430 layout: add or remove padding"
    );
}

/// Checks that types have the same layout in Rust and in a storage buffer (std430).
///
/// Fails to compile if a size differs, and adds a test called `{name}` that checks
/// every field against encase's layout with [`assert_std430_layout`].
///
/// ```ignore
/// #[derive(Clone, Copy, Pod, Zeroable, ShaderType)]
/// #[repr(C)]
/// struct Light { position: Vec3, intensity: f32 }
///
/// assert_gpu_layout!(light_layout, std430, Light);
/// ```
#[macro_export]
macro_rules! assert_gpu_layout {
    ($name:ident, std430, $($ty:ty),+ $(,)?) => {
        const _: () = { $($crate::render_resource::assert_std430_size::<$ty>();)+ };

        #[cfg(test)]
        #[test]
        fn $name() {
            $($crate::render_resource::assert_std430_layout::<$ty>();)+
        }
    };
}
