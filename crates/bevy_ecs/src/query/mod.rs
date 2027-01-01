#![expect(
    unsafe_op_in_unsafe_fn,
    reason = "See #11590. To be removed once all applicable unsafe code has an unsafe block with a safety comment."
)]

//! Contains APIs for retrieving component data from the world.

mod access;
mod access_iter;
mod builder;
mod error;
mod fetch;
mod filter;
mod iter;
mod par_iter;
mod state;
mod world_query;
mod plan;

pub use access::*;
pub use access_iter::*;
pub use bevy_ecs_macros::{QueryData, QueryFilter};
pub use builder::*;
pub use error::*;
pub use fetch::*;
pub use filter::*;
pub use iter::*;
pub use par_iter::*;
pub use state::*;
pub use world_query::*;

#[cfg(test)]
#[expect(clippy::print_stdout, reason = "Allowed in tests.")]
mod tests {
    use crate::{
        change_detection::ContiguousRef,
        component::Component,
        prelude::{AnyOf, Changed, Entity, Or, QueryState, With, Without},
        query::{
            Added, ArchetypeFilter, ArchetypeQueryData, FilteredAccess, Has, QueryCombinationIter,
            QueryData, QueryFilter, ReadOnlyQueryData, WorldQuery,
        },
        schedule::{IntoScheduleConfigs, Schedule},
        system::{IntoSystem, Query, System, SystemState},
        world::{Ref, World},
    };
    use alloc::{vec, vec::Vec};
    use core::{any::type_name, fmt::Debug, hash::Hash};
    use std::{collections::HashSet, println};

    #[derive(Component, Debug, Hash, Eq, PartialEq, Clone, Copy, PartialOrd, Ord)]
    struct A(usize);
    #[derive(Component, Debug, Hash, Eq, PartialEq, Clone, Copy)]
    struct B(usize);
    #[derive(Component, Debug, Eq, PartialEq, Clone, Copy)]
    struct C(usize);
    #[derive(Component, Debug, Eq, PartialEq, Clone, Copy)]
    struct D(usize);

    #[derive(Component, Debug, Hash, Eq, PartialEq, Clone, Copy, PartialOrd, Ord)]
    #[component(storage = "SparseSet")]
    struct Sparse(usize);

    #[test]
    fn query() {
        let mut world = World::new();
        world.spawn((A(1), B(1)));
        world.spawn(A(2));
        let values = world.query::<&A>().iter(&world).collect::<HashSet<&A>>();
        assert!(values.contains(&A(1)));
        assert!(values.contains(&A(2)));

        for (_a, mut b) in world.query::<(&A, &mut B)>().iter_mut(&mut world) {
            b.0 = 3;
        }
        let values = world.query::<&B>().iter(&world).collect::<Vec<&B>>();
        assert_eq!(values, vec![&B(3)]);
    }

    #[test]
    fn nth_skips_matching_rows() {
        fn check(iter: impl Iterator<Item = Entity> + Clone) {
            let expected: Vec<_> = iter.clone().collect();
            for n in (0..=expected.len()).chain([usize::MAX]) {
                let mut actual = iter.clone();
                assert_eq!(actual.nth(n), expected.get(n).copied());
                // again, from partway through
                assert_eq!(actual.nth(2), expected.get(n.saturating_add(3)).copied());
                let rest = expected.iter().copied().skip(n.saturating_add(4));
                assert!(actual.eq(rest));
            }
        }

        let mut world = World::new();
        for i in 0..8 {
            let mut entity = world.spawn((A(i), Sparse(i)));
            if i >= 4 {
                entity.insert(B(i));
            }
        }
        // an empty storage, then a third one
        world.spawn((A(8), Sparse(8), C(8))).despawn();
        for i in 9..12 {
            world.spawn((A(i), Sparse(i), D(i)));
        }
        check(world.query_filtered::<Entity, With<A>>().iter(&world));
        check(world.query_filtered::<Entity, With<Sparse>>().iter(&world));

        world.clear_trackers();
        for mut a in world.query::<&mut A>().iter_mut(&mut world) {
            if a.0 % 2 == 0 {
                a.0 += 1;
            }
        }
        check(world.query_filtered::<Entity, Changed<A>>().iter(&world));
    }

