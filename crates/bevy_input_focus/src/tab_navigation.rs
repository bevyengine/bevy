//! This module provides a framework for handling linear tab-key navigation in Bevy applications.
//!
//! The rules of tabbing are derived from the HTML specification, and are as follows:
//!
//! * An index >= 0 means that the entity is tabbable via sequential navigation.
//!   The order of tabbing is determined by the index, with lower indices being tabbed first.
//!   If two entities have the same index, then the order is determined by the order of
//!   the entities in the ECS hierarchy (as determined by Parent/Child).
//! * An index < 0 means that the entity is not reachable via sequential navigation, but
//!   can still be focused via direct selection.
//! * A [`Focusable`] entity without a [`TabIndex`] has an implicit index of zero.
//!
//! Tabbable entities must be descendants of a [`TabGroup`] entity, which is a component that
//! marks a tree of entities as containing tabbable elements. The order of tab groups
//! is determined by the [`TabGroup::order`] field, with lower orders being tabbed first. Modal tab groups
//! are used for UI elements that should only tab within themselves, such as modal dialog boxes.
//!
//! To enable automatic tabbing, add the
//! [`TabNavigationPlugin`] and [`InputDispatchPlugin`](crate::InputDispatchPlugin) to your app.
//! This will install a keyboard event observer on the primary window which automatically handles
//! tab navigation for you.
//!
//! Alternatively, if you want to have more control over tab navigation, or are using an input-action-mapping framework,
//! you can use the [`TabNavigation`] system parameter directly instead.
//! This object can be injected into your systems, and provides a [`navigate`](`TabNavigation::navigate`) method which can be
//! used to navigate between focusable entities.

use alloc::vec::Vec;
use bevy_app::{App, Plugin, Startup};
use bevy_camera::visibility::InheritedVisibility;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    hierarchy::{ChildOf, Children},
    observer::On,
    query::{Has, With, Without},
    system::{Commands, Query, Res, ResMut, SystemParam},
};
use bevy_input::{
    keyboard::{KeyCode, KeyboardInput},
    ButtonInput, ButtonState,
};
use bevy_window::PrimaryWindow;
use log::warn;
use thiserror::Error;

use crate::{FocusCause, Focusable, FocusedInput, InputFocus, InputFocusVisible};

#[cfg(feature = "bevy_reflect")]
use {
    bevy_ecs::prelude::ReflectComponent,
    bevy_reflect::{prelude::*, Reflect},
};

/// A component which controls an entity's sequential-navigation order.
///
/// Note that you must also add the [`TabGroup`] component to the entity's ancestor in order
/// for this component to have any effect.
#[derive(Debug, Default, Component, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[require(Focusable)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, Default, Component, PartialEq, Clone)
)]
pub struct TabIndex(pub i32);

/// A component used to mark a tree of entities as containing tabbable elements.
#[derive(Debug, Default, Component, Copy, Clone)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, Default, Component, Clone)
)]
pub struct TabGroup {
    /// The order of the tab group relative to other tab groups.
    pub order: i32,

    /// Whether this is a 'modal' group. If true, then tabbing within the group (that is,
    /// if the current focus entity is a child of this group) will cycle through the children
    /// of this group. If false, then tabbing within the group will cycle through all non-modal
    /// tab groups.
    pub modal: bool,
}

impl TabGroup {
    /// Create a new tab group with the given order.
    pub fn new(order: i32) -> Self {
        Self {
            order,
            modal: false,
        }
    }

    /// Create a modal tab group.
    pub fn modal() -> Self {
        Self {
            order: 0,
            modal: true,
        }
    }
}

/// A navigation action that users might take to navigate your user interface in a cyclic fashion.
///
/// These values are consumed by the [`TabNavigation`] system param.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, Clone, PartialEq)
)]
pub enum NavAction {
    /// Navigate to the next focusable entity, wrapping around to the beginning if at the end.
    ///
    /// This is commonly triggered by pressing the Tab key.
    #[default]
    Next,
    /// Navigate to the previous focusable entity, wrapping around to the end if at the beginning.
    ///
    /// This is commonly triggered by pressing Shift+Tab.
    Previous,
    /// Navigate to the first focusable entity.
    ///
    /// This is commonly triggered by pressing Home.
    First,
    /// Navigate to the last focusable entity.
    ///
    /// This is commonly triggered by pressing End.
    Last,
}

