//! Lightweight storage of per-mesh-instance data.

use crate::storage::{ShaderBuffer, ShaderBufferData};

use alloc::{borrow::Cow, vec::Vec};
use bevy_app::{App, Plugin, PostUpdate};
use bevy_asset::{Assets, Handle, RenderAssetUsages};
use bevy_ecs::{
    component::Component,
    entity::{EntityHashMap, EntityHashSet},
    lifecycle::RemovedComponents,
    prelude::Entity,
    query::{QueryFilter, QueryItem, ReadOnlyQueryData},
    resource::Resource,
    system::{Commands, If, Local, Query, ResMut},
};
use bevy_log::warn;
use bevy_mesh::MeshTag;
use bevy_platform::collections::AlignedVec;
use bytemuck::{AnyBitPattern, NoUninit};
use core::marker::PhantomData;
use wgpu::BufferUsages;

/// Buffer sizes are rounded up to the nearest power of this value.
///
/// The value of 1.5 was chosen to provide a good balance between performance
/// and fragmentation.
const BUFFER_ALLOCATION_GROWTH_FACTOR: f64 = 1.5;

pub struct GpuComponentArrayBufferPlugin<C>(PhantomData<C>)
where
    C: GpuComponentArrayBuffer;

/// A lightweight mechanism to expose component data that may differ between
/// mesh instances to the GPU in the form of a [`ShaderBuffer`].
pub trait GpuComponentArrayBuffer: Component + Send + Sync + 'static {
    /// The query to perform to update the component data.
    type QueryData: ReadOnlyQueryData;
    /// An optional filter to apply to the query.
    type QueryFilter: QueryFilter;
    /// The packed GPU data.
    type Out: NoUninit + AnyBitPattern;

    /// Packs the component into a form suitable for the GPU.
    ///
    /// If `None` is returned, then the component data is removed from the
    /// component array buffer entirely.
    fn extract_component(item: QueryItem<'_, '_, Self::QueryData>) -> Option<Self::Out>;

    /// Override this function to supply a custom debugging label for the
    /// buffer.
    fn label() -> Cow<'static, str> {
        Cow::Borrowed("GPU component array")
    }

    /// Override this function to provide a custom set of allowed buffer usages
    /// for the buffer.
    fn buffer_usage() -> BufferUsages {
        BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC
    }
}

/// A resource, part of the main world, that stores the [`ShaderBuffer`] for a
/// [`GpuComponentArrayBuffer`] and maintains the mapping between entities and
/// entries within it.
#[derive(Resource)]
pub struct GpuComponentArray<C>
where
    C: GpuComponentArrayBuffer,
{
    pub buffer: Handle<ShaderBuffer>,
    entity_to_tag: EntityHashMap<u32>,
    tag_to_entity: Vec<Entity>,
    phantom: PhantomData<C>,
}

/// What happened when removing an entity from a [`GpuComponentArray`].
#[derive(Debug, PartialEq, Eq)]
enum RemoveOutcome {
    /// The entity wasn't present in the array.
    Absent,
    /// The entity was the last entry, so no entry had to be moved.
    RemovedLast,
    /// The displaced entity and its new tag.
    Displaced(Entity, u32),
}

impl<C> Plugin for GpuComponentArrayBufferPlugin<C>
where
    C: GpuComponentArrayBuffer,
{
    fn build(&self, app: &mut App) {
        // Automatically insert a `GpuComponentArray` resource, for convenience'
        // sake.
        let mut shader_buffer_assets = app.world_mut().resource_mut::<Assets<ShaderBuffer>>();
        let gpu_component_array = GpuComponentArray::<C>::new(&mut shader_buffer_assets);

        app.insert_resource(gpu_component_array)
            .add_systems(PostUpdate, update_components::<C>);
    }
}

impl<C> Default for GpuComponentArrayBufferPlugin<C>
where
    C: GpuComponentArrayBuffer,
{
    fn default() -> Self {
        Self(PhantomData::<C>)
    }
}

impl<C> GpuComponentArray<C>
where
    C: GpuComponentArrayBuffer,
{
    /// Creates a new [`GpuComponentArray`] and the [`ShaderBuffer`] it writes
    /// into.
    pub fn new(shader_buffer_assets: &mut Assets<ShaderBuffer>) -> Self {
        let data = AlignedVec::from(bytemuck::zeroed_vec::<C::Out>(1));
        let buffer_size = data.len() as u64;
        let buffer = shader_buffer_assets.add(ShaderBuffer {
            data: ShaderBufferData::Initialized { data, buffer_size },
            label: C::label(),
            buffer_usage: C::buffer_usage(),
            asset_usage: RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
            copy_on_resize: true,
        });

        GpuComponentArray {
            buffer,
            entity_to_tag: EntityHashMap::default(),
            tag_to_entity: vec![],
            phantom: PhantomData,
        }
    }
}

