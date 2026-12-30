//! This module contains the systems that update the stored UI nodes stack

use crate::{GhostNode, GlobalZIndex, ZIndex};
use bevy_ecs::{entity::EntityHashSet, prelude::*};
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
    /// Number of non-lifted descendants for each UI node.
    descendant_counts: Vec<u32>,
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

    pub fn descendants(&self, index: usize) -> &[Entity] {
        &self.uinodes[index + 1..=index + self.descendant_counts[index] as usize]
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
    mut local_cache: Local<Vec<(Entity, i32, Option<&'static Children>, bool, Option<i32>)>>,
    mut stack_roots: Local<Vec<((Entity, Option<i32>), StackRoot, Range<usize>)>>,
    mut stack_lists: Local<Vec<(StackRoot, Range<usize>)>>,
    mut nodes: Local<Vec<Entity>>,
    mut stack_root_order: Local<HashMap<(Entity, Option<i32>), usize>>,
    mut removed_zindices: Local<EntityHashSet>,
    mut removed_global_zindices: Local<EntityHashSet>,
    mut changed_zindices: Local<Vec<i32>>,
    mut subtree_buffers: Local<(Vec<usize>, Vec<usize>, Vec<usize>)>,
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
    mut update_query: Query<&mut ComputedStackIndex, Without<GhostNode>>,
    mut ghost_query: Query<&mut ComputedStackIndex, With<GhostNode>>,
) {
    let mut child_buffer = core::mem::take(&mut *local_cache)
        .into_iter()
        .map(|_| unreachable!())
        .collect();

    // `subtree_ends[i]` is the end of the range of `nodes` containing `nodes[i]` and its descendants.
    let (subtree_ends, unsorted_indices, open_ancestors) = &mut *subtree_buffers;

    removed_zindices.clear();
    removed_zindices.extend(zindex_removals.read());
    removed_global_zindices.clear();
    removed_global_zindices.extend(global_zindex_removals.read());

    for root_entity in ui_root_nodes.iter() {
        let Ok((children, is_ghost, global_zindex, zindex, _)) = ui_children.get(root_entity)
        else {
            continue;
        };
        let mut stack_root = StackRoot {
            global_z: global_zindex.as_ref().map_or(0, |z| z.0),
            local_z: zindex.as_ref().map_or(0, |z| z.0),
            new_or_changed: false,
            previous_index: 0,
            partition: None,
            lift_pos: 0,
            depth: 0,
        };
        let lists_start = stack_lists.len();
        let unsorted_index = nodes.len();
        if !is_ghost {
            stack_root.partition = Some(root_entity);
            stack_lists.push((stack_root, nodes.len()..nodes.len() + 1));
            nodes.push(root_entity);
            subtree_ends.push(0);
        }
        let mut changed = global_zindex.as_ref().is_some_and(Ref::is_changed)
            || zindex.as_ref().is_some_and(Ref::is_changed)
            || removed_zindices.contains(&root_entity)
            || removed_global_zindices.contains(&root_entity);
        changed_zindices.clear();
        if let Some(children) = children {
            changed |= update_uistack_recursive(
                &mut child_buffer,
                children,
                Some(stack_root),
                is_ghost,
                is_ghost && global_zindex.is_none() && zindex.is_none(),
                &ui_children,
                &mut stack_lists,
                &mut nodes,
                subtree_ends,
                &removed_zindices,
                &removed_global_zindices,
                &mut changed_zindices,
            );
        }
        if !is_ghost {
            subtree_ends[unsorted_index] = nodes.len();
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
        ui_stack.uinodes.extend_from_slice(&nodes[range.clone()]);
        unsorted_indices.extend(range);
        let end = ui_stack.uinodes.len();
        ui_stack.partition.push(start..end);
    }
    nodes.clear();

    // A node's descendants are the nodes directly following it in the stack that were also inside
    // its subtree's range before the stack was sorted.
    ui_stack.descendant_counts.clear();
    ui_stack.descendant_counts.resize(unsorted_indices.len(), 0);
    for (index, &unsorted_index) in unsorted_indices.iter().enumerate() {
        while let Some(&ancestor) = open_ancestors.last() {
            let ancestor_unsorted_index = unsorted_indices[ancestor];
            if (ancestor_unsorted_index..subtree_ends[ancestor_unsorted_index])
                .contains(&unsorted_index)
            {
                break;
            }
            ui_stack.descendant_counts[ancestor] = (index - ancestor - 1) as u32;
            open_ancestors.pop();
        }
        open_ancestors.push(index);
    }
    for ancestor in open_ancestors.drain(..) {
        ui_stack.descendant_counts[ancestor] = (unsorted_indices.len() - ancestor - 1) as u32;
    }
    subtree_ends.clear();
    unsorted_indices.clear();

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

fn update_uistack_recursive<'a>(
    child_buffer: &mut Vec<(Entity, i32, Option<&'a Children>, bool, Option<i32>)>,
    children: &'a Children,
    stack_root: Option<StackRoot>,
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
    stack_lists: &mut Vec<(StackRoot, Range<usize>)>,
    nodes: &mut Vec<Entity>,
    subtree_ends: &mut Vec<usize>,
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
        let child_changed = global_zindex.as_ref().is_some_and(Ref::is_changed)
            || removed_global_zindices.contains(&child_entity)
            || (children_are_roots
                && (zindex.as_ref().is_some_and(Ref::is_changed)
                    || removed_zindices.contains(&child_entity)
                    || child_of.as_ref().is_some_and(Ref::is_changed)));
        if is_ghost && global_zindex.is_none() && zindex.is_none() {
            changed |= child_changed;
            if let Some(children) = children {
                changed |= update_uistack_recursive(
                    child_buffer,
                    children,
                    None,
                    children_are_roots,
                    use_child_zindex,
                    ui_children,
                    stack_lists,
                    nodes,
                    subtree_ends,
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
            ));
        }
    }
    let Some(stack_root) = stack_root else {
        return changed;
    };
    let end = child_buffer.len();

    child_buffer[start..end].sort_by_key(|child| child.1);

    for index in start..end {
        let (child_entity, zindex, maybe_children, is_ghost, global_zindex) = child_buffer[index];
        let mut child_root = stack_root;
        if use_child_zindex {
            child_root.local_z = zindex;
        }
        if let Some(global_zindex) = global_zindex {
            child_root.global_z = global_zindex;
            child_root.partition = None;
            if !children_are_roots {
                child_root.lift_pos = nodes.len() as u32;
                child_root.depth += 1;
            }
        }
        let unsorted_index = nodes.len();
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
            subtree_ends.push(0);
        }
        if let Some(children) = maybe_children
            && update_uistack_recursive(
                child_buffer,
                children,
                Some(child_root),
                false,
                false,
                ui_children,
                stack_lists,
                nodes,
                subtree_ends,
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
        if !is_ghost {
            subtree_ends[unsorted_index] = nodes.len();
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
        hierarchy::ChildOf,
        schedule::Schedule,
        system::Commands,
        world::{CommandQueue, World},
    };

    use crate::{ComputedUiTargetCamera, GhostNode, GlobalZIndex, Node, UiStack, ZIndex};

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
    fn descendants_without_a_different_global_zindex_stay_contiguous() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let before = world.spawn((Node::default(), ChildOf(r))).id();
        let parent = world.spawn((Node::default(), ChildOf(r))).id();
        let a = world.spawn((Node::default(), ChildOf(parent))).id();
        let same_layer = world
            .spawn((Node::default(), ChildOf(parent), GlobalZIndex(0)))
            .id();
        let lifted = world
            .spawn((Node::default(), ChildOf(parent), GlobalZIndex(1)))
            .id();
        let lifted_child = world.spawn((Node::default(), ChildOf(lifted))).id();
        let b = world.spawn((Node::default(), ChildOf(parent))).id();
        let b_child = world.spawn((Node::default(), ChildOf(b))).id();
        let after = world.spawn((Node::default(), ChildOf(r))).id();

        for _ in 0..2 {
            schedule.run(&mut world);
            assert_eq!(
                world.resource::<UiStack>().iter().collect::<Vec<_>>(),
                vec![
                    r,
                    before,
                    parent,
                    a,
                    same_layer,
                    b,
                    b_child,
                    after,
                    lifted,
                    lifted_child
                ]
            );
            let ui_stack = world.resource::<UiStack>();
            assert_eq!(
                (0..ui_stack.len())
                    .map(|index| ui_stack.descendants(index).len())
                    .collect::<Vec<_>>(),
                vec![9, 0, 4, 0, 0, 1, 0, 0, 1, 0]
            );
            assert_eq!(ui_stack.descendants(2), [a, same_layer, b, b_child]);
        }
    }

    #[test]
    fn descendants_include_nodes_returning_to_an_ancestor_layer() {
        let mut world = World::default();
        world.init_resource::<UiStack>();

        let mut schedule = Schedule::default();
        schedule.add_systems(ui_stack_system);

        let r = world.spawn(Node::default()).id();
        let parent = world.spawn((Node::default(), ChildOf(r))).id();
        let a = world.spawn((Node::default(), ChildOf(parent))).id();
        let lifted = world
            .spawn((Node::default(), ChildOf(parent), GlobalZIndex(1)))
            .id();
        let returned = world
            .spawn((Node::default(), ChildOf(lifted), GlobalZIndex(0)))
            .id();
        let ghost = world.spawn((GhostNode, ChildOf(parent))).id();
        let b = world.spawn((Node::default(), ChildOf(ghost))).id();
        let after = world.spawn((Node::default(), ChildOf(r))).id();

        schedule.run(&mut world);
        let ui_stack = world.resource::<UiStack>();
        assert_eq!(
            ui_stack.iter().collect::<Vec<_>>(),
            vec![r, parent, a, returned, b, after, lifted]
        );
        assert_eq!(
            (0..ui_stack.len())
                .map(|index| ui_stack.descendants(index).len())
                .collect::<Vec<_>>(),
            vec![6, 3, 0, 0, 0, 0, 0]
        );
    }
}