/// An error that can occur during [tab navigation](crate::tab_navigation).
#[derive(Debug, Error, PartialEq, Eq, Clone)]
pub enum TabNavigationError {
    /// No tab groups were found.
    #[error("No tab groups found")]
    NoTabGroups,
    /// No focusable entities were found.
    #[error("No focusable entities found")]
    NoFocusableEntities,
    /// Could not navigate to the next focusable entity.
    ///
    /// This can occur if your tab groups are malformed.
    #[error("Failed to navigate to next focusable entity")]
    FailedToNavigateToNextFocusableEntity,
    /// No tab group for the current focus entity was found.
    #[error("No tab group found for currently focused entity {previous_focus}. Users will not be able to navigate back to this entity.")]
    NoTabGroupForCurrentFocus {
        /// The entity that was previously focused,
        /// and is missing its tab group.
        previous_focus: Entity,
        /// The new entity that will be focused.
        ///
        /// If you want to recover from this error, set [`InputFocus`] to this entity.
        new_focus: Entity,
    },
}

/// An injectable helper object that provides tab navigation functionality.
#[doc(hidden)]
#[derive(SystemParam)]
pub struct TabNavigation<'w, 's> {
    // Query for tab groups.
    tabgroup_query: Query<'w, 's, (Entity, &'static TabGroup, &'static Children)>,
    // Query for tab indices.
    tabindex_query: Query<
        'w,
        's,
        (
            Entity,
            Has<Focusable>,
            Option<&'static TabIndex>,
            Option<&'static Children>,
            Option<&'static InheritedVisibility>,
        ),
        Without<TabGroup>,
    >,
    // Query for parents.
    parent_query: Query<'w, 's, &'static ChildOf>,
}

impl TabNavigation<'_, '_> {
    /// Navigate to the desired focusable entity, relative to the current focused entity.
    ///
    /// Change the [`NavAction`] to navigate in a different direction.
    /// Focusable entities are determined by the presence of the [`Focusable`] component.
    ///
    /// If there is no currently focused entity, then this function will return either the first
    /// or last focusable entity, depending on the direction of navigation. For example, if
    /// `action` is `Next` and no focusable entities are found, then this function will return
    /// the first focusable entity.
    pub fn navigate(
        &self,
        focus: &InputFocus,
        action: NavAction,
    ) -> Result<Entity, TabNavigationError> {
        // If there are no tab groups, then there are no focusable entities.
        if self.tabgroup_query.is_empty() {
            return Err(TabNavigationError::NoTabGroups);
        }

        // Start by identifying which tab group we are in. Mainly what we want to know is if
        // we're in a modal group, which may be further up than the nearest group.
        let tabgroup = focus.get().and_then(|focus_ent| {
            let ancestor_groups = || {
                self.parent_query
                    .iter_ancestors(focus_ent)
                    .filter_map(|entity| {
                        self.tabgroup_query
                            .get(entity)
                            .ok()
                            .map(|(_, tg, _)| (entity, tg))
                    })
            };
            ancestor_groups()
                .find(|(_, tg)| tg.modal)
                .or_else(|| ancestor_groups().next())
        });

        self.navigate_internal(focus.get(), action, tabgroup)
    }

    /// Initialize focus to a focusable child of a container, either the first or last
    /// depending on [`NavAction`]. This assumes that the parent entity has a [`TabGroup`]
    /// component.
    ///
    /// Focusable entities are determined by the presence of the [`Focusable`] component.
    pub fn initialize(
        &self,
        parent: Entity,
        action: NavAction,
    ) -> Result<Entity, TabNavigationError> {
        // If there are no tab groups, then there are no focusable entities.
        if self.tabgroup_query.is_empty() {
            return Err(TabNavigationError::NoTabGroups);
        }

        // Look for the tab group on the parent entity.
        match self.tabgroup_query.get(parent) {
            Ok(tabgroup) => self.navigate_internal(None, action, Some((parent, tabgroup.1))),
            Err(_) => Err(TabNavigationError::NoTabGroups),
        }
    }