/// A main-world system that runs the [`GpuComponentArrayBuffer`] query,
/// extracts the components, and writes them into the associated
/// [`ShaderBuffer`].
fn update_components<C>(
    mut commands: Commands,
    query: Query<(Entity, Option<&MeshTag>, C::QueryData), C::QueryFilter>,
    mut component_array: If<ResMut<GpuComponentArray<C>>>,
    mut shader_buffers: ResMut<Assets<ShaderBuffer>>,
    mut removed_components: RemovedComponents<C>,
    mut processed_entities: Local<EntityHashSet>,
    mut entities_to_remove: Local<Vec<Entity>>,
    mut retagged_entities: Local<EntityHashSet>,
) where
    C: GpuComponentArrayBuffer,
{
    let Some(mut buffer) = shader_buffers.get_mut(&mut component_array.buffer) else {
        return;
    };

    processed_entities.clear();
    entities_to_remove.clear();
    retagged_entities.clear();

    for (entity, maybe_tag, item) in &query {
        match C::extract_component(item) {
            None => entities_to_remove.push(entity),

            Some(data) => {
                if let Some(tag) = maybe_tag
                    && tag.type_is::<GpuComponentArray<C>>()
                {
                    component_array.set(&mut buffer, tag.value, data);
                } else {
                    // We're about to write a new mesh tag, so in debug mode
                    // make sure the application hasn't put some other mesh tag
                    // there.
                    // This is a best-effort check and isn't foolproof but
                    // should catch some accidental misuse.
                    if let Some(tag) = maybe_tag
                        && !tag.type_is::<GpuComponentArray<C>>()
                    {
                        warn!(
                            "The entity {:?} has an existing `MeshTag`. \
                             `GpuComponentArrayBuffer` has overwritten it.",
                            entity
                        );
                    }

                    // Give the object a new mesh tag. In debug mode, tag it
                    // with our type so that we can catch conflicts (e.g.
                    // multiple `GpuComponentArrayBuffer` components on the same
                    // mesh, which isn't presently supported).
                    let tag = component_array.len();
                    component_array.push(&mut buffer, entity, data);
                    commands
                        .entity(entity)
                        .try_insert(MeshTag::with_type::<GpuComponentArray<C>>(tag as u32));
                }
            }
        }

        processed_entities.insert(entity);
    }

    // Only remove from the component array if we didn't pick up the entity
    // above.
    // It's possible that the component was removed and then re-added in the
    // same frame.
    let removed_from_events = removed_components.read();
    let removal_targets = entities_to_remove
        .iter()
        .copied()
        .chain(removed_from_events.filter(|entity| !processed_entities.contains(entity)));

    for entity in removal_targets {
        let outcome = component_array.remove(&mut buffer, entity);
        if let RemoveOutcome::Absent = outcome {
            continue;
        }
        if let RemoveOutcome::Displaced(displaced_entity, _) = outcome {
            retagged_entities.insert(displaced_entity);
        }
        commands.entity(entity).try_remove::<MeshTag>();
    }

    // Issue tag updates only once all removals have happened, so we never
    // update an entity that was removed (or despawned) later in this run.
    for &entity in retagged_entities.iter() {
        if let Some(&tag) = component_array.entity_to_tag.get(&entity) {
            commands
                .entity(entity)
                .try_insert(MeshTag::with_type::<GpuComponentArray<C>>(tag));
        }
    }
}

