//! A headless tooltip popup, placed next to an anchor with [`Popover`].

use accesskit::{NodeId, Role};
use bevy_a11y::AccessibilityNode;
use bevy_app::{App, Plugin, PostUpdate};
use bevy_ecs::{
    change_detection::DetectChanges,
    component::Component,
    entity::Entity,
    hierarchy::{ChildOf, Children},
    lifecycle::{Remove, RemovedComponents},
    observer::On,
    query::{Added, Changed, With},
    reflect::ReflectComponent,
    schedule::IntoScheduleConfigs,
    system::{Commands, Query},
    world::{EntityWorldMut, Ref},
};
use bevy_picking::Pickable;
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_ui::{GlobalZIndex, OverrideClip};

use crate::popover::{
    position_popover, Popover, PopoverAlign, PopoverAnchor, PopoverPlacement, PopoverSide,
};

/// The [`GlobalZIndex`] of tooltip popups. It is above dialogs, menus and drag proxies, which
/// use 200 and below.
pub const TOOLTIP_Z_INDEX: i32 = 300;

const TOOLTIP_WINDOW_MARGIN: f32 = 4.0;

/// A popup placed next to its [`PopoverAnchor`], drawn above other popups and outside clipping
/// containers, that describes the anchor's [`AccessibilityNode`]. Content without its own
/// [`Pickable`] ignores the pointer.
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component, Default, Clone, Debug, PartialEq)]
#[require(
    Popover,
    PopoverAnchor,
    Pickable::IGNORE,
    GlobalZIndex(TOOLTIP_Z_INDEX),
    OverrideClip,
    AccessibilityNode(accesskit::Node::new(Role::Tooltip))
)]
pub struct TooltipPopup {
    /// The side of the anchor where the tooltip is shown when there is room for it.
    pub side: PopoverSide,
    /// The distance between the anchor and the tooltip, in logical pixels.
    pub gap: f32,
}

impl Default for TooltipPopup {
    fn default() -> Self {
        Self {
            side: PopoverSide::Top,
            gap: 4.0,
        }
    }
}

impl TooltipPopup {
    /// The [`Popover`] placements for this tooltip. The tooltip is centered on the preferred side
    /// when it fits, then aligned with either end of the anchor, then the same on the opposite side.
    pub fn popover(&self) -> Popover {
        let mut positions = Vec::with_capacity(6);
        for side in [self.side, self.side.mirror()] {
            for align in [PopoverAlign::Center, PopoverAlign::Start, PopoverAlign::End] {
                positions.push(PopoverPlacement {
                    side,
                    align,
                    gap: self.gap,
                });
            }
        }
        Popover {
            positions,
            window_margin: TOOLTIP_WINDOW_MARGIN,
        }
    }
}

fn sync_tooltip_popover(
    mut q_tooltips: Query<(&TooltipPopup, &mut Popover), Changed<TooltipPopup>>,
) {
    for (tooltip, mut popover) in q_tooltips.iter_mut() {
        let updated = tooltip.popover();
        if *popover != updated {
            *popover = updated;
        }
    }
}

fn make_tooltip_content_unpickable(
    q_new_tooltips: Query<Entity, Added<TooltipPopup>>,
    q_moved: Query<Entity, Changed<ChildOf>>,
    q_tooltips: Query<(), With<TooltipPopup>>,
    q_parent: Query<&ChildOf>,
    q_children: Query<&Children>,
    q_pickable: Query<(), With<Pickable>>,
    mut commands: Commands,
) {
    let mut ignore = |entity: Entity| {
        if !q_pickable.contains(entity) {
            commands.entity(entity).try_insert(Pickable::IGNORE);
        }
    };
    for tooltip in q_new_tooltips.iter() {
        q_children.iter_descendants(tooltip).for_each(&mut ignore);
    }
    for entity in q_moved.iter() {
        if q_tooltips.contains(entity)
            || !q_parent
                .iter_ancestors(entity)
                .any(|ancestor| q_tooltips.contains(ancestor))
        {
            continue;
        }
        ignore(entity);
        q_children.iter_descendants(entity).for_each(&mut ignore);
    }
}

#[derive(Component, Clone, Copy, Debug, PartialEq)]
struct TooltipDescribes(Entity);

fn add_description(commands: &mut Commands, anchor: Entity, id: NodeId) {
    commands
        .entity(anchor)
        .queue_silenced(move |mut entity: EntityWorldMut| {
            if let Some(mut node) = entity.get_mut::<AccessibilityNode>()
                && !node.described_by().contains(&id)
            {
                node.push_described_by(id);
            }
        });
}

fn remove_description(commands: &mut Commands, anchor: Entity, id: NodeId) {
    commands
        .entity(anchor)
        .queue_silenced(move |mut entity: EntityWorldMut| {
            if let Some(mut node) = entity.get_mut::<AccessibilityNode>()
                && node.described_by().contains(&id)
            {
                let remaining: Vec<NodeId> = node
                    .described_by()
                    .iter()
                    .copied()
                    .filter(|other| *other != id)
                    .collect();
                node.set_described_by(remaining);
            }
        });
}

