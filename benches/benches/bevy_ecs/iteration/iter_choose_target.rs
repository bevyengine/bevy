use bevy_ecs::prelude::*;
use rand::seq::IteratorRandom;

#[derive(Component, Copy, Clone)]
struct Target;

#[derive(Component, Copy, Clone)]
struct Flying;

#[derive(Component, Copy, Clone)]
struct Armored;

pub struct Benchmark(World, QueryState<Entity, With<Target>>);

impl Benchmark {
    pub fn new() -> Self {
        let mut world = World::new();
        world.spawn_batch(core::iter::repeat_n(Target, 8_000));
        world.spawn_batch(core::iter::repeat_n((Target, Flying), 1_000));
        world.spawn_batch(core::iter::repeat_n((Target, Armored), 1_000));

        let query = world.query_filtered::<Entity, With<Target>>();
        Self(world, query)
    }

    #[inline(never)]
    pub fn run(&mut self) -> Option<Entity> {
        self.1.iter(&self.0).choose(&mut rand::rng())
    }
}