impl<C> GpuComponentArray<C>
where
    C: GpuComponentArrayBuffer,
{
    /// Returns the number of items that this [`GpuComponentArray`] is managing.
    fn len(&self) -> usize {
        self.tag_to_entity.len()
    }

    /// Returns true if this [`GpuComponentArray`] is managing no items or false
    /// if it's managing at least one item.
    fn is_empty(&self) -> bool {
        self.tag_to_entity.is_empty()
    }

    /// Adds the `data` corresponding to the given entity to the end of the
    /// given shader buffer.
    ///
    /// Data for the given entity must not already be present in the buffer.
    fn push(&mut self, buffer: &mut ShaderBuffer, entity: Entity, data: C::Out) {
        let ShaderBufferData::Initialized {
            data: ref mut data_buffer,
            ref mut buffer_size,
        } = buffer.data
        else {
            panic!(
                "Shader buffers created for use in a `GpuComponentArrayBuffer` must have been \
                created with `ShaderBufferData::Initialized`"
            );
        };
        if self.is_empty() {
            data_buffer.clear();
        }

        let tag = self.tag_to_entity.len() as u32;

        let needed_buffer_len = tag as usize + 1;
        let current_buffer_len = data_buffer.len() / size_of::<C::Out>();
        if needed_buffer_len > current_buffer_len {
            let next_buffer_len = round_buffer_size_up(needed_buffer_len);
            data_buffer.resize(next_buffer_len * size_of::<C::Out>(), 0);
            *buffer_size = data_buffer.len() as u64;
        }
        data_buffer.cast_slice_mut()[tag as usize] = data;

        let prev_tag = self.entity_to_tag.insert(entity, tag);
        self.tag_to_entity.push(entity);

        debug_assert!(prev_tag.is_none());
    }

    fn get<'a>(&'_ self, buffer: &'a ShaderBuffer, tag: u32) -> &'a C::Out {
        let Some(data_buffer) = buffer.cast_slice() else {
            panic!(
                "Shader buffers created for use in a `GpuComponentArrayBuffer` must have been \
                created with `ShaderBufferData::Initialized`"
            );
        };
        &data_buffer[tag as usize]
    }

    fn set(&mut self, buffer: &mut ShaderBuffer, tag: u32, data: C::Out) {
        let Some(data_buffer) = buffer.cast_slice_mut() else {
            panic!(
                "Shader buffers created for use in a `GpuComponentArrayBuffer` must have been \
                created with `ShaderBufferData::Initialized`"
            );
        };
        data_buffer[tag as usize] = data;
    }

    /// Removes the data corresponding to the given entity from the component
    /// array.
    ///
    /// This method swaps in data if needed to fill the gap and reports the
    /// entity and corresponding data that was swapped in if any.
    ///
    /// If no data was present for this entity, this method does nothing and
    /// returns [`RemoveOutcome::Absent`].
    fn remove(&mut self, buffer: &mut ShaderBuffer, entity_to_remove: Entity) -> RemoveOutcome {
        let Some(tag_to_remove) = self.entity_to_tag.remove(&entity_to_remove) else {
            return RemoveOutcome::Absent;
        };

        let removed_entity = self.tag_to_entity.swap_remove(tag_to_remove as usize);
        debug_assert_eq!(entity_to_remove, removed_entity);

        if tag_to_remove as usize == self.tag_to_entity.len() {
            return RemoveOutcome::RemovedLast;
        }

        let displaced_entity = self.tag_to_entity[tag_to_remove as usize];
        let displaced_data = *self.get(buffer, self.tag_to_entity.len() as u32);
        *self.entity_to_tag.get_mut(&displaced_entity).unwrap() = tag_to_remove;
        self.set(buffer, tag_to_remove, displaced_data);
        RemoveOutcome::Displaced(displaced_entity, tag_to_remove)
    }
}

/// Rounds the buffer size up to a round size in order to amortize reallocation
/// when the buffer repeatedly grows.
///
/// The nearest power of [`BUFFER_ALLOCATION_GROWTH_FACTOR`], which need not be
/// an integer, is chosen.
fn round_buffer_size_up(original_size: usize) -> usize {
    if original_size <= 1 {
        return 1;
    }

    // Round up to the nearest power of `BUFFER_ALLOCATION_GROWTH_FACTOR`.
    let exponent = (original_size as f64).ln() / BUFFER_ALLOCATION_GROWTH_FACTOR.ln();
    BUFFER_ALLOCATION_GROWTH_FACTOR.powi(exponent.ceil() as i32) as usize
}
#[cfg(test)]
mod tests {
    use std::marker::PhantomData;

    use bevy_app::{App, TaskPoolPlugin};
    use bevy_asset::{AssetApp, AssetPlugin, Assets, Handle, RenderAssetUsages};
    use bevy_ecs::{
        component::Component,
        entity::{Entity, EntityHashMap, EntityIndex},
        query::QueryItem,
        system::lifetimeless::Read,
    };
    use bevy_mesh::MeshTag;
    use bytemuck::{Pod, Zeroable};
    use encase::ShaderType;
    use nonmax::NonMaxU32;