    #[test]
    #[cfg_attr(miri, ignore = "This test takes ~170s on CI")]
    fn query_filtered_exactsizeiterator_len() {
        fn choose(n: usize, k: usize) -> usize {
            if n == 0 || k == 0 || n < k {
                return 0;
            }
            let ks = 1..=k;
            let ns = (n - k + 1..=n).rev();
            ks.zip(ns).fold(1, |acc, (k, n)| acc * n / k)
        }
        fn assert_combination<D, F, const K: usize>(world: &mut World, expected_size: usize)
        where
            D: ReadOnlyQueryData + ArchetypeQueryData,
            F: ArchetypeFilter,
        {
            let mut query = world.query_filtered::<D, F>();
            let query_type = type_name::<QueryCombinationIter<D, F, K>>();
            let iter = query.iter_combinations::<K>(world);
            assert_all_sizes_iterator_equal(iter, expected_size, 0, query_type);
            let iter = query.iter_combinations::<K>(world);
            assert_all_sizes_iterator_equal(iter, expected_size, 1, query_type);
            let iter = query.iter_combinations::<K>(world);
            assert_all_sizes_iterator_equal(iter, expected_size, 5, query_type);
        }
        fn assert_all_sizes_equal<D, F>(world: &mut World, expected_size: usize)
        where
            D: ReadOnlyQueryData + ArchetypeQueryData,
            F: ArchetypeFilter,
        {
            let mut query = world.query_filtered::<D, F>();
            let query_type = type_name::<QueryState<D, F>>();
            assert_all_exact_sizes_iterator_equal(query.iter(world), expected_size, 0, query_type);
            assert_all_exact_sizes_iterator_equal(query.iter(world), expected_size, 1, query_type);
            assert_all_exact_sizes_iterator_equal(query.iter(world), expected_size, 5, query_type);

            let expected = expected_size;
            assert_combination::<D, F, 1>(world, choose(expected, 1));
            assert_combination::<D, F, 2>(world, choose(expected, 2));
            assert_combination::<D, F, 5>(world, choose(expected, 5));
            assert_combination::<D, F, 43>(world, choose(expected, 43));
            assert_combination::<D, F, 64>(world, choose(expected, 64));
        }
        fn assert_all_exact_sizes_iterator_equal(
            iterator: impl ExactSizeIterator,
            expected_size: usize,
            skip: usize,
            query_type: &'static str,
        ) {
            let len = iterator.len();
            println!("len:           {len}");
            assert_all_sizes_iterator_equal(iterator, expected_size, skip, query_type);
            assert_eq!(len, expected_size);
        }
        fn assert_all_sizes_iterator_equal(
            mut iterator: impl Iterator,
            expected_size: usize,
            skip: usize,
            query_type: &'static str,
        ) {
            let expected_size = expected_size.saturating_sub(skip);
            for _ in 0..skip {
                iterator.next();
            }
            let size_hint_0 = iterator.size_hint().0;
            let size_hint_1 = iterator.size_hint().1;
            // `count` tests that not only it is the expected value, but also
            // the value is accurate to what the query returns.
            let count = iterator.count();
            // This will show up when one of the asserts in this function fails
            println!(
                "query declared sizes: \n\
                for query:     {query_type} \n\
                expected:      {expected_size} \n\
                size_hint().0: {size_hint_0} \n\
                size_hint().1: {size_hint_1:?} \n\
                count():       {count}"
            );
            assert_eq!(size_hint_0, expected_size);
            assert_eq!(size_hint_1, Some(expected_size));
            assert_eq!(count, expected_size);
        }

        let mut world = World::new();
        world.spawn((A(1), B(1)));
        world.spawn(A(2));
        world.spawn(A(3));

        assert_all_sizes_equal::<&A, With<B>>(&mut world, 1);
        assert_all_sizes_equal::<&A, Without<B>>(&mut world, 2);

        let mut world = World::new();
        world.spawn((A(1), B(1), C(1)));
        world.spawn((A(2), B(2)));
        world.spawn((A(3), B(3)));
        world.spawn((A(4), C(4)));
        world.spawn((A(5), C(5)));
        world.spawn((A(6), C(6)));
        world.spawn(A(7));
        world.spawn(A(8));
        world.spawn(A(9));
        world.spawn(A(10));

        // With/Without for B and C
        assert_all_sizes_equal::<&A, With<B>>(&mut world, 3);
        assert_all_sizes_equal::<&A, With<C>>(&mut world, 4);
        assert_all_sizes_equal::<&A, Without<B>>(&mut world, 7);
        assert_all_sizes_equal::<&A, Without<C>>(&mut world, 6);

        // With/Without (And) combinations
        assert_all_sizes_equal::<&A, (With<B>, With<C>)>(&mut world, 1);
        assert_all_sizes_equal::<&A, (With<B>, Without<C>)>(&mut world, 2);
        assert_all_sizes_equal::<&A, (Without<B>, With<C>)>(&mut world, 3);
        assert_all_sizes_equal::<&A, (Without<B>, Without<C>)>(&mut world, 4);

        // With/Without Or<()> combinations
        assert_all_sizes_equal::<&A, Or<(With<B>, With<C>)>>(&mut world, 6);
        assert_all_sizes_equal::<&A, Or<(With<B>, Without<C>)>>(&mut world, 7);
        assert_all_sizes_equal::<&A, Or<(Without<B>, With<C>)>>(&mut world, 8);
        assert_all_sizes_equal::<&A, Or<(Without<B>, Without<C>)>>(&mut world, 9);
        assert_all_sizes_equal::<&A, (Or<(With<B>,)>, Or<(With<C>,)>)>(&mut world, 1);
        assert_all_sizes_equal::<&A, Or<(Or<(With<B>, With<C>)>, With<D>)>>(&mut world, 6);

        for i in 11..14 {
            world.spawn((A(i), D(i)));
        }

        assert_all_sizes_equal::<&A, Or<(Or<(With<B>, With<C>)>, With<D>)>>(&mut world, 9);
        assert_all_sizes_equal::<&A, Or<(Or<(With<B>, With<C>)>, Without<D>)>>(&mut world, 10);

        // a fair amount of entities
        for i in 14..20 {
            world.spawn((C(i), D(i)));
        }
        assert_all_sizes_equal::<Entity, (With<C>, With<D>)>(&mut world, 6);

        // sparse sets iterate archetypes instead of tables
        world.spawn_batch((0..7).map(Sparse));
        world.spawn((A(20), Sparse(20)));
        assert_all_sizes_equal::<Entity, With<Sparse>>(&mut world, 8);
    }

    // the order of the combinations is not guaranteed, but each unique combination is present
    fn check_combinations<T: Ord + Hash + Debug, const K: usize>(
        values: HashSet<[&T; K]>,
        expected: HashSet<[&T; K]>,
    ) {
        values.iter().for_each(|pair| {
            let mut sorted = *pair;
            sorted.sort();
            assert!(expected.contains(&sorted),
                    "the results of iter_combinations should contain this combination {:?}. Expected: {:?}, got: {:?}",
                    sorted, expected, values);
        });
    }

    #[test]
    fn query_iter_combinations() {
        let mut world = World::new();

        world.spawn((A(1), B(1)));
        world.spawn(A(2));
        world.spawn(A(3));
        world.spawn(A(4));

        let values: HashSet<[&A; 2]> = world.query::<&A>().iter_combinations(&world).collect();
        check_combinations(
            values,
            HashSet::from([
                [&A(1), &A(2)],
                [&A(1), &A(3)],
                [&A(1), &A(4)],
                [&A(2), &A(3)],
                [&A(2), &A(4)],
                [&A(3), &A(4)],
            ]),
        );
        let mut a_query = world.query::<&A>();

        let values: HashSet<[&A; 3]> = a_query.iter_combinations(&world).collect();
        check_combinations(
            values,
            HashSet::from([
                [&A(1), &A(2), &A(3)],
                [&A(1), &A(2), &A(4)],
                [&A(1), &A(3), &A(4)],
                [&A(2), &A(3), &A(4)],
            ]),
        );

        let mut b_query = world.query::<&B>();
        assert_eq!(
            b_query.iter_combinations::<2>(&world).size_hint(),
            (0, Some(0))
        );
        let values: Vec<[&B; 2]> = b_query.iter_combinations(&world).collect();
        assert_eq!(values, Vec::<[&B; 2]>::new());
    }