fn update_tooltip_descriptions(
    q_tooltips: Query<
        (
            Entity,
            Ref<TooltipPopup>,
            Ref<PopoverAnchor>,
            Option<Ref<ChildOf>>,
            Option<&TooltipDescribes>,
        ),
        With<TooltipPopup>,
    >,
    q_changed_nodes: Query<(), Changed<AccessibilityNode>>,
    mut removed_parents: RemovedComponents<ChildOf>,
    mut commands: Commands,
) {
    let removed_parents: Vec<Entity> = removed_parents.read().collect();
    for (tooltip, popup, anchor, parent, describes) in q_tooltips.iter() {
        let target = match *anchor {
            PopoverAnchor::Parent => parent.as_ref().map(|parent| parent.parent()),
            PopoverAnchor::Entity(anchor) => Some(anchor),
            PopoverAnchor::Point(_) => None,
        };
        let changed = popup.is_added()
            || anchor.is_changed()
            || parent.as_ref().is_some_and(DetectChanges::is_changed)
            || removed_parents.contains(&tooltip)
            || target.is_some_and(|target| q_changed_nodes.contains(target));
        if !changed {
            continue;
        }
        let anchor = target;
        let id = NodeId(tooltip.to_bits());
        let previous = describes.map(|describes| describes.0);
        if previous != anchor {
            if let Some(previous) = previous {
                remove_description(&mut commands, previous, id);
            }
            match anchor {
                Some(anchor) => commands.entity(tooltip).insert(TooltipDescribes(anchor)),
                None => commands.entity(tooltip).remove::<TooltipDescribes>(),
            };
        }
        if let Some(anchor) = anchor {
            add_description(&mut commands, anchor, id);
        }
    }
}

fn remove_tooltip_description(
    remove: On<Remove<TooltipPopup>>,
    q_describes: Query<&TooltipDescribes>,
    mut commands: Commands,
) {
    let tooltip = remove.entity;
    if let Ok(describes) = q_describes.get(tooltip) {
        remove_description(&mut commands, describes.0, NodeId(tooltip.to_bits()));
        commands.entity(tooltip).try_remove::<TooltipDescribes>();
    }
}

/// Plugin that adds the systems and observers for [`TooltipPopup`].
pub struct TooltipPopupPlugin;

