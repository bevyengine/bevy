//! This module contains the systems that update the stored UI nodes stack

use crate::{GhostNode, GlobalZIndex, UiLayer, ZIndex};
use bevy_ecs::{
    entity::{EntityHashMap, EntityHashSet},
    prelude::*,
};
use bevy_platform::collections::HashMap;
use bevy_reflect::std_traits::ReflectDefault;
use bevy_reflect::Reflect;
use core::ops::Range;

/// The order of the node in the UI layout.
/// Nodes with a higher stack index are drawn on top of and receive interactions before nodes with lower stack indices.
///
/// Automatically calculated in [`UiSystems::Stack`](`super::UiSystems::Stack`).
///
/// Nodes that aren't part of the layout, such as [`GhostNode`]s, are given [`ComputedStackIndex::ABSENT`].
#[derive(Debug, Clone, Copy, Component, PartialEq, Eq, Reflect)]
#[reflect(Component, Default, Debug, PartialEq, Clone)]
pub struct ComputedStackIndex(u32);

impl ComputedStackIndex {
    /// Sentinel value used to represent nodes that aren't part of the layout, which shouldn't be drawn or interacted with.
    pub const ABSENT: Self = Self(u32::MAX);

    /// The node's stack index, or `None` if the node isn't part of the layout.
    pub fn get(&self) -> Option<u32> {
        (*self != Self::ABSENT).then_some(self.0)
    }
}

impl Default for ComputedStackIndex {
    fn default() -> Self {
        Self::ABSENT
    }
}

/// The current UI stack, which contains all UI nodes ordered by their depth (back-to-front).
///
/// The first node yielded by [`UiStack::iter`] is the furthest node from the camera and is the first one to get rendered
/// while the last node is the first node to receive interactions.
#[derive(Debug, Resource, Default, Reflect)]
#[reflect(Resource, Default)]
pub struct UiStack {
    /// Partition of the `uinodes` list into disjoint slices of nodes that all share the same camera target.
    partition: Vec<Range<usize>>,
    /// List of UI nodes ordered from back-to-front
    uinodes: Vec<Entity>,
}

impl UiStack {
    /// Iterates over all the UI nodes in the stack, back-to-front.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = Entity> + '_ {
        self.uinodes.iter().copied()
    }

    /// Iterates over the partitions of the stack, back-to-front.
    /// Each partition is a list of UI nodes ordered back-to-front that all share the same camera target.
    pub fn partitions(&self) -> impl DoubleEndedIterator<Item = &[Entity]> + '_ {
        self.partition
            .iter()
            .map(|range| &self.uinodes[range.clone()])
    }

    /// The number of UI nodes in the stack.
    pub fn len(&self) -> usize {
        self.uinodes.len()
    }

    /// Returns `true` if the stack has no UI nodes.
    pub fn is_empty(&self) -> bool {
        self.uinodes.is_empty()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct StackRoot {
    layer: i32,
    global_z: i32,
    local_z: i32,
    new_or_changed: bool,
    previous_index: usize,
    partition: Option<Entity>,
    lift_pos: u32,
    depth: u32,
}

/// Generates the render stack for UI nodes.
pub fn ui_stack_system(
    mut local_cache: Local<
        Vec<(
            Entity,
            i32,
            Option<&'static Children>,
            bool,
            Option<i32>,
            Option<i32>,
        )>,
    >,
    mut stack_roots: Local<Vec<((Entity, Option<i32>), StackRoot, Range<usize>)>>,
    mut stack_lists: Local<Vec<(StackRoot, Range<usize>)>>,
    mut nodes: Local<Vec<Entity>>,
    mut stack_root_order: Local<HashMap<(Entity, Option<i32>), usize>>,
    mut removed_zindices: Local<EntityHashSet>,
    mut removed_global_zindices: Local<EntityHashSet>,
    mut changed_zindices: Local<Vec<i32>>,
    mut zindex_removals: RemovedComponents<ZIndex>,
    mut global_zindex_removals: RemovedComponents<GlobalZIndex>,
    mut ui_stack: ResMut<UiStack>,
    ui_root_nodes: Query<Entity, (With<ComputedStackIndex>, Without<ChildOf>)>,
    ui_children: Query<
        (
            Option<&Children>,
            Has<GhostNode>,
            Option<Ref<GlobalZIndex>>,
            Option<Ref<ZIndex>>,
            Option<Ref<ChildOf>>,
        ),
        With<ComputedStackIndex>,
    >,
    (mut layers, mut layered_roots, ui_layers, parents): (
        Local<EntityHashMap<i32>>,
        Local<EntityHashSet>,
        Query<(Entity, &UiLayer), With<ComputedStackIndex>>,
        Query<&ChildOf>,
    ),
    mut update_query: Query<&mut ComputedStackIndex, Without<GhostNode>>,
    mut ghost_query: Query<&mut ComputedStackIndex, With<GhostNode>>,
) {
    let mut child_buffer = core::mem::take(&mut *local_cache)
        .into_iter()
        .map(|_| unreachable!())
        .collect();

    removed_zindices.clear();
    removed_zindices.extend(zindex_removals.read());
    removed_global_zindices.clear();
    removed_global_zindices.extend(global_zindex_removals.read());
    layers.clear();
    layered_roots.clear();
    for (entity, layer) in &ui_layers {
        layers.insert(entity, layer.0);
        if parents.contains(entity) {
            layered_roots.insert(parents.root_ancestor(entity));
        }
    }

    for root_entity in ui_root_nodes.iter() {
        let Ok((children, is_ghost, global_zindex, zindex, _)) = ui_children.get(root_entity)
        else {
            continue;
        };
        let layered = layered_roots.contains(&root_entity);
        let mut stack_root = StackRoot {
            layer: layers.get(&root_entity).copied().unwrap_or(0),
            global_z: global_zindex.as_ref().map_or(0, |z| z.0),
            local_z: zindex.as_ref().map_or(0, |z| z.0),
            new_or_changed: false,
            previous_index: 0,
            partition: None,
            lift_pos: 0,
            depth: 0,
        };
        let lists_start = stack_lists.len();
        if !is_ghost {
            stack_root.partition = Some(root_entity);
            stack_lists.push((stack_root, nodes.len()..nodes.len() + 1));
            nodes.push(root_entity);
        }
        let mut changed = global_zindex.as_ref().is_some_and(Ref::is_changed)
            || zindex.as_ref().is_some_and(Ref::is_changed)
            || removed_zindices.contains(&root_entity)
            || removed_global_zindices.contains(&root_entity);
        changed_zindices.clear();
        if let Some(children) = children {
            let update_children = if layered {
                update_uistack_recursive::<true>
            } else {
                update_uistack_recursive::<false>
            };
            changed |= update_children(
                &mut child_buffer,
                children,
                Some(stack_root),
                None,
                is_ghost,
                is_ghost && global_zindex.is_none() && zindex.is_none(),
                &ui_children,
                &layers,
                &mut stack_lists,
                &mut nodes,
                &removed_zindices,
                &removed_global_zindices,
                &mut changed_zindices,
            );
        }
        changed_zindices.sort_unstable();
        let mut start = lists_start;
        while start < stack_lists.len() {
            let local_z = stack_lists[start].0.local_z;
            let end = start
                + stack_lists[start..]
                    .iter()
                    .take_while(|(root, _)| root.local_z == local_z)
                    .count();
            stack_root.local_z = local_z;
            let order_key = (
                root_entity,
                (is_ghost && global_zindex.is_none() && zindex.is_none()).then_some(local_z),
            );
            stack_root.previous_index = stack_root_order
                .get(&order_key)
                .copied()
                .unwrap_or(usize::MAX);
            stack_root.new_or_changed = changed
                || changed_zindices.binary_search(&local_z).is_ok()
                || stack_root.previous_index == usize::MAX;
            stack_roots.push((order_key, stack_root, start..end));
            start = end;
        }
    }

    stack_roots.sort_unstable_by_key(|(_, root, _)| {
        (root.local_z, root.new_or_changed, root.previous_index)
    });

    stack_root_order.clear();
    for (index, (order_key, _, lists)) in stack_roots.drain(..).enumerate() {
        stack_root_order.insert(order_key, index);
        for (root, _) in &mut stack_lists[lists] {
            root.previous_index = index;
        }
    }
    stack_lists.sort_unstable_by_key(|(root, range)| {
        (
            root.layer,
            root.global_z,
            root.local_z,
            root.previous_index,
            root.lift_pos,
            root.depth,
            range.start,
        )
    });

    ui_stack.partition.clear();
    ui_stack.uinodes.clear();
    for (_, range) in stack_lists.drain(..) {
        let start = ui_stack.uinodes.len();
        ui_stack.uinodes.extend_from_slice(&nodes[range]);
        let end = ui_stack.uinodes.len();
        ui_stack.partition.push(start..end);
    }
    nodes.clear();

    for (i, entity) in ui_stack.iter().enumerate() {
        if let Ok(mut stack_index) = update_query.get_mut(entity) {
            stack_index.set_if_neq(ComputedStackIndex(i as u32));
        }
    }
    for mut stack_index in ghost_query.iter_mut() {
        stack_index.set_if_neq(ComputedStackIndex::ABSENT);
    }

    child_buffer.clear();
    *local_cache = child_buffer.into_iter().map(|_| unreachable!()).collect();
}

fn update_uistack_recursive<'a, const LAYERS: bool>(
    child_buffer: &mut Vec<(
        Entity,
        i32,
        Option<&'a Children>,
        bool,
        Option<i32>,
        Option<i32>,
    )>,
    children: &'a Children,
    stack_root: Option<StackRoot>,
    ghost_layer: Option<i32>,
    children_are_roots: bool,
    use_child_zindex: bool,
    ui_children: &'a Query<
        (
            Option<&Children>,
            Has<GhostNode>,
            Option<Ref<GlobalZIndex>>,
            Option<Ref<ZIndex>>,
            Option<Ref<ChildOf>>,
        ),
        With<ComputedStackIndex>,
    >,
    layers: &EntityHashMap<i32>,
    stack_lists: &mut Vec<(StackRoot, Range<usize>)>,
    nodes: &mut Vec<Entity>,
    removed_zindices: &EntityHashSet,
    removed_global_zindices: &EntityHashSet,
    changed_zindices: &mut Vec<i32>,
) -> bool {
    let mut changed = false;
    let start = child_buffer.len();
    for &child_entity in children {
        let Ok((children, is_ghost, global_zindex, zindex, child_of)) =
            ui_children.get(child_entity)
        else {
            continue;
        };
        let child_layer = if LAYERS {
            layers.get(&child_entity).copied().or(ghost_layer)
        } else {
            None
        };
        let child_changed = global_zindex.as_ref().is_some_and(Ref::is_changed)
            || removed_global_zindices.contains(&child_entity)
            || (children_are_roots
                && (zindex.as_ref().is_some_and(Ref::is_changed)
                    || removed_zindices.contains(&child_entity)
                    || child_of.as_ref().is_some_and(Ref::is_changed)));
        if is_ghost && global_zindex.is_none() && zindex.is_none() {
            changed |= child_changed;
            if let Some(children) = children {
                changed |= update_uistack_recursive::<LAYERS>(
                    child_buffer,
                    children,
                    None,
                    child_layer,
                    children_are_roots,
                    use_child_zindex,
                    ui_children,
                    layers,
                    stack_lists,
                    nodes,
                    removed_zindices,
                    removed_global_zindices,
                    changed_zindices,
                );
            }
        } else {
            if child_changed && use_child_zindex {
                changed_zindices.push(zindex.as_ref().map_or(0, |z| z.0));
            } else {
                changed |= child_changed;
            }
            child_buffer.push((
                child_entity,
                zindex.as_ref().map_or(0, |z| z.0),
                children,
                is_ghost,
                global_zindex.as_ref().map(|z| z.0),
                child_layer,
            ));
        }
    }
    let Some(stack_root) = stack_root else {
        return changed;
    };
    let end = child_buffer.len();

    child_buffer[start..end].sort_by_key(|child| child.1);

    for index in start..end {
        let (child_entity, zindex, maybe_children, is_ghost, global_zindex, layer) =
            child_buffer[index];
        let mut child_root = stack_root;
        if use_child_zindex {
            child_root.local_z = zindex;
        }
        if LAYERS
            && let Some(layer) = layer
            && (layer != child_root.layer || child_root.global_z != 0)
        {
            child_root.layer = layer;
            child_root.global_z = 0;
            child_root.partition = None;
            child_root.lift_pos = 0;
            child_root.depth = 0;
        }
        if let Some(global_zindex) = global_zindex {
            child_root.global_z = global_zindex;
            child_root.partition = None;
            if !children_are_roots {
                child_root.lift_pos = nodes.len() as u32;
                child_root.depth += 1;
            }
        }
        if !is_ghost {
            child_root.partition.get_or_insert(child_entity);
            if let Some((root, range)) = stack_lists.last_mut()
                && *root == child_root
            {
                range.end += 1;
            } else {
                stack_lists.push((child_root, nodes.len()..nodes.len() + 1));
            }
            nodes.push(child_entity);
        }
        if let Some(children) = maybe_children
            && update_uistack_recursive::<LAYERS>(
                child_buffer,
                children,
                Some(child_root),
                None,
                false,
                false,
                ui_children,
                layers,
                stack_lists,
                nodes,
                removed_zindices,
                removed_global_zindices,
                changed_zindices,
            )
        {
            if use_child_zindex {
                changed_zindices.push(zindex);
            } else {
                changed = true;
            }
        }
    }

    child_buffer.truncate(start);
    changed
}