    use crate::storage::ShaderBuffer;

    use super::{
        GpuComponentArray, GpuComponentArrayBuffer, GpuComponentArrayBufferPlugin, RemoveOutcome,
    };

    /// A mock CPU-side component that we pretend to extract to the GPU.
    #[derive(Component)]
    struct MockComponent;

    /// The mock GPU-side version of [`MockComponent`].
    #[derive(Clone, Copy, Default, PartialEq, Pod, Zeroable, ShaderType, Debug)]
    #[repr(C)]
    struct MockComponentData {
        a: u32,
        b: u32,
    }

    impl MockComponentData {
        fn new(a: u32, b: u32) -> Self {
            Self { a, b }
        }
    }

    impl GpuComponentArrayBuffer for MockComponent {
        type QueryData = ();
        type QueryFilter = ();
        type Out = MockComponentData;

        fn extract_component(_: QueryItem<'_, '_, Self::QueryData>) -> Option<Self::Out> {
            None
        }
    }

    /// Shared data that we use to perform our unit tests.
    struct TestData {
        /// The component array that the [`MockComponent`]s will be packed into.
        gpu_component_array: GpuComponentArray<MockComponent>,
        /// The GPU buffer that [`Self::gpu_component_array`] writes into.
        buffer: ShaderBuffer,

        entity_a: Entity,
        entity_b: Entity,
        entity_c: Entity,

        entity_data_a: MockComponentData,
        entity_data_b: MockComponentData,
        entity_data_c: MockComponentData,
    }

    impl TestData {
        fn new() -> TestData {
            TestData {
                gpu_component_array: GpuComponentArray::<MockComponent> {
                    buffer: Handle::default(),
                    entity_to_tag: EntityHashMap::default(),
                    tag_to_entity: vec![],
                    phantom: PhantomData,
                },
                buffer: ShaderBuffer::new::<MockComponentData>(vec![], RenderAssetUsages::all()),

                // Create some entities.
                entity_a: Entity::from_index(EntityIndex::new(NonMaxU32::new(1).unwrap())),
                entity_b: Entity::from_index(EntityIndex::new(NonMaxU32::new(2).unwrap())),
                entity_c: Entity::from_index(EntityIndex::new(NonMaxU32::new(3).unwrap())),

                // Create some data to go with the entities.
                entity_data_a: MockComponentData::new(11, 111),
                entity_data_b: MockComponentData::new(22, 222),
                entity_data_c: MockComponentData::new(33, 333),
            }
        }

        /// Verifies that the GPU component array contains the given expected
        /// data, in that order.
        fn check(&self, expected_data: &[(Entity, MockComponentData)]) {
            assert_eq!(
                self.gpu_component_array.entity_to_tag.len(),
                expected_data.len()
            );
            assert_eq!(
                self.gpu_component_array.tag_to_entity.len(),
                expected_data.len()
            );
            assert!(
                self.buffer.buffer_size()
                    >= (expected_data.len() * size_of::<MockComponentData>()) as u64
            );

            for (tag, (entity, data)) in expected_data.iter().enumerate() {
                assert_eq!(
                    self.gpu_component_array.entity_to_tag.get(entity),
                    Some(&(tag as u32))
                );
                assert_eq!(
                    self.gpu_component_array.tag_to_entity.get(tag),
                    Some(entity)
                );
                assert_eq!(self.gpu_component_array.get(&self.buffer, tag as u32), data);
            }
        }
    }

    /// Checks that an empty GPU component array is correct.
    #[test]
    fn empty_gpu_component_array() {
        let test_data = TestData::new();
        test_data.check(&[]);
    }

    /// Check that a GPU component array is correct after pushing data for some
    /// components onto it.
    #[test]
    fn push_onto_gpu_component_array() {
        let mut test_data = TestData::new();
        test_data.gpu_component_array.push(
            &mut test_data.buffer,
            test_data.entity_a,
            test_data.entity_data_a,
        );
        test_data.check(&[(test_data.entity_a, test_data.entity_data_a)]);
        test_data.gpu_component_array.push(
            &mut test_data.buffer,
            test_data.entity_b,
            test_data.entity_data_b,
        );
        test_data.check(&[
            (test_data.entity_a, test_data.entity_data_a),
            (test_data.entity_b, test_data.entity_data_b),
        ]);
        test_data.gpu_component_array.push(
            &mut test_data.buffer,
            test_data.entity_c,
            test_data.entity_data_c,
        );
        test_data.check(&[
            (test_data.entity_a, test_data.entity_data_a),
            (test_data.entity_b, test_data.entity_data_b),
            (test_data.entity_c, test_data.entity_data_c),
        ]);
    }