impl Plugin for TooltipPopupPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            (
                sync_tooltip_popover.before(position_popover),
                make_tooltip_content_unpickable,
                update_tooltip_descriptions,
            ),
        )
        .add_observer(remove_tooltip_description);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(TooltipPopupPlugin);
        app
    }

    fn described_by(app: &App, entity: Entity) -> Vec<NodeId> {
        app.world()
            .get::<AccessibilityNode>(entity)
            .unwrap()
            .described_by()
            .to_vec()
    }

    #[test]
    fn tooltip_has_the_tooltip_role() {
        let mut app = app();
        let tooltip = app.world_mut().spawn(TooltipPopup::default()).id();
        app.update();
        let node = app.world().get::<AccessibilityNode>(tooltip).unwrap();
        assert_eq!(node.role(), Role::Tooltip);
    }

    #[test]
    fn tooltip_content_ignores_the_pointer_unless_it_sets_its_own_pickable() {
        let mut app = app();
        let tooltip = app.world_mut().spawn(TooltipPopup::default()).id();
        let child = app.world_mut().spawn(ChildOf(tooltip)).id();
        let grandchild = app.world_mut().spawn(ChildOf(child)).id();
        let own = app
            .world_mut()
            .spawn((Pickable::default(), ChildOf(tooltip)))
            .id();
        app.update();
        for entity in [tooltip, child, grandchild] {
            assert_eq!(app.world().get::<Pickable>(entity), Some(&Pickable::IGNORE));
        }
        assert_eq!(app.world().get::<Pickable>(own), Some(&Pickable::default()));

        let late = app.world_mut().spawn(ChildOf(grandchild)).id();
        app.update();
        assert_eq!(app.world().get::<Pickable>(late), Some(&Pickable::IGNORE));
    }

    #[test]
    fn an_idle_frame_changes_nothing() {
        let mut app = app();
        let anchor = app
            .world_mut()
            .spawn(AccessibilityNode(accesskit::Node::new(Role::Button)))
            .id();
        let tooltip = app
            .world_mut()
            .spawn((TooltipPopup::default(), PopoverAnchor::Entity(anchor)))
            .id();
        app.world_mut().spawn(ChildOf(tooltip));
        app.update();
        app.update();

        let before = app.world_mut().change_tick();
        let entities = app.world().entities().count_spawned();
        app.update();
        let world = app.world_mut();
        let this_run = world.read_change_tick();
        let changed = |tick: bevy_ecs::change_detection::Tick| tick.is_newer_than(before, this_run);
        let mut q_pickable = world.query::<Ref<Pickable>>();
        assert!(q_pickable
            .iter(world)
            .all(|pickable| !changed(pickable.last_changed())));
        let mut q_node = world.query::<Ref<AccessibilityNode>>();
        assert!(q_node.iter(world).all(|node| !changed(node.last_changed())));
        let mut q_describes = world.query::<Ref<TooltipDescribes>>();
        assert!(q_describes
            .iter(world)
            .all(|describes| !changed(describes.last_changed())));
        assert_eq!(world.entities().count_spawned(), entities);
    }

    #[test]
    fn placements_try_the_preferred_side_then_the_opposite_side() {
        let mut app = app();
        let tooltip = app
            .world_mut()
            .spawn(TooltipPopup {
                side: PopoverSide::Left,
                gap: 6.0,
            })
            .id();
        app.update();
        let popover = app.world().get::<Popover>(tooltip).unwrap();
        let placements: Vec<_> = popover
            .positions
            .iter()
            .map(|p| (p.side, p.align))
            .collect();
        assert_eq!(
            placements,
            vec![
                (PopoverSide::Left, PopoverAlign::Center),
                (PopoverSide::Left, PopoverAlign::Start),
                (PopoverSide::Left, PopoverAlign::End),
                (PopoverSide::Right, PopoverAlign::Center),
                (PopoverSide::Right, PopoverAlign::Start),
                (PopoverSide::Right, PopoverAlign::End),
            ]
        );
        assert!(popover.positions.iter().all(|p| p.gap == 6.0));
    }

    #[test]
    fn anchor_is_described_by_its_tooltip() {
        let mut app = app();
        let anchor = app
            .world_mut()
            .spawn(AccessibilityNode(accesskit::Node::new(Role::Button)))
            .id();
        let tooltip = app
            .world_mut()
            .spawn((TooltipPopup::default(), PopoverAnchor::Entity(anchor)))
            .id();
        let child_tooltip = app
            .world_mut()
            .spawn((TooltipPopup::default(), ChildOf(anchor)))
            .id();
        app.update();
        assert_eq!(
            described_by(&app, anchor),
            vec![NodeId(tooltip.to_bits()), NodeId(child_tooltip.to_bits())]
        );

        app.world_mut().entity_mut(tooltip).despawn();
        app.update();
        assert_eq!(
            described_by(&app, anchor),
            vec![NodeId(child_tooltip.to_bits())]
        );
    }

    fn button(app: &mut App) -> Entity {
        app.world_mut()
            .spawn(AccessibilityNode(accesskit::Node::new(Role::Button)))
            .id()
    }

    #[test]
    fn description_waits_for_the_anchor_accessibility_node() {
        let mut app = app();
        let anchor = app.world_mut().spawn_empty().id();
        let tooltip = app
            .world_mut()
            .spawn((TooltipPopup::default(), PopoverAnchor::Entity(anchor)))
            .id();
        app.update();
        app.update();
        app.world_mut()
            .entity_mut(anchor)
            .insert(AccessibilityNode(accesskit::Node::new(Role::Button)));
        app.update();
        assert_eq!(described_by(&app, anchor), vec![NodeId(tooltip.to_bits())]);
    }

    #[test]
    fn description_follows_anchor_changes_and_parent_loss() {
        let mut app = app();
        let first = button(&mut app);
        let second = button(&mut app);
        let tooltip = app
            .world_mut()
            .spawn((TooltipPopup::default(), ChildOf(first)))
            .id();
        let id = NodeId(tooltip.to_bits());
        app.update();
        assert_eq!(described_by(&app, first), vec![id]);

        app.world_mut()
            .entity_mut(tooltip)
            .insert(PopoverAnchor::Entity(second));
        app.update();
        assert!(described_by(&app, first).is_empty());
        assert_eq!(described_by(&app, second), vec![id]);

        app.world_mut()
            .entity_mut(tooltip)
            .insert(PopoverAnchor::Parent);
        app.update();
        assert!(described_by(&app, second).is_empty());
        assert_eq!(described_by(&app, first), vec![id]);

        app.world_mut().entity_mut(tooltip).remove::<ChildOf>();
        app.update();
        assert!(described_by(&app, first).is_empty());

        app.world_mut()
            .entity_mut(tooltip)
            .insert(PopoverAnchor::Entity(second));
        app.update();
        app.world_mut().entity_mut(tooltip).despawn();
        app.update();
        assert!(described_by(&app, second).is_empty());
    }

    #[test]
    fn tooltip_popup_requires_override_clip() {
        let mut app = app();
        let tooltip = app.world_mut().spawn(TooltipPopup::default()).id();
        assert!(app.world().entity(tooltip).contains::<OverrideClip>());
    }
}