    #[test]
    fn query_filtered_iter_combinations() {
        use bevy_ecs::query::{Added, Or, With, Without};

        let mut world = World::new();

        world.spawn((A(1), B(1)));
        world.spawn(A(2));
        world.spawn(A(3));
        world.spawn(A(4));

        let mut a_wout_b = world.query_filtered::<&A, Without<B>>();
        let values: HashSet<[&A; 2]> = a_wout_b.iter_combinations(&world).collect();
        check_combinations(
            values,
            HashSet::from([[&A(2), &A(3)], [&A(2), &A(4)], [&A(3), &A(4)]]),
        );

        let values: HashSet<[&A; 3]> = a_wout_b.iter_combinations(&world).collect();
        check_combinations(values, HashSet::from([[&A(2), &A(3), &A(4)]]));

        let mut query = world.query_filtered::<&A, Or<(With<A>, With<B>)>>();
        let values: HashSet<[&A; 2]> = query.iter_combinations(&world).collect();
        check_combinations(
            values,
            HashSet::from([
                [&A(1), &A(2)],
                [&A(1), &A(3)],
                [&A(1), &A(4)],
                [&A(2), &A(3)],
                [&A(2), &A(4)],
                [&A(3), &A(4)],
            ]),
        );

        let mut query = world.query_filtered::<&mut A, Without<B>>();
        let mut combinations = query.iter_combinations_mut(&mut world);
        while let Some([mut a, mut b, mut c]) = combinations.fetch_next() {
            a.0 += 10;
            b.0 += 100;
            c.0 += 1000;
        }

        let values: HashSet<[&A; 3]> = a_wout_b.iter_combinations(&world).collect();
        check_combinations(values, HashSet::from([[&A(12), &A(103), &A(1004)]]));

        // Check if Added<T>, Changed<T> works
        let mut world = World::new();

        world.spawn((A(1), B(1)));
        world.spawn((A(2), B(2)));
        world.spawn((A(3), B(3)));
        world.spawn((A(4), B(4)));

        let mut query_added = world.query_filtered::<&A, Added<A>>();

        world.clear_trackers();
        world.spawn(A(5));

        assert_eq!(query_added.iter_combinations::<2>(&world).count(), 0);

        world.clear_trackers();
        world.spawn(A(6));
        world.spawn(A(7));

        assert_eq!(query_added.iter_combinations::<2>(&world).count(), 1);

        world.clear_trackers();
        world.spawn(A(8));
        world.spawn(A(9));
        world.spawn(A(10));

        assert_eq!(query_added.iter_combinations::<2>(&world).count(), 3);
    }

    #[test]
    fn query_iter_combinations_sparse() {
        let mut world = World::new();

        world.spawn_batch((1..=4).map(Sparse));

        let values: HashSet<[&Sparse; 3]> =
            world.query::<&Sparse>().iter_combinations(&world).collect();
        check_combinations(
            values,
            HashSet::from([
                [&Sparse(1), &Sparse(2), &Sparse(3)],
                [&Sparse(1), &Sparse(2), &Sparse(4)],
                [&Sparse(1), &Sparse(3), &Sparse(4)],
                [&Sparse(2), &Sparse(3), &Sparse(4)],
            ]),
        );
    }

    #[test]
    fn get_many_only_mut_checks_duplicates() {
        let mut world = World::new();
        let id = world.spawn(A(10)).id();
        let mut query_state = world.query::<&mut A>();
        let mut query = query_state.query_mut(&mut world);
        let result = query.get_many([id, id]);
        assert_eq!(result, Ok([&A(10), &A(10)]));
        let mut_result = query.get_many_mut([id, id]);
        assert!(mut_result.is_err());
    }

    #[test]
    fn multi_storage_query() {
        let mut world = World::new();

        world.spawn((Sparse(1), B(2)));
        world.spawn(Sparse(2));

        let values = world
            .query::<&Sparse>()
            .iter(&world)
            .collect::<HashSet<&Sparse>>();
        assert!(values.contains(&Sparse(1)));
        assert!(values.contains(&Sparse(2)));

        for (_a, mut b) in world.query::<(&Sparse, &mut B)>().iter_mut(&mut world) {
            b.0 = 3;
        }

        let values = world.query::<&B>().iter(&world).collect::<Vec<&B>>();
        assert_eq!(values, vec![&B(3)]);
    }

    #[test]
    fn any_query() {
        let mut world = World::new();

        world.spawn((A(1), B(2)));
        world.spawn(A(2));
        world.spawn(C(3));

        let values: Vec<(Option<&A>, Option<&B>)> =
            world.query::<AnyOf<(&A, &B)>>().iter(&world).collect();

        assert_eq!(
            values,
            vec![(Some(&A(1)), Some(&B(2))), (Some(&A(2)), None),]
        );
    }

    #[test]
    fn has_query() {
        let mut world = World::new();

        world.spawn((A(1), B(1)));
        world.spawn(A(2));
        world.spawn((A(3), B(1)));
        world.spawn(A(4));

        let values: HashSet<(&A, bool)> = world.query::<(&A, Has<B>)>().iter(&world).collect();

        assert!(values.contains(&(&A(1), true)));
        assert!(values.contains(&(&A(2), false)));
        assert!(values.contains(&(&A(3), true)));
        assert!(values.contains(&(&A(4), false)));
    }

    #[test]
    #[should_panic(expected = "Added<")]
    fn added_access_conflict_panic_names_filter() {
        let mut world = World::new();
        let id = world.register_component::<A>();
        let mut access = FilteredAccess::default();
        access.add_write(id);
        <Added<A> as WorldQuery>::update_component_access(&id, &mut access);
    }

    #[test]
    #[should_panic(expected = "Changed<")]
    fn changed_access_conflict_panic_names_filter() {
        let mut world = World::new();
        let id = world.register_component::<A>();
        let mut access = FilteredAccess::default();
        access.add_write(id);
        <Changed<A> as WorldQuery>::update_component_access(&id, &mut access);
    }