    // Check that a GPU component array is correct after pushing data for some
    // components onto it, then mutating one of those components.
    #[test]
    fn set_element_in_gpu_component_array() {
        let mut test_data = TestData::new();
        test_data.gpu_component_array.push(
            &mut test_data.buffer,
            test_data.entity_a,
            test_data.entity_data_a,
        );
        test_data.gpu_component_array.push(
            &mut test_data.buffer,
            test_data.entity_b,
            test_data.entity_data_b,
        );
        test_data.gpu_component_array.push(
            &mut test_data.buffer,
            test_data.entity_c,
            test_data.entity_data_c,
        );

        let entity_data_b_alt = MockComponentData::new(2222, 22222);

        test_data
            .gpu_component_array
            .set(&mut test_data.buffer, 1, entity_data_b_alt);
        test_data.check(&[
            (test_data.entity_a, test_data.entity_data_a),
            (test_data.entity_b, entity_data_b_alt),
            (test_data.entity_c, test_data.entity_data_c),
        ]);
    }

    // Check that a GPU component array is correct after pushing data for some
    // components onto it, then removing the final component.
    #[test]
    fn remove_element_from_end_of_gpu_component_array() {
        let mut test_data = TestData::new();
        test_data.gpu_component_array.push(
            &mut test_data.buffer,
            test_data.entity_a,
            test_data.entity_data_a,
        );
        test_data.gpu_component_array.push(
            &mut test_data.buffer,
            test_data.entity_b,
            test_data.entity_data_b,
        );
        test_data.gpu_component_array.push(
            &mut test_data.buffer,
            test_data.entity_c,
            test_data.entity_data_c,
        );

        let outcome = test_data
            .gpu_component_array
            .remove(&mut test_data.buffer, test_data.entity_c);
        assert_eq!(outcome, RemoveOutcome::RemovedLast);

        test_data.check(&[
            (test_data.entity_a, test_data.entity_data_a),
            (test_data.entity_b, test_data.entity_data_b),
        ]);
    }

    // Check that a GPU component array is correct after pushing data for some
    // components onto it, then removing the first component.
    #[test]
    fn remove_element_from_start_of_gpu_component_array() {
        let mut test_data = TestData::new();
        test_data.gpu_component_array.push(
            &mut test_data.buffer,
            test_data.entity_a,
            test_data.entity_data_a,
        );
        test_data.gpu_component_array.push(
            &mut test_data.buffer,
            test_data.entity_b,
            test_data.entity_data_b,
        );
        test_data.gpu_component_array.push(
            &mut test_data.buffer,
            test_data.entity_c,
            test_data.entity_data_c,
        );

        let outcome = test_data
            .gpu_component_array
            .remove(&mut test_data.buffer, test_data.entity_a);
        assert_eq!(outcome, RemoveOutcome::Displaced(test_data.entity_c, 0));

        test_data.check(&[
            (test_data.entity_c, test_data.entity_data_c),
            (test_data.entity_b, test_data.entity_data_b),
        ]);
    }

    #[derive(Component)]
    struct TestComponent(u32);

    #[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
    #[repr(C)]
    struct TestComponentData(u32);

    impl GpuComponentArrayBuffer for TestComponent {
        type QueryData = Read<TestComponent>;
        type QueryFilter = bevy_ecs::query::Changed<TestComponent>;
        type Out = TestComponentData;

        fn extract_component(item: QueryItem<'_, '_, Self::QueryData>) -> Option<Self::Out> {
            (item.0 != u32::MAX).then_some(TestComponentData(item.0))
        }
    }

    fn test_app() -> App {
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .init_asset::<ShaderBuffer>()
            .add_plugins(GpuComponentArrayBufferPlugin::<TestComponent>::default());
        app
    }

