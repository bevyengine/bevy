//! Reflection implementations for types defined outside of this crate.

mod alloc;
mod bevy_platform;
mod core;
mod foldhash;
#[cfg(feature = "hashbrown")]
mod hashbrown;
#[cfg(feature = "std")]
mod std;

#[cfg(feature = "glam")]
mod glam;
#[cfg(feature = "indexmap")]
mod indexmap;
#[cfg(feature = "petgraph")]
mod petgraph;
#[cfg(feature = "smallvec")]
mod smallvec;
#[cfg(feature = "smol_str")]
mod smol_str;
#[cfg(feature = "uuid")]
mod uuid;
#[cfg(feature = "wgpu-types")]
mod wgpu_types;