    #[test]
    #[should_panic]
    fn self_conflicting_worldquery() {
        #[derive(QueryData)]
        #[query_data(mutable)]
        struct SelfConflicting {
            a: &'static mut A,
            b: &'static mut A,
        }

        let mut world = World::new();
        world.query::<SelfConflicting>();
    }

    #[test]
    fn derived_worldqueries() {
        let mut world = World::new();

        world.spawn((A(10), B(18), C(3), Sparse(4)));

        world.spawn((A(101), B(148), C(13)));
        world.spawn((A(51), B(46), Sparse(72)));
        world.spawn((A(398), C(6), Sparse(9)));
        world.spawn((B(11), C(28), Sparse(92)));

        world.spawn((C(18348), Sparse(101)));
        world.spawn((B(839), Sparse(5)));
        world.spawn((B(6721), C(122)));
        world.spawn((A(220), Sparse(63)));
        world.spawn((A(1092), C(382)));
        world.spawn((A(2058), B(3019)));

        world.spawn((B(38), C(8), Sparse(100)));
        world.spawn((A(111), C(52), Sparse(1)));
        world.spawn((A(599), B(39), Sparse(13)));
        world.spawn((A(55), B(66), C(77)));

        world.spawn_empty();

        {
            #[derive(QueryData)]
            struct CustomAB {
                a: &'static A,
                b: &'static B,
            }

            let custom_param_data = world
                .query::<CustomAB>()
                .iter(&world)
                .map(|item| (*item.a, *item.b))
                .collect::<Vec<_>>();
            let normal_data = world
                .query::<(&A, &B)>()
                .iter(&world)
                .map(|(a, b)| (*a, *b))
                .collect::<Vec<_>>();
            assert_eq!(custom_param_data, normal_data);
        }

        {
            #[derive(QueryData)]
            struct FancyParam {
                e: Entity,
                b: &'static B,
                opt: Option<&'static Sparse>,
            }

            let custom_param_data = world
                .query::<FancyParam>()
                .iter(&world)
                .map(|fancy| (fancy.e, *fancy.b, fancy.opt.copied()))
                .collect::<Vec<_>>();
            let normal_data = world
                .query::<(Entity, &B, Option<&Sparse>)>()
                .iter(&world)
                .map(|(e, b, opt)| (e, *b, opt.copied()))
                .collect::<Vec<_>>();
            assert_eq!(custom_param_data, normal_data);
        }

        {
            #[derive(QueryData)]
            struct MaybeBSparse {
                blah: Option<(&'static B, &'static Sparse)>,
            }
            #[derive(QueryData)]
            struct MatchEverything {
                abcs: AnyOf<(&'static A, &'static B, &'static C)>,
                opt_bsparse: MaybeBSparse,
            }

            let custom_param_data = world
                .query::<MatchEverything>()
                .iter(&world)
                .map(
                    |MatchEverythingItem {
                         abcs: (a, b, c),
                         opt_bsparse: MaybeBSparseItem { blah: bsparse },
                     }| {
                        (
                            (a.copied(), b.copied(), c.copied()),
                            bsparse.map(|(b, sparse)| (*b, *sparse)),
                        )
                    },
                )
                .collect::<Vec<_>>();
            let normal_data = world
                .query::<(AnyOf<(&A, &B, &C)>, Option<(&B, &Sparse)>)>()
                .iter(&world)
                .map(|((a, b, c), bsparse)| {
                    (
                        (a.copied(), b.copied(), c.copied()),
                        bsparse.map(|(b, sparse)| (*b, *sparse)),
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(custom_param_data, normal_data);
        }

        {
            #[derive(QueryFilter)]
            struct AOrBFilter {
                a: Or<(With<A>, With<B>)>,
            }
            #[derive(QueryFilter)]
            struct NoSparseThatsSlow {
                no: Without<Sparse>,
            }

            let custom_param_entities = world
                .query_filtered::<Entity, (AOrBFilter, NoSparseThatsSlow)>()
                .iter(&world)
                .collect::<Vec<_>>();
            let normal_entities = world
                .query_filtered::<Entity, (Or<(With<A>, With<B>)>, Without<Sparse>)>()
                .iter(&world)
                .collect::<Vec<_>>();
            assert_eq!(custom_param_entities, normal_entities);
        }

        {
            #[derive(QueryFilter)]
            struct CSparseFilter {
                tuple_structs_pls: With<C>,
                ugh: With<Sparse>,
            }

            let custom_param_entities = world
                .query_filtered::<Entity, CSparseFilter>()
                .iter(&world)
                .collect::<Vec<_>>();
            let normal_entities = world
                .query_filtered::<Entity, (With<C>, With<Sparse>)>()
                .iter(&world)
                .collect::<Vec<_>>();
            assert_eq!(custom_param_entities, normal_entities);
        }

        {
            #[derive(QueryFilter)]
            struct WithoutComps {
                _1: Without<A>,
                _2: Without<B>,
                _3: Without<C>,
            }

            let custom_param_entities = world
                .query_filtered::<Entity, WithoutComps>()
                .iter(&world)
                .collect::<Vec<_>>();
            let normal_entities = world
                .query_filtered::<Entity, (Without<A>, Without<B>, Without<C>)>()
                .iter(&world)
                .collect::<Vec<_>>();
            assert_eq!(custom_param_entities, normal_entities);
        }

        {
            #[derive(QueryData)]
            struct IterCombAB {
                a: &'static A,
                b: &'static B,
            }

            let custom_param_data = world
                .query::<IterCombAB>()
                .iter_combinations::<2>(&world)
                .map(|[item0, item1]| [(*item0.a, *item0.b), (*item1.a, *item1.b)])
                .collect::<Vec<_>>();
            let normal_data = world
                .query::<(&A, &B)>()
                .iter_combinations(&world)
                .map(|[(a0, b0), (a1, b1)]| [(*a0, *b0), (*a1, *b1)])
                .collect::<Vec<_>>();
            assert_eq!(custom_param_data, normal_data);
        }
    }

    #[test]
    fn many_entities() {
        let mut world = World::new();
        world.spawn((A(0), B(0)));
        world.spawn((A(0), B(0)));
        world.spawn(A(0));
        world.spawn(B(0));
        {
            fn system(has_a: Query<Entity, With<A>>, has_a_and_b: Query<(&A, &B)>) {
                assert_eq!(has_a_and_b.iter_many(&has_a).matched().count(), 2);
                assert_eq!(has_a_and_b.iter_many(&has_a).count(), 3);
            }
            let mut system = IntoSystem::into_system(system);
            system.initialize(&mut world);
            system.run((), &mut world).unwrap();
        }
        {
            fn system(has_a: Query<Entity, With<A>>, mut b_query: Query<&mut B>) {
                let mut iter = b_query.iter_many_mut(&has_a).matched();
                while let Some(mut b) = iter.fetch_next() {
                    b.0 = 1;
                }
            }
            let mut system = IntoSystem::into_system(system);
            system.initialize(&mut world);
            system.run((), &mut world).unwrap();
        }
        {
            fn system(query: Query<(Option<&A>, &B)>) {
                for (maybe_a, b) in &query {
                    match maybe_a {
                        Some(_) => assert_eq!(b.0, 1),
                        None => assert_eq!(b.0, 0),
                    }
                }
            }
            let mut system = IntoSystem::into_system(system);
            system.initialize(&mut world);
            system.run((), &mut world).unwrap();
        }
    }

    #[test]
    fn mut_to_immut_query_methods_have_immut_item() {
        #[derive(Component)]
        struct Foo;

        let mut world = World::new();
        let e = world.spawn(Foo).id();

        // state
        let mut q = world.query::<&mut Foo>();
        let _: Option<&Foo> = q.iter(&world).next();
        let _: Option<[&Foo; 2]> = q.iter_combinations::<2>(&world).next();
        let _: Option<&Foo> = q.iter_manual(&world).next();
        let _: Option<&Foo> = q.iter_many(&world, [e]).next().map(Result::unwrap);
        q.iter(&world).for_each(|_: &Foo| ());

        let _: Option<&Foo> = q.get(&world, e).ok();
        let _: Option<&Foo> = q.get_manual(&world, e).ok();
        let _: Option<[&Foo; 1]> = q.get_many(&world, [e]).ok();
        let _: Option<&Foo> = q.single(&world).ok();
        let _: &Foo = q.single(&world).unwrap();

        // system param
        let mut q = SystemState::<Query<&mut Foo>>::new(&mut world);
        let q = q.get_mut(&mut world).unwrap();
        let _: Option<&Foo> = q.iter().next();
        let _: Option<[&Foo; 2]> = q.iter_combinations::<2>().next();
        let _: Option<&Foo> = q.iter_many([e]).next().map(Result::unwrap);
        q.iter().for_each(|_: &Foo| ());

        let _: Option<&Foo> = q.get(e).ok();
        let _: Option<[&Foo; 1]> = q.get_many([e]).ok();
        let _: Option<&Foo> = q.single().ok();
        let _: &Foo = q.single().unwrap();
    }

    // regression test for https://github.com/bevyengine/bevy/pull/8029
    #[test]
    fn par_iter_mut_change_detection() {
        let mut world = World::new();
        world.spawn((A(1), B(1)));

        fn propagate_system(mut query: Query<(&A, &mut B), Changed<A>>) {
            query.par_iter_mut().for_each(|(a, mut b)| {
                b.0 = a.0;
            });
        }

        fn modify_system(mut query: Query<&mut A>) {
            for mut a in &mut query {
                a.0 = 2;
            }
        }

        let mut schedule = Schedule::default();
        schedule.add_systems((propagate_system, modify_system).chain());
        schedule.run(&mut world);
        world.clear_trackers();
        schedule.run(&mut world);
        world.clear_trackers();

        let values = world.query::<&B>().iter(&world).collect::<Vec<&B>>();
        assert_eq!(values, vec![&B(2)]);
    }

    #[test]
    fn par_iter_many_unique_visits_each_listed_entity_once() {
        use crate::entity::UniqueEntityVec;
        use core::sync::atomic::{AtomicUsize, Ordering};

        bevy_tasks::ComputeTaskPool::get_or_init(bevy_tasks::TaskPool::new);

        let mut world = World::new();
        let entities: Vec<Entity> = world.spawn_batch((0..1000).map(|i| (A(i), B(0)))).collect();
        // Every other entity.
        let subset: UniqueEntityVec = entities.iter().copied().step_by(2).collect();

        let mut state = SystemState::<Query<(&A, &mut B)>>::new(&mut world);
        let mut query = state.get_mut(&mut world).unwrap();
        query.par_iter_many_unique_mut(&subset).for_each(|item| {
            let (a, mut b) = item.unwrap();
            b.0 = a.0 + 1;
        });

        let sum = AtomicUsize::new(0);
        query.par_iter_many_unique(&subset).for_each(|item| {
            let (_, b) = item.unwrap();
            sum.fetch_add(b.0, Ordering::Relaxed);
        });
        // Listed entities hold A(i) + 1 for i = 0, 2, ..., 998.
        assert_eq!(
            sum.into_inner(),
            (0..1000).step_by(2).map(|i| i + 1).sum::<usize>()
        );

        for (i, &entity) in entities.iter().enumerate() {
            let expected = if i % 2 == 0 { i + 1 } else { 0 };
            assert_eq!(world.get::<B>(entity).unwrap().0, expected);
        }
    }

    // regression test for https://github.com/bevyengine/bevy/pull/23352
    #[test]
    // presence/lack of trailing commas are significant in this test, so skip rustfmt
    #[rustfmt::skip]
    fn query_data_derive_where_clause() {
        #[derive(QueryData)]
        struct QueryDataA<C>
        where
            C: Component,
        {
            component: &'static C,
        }

        #[derive(QueryData)]
        struct QueryDataB<C>(&'static C)
        where
            C: Component;
    }

    // Declare a couple of components that have summary ticks.
    #[derive(Component)]
    #[component(summary_tick)]
    #[expect(
        dead_code,
        reason = "Nothing reads the interior value but it's nice for debugging anyway"
    )]
    struct SA(usize);
    #[derive(Component)]
    #[component(summary_tick)]
    struct SB(usize);

    /// Tests that summary ticks are disabled for components by default.
    #[test]
    fn summary_tick_is_disabled_by_default() {
        let mut world = World::new();
        let id = world.register_component::<A>();
        assert!(!world.components.get_info(id).unwrap().summary_tick());

        // Make sure that `summary_tick_is_changed` returns `None`, as there is
        // no summary tick.
        world.spawn(A(1));
        let mut query = world.query::<Ref<A>>();
        let item = query.contiguous_iter(&world).unwrap().next().unwrap();
        let (_, ticks) = ContiguousRef::split(item);
        assert!(ticks.summary_tick_may_have_changed().is_none());
    }

    /// Tests that summary ticks are enabled for components when the
    /// `component(summary_tick)` attribute is present.
    #[test]
    fn summary_tick_is_enabled_via_an_attribute() {
        let mut world = World::new();
        let id = world.register_component::<SA>();
        assert!(world.components().get_info(id).unwrap().summary_tick());

        // The summary tick should be present and should reflect a change, as
        // `SA` was just spawned.
        world.spawn(SA(1));
        let mut query = world.query::<Ref<SA>>();
        let item = query.contiguous_iter(&world).unwrap().next().unwrap();
        let (_, ticks) = ContiguousRef::split(item);
        assert_eq!(ticks.summary_tick_may_have_changed(), Some(true));
    }

    /// Ensure that, when an entity changes archetype on account of a component
    /// insertion, all components in the destination table with summary ticks
    /// have those summary ticks updated.
    #[test]
    fn summary_tick_is_updated_when_archetypes_change() {
        // Spawn an entity with an `SA` component into the world.
        let mut world = World::new();
        let entity = world.spawn(SA(1)).id();

        // Add the `SB` component to that entity.
        world.entity_mut(entity).insert(SB(2));

        // Both components' summary ticks should be present and should reflect
        // changes, as an archetype move occurred.
        let mut query = world.query::<(Ref<SA>, Ref<SB>)>();
        let (item_sa, item_sb) = query.contiguous_iter(&world).unwrap().next().unwrap();
        let (_, ticks_sa) = ContiguousRef::split(item_sa);
        let (_, ticks_sb) = ContiguousRef::split(item_sb);
        assert_eq!(ticks_sa.summary_tick_may_have_changed(), Some(true));
        assert_eq!(ticks_sb.summary_tick_may_have_changed(), Some(true));
    }

    /// Ensure that, when an entity changes archetype due to the removal of a
    /// component, that the components in the destination table with summary
    /// ticks have those summary ticks updated.
    #[test]
    fn summary_tick_is_updated_when_archetypes_change_on_remove() {
        let mut world = World::new();
        let entity = world.spawn((SA(1), SB(2))).id();

        world.entity_mut(entity).remove::<SB>();

        let mut query = world.query::<Ref<SA>>();
        let item_sa = query.contiguous_iter(&world).unwrap().next().unwrap();
        let (_, ticks_sa) = ContiguousRef::split(item_sa);
        assert_eq!(ticks_sa.summary_tick_may_have_changed(), Some(true));
    }

    /// Ensure that, when multiple instances of a component in a single table
    /// are updated, the summary tick is also updated.
    #[test]
    fn summary_ticks_reflect_changes_to_multiple_instances_of_a_component() {
        let mut world = World::new();
        world.spawn((SA(1), SB(1)));
        world.spawn((SA(2), SB(2)));

        // Initialize the query. The summary tick should be present and should
        // reflect a change, as two components were just spawned.
        let mut q_sb = world.query_filtered::<Ref<SB>, With<SA>>();
        assert_eq!(get_summary_tick_is_changed(&world, &mut q_sb), Some(true));

        // Clear trackers, and update. The summary tick should reflect a change
        // now.
        world.clear_trackers();
        for mut sb in world.query::<&mut SB>().iter_mut(&mut world) {
            sb.0 += 1;
        }
        assert_eq!(get_summary_tick_is_changed(&world, &mut q_sb), Some(true));

        // Clear trackers, and don't update. The summary tick should not reflect
        // a change.
        world.clear_trackers();
        assert_eq!(get_summary_tick_is_changed(&world, &mut q_sb), Some(false));

        // Returns the result of `summary_tick_is_changed` for the first table
        // containing `SB`.
        fn get_summary_tick_is_changed(
            world: &World,
            q_sb: &mut QueryState<Ref<SB>, With<SA>>,
        ) -> Option<bool> {
            let item = q_sb.contiguous_iter(world).unwrap().next().unwrap();
            let (_, ticks) = ContiguousRef::split(item);
            ticks.summary_tick_may_have_changed()
        }
    }

    /// Ensure that, when a single instance of a component in a single table
    /// are updated, the summary tick is also updated.
    #[test]
    fn summary_ticks_reflect_changes_to_a_single_instance_of_a_component() {
        let mut world = World::new();
        world.spawn((SA(1), SB(1)));
        let entity_1 = world.spawn((SA(2), SB(2))).id();

        world.clear_trackers();

        world.get_mut::<SB>(entity_1).unwrap().0 = 20;

        let mut query = world.query::<Ref<SB>>();
        let item = query.contiguous_iter(&world).unwrap().next().unwrap();
        let (values, ticks) = ContiguousRef::split(item);
        assert_eq!(values.len(), 2);
        // One entity has changed, so the summary tick is changed.
        assert_eq!(ticks.summary_tick_may_have_changed(), Some(true));
    }

    // regression test for https://github.com/bevyengine/bevy/pull/23394
    #[test]
    fn query_data_derive_contiguous_tuple() {
        #[derive(QueryData)]
        #[query_data(contiguous(mutable))]
        struct QueryDataA(Entity, &'static A);

        #[derive(QueryData)]
        #[query_data(contiguous(all))]
        struct QueryDataB<C>(&'static C)
        where
            C: Component + PartialEq;

        let mut world = World::new();
        let _ = world.query::<QueryDataA>().contiguous_iter_mut(&mut world);
        let _ = world.query::<QueryDataB<D>>().contiguous_iter(&world);
    }

    // regression test for https://github.com/bevyengine/bevy/pull/23930
    #[test]
    fn query_data_derive_empty() {
        #[derive(QueryData)]
        struct QueryDataA {}

        #[derive(QueryData)]
        struct QueryDataB();

        #[derive(QueryData)]
        #[query_data(mutable)]
        struct QueryDataC {}

        #[derive(QueryData)]
        #[query_data(mutable)]
        struct QueryDataD();

        #[derive(QueryData)]
        #[query_data(contiguous(immutable))]
        struct QueryDataE {}

        #[derive(QueryData)]
        #[query_data(contiguous(immutable))]
        struct QueryDataF();

        #[derive(QueryData)]
        #[query_data(mutable, contiguous(immutable))]
        struct QueryDataG {}

        #[derive(QueryData)]
        #[query_data(mutable, contiguous(immutable))]
        struct QueryDataH();

        #[derive(QueryData)]
        #[query_data(contiguous(mutable))]
        struct QueryDataI {}

        #[derive(QueryData)]
        #[query_data(contiguous(mutable))]
        struct QueryDataJ();

        #[derive(QueryData)]
        #[query_data(mutable, contiguous(mutable))]
        struct QueryDataK {}

        #[derive(QueryData)]
        #[query_data(mutable, contiguous(mutable))]
        struct QueryDataL();

        #[derive(QueryData)]
        #[query_data(contiguous(all))]
        struct QueryDataM {}

        #[derive(QueryData)]
        #[query_data(contiguous(all))]
        struct QueryDataN();

        #[derive(QueryData)]
        #[query_data(mutable, contiguous(all))]
        struct QueryDataO {}

        #[derive(QueryData)]
        #[query_data(mutable, contiguous(all))]
        struct QueryDataP();
    }

    mod summary_tick {
        use super::{Sparse, A, SA, SB};
        use crate::{
            change_detection::{ContiguousRef, Tick, CHECK_TICK_THRESHOLD, MAX_CHANGE_AGE},
            lifecycle::Add,
            observer::On,
            prelude::Changed,
            query::{Added, Or},
            resource::Resource,
            system::{Query, ResMut},
            world::{Ref, World},
        };

        /// Asserts that summary ticks do not hide changes across different query iteration paths.
        #[track_caller]
        fn assert_no_hidden_changes(world: &mut World, expected_changed: usize) {
            // Verify summary ticks against per-row change ticks using contiguous iteration.
            let mut query = world.query::<Ref<SB>>();
            let mut changed_rows = 0;

            for item in query.contiguous_iter(world).unwrap() {
                let (_, ticks) = ContiguousRef::split(item);
                let changed = ticks.is_changed_iter().filter(|changed| *changed).count();

                if changed > 0 {
                    assert_eq!(
                        ticks.summary_tick_may_have_changed(),
                        Some(true),
                        "summary tick hides {changed} changed row(s)"
                    );
                }

                changed_rows += changed;
            }

            assert_eq!(changed_rows, expected_changed);

            // Verify dense query iteration.
            let mut query = world.query_filtered::<(), Changed<SB>>();

            assert!(query.is_dense);
            assert_eq!(
                query.iter(world).count(),
                expected_changed,
                "dense Changed<SB> missed changes"
            );

            // Verify non-dense query iteration via the specialized fold path.
            let mut query = world.query_filtered::<Option<&Sparse>, Changed<SB>>();

            assert!(!query.is_dense);
            assert_eq!(
                query.iter(world).count(),
                expected_changed,
                "non-dense Changed<SB> fold missed changes"
            );

            // Verify non-dense query iteration via repeated next() calls.
            let mut iter = query.iter(world);
            let mut count = 0;

            while iter.next().is_some() {
                count += 1;
            }

            assert_eq!(
                count, expected_changed,
                "non-dense Changed<SB> next missed changes"
            );
        }

        /// Advances the world tick past the check threshold and runs a check.
        fn advance_and_check(world: &mut World) {
            let tick = world.change_tick.get_mut();

            *tick = tick.wrapping_add(CHECK_TICK_THRESHOLD);

            assert!(world.check_change_ticks().is_some());
        }

        /// A newly created table must detect changes even when the world tick is far from zero.
        #[test]
        fn new_table_far_from_initial_summary() {
            for start in [
                1,
                1 << 30,
                (1 << 31) - 1,
                1 << 31,
                (1 << 31) + 1,
                (1 << 31) + 1000,
                3 << 30,
                u32::MAX - 10,
            ] {
                let mut world = World::new();

                *world.change_tick.get_mut() = start;
                world.last_check_tick = Tick::new(start);
                world.last_change_tick = world.change_tick();
                world.increment_change_tick();
                world.spawn(SB(0));

                assert_no_hidden_changes(&mut world, 1);
                // `last_change_tick` is unchanged, so the spawn must still be
                // observable after the periodic check.
                advance_and_check(&mut world);
                assert_no_hidden_changes(&mut world, 1);
            }
        }

        /// A changed row moved into a newly created table while the world tick
        /// is at least half the tick range away from the initial summary tick.
        #[test]
        fn moved_row_into_new_table_far_from_initial_summary() {
            let mut world = World::new();
            // Create the source table while the world tick is small.
            let entity = world.spawn(SB(0)).id();

            *world.change_tick.get_mut() = (1 << 31) + 1000;

            assert!(world.check_change_ticks().is_some());

            world.last_change_tick = world.change_tick();
            world.increment_change_tick();
            world.get_mut::<SB>(entity).unwrap().0 = 1;
            // Moves `SB` into a new `(SA, SB)` table.
            world.entity_mut(entity).insert(SA(0));

            assert_no_hidden_changes(&mut world, 1);
            advance_and_check(&mut world);
            assert_no_hidden_changes(&mut world, 1);
        }

        /// A row whose change tick is older than half of the tick range (but
        /// still within `MAX_CHANGE_AGE`) moved into a table whose summary tick
        /// is recent must not discard the recent summary tick.
        #[test]
        fn moved_row_older_than_half_range() {
            let mut world = World::new();
            let changed = world.spawn((SA(0), SB(0))).id();
            let old = world.spawn(SB(0)).id();

            // Row ticks are now older than half the range, but not clamped.
            *world.change_tick.get_mut() = (1 << 31) + 1000;

            assert!(world.check_change_ticks().is_some());

            world.last_change_tick = world.change_tick();
            world.increment_change_tick();
            world.get_mut::<SB>(changed).unwrap().0 = 1;
            // Moves the old `SB` row into the `(SA, SB)` table.
            world.entity_mut(old).insert(SA(0));

            assert_no_hidden_changes(&mut world, 1);
            advance_and_check(&mut world);
            assert_no_hidden_changes(&mut world, 1);
        }

        /// A table that was emptied and is repopulated after the world tick
        /// has moved far from its last summary tick.
        #[test]
        fn repopulated_table_far_from_previous_summary() {
            let mut world = World::new();
            let entity = world.spawn(SB(0)).id();

            world.despawn(entity);

            let initial_tick = world.change_tick();

            // Advance the world beyond the maximum change age while performing
            // periodic change tick checks.
            while world.change_tick().relative_to(initial_tick).get() <= MAX_CHANGE_AGE {
                advance_and_check(&mut world);
            }

            world.last_change_tick = world.change_tick();
            world.increment_change_tick();
            world.spawn(SB(1));

            assert_no_hidden_changes(&mut world, 1);
            advance_and_check(&mut world);
            assert_no_hidden_changes(&mut world, 1);
        }

        /// An older change must not overwrite a newer summary tick in a shared table.
        #[test]
        fn out_of_order_updates() {
            let mut world = World::new();

            *world.change_tick.get_mut() = 10;

            let first = world.spawn((SB(0), Sparse(0))).id();
            let second = world.spawn(SB(0)).id();

            *world.change_tick.get_mut() = 30;
            world.get_mut::<SB>(first).unwrap().0 = 1;

            *world.change_tick.get_mut() = 20;
            world.get_mut::<SB>(second).unwrap().0 = 1;

            *world.change_tick.get_mut() = 40;
            world.last_change_tick = Tick::new(25);

            assert_no_hidden_changes(&mut world, 1);
        }

        /// A summary tick newer than the reader's current tick must not hide changes.
        #[test]
        fn summary_newer_than_this_run() {
            let mut world = World::new();

            *world.change_tick.get_mut() = 10;

            let first = world.spawn((SB(0), Sparse(0))).id();
            let second = world.spawn(SB(0)).id();

            *world.change_tick.get_mut() = 30;
            world.get_mut::<SB>(first).unwrap().0 = 1;

            *world.change_tick.get_mut() = 50;
            world.get_mut::<SB>(second).unwrap().0 = 1;

            *world.change_tick.get_mut() = 40;
            world.last_change_tick = Tick::new(20);

            assert_no_hidden_changes(&mut world, 1);
        }

        /// An unchanged summary component must not hide changes to another component
        /// in a non-dense `Or` filter.
        #[test]
        fn non_dense_or_filter() {
            let mut world = World::new();
            let entity = world.spawn((SB(0), A(0), Sparse(0))).id();

            world.spawn((SB(0), A(0)));
            world.clear_trackers();
            world.get_mut::<A>(entity).unwrap().0 = 1;

            let mut query =
                world.query_filtered::<Option<&Sparse>, Or<(Changed<SB>, Changed<A>)>>();

            assert!(!query.is_dense);
            assert_eq!(query.iter(&world).count(), 1);

            let mut iter = query.iter(&world);

            assert!(iter.next().is_some());
            assert!(iter.next().is_none());
        }

        /// A component added during table migration must be detected by non-dense queries.
        #[test]
        fn non_dense_added_after_migration() {
            let mut world = World::new();

            world.spawn((SB(0), A(0), Sparse(0)));

            let entity = world.spawn(A(0)).id();

            world.clear_trackers();
            world.entity_mut(entity).insert(SB(1));

            let mut query = world.query_filtered::<Option<&Sparse>, Added<SB>>();

            assert!(!query.is_dense);
            assert_eq!(query.iter(&world).count(), 1);

            let mut iter = query.iter(&world);

            assert!(iter.next().is_some());
            assert!(iter.next().is_none());

            world.clear_trackers();

            assert_eq!(query.iter(&world).count(), 0);
            assert!(query.iter(&world).next().is_none());
        }

        /// Changes must remain detectable after a long period of inactivity.
        #[test]
        fn change_after_long_idle() {
            let mut world = World::new();
            let entity = world.spawn((SB(0), Sparse(0))).id();
            let initial_tick = world.change_tick();

            // Advance the world beyond the maximum change age.
            while world.change_tick().relative_to(initial_tick).get() <= MAX_CHANGE_AGE {
                advance_and_check(&mut world);
            }

            world.clear_trackers();

            assert_no_hidden_changes(&mut world, 0);

            world.get_mut::<SB>(entity).unwrap().0 = 1;

            assert_no_hidden_changes(&mut world, 1);
        }

        /// A row initialized with the batch's change tick must not discard a newer
        /// summary tick written by an observer that ran earlier in the same batch.
        #[test]
        fn observer_during_spawn_batch() {
            #[derive(Resource, Default)]
            struct Runs(usize);

            // Each observer run advances the world tick. Only the second run,
            // which happens before the second row is initialized, changes `SB`
            // with a tick newer than the batch's change tick.
            fn observer(_: On<Add<SB>>, mut runs: ResMut<Runs>, mut query: Query<&mut SB>) {
                runs.0 += 1;

                if runs.0 == 2 {
                    query.iter_mut().for_each(|mut value| value.0 = 1);
                }
            }

            let mut world = World::new();

            world.init_resource::<Runs>();
            world.spawn((SB(0), Sparse(0)));
            world.add_observer(observer);
            world.add_observer(observer);
            world.last_change_tick = world.change_tick();
            world.spawn_batch([SB(0), SB(0)]).for_each(drop);

            // The existing row and the first spawned row were changed by the observer,
            // and the second spawned row was initialized at the observer's newer tick.
            assert_no_hidden_changes(&mut world, 3);
        }
    }
}