    fn check_test_app(app: &App, expected: &[(Entity, TestComponentData)]) {
        let array = app.world().resource::<GpuComponentArray<TestComponent>>();
        let buffers = app.world().resource::<Assets<ShaderBuffer>>();
        let buffer = buffers.get(&array.buffer).unwrap();
        assert_eq!(array.entity_to_tag.len(), expected.len());
        assert_eq!(array.tag_to_entity.len(), expected.len());
        for (tag, (entity, data)) in expected.iter().enumerate() {
            assert_eq!(array.entity_to_tag.get(entity), Some(&(tag as u32)));
            assert_eq!(array.tag_to_entity.get(tag), Some(entity));
            assert_eq!(array.get(buffer, tag as u32), data);
            let mesh_tag = app
                .world()
                .get::<MeshTag>(*entity)
                .expect("entity should have a mesh tag");
            assert_eq!(mesh_tag.value, tag as u32);
        }
    }

    fn mesh_tag(app: &App, entity: Entity) -> Option<u32> {
        app.world().get::<MeshTag>(entity).map(|tag| tag.value)
    }

    #[test]
    fn two_instances_leaving_in_one_frame() {
        let mut app = test_app();
        let entities: Vec<Entity> = (0..3)
            .map(|i| app.world_mut().spawn(TestComponent(i)).id())
            .collect();
        app.update();
        check_test_app(
            &app,
            &[
                (entities[0], TestComponentData(0)),
                (entities[1], TestComponentData(1)),
                (entities[2], TestComponentData(2)),
            ],
        );

        app.world_mut().despawn(entities[0]);
        app.world_mut().despawn(entities[2]);
        app.update();

        check_test_app(&app, &[(entities[1], TestComponentData(1))]);
    }

    #[test]
    fn instance_coming_and_going_in_one_frame() {
        let mut app = test_app();
        let temporary = app.world_mut().spawn(TestComponent(0)).id();
        app.world_mut()
            .entity_mut(temporary)
            .remove::<TestComponent>();
        app.update();
        check_test_app(&app, &[]);
        assert_eq!(mesh_tag(&app, temporary), None);

        let kept = app.world_mut().spawn(TestComponent(1)).id();
        app.update();

        let temporary = app.world_mut().spawn(TestComponent(2)).id();
        app.world_mut()
            .entity_mut(temporary)
            .remove::<TestComponent>();
        app.update();
        check_test_app(&app, &[(kept, TestComponentData(1))]);
        assert_eq!(mesh_tag(&app, temporary), None);
    }

    #[test]
    fn two_live_components_removed_in_one_frame() {
        let mut app = test_app();
        let entities: Vec<Entity> = (0..3)
            .map(|i| app.world_mut().spawn(TestComponent(i)).id())
            .collect();
        app.update();

        app.world_mut()
            .entity_mut(entities[0])
            .remove::<TestComponent>();
        app.world_mut()
            .entity_mut(entities[2])
            .remove::<TestComponent>();
        app.update();

        check_test_app(&app, &[(entities[1], TestComponentData(1))]);
        assert_eq!(mesh_tag(&app, entities[0]), None);
        assert_eq!(mesh_tag(&app, entities[2]), None);
        assert_eq!(mesh_tag(&app, entities[1]), Some(0));
    }

    #[test]
    fn component_changed_and_removed_in_one_frame() {
        let mut app = test_app();
        let entity_a = app.world_mut().spawn(TestComponent(1)).id();
        let entity_b = app.world_mut().spawn(TestComponent(2)).id();
        app.update();

        app.world_mut()
            .entity_mut(entity_a)
            .get_mut::<TestComponent>()
            .unwrap()
            .0 = 10;
        app.world_mut()
            .entity_mut(entity_a)
            .remove::<TestComponent>();
        app.update();

        check_test_app(&app, &[(entity_b, TestComponentData(2))]);
        assert_eq!(mesh_tag(&app, entity_a), None);
    }

    #[test]
    fn extract_component_none_removes_instance() {
        let mut app = test_app();
        let entity_a = app.world_mut().spawn(TestComponent(1)).id();
        let entity_b = app.world_mut().spawn(TestComponent(2)).id();
        let entity_c = app.world_mut().spawn(TestComponent(3)).id();
        app.update();

        app.world_mut()
            .entity_mut(entity_a)
            .get_mut::<TestComponent>()
            .unwrap()
            .0 = u32::MAX;
        app.world_mut()
            .entity_mut(entity_c)
            .get_mut::<TestComponent>()
            .unwrap()
            .0 = 33;
        app.update();

        check_test_app(
            &app,
            &[
                (entity_c, TestComponentData(33)),
                (entity_b, TestComponentData(2)),
            ],
        );
        assert_eq!(mesh_tag(&app, entity_a), None);
    }
}