#[cfg(test)]
mod tests {
    use bevy_ecs::{
        children,
        component::Component,
        entity::Entity,
        hierarchy::ChildOf,
        schedule::Schedule,
        system::Commands,
        world::{CommandQueue, World},
    };

    use crate::{ComputedUiTargetCamera, GhostNode, GlobalZIndex, Node, UiLayer, UiStack, ZIndex};

    use super::{ui_stack_system, ComputedStackIndex};

    #[derive(Component, PartialEq, Debug, Clone)]
    struct Label(&'static str);

    fn node_with_global_and_local_zindex(
        name: &'static str,
        global_zindex: i32,
        local_zindex: i32,
    ) -> (Label, Node, GlobalZIndex, ZIndex) {
        (
            Label(name),
            Node::default(),
            GlobalZIndex(global_zindex),
            ZIndex(local_zindex),
        )
    }

    fn node_with_global_zindex(
        name: &'static str,
        global_zindex: i32,
    ) -> (Label, Node, GlobalZIndex) {
        (Label(name), Node::default(), GlobalZIndex(global_zindex))
    }

    fn node_with_zindex(name: &'static str, zindex: i32) -> (Label, Node, ZIndex) {
        (Label(name), Node::default(), ZIndex(zindex))
    }

    fn node_without_zindex(name: &'static str) -> (Label, Node) {
        (Label(name), Node::default())
    }

    /// Tests the UI Stack system.
    ///
    /// This tests for siblings default ordering according to their insertion order, but it
    /// can't test the same thing for UI roots. UI roots having no parents, they do not have
    /// a stable ordering that we can test against. If we test it, it may pass now and start
    /// failing randomly in the future because of some unrelated `bevy_ecs` change.
    #[test]
    fn test_ui_stack_system() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut queue = CommandQueue::default();
        let mut commands = Commands::new(&mut queue, &world);
        commands.spawn(node_with_global_zindex("0", 2));

        commands
            .spawn(node_with_zindex("1", 1))
            .with_children(|parent| {
                parent
                    .spawn(node_without_zindex("1-0"))
                    .with_children(|parent| {
                        parent.spawn(node_without_zindex("1-0-0"));
                        parent.spawn(node_without_zindex("1-0-1"));
                        parent.spawn(node_with_zindex("1-0-2", -1));
                    });
                parent.spawn(node_without_zindex("1-1"));
                parent
                    .spawn(node_with_global_zindex("1-2", -1))
                    .with_children(|parent| {
                        parent.spawn(node_without_zindex("1-2-0"));
                        parent.spawn(node_with_global_zindex("1-2-1", -3));
                        parent
                            .spawn(node_without_zindex("1-2-2"))
                            .with_children(|_| ());
                        parent.spawn(node_without_zindex("1-2-3"));
                    });
                parent.spawn(node_without_zindex("1-3"));
            });

        commands
            .spawn(node_without_zindex("2"))
            .with_children(|parent| {
                parent
                    .spawn(node_without_zindex("2-0"))
                    .with_children(|_parent| ());
                parent
                    .spawn(node_without_zindex("2-1"))
                    .with_children(|parent| {
                        parent.spawn(node_without_zindex("2-1-0"));
                    });
            });

        commands.spawn(node_with_global_zindex("3", -2));

        queue.apply(&mut world);

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);
        schedule.run(&mut world);

        let mut query = world.query::<&Label>();
        let ui_stack = world.resource::<UiStack>();
        let actual_result = ui_stack
            .iter()
            .map(|entity| query.get(&world, entity).unwrap().clone())
            .collect::<Vec<_>>();
        let expected_result = vec![
            (Label("1-2-1")), // GlobalZIndex(-3)
            (Label("3")),     // GlobalZIndex(-2)
            (Label("1-2")),   // GlobalZIndex(-1)
            (Label("1-2-0")),
            (Label("1-2-2")),
            (Label("1-2-3")),
            (Label("2")),
            (Label("2-0")),
            (Label("2-1")),
            (Label("2-1-0")),
            (Label("1")), // ZIndex(1)
            (Label("1-0")),
            (Label("1-0-2")), // ZIndex(-1)
            (Label("1-0-0")),
            (Label("1-0-1")),
            (Label("1-1")),
            (Label("1-3")),
            (Label("0")), // GlobalZIndex(2)
        ];
        assert_eq!(actual_result, expected_result);

        // Test partitioning
        let last_part = ui_stack.partitions().last().unwrap();
        assert_eq!(last_part.len(), 1);
        let last_entity = last_part[0];
        assert_eq!(*query.get(&world, last_entity).unwrap(), Label("0"));

