use core::{
    hash::Hash,
    ops::{Deref, DerefMut},
    sync::SyncView,
};

use alloc::{
    collections::{BTreeMap, BTreeSet, BinaryHeap, LinkedList, VecDeque},
    vec::Vec,
};
use arrayvec::ArrayVec;
use bevy_platform::collections::HashTable;
use fixedbitset::FixedBitSet;
use indexmap::{IndexMap, IndexSet};
use slotmap::SlotMap;
use smallvec::SmallVec;

use crate::{
    entity::{
        EntityEquivalent, EntityEquivalentHashMap, EntityEquivalentHashSet,
        EntityEquivalentIndexMap, EntityEquivalentIndexSet, UniqueEntityEquivalentVec,
    },
    system::{ReadOnlySystemParam, SystemParam, SystemParamExclusivity},
    world::{FromWorld, World},
};

/// A [`SystemParam`] the provides a system-private value of `S` as "scratch space" for the system.
///
/// This is similar to [`Local`] (in that the value is private to the system), but is automatically
/// cleared after a system runs. Importantly, its allocations are **not removed** automatically.
/// This allows you to reuse those allocations in the next run of your system.
///
/// [`Local`]: crate::system::system_param::Local
pub struct Scratch<'s, S: Scratchable + FromWorld + Send + 'static>(&'s mut S);

/// A trait describing types that can be used as "scratch space" for systems in [`Scratch`].
pub trait Scratchable {
    /// Remove data stored in this value, while preserving memory allocations.
    ///
    /// This is called after your system runs. Any data not removed **will** be carried over to the
    /// next system run. Note: This function may also be spuriously called outside of systems. Do
    /// not rely on this being called exactly once per system run.
    fn clear(&mut self);
}

impl<S: Scratchable + FromWorld + Send + 'static> Deref for Scratch<'_, S> {
    type Target = S;

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl<S: Scratchable + FromWorld + Send + 'static> DerefMut for Scratch<'_, S> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
    }
}

