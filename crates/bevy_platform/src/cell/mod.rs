//! Provides cell primitives.
//!
//! This is a drop-in replacement for `std::cell::SyncUnsafeCell`.

mod sync_unsafe_cell;

pub use sync_unsafe_cell::SyncUnsafeCell;