    pub fn navigate_internal(
        &self,
        focus: Option<Entity>,
        action: NavAction,
        tabgroup: Option<(Entity, &TabGroup)>,
    ) -> Result<Entity, TabNavigationError> {
        let navigation_result = self.navigate_in_group(tabgroup, focus, action);

        match navigation_result {
            Ok(entity) => {
                if let Some(previous_focus) = focus
                    && tabgroup.is_none()
                {
                    Err(TabNavigationError::NoTabGroupForCurrentFocus {
                        previous_focus,
                        new_focus: entity,
                    })
                } else {
                    Ok(entity)
                }
            }
            Err(e) => Err(e),
        }
    }

    fn navigate_in_group(
        &self,
        tabgroup: Option<(Entity, &TabGroup)>,
        focus: Option<Entity>,
        action: NavAction,
    ) -> Result<Entity, TabNavigationError> {
        // List of all focusable entities found.
        let mut focusable: Vec<(Entity, TabIndex, usize)> =
            Vec::with_capacity(self.tabindex_query.iter().len());

        match tabgroup {
            Some((tg_entity, tg)) if tg.modal => {
                // We're in a modal tab group, then gather all tab indices in that group.
                if let Ok((_, _, children)) = self.tabgroup_query.get(tg_entity) {
                    for child in children.iter() {
                        self.gather_focusable(&mut focusable, *child, 0, true);
                    }
                }
            }
            _ => {
                // Otherwise, gather all tab indices in all non-modal tab groups.
                let mut tab_groups: Vec<(Entity, TabGroup)> = self
                    .tabgroup_query
                    .iter()
                    .filter(|(_, tg, _)| !tg.modal)
                    .map(|(e, tg, _)| (e, *tg))
                    .collect();
                // Stable sort by group order
                tab_groups.sort_by_key(|(_, tg)| tg.order);

                // Search group descendants
                tab_groups
                    .iter()
                    .enumerate()
                    .for_each(|(idx, (tg_entity, _))| {
                        self.gather_focusable(&mut focusable, *tg_entity, idx, false);
                    });
            }
        }

        if focusable.is_empty() {
            return Err(TabNavigationError::NoFocusableEntities);
        }

        // Sort by TabGroup and then TabIndex
        focusable.sort_by(|(_, a_tab_idx, a_group), (_, b_tab_idx, b_group)| {
            if a_group == b_group {
                a_tab_idx.cmp(b_tab_idx)
            } else {
                a_group.cmp(b_group)
            }
        });

        let index = focusable.iter().position(|e| Some(e.0) == focus);
        let count = focusable.len();
        let next = match (index, action) {
            (Some(idx), NavAction::Next) => (idx + 1).rem_euclid(count),
            (Some(idx), NavAction::Previous) => (idx + count - 1).rem_euclid(count),
            (None, NavAction::Next) | (_, NavAction::First) => 0,
            (None, NavAction::Previous) | (_, NavAction::Last) => count - 1,
        };
        match focusable.get(next) {
            Some((entity, _, _)) => Ok(*entity),
            None => Err(TabNavigationError::FailedToNavigateToNextFocusableEntity),
        }
    }

    /// Gather all focusable entities in tree order.
    ///
    /// If `enter_groups` is true, this also gathers from non-modal tab groups at any depth.
    fn gather_focusable(
        &self,
        out: &mut Vec<(Entity, TabIndex, usize)>,
        parent: Entity,
        tab_group_idx: usize,
        enter_groups: bool,
    ) {
        if let Ok((entity, focusable, tabindex, children, inherited_visibility)) =
            self.tabindex_query.get(parent)
        {
            // Skip hidden entities and their entire subtree. An entity without an
            // `InheritedVisibility` component (e.g. a non-UI entity) is treated as visible.
            if inherited_visibility.is_none_or(|v| v.get()) {
                if focusable {
                    let tabindex = tabindex.copied().unwrap_or_default();
                    if tabindex.0 >= 0 {
                        out.push((entity, tabindex, tab_group_idx));
                    }
                }
                if let Some(children) = children {
                    for child in children.iter() {
                        // Outside of modal groups, tab groups are handled separately.
                        if enter_groups || self.tabgroup_query.get(*child).is_err() {
                            self.gather_focusable(out, *child, tab_group_idx, enter_groups);
                        }
                    }
                }
            }
        } else if let Ok((_, tabgroup, children)) = self.tabgroup_query.get(parent)
            && !tabgroup.modal
        {
            for child in children.iter() {
                self.gather_focusable(out, *child, tab_group_idx, enter_groups);
            }
        }
    }
}