impl<'s, 'a, S: Scratchable + FromWorld + Send + 'static> IntoIterator for &'a Scratch<'s, S>
where
    &'a S: IntoIterator,
{
    type Item = <&'a S as IntoIterator>::Item;
    type IntoIter = <&'a S as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'s, 'a, S: Scratchable + FromWorld + Send + 'static> IntoIterator for &'a mut Scratch<'s, S>
where
    &'a mut S: IntoIterator,
{
    type Item = <&'a mut S as IntoIterator>::Item;
    type IntoIter = <&'a mut S as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

// SAFETY: Scratch only accesses internal state
unsafe impl<S: Scratchable + FromWorld + Send + 'static> ReadOnlySystemParam for Scratch<'_, S> {}

// SAFETY: Scratch only accesses internal state
unsafe impl<S: Scratchable + FromWorld + Send + 'static> SystemParam for Scratch<'_, S> {
    type State = SyncView<S>;
    type Item<'w, 's> = Scratch<'s, S>;
    const EXCLUSIVITY: SystemParamExclusivity = SystemParamExclusivity::Never;

    fn init_state(world: &mut World) -> Self::State {
        SyncView::new(S::from_world(world))
    }

    fn init_access(
        _state: &Self::State,
        _system_meta: &mut super::SystemMeta,
        _system_access: &mut super::SystemAccess,
    ) -> Result<(), super::SystemParamAccessConflict> {
        Ok(())
    }

    #[inline]
    unsafe fn get_param<'world, 'state>(
        state: &'state mut Self::State,
        _system_meta: &super::SystemMeta,
        _world: crate::world::unsafe_world_cell::UnsafeWorldCell<'world>,
        _change_tick: crate::change_detection::Tick,
    ) -> Result<Self::Item<'world, 'state>, super::SystemParamValidationError> {
        state.as_mut().clear();
        Ok(Scratch(state.as_mut()))
    }

    fn apply(state: &mut Self::State, _system_meta: &super::SystemMeta, _world: &mut World) {
        // This is redundant with the `clear` in `get_param`, but allows any drop implementations to
        // happen "early". This allows any locks put into the scratch to drop after they're done
        // being used. The `clear` in `get_param` just ensures that whenever we run a system, we for
        // sure have cleared the state.
        state.as_mut().clear();
    }

    fn queue(
        state: &mut Self::State,
        _system_meta: &super::SystemMeta,
        _world: crate::world::DeferredWorld,
    ) {
        // This clear is redundant for the same reason as `apply`.
        state.as_mut().clear();
    }
}

macro_rules! impl_scratchable {
    (impl$(<$($param:ident),*>)? for $ty:ty $(where $($bounds:tt)*)?) => {
        impl $(<$($param,)*>)* Scratchable for $ty $(where $($bounds)*)* {
            fn clear(&mut self) {
                self.clear();
            }
        }
    };
}

impl_scratchable!(impl<T> for Vec<T>);
impl_scratchable!(impl<T> for VecDeque<T>);
impl_scratchable!(impl<T> for LinkedList<T>);
impl_scratchable!(impl<T> for BinaryHeap<T>);
impl_scratchable!(impl<K, V> for BTreeMap<K, V>);
impl_scratchable!(impl<T> for BTreeSet<T>);
impl_scratchable!(impl<T> for HashTable<T>);
impl_scratchable!(impl<A> for SmallVec<A> where A: smallvec::Array);
impl_scratchable!(impl<K, V> for SlotMap<K, V> where K: slotmap::Key);
impl_scratchable!(impl<K, V, S> for IndexMap<K, V, S>);
impl_scratchable!(impl<T, S> for IndexSet<T, S>);
impl_scratchable!(impl for FixedBitSet);

// Support both bevy_platform and std hash containers.
impl_scratchable!(impl<K, V, S> for bevy_platform::collections::HashMap<K, V, S>);
impl_scratchable!(impl<T, S> for bevy_platform::collections::HashSet<T, S>);
#[cfg(feature = "std")]
impl_scratchable!(impl<K, V, S> for std::collections::HashMap<K, V, S>);
#[cfg(feature = "std")]
impl_scratchable!(impl<T, S> for std::collections::HashSet<T, S>);

// This needs a const generic which doesn't fit our macro pattern above, so just implement it
// manually here.
impl<T, const CAP: usize> Scratchable for ArrayVec<T, CAP> {
    fn clear(&mut self) {
        self.clear();
    }
}

// Types that deref into a scratchable type need to explicitly deref (otherwise they recurse).
macro_rules! impl_scratchable_with_deref {
    (impl$(<$($param:ident),*>)? for $ty:ty $(where $($bounds:tt)*)?) => {
        impl $(<$($param,)*>)* Scratchable for $ty $(where $($bounds)*)* {
            fn clear(&mut self) {
                self.deref_mut().clear();
            }
        }
    };
}

impl_scratchable_with_deref!(
    impl<K, V> for EntityEquivalentHashMap<K, V>
    where K: EntityEquivalent + Hash,
);
impl_scratchable_with_deref!(
    impl<K> for EntityEquivalentHashSet<K>
    where K: EntityEquivalent + Hash,
);
impl_scratchable!(impl<K, V> for EntityEquivalentIndexMap<K, V> where K: EntityEquivalent + Hash);
impl_scratchable!(impl<K> for EntityEquivalentIndexSet<K> where K: EntityEquivalent + Hash);
impl_scratchable!(impl<T> for UniqueEntityEquivalentVec<T> where T: EntityEquivalent);

bevy_utils::cfg::parallel! {
    impl<T: Scratchable + Send> Scratchable for bevy_utils::Parallel<T> {
        fn clear(&mut self){
            // **Don't** call `clear` here: `Parallel::clear` deletes all the thread locals, which
            // won't preserve their memory. Clear each individual value instead.
            for thread_local in self.iter_mut() {
                thread_local.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::{vec, vec::Vec};
    use bevy_ecs_macros::{Resource, ScheduleLabel};

    use crate::{
        schedule::Schedule,
        system::{In, Res, ResMut, Scratch},
        world::World,
    };

    #[test]
    fn run_system_clears_scratch() {
        fn my_system(In(data): In<Vec<u32>>, mut scratch: Scratch<Vec<u32>>) -> usize {
            scratch.extend(data);
            scratch.len()
        }

        let mut world = World::new();
        assert_eq!(
            world
                .run_system_cached_with(my_system, vec![1, 2, 3])
                .unwrap(),
            3
        );

        // Running the system again should show that the Scratch was emptied.
        assert_eq!(world.run_system_cached_with(my_system, vec![]).unwrap(), 0);
    }

    #[test]
    fn run_system_in_schedule_clears_scratch() {
        let mut world = World::new();

        #[derive(ScheduleLabel, Hash, Debug, Clone, Copy, PartialEq, Eq)]
        struct MySchedule;

        #[derive(Resource)]
        struct Input(Vec<u32>);

        #[derive(Resource)]
        struct ScratchLen(usize);

        let mut schedule = Schedule::new(MySchedule);

        schedule.add_systems(
            |input: Res<Input>, mut scratch: Scratch<Vec<u32>>, mut len: ResMut<ScratchLen>| {
                scratch.extend(input.0.iter().copied());
                len.0 = scratch.len();
            },
        );

        world.add_schedule(schedule);

        world.insert_resource(Input(vec![1, 2, 3]));
        world.insert_resource(ScratchLen(0));
        world.run_schedule(MySchedule);

        assert_eq!(world.resource::<ScratchLen>().0, 3);

        world.insert_resource(Input(vec![]));
        world.run_schedule(MySchedule);
        assert_eq!(world.resource::<ScratchLen>().0, 0);
    }
}
