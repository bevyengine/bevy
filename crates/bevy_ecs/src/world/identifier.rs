use crate::{
    change_detection::Tick,
    storage::SparseSetIndex,
    system::{
        SystemAccess, SystemMeta, SystemParam, SystemParamAccessConflict, SystemParamExclusivity,
        SystemParamValidationError,
    },
    world::{unsafe_world_cell::UnsafeWorldCell, FromWorld, World},
};
use bevy_platform::sync::atomic::{AtomicUsize, Ordering};

#[derive(Copy, Clone, PartialEq, Eq, Debug, Hash)]
// We use usize here because that is the largest `Atomic` we want to require
/// A unique identifier for a [`World`].
///
/// The trait [`FromWorld`] is implemented for this type, which returns the
/// ID of the world passed to [`FromWorld::from_world`].
// Note that this *is* used by external crates as well as for internal safety checks
pub struct WorldId(usize);

/// The next [`WorldId`].
static MAX_WORLD_ID: AtomicUsize = AtomicUsize::new(0);

impl WorldId {
    /// Create a new, unique [`WorldId`]. Returns [`None`] if the supply of unique
    /// [`WorldId`]s has been exhausted
    ///
    /// Please note that the [`WorldId`]s created from this method are unique across
    /// time - if a given [`WorldId`] is [`Drop`]ped its value still cannot be reused
    pub fn new() -> Option<Self> {
        // NOTE: `fetch_update` has been deprecated for `try_update` in core, but on targets without native
        // pointer-sized atomics, `AtomicUsize` comes from `portable_atomic` which doesn't have `try_update`
        // Once `portable_atomic` provides `try_update`, collapse the function into this first branch.
        #[cfg(target_has_atomic = "ptr")]
        {
            MAX_WORLD_ID
                // We use `Relaxed` here since this atomic only needs to be consistent with itself
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |val| {
                    val.checked_add(1)
                })
                .map(WorldId)
                .ok()
        }
        #[cfg(not(target_has_atomic = "ptr"))]
        {
            MAX_WORLD_ID
                // We use `Relaxed` here since this atomic only needs to be consistent with itself
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |val| {
                    val.checked_add(1)
                })
                .map(WorldId)
                .ok()
        }
    }
}

impl FromWorld for WorldId {
    #[inline]
    fn from_world(world: &mut World) -> Self {
        world.id()
    }
}

// SAFETY: World metadata is registered and accessed.
unsafe impl SystemParam for WorldId {
    type State = ();

    type Item<'world, 'state> = WorldId;

    const EXCLUSIVITY: SystemParamExclusivity = SystemParamExclusivity::Never;

    fn init_state(_: &mut World) -> Self::State {}

    fn init_access(
        _state: &Self::State,
        _system_meta: &mut SystemMeta,
        system_access: &mut SystemAccess,
    ) -> Result<(), SystemParamAccessConflict> {
        system_access.try_extend_metadata().map_err(|access| {
            SystemParamAccessConflict::new::<Self>(access)
                .with_suggestion_if_exclusive(system_access, "Calling `World::id()`")
        })
    }

    fn has_pending_deferred(_state: &mut Self::State, _world_has_commands: bool) -> bool {
        false
    }

    #[inline]
    unsafe fn get_param<'world, 'state>(
        _: &'state mut Self::State,
        _: &SystemMeta,
        world: UnsafeWorldCell<'world>,
        _: Tick,
    ) -> Result<Self::Item<'world, 'state>, SystemParamValidationError> {
        Ok(world.id())
    }
}

impl SparseSetIndex for WorldId {
    #[inline]
    fn sparse_set_index(&self) -> usize {
        self.0
    }

    #[inline]
    fn get_sparse_set_index(value: usize) -> Self {
        Self(value)
    }
}

#[cfg(test)]
mod tests {
    use crate::system::assert_is_system;

    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn world_ids_unique() {
        let ids = core::iter::repeat_with(WorldId::new)
            .take(50)
            .map(Option::unwrap)
            .collect::<Vec<_>>();
        for (i, &id1) in ids.iter().enumerate() {
            // For the first element, i is 0 - so skip 1
            for &id2 in ids.iter().skip(i + 1) {
                assert_ne!(id1, id2, "WorldIds should not repeat");
            }
        }
    }

    #[test]
    fn world_id_system_param() {
        fn test_system(world_id: WorldId) -> WorldId {
            world_id
        }

        let mut world = World::default();
        let system_id = world.register_system(test_system);
        let world_id = world.run_system(system_id).unwrap();
        assert_eq!(world.id(), world_id);
    }

    #[test]
    #[should_panic]
    fn world_id_cannot_be_exclusive_system_param() {
        fn test_system(_world: &mut World, world_id: WorldId) -> WorldId {
            world_id
        }
        assert_is_system(test_system);
    }

    // We cannot use this test as-is, as it causes other tests to panic due to using the same atomic variable.
    // #[test]
    // #[should_panic]
    // fn panic_on_overflow() {
    //     MAX_WORLD_ID.store(usize::MAX - 50, Ordering::Relaxed);
    //     core::iter::repeat_with(WorldId::new)
    //         .take(500)
    //         .for_each(|_| ());
    // }
}