        let actual_result = ui_stack
            .partitions()
            .skip(5)
            .take(2)
            .flatten()
            .map(|entity| query.get(&world, *entity).unwrap().clone())
            .collect::<Vec<_>>();
        let expected_result = vec![
            (Label("1")), // ZIndex(1)
            (Label("1-0")),
            (Label("1-0-2")), // ZIndex(-1)
            (Label("1-0-0")),
            (Label("1-0-1")),
            (Label("1-1")),
            (Label("1-3")),
        ];
        assert_eq!(actual_result, expected_result);
    }

    #[test]
    fn nested_global_zindex_nodes_take_their_roots_order() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut queue = CommandQueue::default();
        let mut commands = Commands::new(&mut queue, &world);
        commands.spawn(node_with_global_and_local_zindex("0", -1, 1));
        commands.spawn(node_with_global_and_local_zindex("1", -1, 2));
        commands.spawn(node_with_global_and_local_zindex("2", 1, 3));
        commands.spawn(node_with_global_and_local_zindex("3", 1, -3));
        commands
            .spawn(node_without_zindex("4"))
            .with_children(|builder| {
                builder.spawn(node_with_global_and_local_zindex("5", 0, -1));
                builder.spawn(node_with_global_and_local_zindex("6", 0, 1));
                builder.spawn(node_with_global_and_local_zindex("7", -1, -1));
                builder.spawn(node_with_global_zindex("8", 1));
            });

        queue.apply(&mut world);

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);
        schedule.run(&mut world);

        let mut query = world.query::<&Label>();
        let ui_stack = world.resource::<UiStack>();
        let actual_result = ui_stack
            .iter()
            .map(|entity| query.get(&world, entity).unwrap().clone())
            .collect::<Vec<_>>();

        let expected_result = vec![
            (Label("7")),
            (Label("0")),
            (Label("1")),
            (Label("4")),
            (Label("5")),
            (Label("6")),
            (Label("3")),
            (Label("8")),
            (Label("2")),
        ];

        assert_eq!(actual_result, expected_result);

        assert_eq!(ui_stack.partition.len(), expected_result.len());
        for part in &ui_stack.partition {
            assert_eq!(part.len(), 1);
        }
    }

    #[test]
    fn stack_iteration_after_despawning_nodes() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let root = world.spawn(Node::default()).id();
        let child = world
            .spawn((Node::default(), ChildOf(root), GlobalZIndex(1)))
            .id();
        let leaf = world.spawn((Node::default(), ChildOf(child))).id();
        let sibling = world.spawn((Node::default(), ChildOf(root))).id();

        schedule.run(&mut world);

        let ui_stack = world.resource::<UiStack>();
        assert!(ui_stack.iter().eq([root, sibling, child, leaf]));
        assert!(ui_stack.iter().rev().eq([leaf, child, sibling, root]));
        for (index, entity) in ui_stack.iter().enumerate() {
            assert_eq!(
                world.get::<ComputedStackIndex>(entity).unwrap().0,
                index as u32
            );
        }

        world.despawn(child);
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([root, sibling]));

        world.despawn(root);
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().partition.is_empty());
        assert!(world.resource::<UiStack>().iter().next().is_none());

        let replacement = world.spawn(Node::default()).id();
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([replacement]));
        assert_eq!(world.get::<ComputedStackIndex>(replacement).unwrap().0, 0);
    }

    #[test]
    fn order_of_stack_roots_should_be_preserved_between_frames() {
        #[derive(Component)]
        struct Marker;
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        for _ in 0..10 {
            world.spawn((Node::default(), GlobalZIndex(0)));
        }

        schedule.run(&mut world);

        let uinodes = world.resource::<UiStack>().iter().collect::<Vec<_>>();

        for marked_entity in uinodes.iter().take(3) {
            world.entity_mut(*marked_entity).insert(Marker);
        }

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq(uinodes));
    }

    #[test]
    fn simultaneously_changed_stack_roots_preserve_their_order() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        for _ in 0..3 {
            world.spawn((Node::default(), ZIndex(0), GlobalZIndex(0)));
        }

        schedule.run(&mut world);

        let uinodes = world.resource::<UiStack>().iter().collect::<Vec<_>>();

        world.entity_mut(uinodes[2]).insert(ZIndex(0));
        world.entity_mut(uinodes[1]).insert(GlobalZIndex(0));
        world
            .entity_mut(uinodes[0])
            .insert((ZIndex(0), GlobalZIndex(0)));

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq(uinodes));
    }

    #[test]
    fn last_updated_stack_root_should_be_on_top() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        for _ in 0..10 {
            world.spawn((Node::default(), GlobalZIndex(0)));
        }

        schedule.run(&mut world);

        let first = world.resource::<UiStack>().iter().next().unwrap();

        world.entity_mut(first).insert(GlobalZIndex(0));

        schedule.run(&mut world);

        assert_eq!(
            first,
            world.resource::<UiStack>().iter().next_back().unwrap()
        );

        let first = world.resource::<UiStack>().iter().next().unwrap();

        world.entity_mut(first).insert(ZIndex(0));

        schedule.run(&mut world);

        assert_eq!(
            first,
            world.resource::<UiStack>().iter().next_back().unwrap()
        );
    }

    #[test]
    fn order_of_parented_stack_roots_should_be_preserved_between_frames() {
        #[derive(Component)]
        struct Marker;
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let parent = world.spawn(Node::default()).id();
        for _ in 0..10 {
            world.spawn((Node::default(), GlobalZIndex(0), ChildOf(parent)));
        }

        schedule.run(&mut world);

        let uinodes = world.resource::<UiStack>().iter().collect::<Vec<_>>();

        for marked_entity in uinodes.iter().filter(|entity| **entity != parent).take(3) {
            world.entity_mut(*marked_entity).insert(Marker);
        }

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq(uinodes));
    }

    #[test]
    fn equal_global_zindex_preserves_sibling_stacking_order() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
            .id();
        let b = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
            .id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, b]));

        world.entity_mut(a).insert(GlobalZIndex(1));

        for _ in 0..2 {
            schedule.run(&mut world);
            assert!(world.resource::<UiStack>().iter().eq([r, a, b]));
        }
    }

    #[test]
    fn equal_global_zindex_preserves_ancestor_stacking_order() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world.spawn((Node::default(), ChildOf(r))).id();
        let b = world.spawn((Node::default(), ChildOf(r), ZIndex(1))).id();
        let c = world
            .spawn((Node::default(), ChildOf(a), GlobalZIndex(1), ZIndex(100)))
            .id();
        let d = world
            .spawn((Node::default(), ChildOf(b), GlobalZIndex(1), ZIndex(-100)))
            .id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, a, b, c, d]));

        world.entity_mut(b).insert(ZIndex(-1));
        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, b, a, d, c]));
    }

    #[test]
    fn equal_global_zindex_lifts_node_above_its_tree() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn((Node::default(), GlobalZIndex(0))).id();
        let p = world.spawn((Node::default(), ChildOf(r))).id();
        let a = world
            .spawn((Node::default(), ChildOf(p), GlobalZIndex(0), ZIndex(1)))
            .id();
        let b = world.spawn((Node::default(), ChildOf(r))).id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, p, b, a]));

        world.entity_mut(a).remove::<ZIndex>();
        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, p, b, a]));
    }

    #[test]
    fn nested_lifted_nodes_stay_grouped_with_their_lifted_ancestor() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let x = world.spawn((Node::default(), GlobalZIndex(0))).id();
        let x_p = world.spawn((Node::default(), ChildOf(x))).id();
        let x_a = world
            .spawn((Node::default(), ChildOf(x_p), GlobalZIndex(0), ZIndex(2)))
            .id();
        let x_b = world.spawn((Node::default(), ChildOf(x))).id();
        let y = world
            .spawn((Node::default(), GlobalZIndex(0), ZIndex(1)))
            .id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([x, x_p, x_b, x_a, y]));

        let r = world.spawn((Node::default(), GlobalZIndex(0))).id();
        let p = world.spawn((Node::default(), ChildOf(r))).id();
        let d = world.spawn((Node::default(), ChildOf(p))).id();
        let e = world
            .spawn((Node::default(), ChildOf(d), GlobalZIndex(0), ZIndex(1)))
            .id();
        let e2 = world
            .spawn((Node::default(), ChildOf(e), GlobalZIndex(0)))
            .id();
        let a = world
            .spawn((Node::default(), ChildOf(p), GlobalZIndex(0), ZIndex(1)))
            .id();
        let c = world
            .spawn((Node::default(), ChildOf(a), GlobalZIndex(0)))
            .id();
        let b = world.spawn((Node::default(), ChildOf(r))).id();

        schedule.run(&mut world);

        assert!(world
            .resource::<UiStack>()
            .iter()
            .eq([x, x_p, x_b, x_a, r, p, d, b, e, e2, a, c, y]));
    }

    #[test]
    fn ghost_nodes_flatten_z_order() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        world.spawn((
            Node::default(),
            Label("root"),
            children![
                (Node::default(), Label("node")),
                (
                    GhostNode,
                    Label("ghost"),
                    children![(Node::default(), Label("ghost_child"), ZIndex(-1))]
                )
            ],
        ));

        schedule.run(&mut world);

        let mut query = world.query::<&Label>();
        let result = world
            .resource::<UiStack>()
            .iter()
            .map(|entity| query.get(&world, entity).unwrap().clone())
            .collect::<Vec<_>>();

        assert_eq!(
            result,
            vec![Label("root"), Label("ghost_child"), Label("node")]
        );
    }

    #[test]
    fn ghost_nodes_are_not_added_to_uistack() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        world.spawn((Node::default(), Label("root")));

        world.spawn((GhostNode, Label("ghost")));

        schedule.run(&mut world);
        schedule.run(&mut world);

        let mut query = world.query::<&Label>();
        let result = world
            .resource::<UiStack>()
            .iter()
            .map(|entity| query.get(&world, entity).unwrap().clone())
            .collect::<Vec<_>>();

        assert_eq!(result, vec![Label("root")]);
        assert_eq!(world.resource::<UiStack>().partition.len(), 1);
    }

    #[test]
    fn non_ghost_descendants_are_promoted_to_stack_roots() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        world.spawn((Node::default(), Label("n_Z_2"), ZIndex(2)));
        world.spawn((Node::default(), Label("n_0")));
        world.spawn((
            GhostNode,
            Label("ghost_0"),
            children![(Node::default(), Label("g_Z_-1"), ZIndex(-1))],
        ));
        world.spawn((Node::default(), Label("n_G_-1"), GlobalZIndex(-1)));

        world.spawn((
            GhostNode,
            Label("ghost_1"),
            children![(Node::default(), Label("g_G_1"), GlobalZIndex(1))],
        ));

        world.spawn((
            GhostNode,
            Label("ghost_2"),
            children![
                (Node::default(), Label("g_Z_1"), ZIndex(1)),
                (Node::default(), Label("g_Z_-2"), ZIndex(-2))
            ],
        ));

        schedule.run(&mut world);

        let mut query = world.query::<&Label>();
        let result = world
            .resource::<UiStack>()
            .iter()
            .map(|entity| query.get(&world, entity).unwrap().clone())
            .collect::<Vec<_>>();

        assert_eq!(
            result,
            vec![
                Label("n_G_-1"),
                Label("g_Z_-2"),
                Label("g_Z_-1"),
                Label("n_0"),
                Label("g_Z_1"),
                Label("n_Z_2"),
                Label("g_G_1"),
            ]
        );
    }

    #[test]
    fn descendants_of_nested_ghosts_are_stack_roots() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        world.spawn((
            GhostNode,
            Label("ghost_root"),
            children![(
                GhostNode,
                Label("ghost_1"),
                children![
                    (Node::default(), Label("g1"), ZIndex(1)),
                    (Node::default(), Label("g2"), ZIndex(2)),
                    (
                        GhostNode,
                        Label("ghost_2"),
                        children![
                            (Node::default(), Label("g3"), ZIndex(3)),
                            (Node::default(), Label("g4"), ZIndex(4)),
                        ]
                    ),
                    (
                        GhostNode,
                        Label("ghost_3"),
                        children![
                            (
                                GhostNode,
                                Label("ghost_4"),
                                children![(Node::default(), Label("g5"), ZIndex(5))]
                            ),
                            (Node::default(), Label("g6"), ZIndex(6)),
                        ]
                    ),
                    (Node::default(), Label("g7"), ZIndex(7)),
                ]
            )],
        ));

        schedule.run(&mut world);

        let mut query = world.query::<&Label>();
        let result = world
            .resource::<UiStack>()
            .iter()
            .map(|entity| query.get(&world, entity).unwrap().clone())
            .collect::<Vec<_>>();

        assert_eq!(
            result,
            vec![
                Label("g1"),
                Label("g2"),
                Label("g3"),
                Label("g4"),
                Label("g5"),
                Label("g6"),
                Label("g7"),
            ]
        );
        assert_eq!(
            world
                .resource::<UiStack>()
                .partitions()
                .map(<[_]>::len)
                .collect::<Vec<_>>(),
            vec![1; 7]
        );
    }

    #[test]
    fn nested_ghosts_preserve_stacking_contexts() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let root = world.spawn(Node::default()).id();
        let before = world.spawn((Node::default(), ChildOf(root))).id();
        let ghost = world
            .spawn((GhostNode, ZIndex(10), GlobalZIndex(10), ChildOf(root)))
            .id();
        let nested_ghost = world.spawn((GhostNode, ChildOf(ghost))).id();
        let child = world.spawn((Node::default(), ChildOf(nested_ghost))).id();
        let grandchild = world
            .spawn((Node::default(), ZIndex(-1), ChildOf(child)))
            .id();
        let global = world
            .spawn((Node::default(), GlobalZIndex(1), ChildOf(nested_ghost)))
            .id();
        let global_child = world.spawn((Node::default(), ChildOf(global))).id();
        let after = world.spawn((Node::default(), ChildOf(root))).id();

        for _ in 0..2 {
            schedule.run(&mut world);

            let ui_stack = world.resource::<UiStack>();
            assert_eq!(
                ui_stack.iter().collect::<Vec<_>>(),
                vec![root, before, after, global, global_child, child, grandchild]
            );
            assert_eq!(
                ui_stack.partitions().collect::<Vec<_>>(),
                vec![
                    vec![root, before, after],
                    vec![global, global_child],
                    vec![child, grandchild]
                ]
            );
        }
    }

    #[test]
    fn ghost_zindex_overrides_the_flattened_ordering_but_not_the_local_ordering() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world.spawn((Node::default(), ChildOf(r), ZIndex(2))).id();
        let b = world.spawn((Node::default(), ChildOf(r), ZIndex(0))).id();
        let g = world.spawn((GhostNode, ChildOf(r), ZIndex(1))).id();
        let c = world.spawn((Node::default(), ChildOf(g), ZIndex(10))).id();
        let d = world.spawn((Node::default(), ChildOf(g))).id();
        let h = world.spawn((GhostNode, ChildOf(g), ZIndex(0))).id();
        let e = world.spawn((Node::default(), ChildOf(h), ZIndex(100))).id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, b, d, e, c, a]));
    }

    #[test]
    fn equal_nested_global_zindex_is_lifted_within_the_same_global_layer() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let g = world.spawn((GhostNode, ChildOf(r), GlobalZIndex(1))).id();
        let a = world.spawn((Node::default(), ChildOf(g))).id();
        let h = world.spawn((GhostNode, ChildOf(g), ZIndex(1))).id();
        let b = world
            .spawn((Node::default(), ChildOf(h), GlobalZIndex(1)))
            .id();
        let c = world.spawn((Node::default(), ChildOf(g), ZIndex(2))).id();
        let d = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
            .id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, a, c, b, d]));

        world.entity_mut(b).insert(GlobalZIndex(2));
        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, a, c, d, b]));
    }

    #[test]
    fn nested_ghost_global_zindex_can_return_to_an_ancestor_layer() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let g = world.spawn((GhostNode, ChildOf(r), GlobalZIndex(1))).id();
        let a = world.spawn((Node::default(), ChildOf(g))).id();
        let h = world.spawn((GhostNode, ChildOf(g), GlobalZIndex(2))).id();
        let b = world.spawn((Node::default(), ChildOf(h))).id();
        let c = world
            .spawn((Node::default(), ChildOf(h), GlobalZIndex(1)))
            .id();
        let d = world.spawn((Node::default(), ChildOf(g))).id();

        for _ in 0..2 {
            schedule.run(&mut world);

            assert!(world.resource::<UiStack>().iter().eq([r, a, d, c, b]));
        }
    }

    #[test]
    fn inserting_ghost_zindex_groups_its_children() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world.spawn((Node::default(), ChildOf(r), ZIndex(1))).id();
        let g = world.spawn((GhostNode, ChildOf(r))).id();
        let b = world.spawn((Node::default(), ChildOf(g), ZIndex(2))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, b]));

        world.entity_mut(g).insert(ZIndex(0));
        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, b, a]));
    }

    #[test]
    fn removing_ghost_zindex_restores_flattened_ordering() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world.spawn((Node::default(), ChildOf(r), ZIndex(1))).id();
        let g = world.spawn((GhostNode, ChildOf(r), ZIndex(0))).id();
        let b = world.spawn((Node::default(), ChildOf(g), ZIndex(2))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, b, a]));

        world.entity_mut(g).remove::<ZIndex>();
        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, a, b]));
    }

    #[test]
    fn inserting_ghost_global_zindex_moves_its_children() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn((Node::default(), GlobalZIndex(1))).id();
        let a = world.spawn((Node::default(), ChildOf(r))).id();
        let g = world.spawn((GhostNode, ChildOf(r))).id();
        let b = world.spawn((Node::default(), ChildOf(g))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, b]));

        world.entity_mut(g).insert(GlobalZIndex(-1));
        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([b, r, a]));
    }

    #[test]
    fn removing_ghost_global_zindex_restores_inherited_layer() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn((Node::default(), GlobalZIndex(1))).id();
        let a = world.spawn((Node::default(), ChildOf(r))).id();
        let g = world.spawn((GhostNode, ChildOf(r), GlobalZIndex(-1))).id();
        let b = world.spawn((Node::default(), ChildOf(g))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([b, r, a]));

        world.entity_mut(g).remove::<GlobalZIndex>();
        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, a, b]));
    }

    #[test]
    fn root_ghost_zindex_orders_its_children_as_a_group() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn((Node::default(), ZIndex(1))).id();
        let g = world.spawn((GhostNode, ZIndex(2))).id();
        let a = world.spawn((Node::default(), ChildOf(g), ZIndex(10))).id();
        let b = world.spawn((Node::default(), ChildOf(g), ZIndex(-10))).id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, b, a]));
    }

    #[test]
    fn root_ghost_global_zindex_sets_its_childrens_layer() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn((Node::default(), GlobalZIndex(1))).id();
        let g = world.spawn((GhostNode, GlobalZIndex(2))).id();
        let a = world.spawn((Node::default(), ChildOf(g), ZIndex(10))).id();
        let b = world.spawn((Node::default(), ChildOf(g), ZIndex(-10))).id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, b, a]));
    }

    #[test]
    fn reordering_children_reorders_their_same_layer_descendants() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world.spawn((Node::default(), ChildOf(r))).id();
        let b = world.spawn((Node::default(), ChildOf(r))).id();
        let c = world
            .spawn((Node::default(), ChildOf(a), GlobalZIndex(1)))
            .id();
        let d = world
            .spawn((Node::default(), ChildOf(b), GlobalZIndex(1)))
            .id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, b, c, d]));

        world.entity_mut(r).replace_children(&[b, a]);
        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, b, a, d, c]));
    }

    #[test]
    fn reparenting_a_node_updates_its_same_layer_order() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world.spawn((GhostNode, ChildOf(r), GlobalZIndex(1))).id();
        let b = world.spawn((GhostNode, ChildOf(r), GlobalZIndex(1))).id();
        let c = world.spawn((Node::default(), ChildOf(a))).id();
        let d = world.spawn((Node::default(), ChildOf(b))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, c, d]));

        world.entity_mut(c).insert(ChildOf(b));
        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, d, c]));
    }

    #[test]
    fn partitions_do_not_mix_camera_targets() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let camera_a = ComputedUiTargetCamera {
            camera: Some(world.spawn_empty().id()),
        };
        let camera_b = ComputedUiTargetCamera {
            camera: Some(world.spawn_empty().id()),
        };
        let r = world.spawn((Node::default(), ZIndex(0), camera_a)).id();
        let a = world.spawn((Node::default(), ChildOf(r), camera_a)).id();
        let b = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(2), camera_a))
            .id();
        let g = world.spawn((GhostNode, ZIndex(1), camera_b)).id();
        let c = world.spawn((Node::default(), ChildOf(g), camera_b)).id();
        let d = world.spawn((Node::default(), ChildOf(c), camera_b)).id();
        let e = world
            .spawn((Node::default(), ChildOf(g), GlobalZIndex(2), camera_b))
            .id();

        schedule.run(&mut world);

        let ui_stack = world.resource::<UiStack>();
        assert!(ui_stack.iter().eq([r, a, c, d, b, e]));
        for nodes in ui_stack.partitions() {
            let camera = world.get::<ComputedUiTargetCamera>(nodes[0]).unwrap();
            assert!(nodes
                .iter()
                .all(|entity| world.get::<ComputedUiTargetCamera>(*entity).unwrap() == camera));
        }
    }

    #[test]
    fn computed_stack_indices_update_after_global_zindex_changes() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(-1)))
            .id();
        let b = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
            .id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, r, b]));

        world.entity_mut(a).insert(GlobalZIndex(2));
        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, b, a]));
        assert_eq!(world.get::<ComputedStackIndex>(r).unwrap().0, 0);
        assert_eq!(world.get::<ComputedStackIndex>(b).unwrap().0, 1);
        assert_eq!(world.get::<ComputedStackIndex>(a).unwrap().0, 2);
    }

    #[test]
    fn computed_stack_indices_update_after_reordering_children() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world.spawn((Node::default(), ChildOf(r))).id();
        let b = world.spawn((Node::default(), ChildOf(r))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, b]));

        world.entity_mut(r).replace_children(&[b, a]);
        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, b, a]));
        assert_eq!(world.get::<ComputedStackIndex>(r).unwrap().0, 0);
        assert_eq!(world.get::<ComputedStackIndex>(b).unwrap().0, 1);
        assert_eq!(world.get::<ComputedStackIndex>(a).unwrap().0, 2);
    }

    #[test]
    fn global_zindex_below_non_ui_parent_is_not_added_to_uistack() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let e = world.spawn_empty().id();
        world.spawn((Node::default(), ChildOf(e), GlobalZIndex(0)));

        schedule.run(&mut world);

        let r = world.spawn(Node::default()).id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r]));
    }

    #[test]
    fn changed_nested_global_zindex_is_raised_above_root_with_equal_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world.spawn(Node::default()).id();
        let c = world
            .spawn((Node::default(), ChildOf(a), GlobalZIndex(1)))
            .id();

        schedule.run(&mut world);

        let b = world.spawn((Node::default(), GlobalZIndex(1))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, c, b]));

        world.entity_mut(c).insert(GlobalZIndex(1));

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([a, b, c]));
    }

    #[test]
    fn changed_root_ghost_child_is_raised_above_root_with_equal_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let g = world.spawn(GhostNode).id();
        let a = world.spawn((Node::default(), ChildOf(g))).id();

        schedule.run(&mut world);

        let r = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, r]));

        world.entity_mut(a).insert(ZIndex(0));

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a]));
    }

    #[test]
    fn new_root_ghost_child_is_raised_above_root_with_equal_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let g = world.spawn(GhostNode).id();

        schedule.run(&mut world);

        let r = world.spawn(Node::default()).id();

        schedule.run(&mut world);

        let a = world.spawn((Node::default(), ChildOf(g))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a]));
    }

    #[test]
    fn new_root_is_raised_above_old_root() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world.spawn(Node::default()).id();

        schedule.run(&mut world);

        let b = world.spawn(Node::default()).id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([a, b]));
    }

    #[test]
    fn new_root_is_raised_above_old_root_with_no_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world.spawn(Node::default()).id();

        schedule.run(&mut world);

        let b = world.spawn(Node::default()).id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([a, b]));
    }

    #[test]
    fn roots_keep_their_order_when_zindices_become_equal() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        for _ in 0..10 {
            world.spawn((Node::default(), ZIndex(0)));
        }

        schedule.run(&mut world);
        let uinodes = world.resource::<UiStack>().iter().rev().collect::<Vec<_>>();

        for (i, &e) in uinodes.iter().enumerate() {
            world.entity_mut(e).insert(ZIndex(i as i32 + 1));
        }

        schedule.run(&mut world);

        assert_eq!(
            world.resource::<UiStack>().iter().collect::<Vec<_>>(),
            uinodes
        );

        for &e in &uinodes {
            world.entity_mut(e).insert(ZIndex(0));
        }

        schedule.run(&mut world);

        assert_eq!(
            world.resource::<UiStack>().iter().collect::<Vec<_>>(),
            uinodes
        );
    }

    #[test]
    fn changed_zindex_roots_keep_their_relative_order() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world.spawn(Node::default()).id();
        let b = world.spawn(Node::default()).id();
        let c = world.spawn(Node::default()).id();

        schedule.run(&mut world);

        let o1 = world.resource::<UiStack>().iter().collect::<Vec<_>>();

        for e in [a, b, c] {
            world.entity_mut(e).insert(ZIndex(0));
        }

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq(o1.iter().copied()));

        for e in [b, c] {
            world.entity_mut(e).insert(ZIndex(0));
        }

        schedule.run(&mut world);

        let expected = [a]
            .into_iter()
            .chain(o1.iter().copied().filter(|e| *e != a));
        assert!(world.resource::<UiStack>().iter().eq(expected));
    }

    #[test]
    fn changed_global_zindex_roots_keep_their_relative_order() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world.spawn(Node::default()).id();
        let b = world.spawn(Node::default()).id();
        let c = world.spawn(Node::default()).id();

        schedule.run(&mut world);

        let o1 = world.resource::<UiStack>().iter().collect::<Vec<_>>();

        for e in [a, b, c] {
            world.entity_mut(e).insert(GlobalZIndex(0));
        }

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq(o1.iter().copied()));

        for e in [b, c] {
            world.entity_mut(e).insert(GlobalZIndex(0));
        }

        schedule.run(&mut world);

        let expected = [a]
            .into_iter()
            .chain(o1.iter().copied().filter(|e| *e != a));
        assert!(world.resource::<UiStack>().iter().eq(expected));
    }

    #[test]
    fn removing_zindex_from_root_is_raised_above_root_with_equal_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world.spawn((Node::default(), ZIndex(0))).id();

        schedule.run(&mut world);

        let b = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, b]));

        world.entity_mut(a).remove::<ZIndex>();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([b, a]));
    }

    #[test]
    fn removing_global_zindex_from_root_is_raised_above_root_with_equal_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world.spawn((Node::default(), GlobalZIndex(0))).id();

        schedule.run(&mut world);

        let b = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, b]));

        world.entity_mut(a).remove::<GlobalZIndex>();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([b, a]));
    }

    #[test]
    fn removing_zindex_from_root_with_global_zindex_is_raised_above_root_with_equal_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world
            .spawn((Node::default(), GlobalZIndex(0), ZIndex(0)))
            .id();

        schedule.run(&mut world);

        let b = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, b]));

        world.entity_mut(a).remove::<ZIndex>();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([b, a]));
    }

    #[test]
    fn removing_global_zindex_from_root_with_zindex_is_raised_above_root_with_equal_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world
            .spawn((Node::default(), GlobalZIndex(0), ZIndex(0)))
            .id();

        schedule.run(&mut world);

        let b = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, b]));

        world.entity_mut(a).remove::<GlobalZIndex>();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([b, a]));
    }

    #[test]
    fn adding_zindex_to_root_with_global_zindex_is_raised_above_root_with_equal_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world.spawn((Node::default(), GlobalZIndex(0))).id();

        schedule.run(&mut world);

        let b = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, b]));

        world.entity_mut(a).insert(ZIndex(0));

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([b, a]));
    }

    #[test]
    fn adding_global_zindex_to_root_with_zindex_is_raised_above_root_with_equal_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world.spawn((Node::default(), ZIndex(0))).id();

        schedule.run(&mut world);

        let b = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, b]));

        world.entity_mut(a).insert(GlobalZIndex(0));

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([b, a]));
    }

    #[test]
    fn changed_nested_global_zindex_raises_its_siblings_with_it() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
            .id();
        let b = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
            .id();

        schedule.run(&mut world);

        let c = world.spawn((Node::default(), GlobalZIndex(1))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, b, c]));

        world.entity_mut(a).insert(GlobalZIndex(1));

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, c, a, b]));
    }

    #[test]
    fn changed_nested_zindex_does_not_raise_its_tree() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world.spawn((Node::default(), ChildOf(r), ZIndex(0))).id();

        schedule.run(&mut world);

        let c = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, c]));

        world.entity_mut(a).insert(ZIndex(0));

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, c]));
    }

    #[test]
    fn changed_nested_zindex_does_not_reorder_siblings() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world.spawn((Node::default(), ChildOf(r), ZIndex(0))).id();
        let b = world.spawn((Node::default(), ChildOf(r), ZIndex(0))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, b]));

        world.entity_mut(a).insert(ZIndex(0));

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, b]));
    }

    #[test]
    fn changed_zindex_below_ghost_does_not_raise_its_tree() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let g = world.spawn((GhostNode, ChildOf(r))).id();
        let a = world.spawn((Node::default(), ChildOf(g), ZIndex(0))).id();

        schedule.run(&mut world);

        let c = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, c]));

        world.entity_mut(a).insert(ZIndex(0));

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, c]));
    }

    #[test]
    fn changed_grouped_root_ghost_child_raises_its_group() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let g = world.spawn((GhostNode, ZIndex(0))).id();
        let w1 = world.spawn((Node::default(), ChildOf(g))).id();
        let w2 = world.spawn((Node::default(), ChildOf(g))).id();

        schedule.run(&mut world);

        let r = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([w1, w2, r]));

        world.entity_mut(w1).insert(ZIndex(0));

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, w1, w2]));
    }

    #[test]
    fn changed_root_ghost_zindex_raises_its_children_as_a_group() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let g = world.spawn((GhostNode, ZIndex(0))).id();
        let w1 = world.spawn((Node::default(), ChildOf(g))).id();
        let w2 = world.spawn((Node::default(), ChildOf(g))).id();

        schedule.run(&mut world);

        let r = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([w1, w2, r]));

        world.entity_mut(g).insert(ZIndex(0));

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, w1, w2]));
    }

    #[test]
    fn removing_root_ghost_zindex_raises_its_children_as_a_group() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let g = world.spawn((GhostNode, ZIndex(0))).id();
        let w1 = world.spawn((Node::default(), ChildOf(g))).id();
        let w2 = world.spawn((Node::default(), ChildOf(g))).id();

        schedule.run(&mut world);

        let r = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([w1, w2, r]));

        world.entity_mut(g).remove::<ZIndex>();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, w1, w2]));
    }

    #[test]
    fn changed_nested_ghost_global_zindex_raises_its_tree() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let g = world.spawn((GhostNode, ChildOf(r), GlobalZIndex(1))).id();
        let a = world.spawn((Node::default(), ChildOf(g))).id();

        schedule.run(&mut world);

        let c = world.spawn((Node::default(), GlobalZIndex(1))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, c]));

        world.entity_mut(g).insert(GlobalZIndex(1));

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, c, a]));
    }

    #[test]
    fn new_nested_global_zindex_raises_its_tree() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
            .id();

        schedule.run(&mut world);

        let c = world.spawn((Node::default(), GlobalZIndex(1))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, c]));

        let b = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
            .id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, c, a, b]));
    }

    #[test]
    fn removing_nested_global_zindex_restores_hierarchy_order() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
            .id();
        let b = world.spawn((Node::default(), ChildOf(r))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, b, a]));

        world.entity_mut(a).remove::<GlobalZIndex>();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, a, b]));
    }

    #[test]
    fn removing_nested_global_zindex_raises_its_tree() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
            .id();

        schedule.run(&mut world);

        let d = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, d, a]));

        world.entity_mut(a).remove::<GlobalZIndex>();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([d, r, a]));
    }

    #[test]
    fn changed_root_zindex_raises_its_nested_global_zindex_nodes_too() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
            .id();

        schedule.run(&mut world);

        let d = world.spawn(Node::default()).id();

        schedule.run(&mut world);

        let c = world.spawn((Node::default(), GlobalZIndex(1))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, d, a, c]));

        world.entity_mut(r).insert(ZIndex(0));

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([d, r, c, a]));
    }

    #[test]
    fn despawning_nested_global_zindex_does_not_raise_its_tree() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
            .id();

        schedule.run(&mut world);

        let d = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, d, a]));

        world.despawn(a);

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, d]));
    }

    #[test]
    fn changed_zindex_below_ghost_under_root_ghost_raises_its_group() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let g = world.spawn(GhostNode).id();
        let t = world.spawn((GhostNode, ChildOf(g))).id();
        let w1 = world.spawn((Node::default(), ChildOf(t))).id();
        let w2 = world.spawn((Node::default(), ChildOf(t))).id();

        schedule.run(&mut world);

        let r = world.spawn(Node::default()).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([w1, w2, r]));

        world.entity_mut(w1).insert(ZIndex(0));

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, w1, w2]));
    }

    #[test]
    fn ghost_nodes_have_an_absent_stack_index() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world.spawn((Node::default(), ChildOf(r))).id();
        assert_eq!(world.get::<ComputedStackIndex>(a).unwrap().get(), None);

        schedule.run(&mut world);
        assert_eq!(world.get::<ComputedStackIndex>(a).unwrap().get(), Some(1));

        world.entity_mut(a).insert(GhostNode);

        schedule.run(&mut world);
        assert_eq!(world.get::<ComputedStackIndex>(a).unwrap().get(), None);
        assert_eq!(world.get::<ComputedStackIndex>(r).unwrap().get(), Some(0));
    }

    #[test]
    fn changed_root_ghost_child_with_nonzero_zindex_is_raised() {
        let mut world = World::default();
        world.init_resource::<UiStack>();
        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);
        let ghost = world.spawn(GhostNode).id();
        let child = world
            .spawn((Node::default(), ChildOf(ghost), ZIndex(1)))
            .id();
        schedule.run(&mut world);
        let root = world.spawn((Node::default(), ZIndex(1))).id();
        schedule.run(&mut world);
        assert_eq!(
            world.resource::<UiStack>().iter().collect::<Vec<_>>(),
            vec![child, root]
        );
        world.entity_mut(child).insert(ZIndex(1));
        schedule.run(&mut world);
        assert_eq!(
            world.resource::<UiStack>().iter().collect::<Vec<_>>(),
            vec![root, child]
        );
    }

    #[test]
    fn new_root_above_existing_ghost_child_with_negative_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();
        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);
        let ghost = world.spawn(GhostNode).id();
        let child = world
            .spawn((Node::default(), ChildOf(ghost), ZIndex(-1)))
            .id();
        schedule.run(&mut world);
        let root = world.spawn((Node::default(), ZIndex(-1))).id();
        schedule.run(&mut world);
        assert_eq!(
            world.resource::<UiStack>().iter().collect::<Vec<_>>(),
            vec![child, root]
        );
    }

    #[test]
    fn changed_root_ghost_child_does_not_raise_siblings_with_a_different_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();
        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);
        let ghost = world.spawn(GhostNode).id();
        let a = world
            .spawn((Node::default(), ChildOf(ghost), ZIndex(0)))
            .id();
        let b = world
            .spawn((Node::default(), ChildOf(ghost), ZIndex(1)))
            .id();
        schedule.run(&mut world);
        let root = world.spawn((Node::default(), ZIndex(1))).id();
        schedule.run(&mut world);
        assert_eq!(
            world.resource::<UiStack>().iter().collect::<Vec<_>>(),
            vec![a, b, root]
        );
        world.entity_mut(a).insert(ZIndex(0));
        schedule.run(&mut world);
        assert_eq!(
            world.resource::<UiStack>().iter().collect::<Vec<_>>(),
            vec![a, b, root]
        );
        world.entity_mut(b).insert(ZIndex(1));
        schedule.run(&mut world);
        assert_eq!(
            world.resource::<UiStack>().iter().collect::<Vec<_>>(),
            vec![a, root, b]
        );
    }

    #[test]
    fn higher_layer_is_above_max_global_zindex_on_lower_layer() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let high = world.spawn((Node::default(), UiLayer(1))).id();
        let child = world.spawn((Node::default(), ChildOf(high))).id();
        let low = world.spawn((Node::default(), GlobalZIndex(i32::MAX))).id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([low, high, child]));
    }

    #[test]
    fn global_zindex_descendant_stays_in_its_ancestors_layer() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let high = world.spawn((Node::default(), UiLayer(1))).id();
        let above = world
            .spawn((Node::default(), ChildOf(high), GlobalZIndex(5)))
            .id();
        let below = world
            .spawn((Node::default(), ChildOf(high), GlobalZIndex(-5)))
            .id();
        let plain = world.spawn((Node::default(), ChildOf(high))).id();
        let low = world.spawn((Node::default(), GlobalZIndex(10))).id();

        schedule.run(&mut world);

        assert!(world
            .resource::<UiStack>()
            .iter()
            .eq([low, below, high, plain, above]));
    }

    #[test]
    fn entering_a_layer_drops_the_inherited_global_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world.spawn((Node::default(), GlobalZIndex(5))).id();
        let c = world.spawn((Node::default(), ChildOf(a), UiLayer(1))).id();
        let b = world
            .spawn((Node::default(), UiLayer(1), GlobalZIndex(1)))
            .id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([a, c, b]));
    }

    #[test]
    fn roots_order_by_layer_then_by_global_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world
            .spawn((Node::default(), UiLayer(1), GlobalZIndex(2)))
            .id();
        let b = world
            .spawn((Node::default(), UiLayer(1), GlobalZIndex(-2)))
            .id();
        let c = world.spawn((Node::default(), GlobalZIndex(100))).id();
        let d = world
            .spawn((Node::default(), UiLayer(2), GlobalZIndex(-100)))
            .id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([c, b, a, d]));
    }

    #[test]
    fn negative_layers_are_below_layer_zero() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let zero = world.spawn((Node::default(), GlobalZIndex(i32::MIN))).id();
        let negative = world
            .spawn((Node::default(), UiLayer(-1), GlobalZIndex(i32::MAX)))
            .id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([negative, zero]));
    }

    #[test]
    fn ancestor_layer_changes_reorder_the_stack() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let c = world.spawn((Node::default(), ChildOf(r))).id();
        let g = world
            .spawn((Node::default(), ChildOf(c), GlobalZIndex(1)))
            .id();
        let o = world.spawn((Node::default(), GlobalZIndex(100))).id();

        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, c, g, o]));

        world.entity_mut(c).insert(UiLayer(1));
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, o, c, g]));

        world.entity_mut(c).insert(UiLayer(-1));
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([c, g, r, o]));

        world.entity_mut(c).remove::<UiLayer>();
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([r, c, g, o]));
        assert_eq!(world.get::<ComputedStackIndex>(o).unwrap().0, 3);
    }

    #[test]
    fn reparenting_a_subtree_moves_it_between_layers() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let low = world.spawn((Node::default(), GlobalZIndex(10))).id();
        let high = world.spawn((Node::default(), UiLayer(1))).id();
        let mid = world.spawn((Node::default(), GlobalZIndex(20))).id();
        let s = world.spawn((Node::default(), ChildOf(low))).id();
        let s_child = world.spawn((Node::default(), ChildOf(s))).id();

        schedule.run(&mut world);
        assert!(world
            .resource::<UiStack>()
            .iter()
            .eq([low, s, s_child, mid, high]));

        world.entity_mut(s).insert(ChildOf(high));
        schedule.run(&mut world);
        assert!(world
            .resource::<UiStack>()
            .iter()
            .eq([low, mid, high, s, s_child]));

        world.entity_mut(s).insert(ChildOf(low));
        schedule.run(&mut world);
        assert!(world
            .resource::<UiStack>()
            .iter()
            .eq([low, s, s_child, mid, high]));
    }

    #[test]
    fn ghost_layer_applies_to_its_flattened_children() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let g = world.spawn((GhostNode, ChildOf(r), UiLayer(1))).id();
        let a = world.spawn((Node::default(), ChildOf(g))).id();
        let b = world.spawn((Node::default(), ChildOf(r))).id();
        let o = world.spawn((Node::default(), GlobalZIndex(5))).id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, b, o, a]));
    }

    #[test]
    fn layers_do_not_mix_camera_partitions() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let camera_a = ComputedUiTargetCamera {
            camera: Some(world.spawn_empty().id()),
        };
        let camera_b = ComputedUiTargetCamera {
            camera: Some(world.spawn_empty().id()),
        };
        let a = world.spawn((Node::default(), UiLayer(1), camera_a)).id();
        let a_child = world.spawn((Node::default(), ChildOf(a), camera_a)).id();
        let b = world.spawn((Node::default(), camera_b)).id();
        let b_child = world
            .spawn((Node::default(), ChildOf(b), UiLayer(1), camera_b))
            .id();
        let b_leaf = world.spawn((Node::default(), ChildOf(b), camera_b)).id();

        schedule.run(&mut world);

        let ui_stack = world.resource::<UiStack>();
        assert_eq!(ui_stack.iter().next(), Some(b));
        assert_eq!(ui_stack.iter().nth(1), Some(b_leaf));
        assert!(ui_stack
            .iter()
            .skip(2)
            .all(|e| [a, a_child, b_child].contains(&e)));
        for nodes in ui_stack.partitions() {
            let camera = world.get::<ComputedUiTargetCamera>(nodes[0]).unwrap();
            assert!(nodes
                .iter()
                .all(|entity| world.get::<ComputedUiTargetCamera>(*entity).unwrap() == camera));
        }
    }

    #[test]
    fn layer_changes_do_not_raise_roots_among_equal_roots() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world.spawn(Node::default()).id();
        let a_tip = world.spawn((Node::default(), ChildOf(a))).id();
        schedule.run(&mut world);
        let b = world.spawn(Node::default()).id();
        let b_tip = world.spawn((Node::default(), ChildOf(b))).id();
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, a_tip, b, b_tip]));

        world.entity_mut(a_tip).insert(UiLayer(0));
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, a_tip, b, b_tip]));

        world.entity_mut(a_tip).insert(UiLayer(5));
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, b, b_tip, a_tip]));

        world.entity_mut(a_tip).get_mut::<UiLayer>().unwrap().0 = 5;
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, b, b_tip, a_tip]));

        world.entity_mut(a_tip).remove::<UiLayer>();
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, a_tip, b, b_tip]));

        world.entity_mut(a).insert(UiLayer(0));
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, a_tip, b, b_tip]));
    }

    #[test]
    fn nested_layer_equal_to_its_parents_resets_the_inherited_global_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let p = world.spawn((Node::default(), UiLayer(1))).id();
        let c = world
            .spawn((Node::default(), ChildOf(p), GlobalZIndex(5)))
            .id();
        let d = world.spawn((Node::default(), ChildOf(c), UiLayer(1))).id();
        let e = world.spawn((Node::default(), ChildOf(d))).id();
        let q = world
            .spawn((Node::default(), UiLayer(1), GlobalZIndex(2)))
            .id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([p, d, e, q, c]));
    }

    #[test]
    fn nearest_ghost_layer_resets_the_inherited_global_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let p = world
            .spawn((Node::default(), UiLayer(1), GlobalZIndex(5)))
            .id();
        let outer = world.spawn((GhostNode, ChildOf(p), UiLayer(2))).id();
        let inner = world.spawn((GhostNode, ChildOf(outer), UiLayer(1))).id();
        let a = world.spawn((Node::default(), ChildOf(inner))).id();
        let o = world
            .spawn((Node::default(), UiLayer(1), GlobalZIndex(3)))
            .id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([a, o, p]));
    }

    #[test]
    fn own_layer_inside_a_layered_ghost_resets_the_inherited_global_zindex() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let p = world.spawn((Node::default(), GlobalZIndex(5))).id();
        let g = world.spawn((GhostNode, ChildOf(p), UiLayer(2))).id();
        let a = world.spawn((Node::default(), ChildOf(g), UiLayer(0))).id();
        let o = world.spawn((Node::default(), GlobalZIndex(3))).id();

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([a, o, p]));
    }

    #[test]
    fn layer_on_a_non_ui_entity_changes_nothing() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let a = world
            .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
            .id();
        let b = world.spawn((Node::default(), ChildOf(r))).id();
        world.spawn(UiLayer(3));

        schedule.run(&mut world);

        assert!(world.resource::<UiStack>().iter().eq([r, b, a]));
    }

    #[test]
    fn changing_a_root_layer_keeps_its_place_among_equal_roots() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let a = world.spawn(Node::default()).id();
        schedule.run(&mut world);
        let b = world.spawn(Node::default()).id();
        let b_child = world.spawn((Node::default(), ChildOf(b))).id();
        schedule.run(&mut world);
        let c = world.spawn(Node::default()).id();
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, b, b_child, c]));

        world.entity_mut(b).insert(UiLayer(3));
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, c, b, b_child]));

        world.entity_mut(b).insert(UiLayer(0));
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, b, b_child, c]));

        world.entity_mut(b).insert(UiLayer(-2));
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([b, b_child, a, c]));

        world.entity_mut(b).remove::<UiLayer>();
        schedule.run(&mut world);
        assert!(world.resource::<UiStack>().iter().eq([a, b, b_child, c]));
    }

    #[test]
    fn root_with_only_its_own_layer_orders_its_subtree_like_an_unlayered_root() {
        fn stack(layer: Option<UiLayer>) -> Vec<Entity> {
            let mut world = World::default();
            world.init_resource::<UiStack>();

            let mut schedule = Schedule::default();
            schedule.add_systems(ui_stack_system);

            let r = world.spawn((Node::default(), GlobalZIndex(2))).id();
            if let Some(layer) = layer {
                world.entity_mut(r).insert(layer);
            }
            let a = world.spawn((Node::default(), ChildOf(r), ZIndex(2))).id();
            world.spawn((Node::default(), ChildOf(a), GlobalZIndex(-3)));
            world.spawn((Node::default(), ChildOf(a)));
            let b = world
                .spawn((Node::default(), ChildOf(r), GlobalZIndex(1)))
                .id();
            world.spawn((Node::default(), ChildOf(b), ZIndex(-1)));
            let g = world.spawn((GhostNode, ChildOf(r))).id();
            world.spawn((Node::default(), ChildOf(g), ZIndex(1)));
            world.spawn((Node::default(), ChildOf(g), GlobalZIndex(2)));
            world.spawn((Node::default(), ChildOf(r)));

            schedule.run(&mut world);
            world.resource::<UiStack>().iter().collect()
        }

        assert_eq!(stack(Some(UiLayer(4))), stack(None));
    }

    mod reference {
        use std::collections::{HashMap, HashSet};

        use bevy_ecs::prelude::*;

        use crate::{ComputedStackIndex, GhostNode, GlobalZIndex, Node, UiLayer, UiStack, ZIndex};

        use super::super::ui_stack_system;

        struct Rng(u64);

        impl Rng {
            fn next(&mut self) -> u64 {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                self.0
            }

            fn below(&mut self, n: usize) -> usize {
                (self.next() % n as u64) as usize
            }

            fn chance(&mut self, percent: usize) -> bool {
                self.below(100) < percent
            }

            fn small(&mut self) -> i32 {
                self.below(5) as i32 - 2
            }

            fn maybe(&mut self, percent: usize) -> Option<i32> {
                self.chance(percent).then(|| self.small())
            }
        }

        type Key = (i32, i32, i32);

        /// Where a lifted node was reached in tree order, and how many of its ancestors and itself
        /// are lifted.
        type Lift = (usize, u32);

        #[derive(Clone, Copy)]
        struct State {
            layer: i32,
            global_z: i32,
            lift: Lift,
        }

        impl State {
            fn new(layer: i32) -> Self {
                Self {
                    layer,
                    global_z: 0,
                    lift: (0, 0),
                }
            }
        }

        /// Expected (layer, global z, local z) and stacking root of each UI node, in tree order.
        struct Model<'w> {
            world: &'w World,
            out: Vec<(Entity, Key, Lift, Entity)>,
        }

        impl Model<'_> {
            fn is_ui(&self, entity: Entity) -> bool {
                self.world.get::<ComputedStackIndex>(entity).is_some()
            }

            fn layer(&self, entity: Entity) -> Option<i32> {
                self.world.get::<UiLayer>(entity).map(|layer| layer.0)
            }

            fn flattens(&self, entity: Entity) -> bool {
                self.world.get::<GhostNode>(entity).is_some()
                    && self.world.get::<ZIndex>(entity).is_none()
                    && self.world.get::<GlobalZIndex>(entity).is_none()
            }

            fn collect(
                &self,
                parent: Entity,
                ghost_layer: Option<i32>,
                buf: &mut Vec<(Entity, Option<i32>)>,
            ) {
                let Some(children) = self.world.get::<Children>(parent) else {
                    return;
                };
                for child in children.iter().filter(|child| self.is_ui(*child)) {
                    let layer = self.layer(child).or(ghost_layer);
                    if self.flattens(child) {
                        self.collect(child, layer, buf);
                    } else {
                        buf.push((child, layer));
                    }
                }
            }

            fn children(
                &mut self,
                parent: Entity,
                state: State,
                local_z: Option<i32>,
                root: Entity,
                lifts: bool,
            ) {
                let mut buf = Vec::new();
                self.collect(parent, None, &mut buf);
                buf.sort_by_key(|(child, _)| self.world.get::<ZIndex>(*child).map_or(0, |z| z.0));
                for (child, layer) in buf {
                    let child_z = self.world.get::<ZIndex>(child).map_or(0, |z| z.0);
                    self.node(child, state, layer, local_z.unwrap_or(child_z), root, lifts);
                }
            }

            fn node(
                &mut self,
                entity: Entity,
                mut state: State,
                layer: Option<i32>,
                local_z: i32,
                root: Entity,
                lifts: bool,
            ) {
                if let Some(layer) = layer
                    && (layer, 0) != (state.layer, state.global_z)
                {
                    state = State::new(layer);
                }
                if let Some(global_z) = self.world.get::<GlobalZIndex>(entity) {
                    state.global_z = global_z.0;
                    if lifts {
                        state.lift = (self.out.len(), state.lift.1 + 1);
                    }
                }
                if self.world.get::<GhostNode>(entity).is_none() {
                    let key = (state.layer, state.global_z, local_z);
                    self.out.push((entity, key, state.lift, root));
                }
                self.children(entity, state, Some(local_z), root, true);
            }

            fn build(world: &mut World) -> Vec<(Entity, Key, Lift, Entity)> {
                let roots = world
                    .query_filtered::<Entity, (With<ComputedStackIndex>, Without<ChildOf>)>()
                    .iter(world)
                    .collect::<Vec<_>>();
                let mut model = Model {
                    world,
                    out: Vec::new(),
                };
                for root in roots {
                    let layer = model.layer(root).unwrap_or(0);
                    let mut state = State::new(layer);
                    if model.flattens(root) {
                        model.children(root, state, None, root, false);
                        continue;
                    }
                    let local_z = world.get::<ZIndex>(root).map_or(0, |z| z.0);
                    if world.get::<GhostNode>(root).is_some() {
                        state.global_z = world.get::<GlobalZIndex>(root).map_or(0, |z| z.0);
                        model.children(root, state, Some(local_z), root, false);
                    } else {
                        model.node(root, state, None, local_z, root, false);
                    }
                }
                model.out
            }
        }

        fn check(world: &mut World) -> Result<(), String> {
            let expected = Model::build(world);
            let stack = world.resource::<UiStack>().iter().collect::<Vec<_>>();
            let partitions = world
                .resource::<UiStack>()
                .partitions()
                .map(<[Entity]>::to_vec)
                .collect::<Vec<_>>();
            let info = expected
                .iter()
                .map(|(entity, key, _, root)| (*entity, (*key, *root)))
                .collect::<HashMap<_, _>>();
            if stack.len() != expected.len()
                || stack.iter().collect::<HashSet<_>>().len() != stack.len()
                || stack.iter().any(|entity| !info.contains_key(entity))
            {
                return Err(format!("node set differs: {stack:?} vs {expected:?}"));
            }
            if stack
                .windows(2)
                .any(|pair| info[&pair[0]].0 > info[&pair[1]].0)
            {
                return Err("stack is not sorted by layer, global z and local z".into());
            }
            let mut groups: HashMap<(Key, Entity), Vec<(Lift, Entity)>> = HashMap::new();
            for (entity, key, lift, root) in &expected {
                groups
                    .entry((*key, *root))
                    .or_default()
                    .push((*lift, *entity));
            }
            for (group, mut nodes) in groups {
                nodes.sort_by_key(|(lift, _)| *lift);
                let nodes = nodes
                    .into_iter()
                    .map(|(_, entity)| entity)
                    .collect::<Vec<_>>();
                let actual = stack
                    .iter()
                    .copied()
                    .filter(|entity| info[entity] == group)
                    .collect::<Vec<_>>();
                if actual != nodes {
                    return Err(format!("tree order differs in {group:?}"));
                }
            }
            if partitions.iter().any(|nodes| {
                nodes
                    .iter()
                    .any(|entity| info[entity].1 != info[&nodes[0]].1)
            }) {
                return Err("a partition mixes stacking roots".into());
            }
            for (index, entity) in stack.iter().enumerate() {
                if world.get::<ComputedStackIndex>(*entity).unwrap().get() != Some(index as u32) {
                    return Err("stack index differs from stack position".into());
                }
            }
            let mut ghosts = world.query_filtered::<&ComputedStackIndex, With<GhostNode>>();
            if ghosts.iter(world).any(|index| index.get().is_some()) {
                return Err("a ghost node has a stack index".into());
            }
            Ok(())
        }

        fn is_ancestor(world: &World, ancestor: Entity, mut entity: Entity) -> bool {
            loop {
                if entity == ancestor {
                    return true;
                }
                match world.get::<ChildOf>(entity) {
                    Some(child_of) => entity = child_of.parent(),
                    None => return false,
                }
            }
        }

        fn step(rng: &mut Rng, world: &mut World, entities: &mut Vec<Entity>, layers: bool) {
            entities.retain(|entity| world.get_entity(*entity).is_ok());
            let pick = |rng: &mut Rng| entities[rng.below(entities.len())];
            let layer = |rng: &mut Rng| [-1, 0, 1, 2][rng.below(4)];
            match if entities.is_empty() {
                0
            } else {
                rng.below(12)
            } {
                0..=2 => {
                    let parent = (!entities.is_empty() && rng.chance(80)).then(|| pick(rng));
                    let mut entity = if layers && rng.chance(3) {
                        world.spawn_empty()
                    } else {
                        world.spawn(Node::default())
                    };
                    if let Some(parent) = parent {
                        entity.insert(ChildOf(parent));
                    }
                    if rng.chance(20) {
                        entity.insert(GhostNode);
                    }
                    if let Some(z) = rng.maybe(25) {
                        entity.insert(ZIndex(z));
                    }
                    if let Some(z) = rng.maybe(15) {
                        entity.insert(GlobalZIndex(z));
                    }
                    if layers && rng.chance(20) {
                        entity.insert(UiLayer(layer(rng)));
                    }
                    entities.push(entity.id());
                }
                3 | 4 => {
                    let entity = pick(rng);
                    match rng.maybe(60) {
                        Some(z) => world.entity_mut(entity).insert(ZIndex(z)),
                        None => world.entity_mut(entity).remove::<ZIndex>(),
                    };
                }
                5 | 6 => {
                    let entity = pick(rng);
                    match rng.maybe(60) {
                        Some(z) => world.entity_mut(entity).insert(GlobalZIndex(z)),
                        None => world.entity_mut(entity).remove::<GlobalZIndex>(),
                    };
                }
                7 | 8 if layers => {
                    let entity = pick(rng);
                    if rng.chance(60) {
                        world.entity_mut(entity).insert(UiLayer(layer(rng)));
                    } else {
                        world.entity_mut(entity).remove::<UiLayer>();
                    }
                }
                9 | 10 => {
                    let entity = pick(rng);
                    let parent = rng.chance(80).then(|| pick(rng));
                    match parent {
                        Some(parent) if !is_ancestor(world, entity, parent) => {
                            world.entity_mut(entity).insert(ChildOf(parent));
                        }
                        Some(_) => {}
                        None => {
                            world.entity_mut(entity).remove::<ChildOf>();
                        }
                    }
                }
                11 => {
                    world.despawn(pick(rng));
                }
                _ => {}
            }
        }

        fn run(seed: u64, layers: bool) {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut world = World::default();
            world.init_resource::<UiStack>();
            let mut schedule = Schedule::default();
            schedule.add_systems(ui_stack_system);
            let mut entities = Vec::new();
            for frame in 0..12 {
                let steps = if frame == 0 {
                    5 + rng.below(20)
                } else {
                    rng.below(4)
                };
                for _ in 0..steps {
                    step(&mut rng, &mut world, &mut entities, layers);
                }
                schedule.run(&mut world);
                if let Err(error) = check(&mut world) {
                    panic!("seed {seed}, frame {frame}: {error}");
                }
                let before = world.resource::<UiStack>().iter().collect::<Vec<_>>();
                world.clear_trackers();
                schedule.run(&mut world);
                assert!(
                    world.resource::<UiStack>().iter().eq(before),
                    "seed {seed}, frame {frame}: the stack moved on an idle frame"
                );
                let mut changed = world.query_filtered::<(), Changed<ComputedStackIndex>>();
                assert_eq!(
                    changed.iter(&world).count(),
                    0,
                    "seed {seed}, frame {frame}: an idle frame changed a stack index"
                );
            }
        }

        #[test]
        fn random_trees_without_layers_match_the_reference_order() {
            for seed in 0..300 {
                run(seed, false);
            }
        }

        #[test]
        fn random_layered_trees_match_the_reference_order() {
            for seed in 0..300 {
                run(seed, true);
            }
        }
    }
}