/// Plugin for navigating between focusable entities using keyboard input.
pub struct TabNavigationPlugin;

impl Plugin for TabNavigationPlugin {
    fn is_unique(&self) -> bool {
        false
    }

    fn build(&self, app: &mut App) {
        if app.is_plugin_added::<Self>() {
            return;
        }
        app.add_systems(Startup, setup_tab_navigation);
    }
}

fn setup_tab_navigation(mut commands: Commands, window: Query<Entity, With<PrimaryWindow>>) {
    for window in window.iter() {
        commands.entity(window).observe(handle_tab_navigation);
    }
}

/// Observer function which handles tab navigation.
///
/// This observer responds to [`KeyCode::Tab`] events and Shift+Tab events,
/// cycling through focusable entities in the order determined by their tab index.
///
/// Any [`TabNavigationError`]s that occur during tab navigation are logged as warnings.
pub fn handle_tab_navigation(
    mut event: On<FocusedInput<KeyboardInput>>,
    nav: TabNavigation,
    mut focus: ResMut<InputFocus>,
    mut visible: ResMut<InputFocusVisible>,
    keys: Res<ButtonInput<KeyCode>>,
) {
    // Tab navigation.
    let key_event = &event.input;
    if key_event.key_code == KeyCode::Tab
        && key_event.state == ButtonState::Pressed
        && !key_event.repeat
    {
        let maybe_next = nav.navigate(
            &focus,
            if keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight) {
                NavAction::Previous
            } else {
                NavAction::Next
            },
        );

        match maybe_next {
            Ok(next) => {
                event.propagate(false);
                focus.set(next, FocusCause::Navigated);
                visible.0 = true;
            }
            Err(e) => {
                warn!("Tab navigation error: {e}");
                // This failure mode is recoverable, but still indicates a problem.
                if let TabNavigationError::NoTabGroupForCurrentFocus { new_focus, .. } = e {
                    event.propagate(false);
                    focus.set(new_focus, FocusCause::Navigated);
                    visible.0 = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy_ecs::{system::SystemState, world::World};
    use bevy_window::Window;

    use super::*;
    use crate::AcquireFocus;

    #[test]
    fn test_tab_navigation() {
        let mut app = App::new();
        let world = app.world_mut();

        let tab_group_entity = world.spawn(TabGroup::new(0)).id();
        let tab_entity_1 = world.spawn((TabIndex(0), ChildOf(tab_group_entity))).id();
        let tab_entity_2 = world.spawn((TabIndex(1), ChildOf(tab_group_entity))).id();

        let mut system_state: SystemState<TabNavigation> = SystemState::new(world);
        let tab_navigation = system_state.get(world).unwrap();
        assert_eq!(tab_navigation.tabgroup_query.iter().count(), 1);
        assert!(tab_navigation.tabindex_query.iter().count() >= 2);

        let next_entity =
            tab_navigation.navigate(&InputFocus::from_entity(tab_entity_1), NavAction::Next);
        assert_eq!(next_entity, Ok(tab_entity_2));

        let prev_entity =
            tab_navigation.navigate(&InputFocus::from_entity(tab_entity_2), NavAction::Previous);
        assert_eq!(prev_entity, Ok(tab_entity_1));

        let first_entity = tab_navigation.navigate(&InputFocus::default(), NavAction::First);
        assert_eq!(first_entity, Ok(tab_entity_1));

        let last_entity = tab_navigation.navigate(&InputFocus::default(), NavAction::Last);
        assert_eq!(last_entity, Ok(tab_entity_2));
    }

    #[test]
    fn focusable_has_implicit_zero_tab_index() {
        let mut world = World::new();
        let tab_group = world.spawn(TabGroup::default()).id();
        let first = world.spawn((TabIndex(-1), ChildOf(tab_group))).id();
        let explicit_zero = world.spawn((TabIndex(0), ChildOf(tab_group))).id();
        let implicit = world.spawn((Focusable, ChildOf(tab_group))).id();
        let explicit = world.spawn((TabIndex(1), ChildOf(tab_group))).id();
        let plain = world.spawn(ChildOf(tab_group)).id();

        let mut system_state: SystemState<TabNavigation> = SystemState::new(&mut world);
        let nav = system_state.get(&world).unwrap();
        assert_eq!(
            nav.navigate(&InputFocus::default(), NavAction::First),
            Ok(explicit_zero)
        );
        assert_eq!(
            nav.navigate(&InputFocus::from_entity(explicit_zero), NavAction::Next),
            Ok(implicit)
        );
        assert_eq!(
            nav.navigate(&InputFocus::from_entity(implicit), NavAction::Next),
            Ok(explicit)
        );
        assert_ne!(
            nav.navigate(&InputFocus::default(), NavAction::First),
            Ok(first)
        );
        assert_ne!(
            nav.navigate(&InputFocus::default(), NavAction::First),
            Ok(plain)
        );
    }

    #[test]
    fn removing_focusable_disables_tab_navigation_without_removing_tab_index() {
        let mut world = World::new();
        let tab_group = world.spawn(TabGroup::default()).id();
        let disabled = world.spawn((TabIndex(0), ChildOf(tab_group))).id();
        let enabled = world.spawn((Focusable, ChildOf(tab_group))).id();
        assert!(world.entity(disabled).contains::<Focusable>());

        world.entity_mut(disabled).remove::<Focusable>();
        assert!(world.entity(disabled).contains::<TabIndex>());

        let mut system_state: SystemState<TabNavigation> = SystemState::new(&mut world);
        let nav = system_state.get(&world).unwrap();
        assert_eq!(
            nav.navigate(&InputFocus::default(), NavAction::First),
            Ok(enabled)
        );
    }

    #[test]
    fn test_tab_navigation_between_groups_is_sorted_by_group() {
        let mut app = App::new();
        let world = app.world_mut();

        let tab_group_1 = world.spawn(TabGroup::new(0)).id();
        let tab_entity_1 = world.spawn((TabIndex(0), ChildOf(tab_group_1))).id();
        let tab_entity_2 = world.spawn((TabIndex(1), ChildOf(tab_group_1))).id();

        let tab_group_2 = world.spawn(TabGroup::new(1)).id();
        let tab_entity_3 = world.spawn((TabIndex(0), ChildOf(tab_group_2))).id();
        let tab_entity_4 = world.spawn((TabIndex(1), ChildOf(tab_group_2))).id();

        let mut system_state: SystemState<TabNavigation> = SystemState::new(world);
        let tab_navigation = system_state.get(world).unwrap();
        assert_eq!(tab_navigation.tabgroup_query.iter().count(), 2);
        assert!(tab_navigation.tabindex_query.iter().count() >= 4);

        let next_entity =
            tab_navigation.navigate(&InputFocus::from_entity(tab_entity_1), NavAction::Next);
        assert_eq!(next_entity, Ok(tab_entity_2));

        let prev_entity =
            tab_navigation.navigate(&InputFocus::from_entity(tab_entity_2), NavAction::Previous);
        assert_eq!(prev_entity, Ok(tab_entity_1));

        let first_entity = tab_navigation.navigate(&InputFocus::default(), NavAction::First);
        assert_eq!(first_entity, Ok(tab_entity_1));

        let last_entity = tab_navigation.navigate(&InputFocus::default(), NavAction::Last);
        assert_eq!(last_entity, Ok(tab_entity_4));

        let next_from_end_of_group_entity =
            tab_navigation.navigate(&InputFocus::from_entity(tab_entity_2), NavAction::Next);
        assert_eq!(next_from_end_of_group_entity, Ok(tab_entity_3));

        let prev_entity_from_start_of_group =
            tab_navigation.navigate(&InputFocus::from_entity(tab_entity_3), NavAction::Previous);
        assert_eq!(prev_entity_from_start_of_group, Ok(tab_entity_2));
    }

    #[test]
    fn tab_navigation_stays_in_modal_group_from_nested_group() {
        let mut world = World::new();
        let outside_group = world.spawn(TabGroup::new(0)).id();
        world.spawn((TabIndex(0), ChildOf(outside_group)));
        let modal = world.spawn(TabGroup::modal()).id();
        let in_modal = world.spawn((TabIndex(0), ChildOf(modal))).id();
        let nested = world.spawn((TabGroup::new(0), ChildOf(modal))).id();
        let in_nested = world.spawn((TabIndex(0), ChildOf(nested))).id();

        let mut system_state: SystemState<TabNavigation> = SystemState::new(&mut world);
        let nav = system_state.get(&world).unwrap();
        assert_eq!(
            nav.navigate(&InputFocus::from_entity(in_modal), NavAction::Next),
            Ok(in_nested)
        );
        assert_eq!(
            nav.navigate(&InputFocus::from_entity(in_nested), NavAction::Next),
            Ok(in_modal)
        );
        assert_eq!(
            nav.navigate(&InputFocus::from_entity(in_nested), NavAction::Previous),
            Ok(in_modal)
        );
        assert_eq!(
            nav.navigate(&InputFocus::from_entity(in_nested), NavAction::Last),
            Ok(in_nested)
        );
    }

    #[test]
    fn tab_navigation_reaches_group_nested_deeper_in_modal_group() {
        let mut world = World::new();
        let modal = world.spawn(TabGroup::modal()).id();
        let in_modal = world.spawn((TabIndex(0), ChildOf(modal))).id();
        let container = world.spawn(ChildOf(modal)).id();
        let nested = world.spawn((TabGroup::new(0), ChildOf(container))).id();
        let in_nested_1 = world.spawn((TabIndex(0), ChildOf(nested))).id();
        let in_nested_2 = world.spawn((TabIndex(0), ChildOf(nested))).id();

        let mut system_state: SystemState<TabNavigation> = SystemState::new(&mut world);
        let nav = system_state.get(&world).unwrap();
        for (from, to) in [
            (in_modal, in_nested_1),
            (in_nested_1, in_nested_2),
            (in_nested_2, in_modal),
        ] {
            assert_eq!(
                nav.navigate(&InputFocus::from_entity(from), NavAction::Next),
                Ok(to)
            );
            assert_eq!(
                nav.navigate(&InputFocus::from_entity(to), NavAction::Previous),
                Ok(from)
            );
        }
    }

    /// Sets up an app with a primary window and both the input-focus and tab-navigation plugins.
    fn acquire_focus_app() -> (App, Entity) {
        use crate::InputFocusPlugin;
        use bevy_input::InputPlugin;

        let mut app = App::new();
        app.add_plugins((InputPlugin, InputFocusPlugin, TabNavigationPlugin));
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        // Resolve initial focus (focus goes to the primary window).
        app.update();
        (app, window)
    }

    #[test]
    fn acquire_focus_focuses_entity_with_tab_index() {
        let (mut app, window) = acquire_focus_app();

        // A negative index excludes sequential navigation, but remains directly focusable.
        let focusable = app.world_mut().spawn(TabIndex(-1)).id();

        app.world_mut().trigger(AcquireFocus {
            focused_entity: focusable,
            window,
        });
        app.update();

        assert_eq!(app.world().resource::<InputFocus>().get(), Some(focusable));
    }

    #[test]
    fn acquire_focus_does_not_focus_entity_without_tab_index() {
        let (mut app, window) = acquire_focus_app();

        // A non-focusable entity must never become focused just because it was the request target.
        // The request instead bubbles up to the window, where focus is cleared.
        let non_focusable = app.world_mut().spawn(ChildOf(window)).id();
        app.world_mut().trigger(AcquireFocus {
            focused_entity: non_focusable,
            window,
        });
        app.update();

        assert_ne!(
            app.world().resource::<InputFocus>().get(),
            Some(non_focusable)
        );
        assert_eq!(app.world().resource::<InputFocus>().get(), None);
    }
}
