mod commands;
mod despawn;
mod despawn_all_idle;
mod despawn_recursive;
mod entity_allocator;
mod entity_fetch;
mod entity_hash;
mod spawn;
mod world_get;

use commands::*;
use criterion::criterion_group;
use despawn::*;
use despawn_all_idle::*;
use despawn_recursive::*;
use entity_allocator::*;
use entity_fetch::*;
use entity_hash::*;
use spawn::*;
use world_get::*;

criterion_group!(
    benches,
    empty_commands,
    spawn_commands,
    despawn_commands,
    nonempty_spawn_commands,
    insert_commands,
    fake_commands,
    zero_sized_commands,
    medium_sized_commands,
    large_sized_commands,
    world_entity,
    world_get,
    world_query_get,
    world_query_iter,
    world_query_for_each,
    world_spawn,
    world_spawn_batch,
    world_despawn,
    despawn_all_idle,
    world_despawn_recursive,
    query_get,
    query_get_many::<2>,
    query_get_many::<5>,
    query_get_many::<10>,
    query_get_components_mut_2,
    query_get_components_mut_5,
    query_get_components_mut_10,
    query_get_components_mut_32,
    entity_set_build_and_lookup,
    entity_set_contiguous,
    entity_allocator_benches,
    get_entity_mut_slice
);
