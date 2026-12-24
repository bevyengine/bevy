use accesskit::Role;
use bevy_a11y::AccessibilityNode;
use bevy_app::{App, Plugin, PostUpdate};
use bevy_ecs::{
    change_detection::DetectChanges,
    component::Component,
    entity::Entity,
    event::EntityEvent,
    hierarchy::{ChildOf, Children},
    observer::On,
    query::{Has, With},
    reflect::{ReflectComponent, ReflectEvent},
    schedule::IntoScheduleConfigs as _,
    system::{Commands, Local, Query, Res, ResMut},
};
use bevy_input::keyboard::{KeyCode, KeyboardInput};
use bevy_input::ButtonState;
use bevy_input_focus::{Focusable, FocusedInput, InputFocus, InputFocusSystems, InputFocusVisible};
use bevy_picking::events::PointerClick;
use bevy_reflect::Reflect;
use bevy_ui::{
    InteractionDisabled, ScrollIntoView, ScrollIntoViewContainer, Selectable, Selected, UiSystems,
};

use crate::{MenuFocusSystem, ValueChange};

/// Headless widget implementation for a list box. This component contains multiple [`ListItem`]
/// entities. It implements the tab navigation logic and keyboard shortcuts for list items.
///
/// Functionally, this acts much like a radio group, emitting [`ValueChange`] events which contain
/// the entity id of the selected item.
///
/// **Note:** For information on how widget state is managed
/// and how to respond to state changes, see the [crate-level documentation].
/// [crate-level documentation]: crate
#[derive(Component, Debug, Clone, Default)]
#[require(
    AccessibilityNode(accesskit::Node::new(Role::ListBox)),
    ActiveDescendant,
    Focusable
)]
pub struct ListBox;

/// Marker component that indicates we want to support multiple selection of list items.
#[derive(Component, Debug, Clone, Default)]
pub struct ListBoxMultiSelect;

/// Headless widget implementation for listbox items. These should be enclosed within a
/// [`ListBox`] widget, which is responsible for the mutual exclusion logic.
#[derive(Component, Debug, Clone, Default)]
#[require(AccessibilityNode(accesskit::Node::new(Role::ListItem)), Selectable)]
#[derive(Reflect)]
#[reflect(Component)]
pub struct ListItem;

/// Component used for keyboard navigation. Individual rows should not be focusable in
/// the normal way, as this would make tabbing through a long list tedious. Instead, we track
/// the current "active" row separately using a component on the list box. The active row
/// will be displayed with an outline.
///
/// Based on the ARIA `active-descendant` attribute.
#[derive(Component, Debug, Clone, Default, Reflect)]
#[reflect(Component)]
#[component(immutable)]
pub struct ActiveDescendant(pub Option<Entity>);

/// Notification sent by a [`ListBox`] when the user commits the already-selected item, either by
/// clicking it or by pressing Space/Enter while it is the active row. No [`ValueChange`] is
/// emitted in this case, since the selection did not change. Used in for example a popup
/// select control to close the popup when reselecting
#[derive(Copy, Clone, Debug, PartialEq, EntityEvent, Reflect)]
#[reflect(Event)]
pub struct ReselectListRow {
    /// The listbox that produced this event.
    #[event_target]
    pub source: Entity,
    /// The row that was reselected
    pub row: Entity,
}

fn listbox_on_key_input(
    mut ev: On<FocusedInput<KeyboardInput>>,
    q_listbox: Query<&ActiveDescendant, With<ListBox>>,
    q_listitems: Query<(Has<Selected>, Has<InteractionDisabled>), With<ListItem>>,
    q_children: Query<&Children>,
    mut commands: Commands,
    mut focus_visible: ResMut<InputFocusVisible>,
) {
    if q_listbox.contains(ev.focused_entity) {
        let listbox = ev.focused_entity;
        let Ok(active_descendant) = q_listbox.get(listbox) else {
            return;
        };
        let event = &ev.event().input;
        if event.state == ButtonState::Pressed
            && !event.repeat
            && matches!(
                event.key_code,
                KeyCode::ArrowUp
                    | KeyCode::ArrowDown
                    | KeyCode::ArrowLeft
                    | KeyCode::ArrowRight
                    | KeyCode::Home
                    | KeyCode::End
                    | KeyCode::Space
                    | KeyCode::Enter
                    | KeyCode::NumpadEnter
            )
        {
            let key_code = event.key_code;
            ev.propagate(false);

            // Find all listbox descendants that are not disabled
            let list_items = q_children
                .iter_descendants(listbox)
                .filter_map(|child_id| match q_listitems.get(child_id) {
                    Ok((selected, disabled)) => Some((child_id, selected, disabled)),
                    Err(_) => None,
                })
                .collect::<Vec<_>>();
            if list_items.is_empty() {
                return; // No enabled rows in the group
            }

            // Prefer the current active descendant if it exists
            let prev_active = list_items
                .iter()
                .position(|(id, _, _)| Some(*id) == active_descendant.0)
                .or_else(|| {
                    // Fallback to the first selected row if the active descendant isn't in list_items
                    list_items.iter().position(|(_, selected, _)| *selected)
                })
                .unwrap_or(usize::MAX);

            let next_active = match key_code {
                KeyCode::ArrowUp | KeyCode::ArrowLeft => {
                    // Navigate to the previous list row in the group
                    if prev_active == 0 || prev_active >= list_items.len() {
                        // If we're at the first one, wrap around to the last
                        list_items.len() - 1
                    } else {
                        // Move to the previous one
                        prev_active - 1
                    }
                }
                KeyCode::ArrowDown | KeyCode::ArrowRight => {
                    // Navigate to the next list row in the group
                    if prev_active >= list_items.len() - 1 {
                        // If we're at the last one, wrap around to the first
                        0
                    } else {
                        // Move to the next one
                        prev_active + 1
                    }
                }
                KeyCode::Home => {
                    // Navigate to the first list row in the group
                    0
                }
                KeyCode::End => {
                    // Navigate to the last list row in the group
                    list_items.len() - 1
                }

                KeyCode::Space | KeyCode::Enter | KeyCode::NumpadEnter => {
                    // Toggle selected state of active row
                    if prev_active < list_items.len() {
                        let (active_id, selected, disabled) = list_items[prev_active];
                        if !disabled {
                            if !selected {
                                commands.trigger(ValueChange::<Entity> {
                                    source: listbox,
                                    value: active_id,
                                    is_final: true,
                                });
                            } else {
                                commands.trigger(ReselectListRow {
                                    source: listbox,
                                    row: active_id,
                                });
                            }
                        }
                    }
                    return;
                }

                _ => {
                    return;
                }
            };

            // Change active descendant
            let (next_id, _, _) = list_items[next_active];

            // If the next index is the same as the current, do nothing
            if prev_active != next_active {
                focus_visible.0 = true;
                commands
                    .entity(listbox)
                    .insert(ActiveDescendant(Some(next_id)));
            }

            // Scroll active descendant into view
            commands.trigger(ScrollIntoView {
                entity: next_id,
                container: ScrollIntoViewContainer::Nearest,
            });
        }
    }
}

fn listbox_on_row_click(
    mut ev: On<PointerClick>,
    q_listbox: Query<(), With<ListBox>>,
    q_listitems: Query<(Has<Selected>, Has<InteractionDisabled>), With<ListItem>>,
    q_parents: Query<&ChildOf>,
    q_children: Query<&Children>,
    mut commands: Commands,
) {
    if q_listbox.contains(ev.entity) {
        // Processing clicks at the listbox level, not the list item level, so that we can
        // do exclusion. Starting with the original target, search upward for a list row.
        let row_id = if q_listitems.contains(ev.original_event_target()) {
            ev.original_event_target()
        } else {
            // Search ancestors for the first list row
            let mut found_row = None;
            for ancestor in q_parents.iter_ancestors(ev.original_event_target()) {
                if q_listbox.contains(ancestor) {
                    // We reached a list box before finding a list row, bail out
                    return;
                }
                if q_listitems.contains(ancestor) {
                    found_row = Some(ancestor);
                    break;
                }
            }

            match found_row {
                Some(row) => row,
                None => return, // No list row found in the ancestor chain
            }
        };

        // Clicking sets the active descendant, even if disabled
        commands
            .entity(ev.entity)
            .insert(ActiveDescendant(Some(row_id)));

        // List row is disabled.
        if let (_, disabled) = q_listitems.get(row_id).unwrap()
            && disabled
        {
            return;
        }

        // Gather all the enabled list box descendants for exclusion.
        let all_rows = q_children
            .iter_descendants(ev.entity)
            .filter_map(|child_id| match q_listitems.get(child_id) {
                Ok((selected, false)) => Some((child_id, selected)),
                Ok((_, true)) | Err(_) => None,
            })
            .collect::<Vec<_>>();

        if all_rows.is_empty() {
            return; // No enabled list rows in the group
        }

        // Pick out the list row that is currently checked.
        ev.propagate(false);
        let current_row = all_rows
            .iter()
            .find(|(_, checked)| *checked)
            .map(|(id, _)| *id);

        if current_row == Some(row_id) {
            // If click the currently checked list row, send a reselect but no value change
            commands.trigger(ReselectListRow {
                source: ev.entity,
                row: row_id,
            });
            return;
        }

        // Trigger the on_change event for the newly checked list row
        commands.trigger(ValueChange::<Entity> {
            source: ev.entity,
            value: row_id,
            is_final: true,
        });
    }
}

/// Reconcile [`ActiveDescendant`] with [`InputFocus`]. Whenever a listbox or one of its
/// descendants holds focus, it maintains an active descendant representing the focused row;
/// when focus leaves that listbox (and its descendants), only that listbox's active descendant
/// is cleared.
///
/// Runs in [`PostUpdate`] before [`UiSystems::Content`] so styling systems (such as Feathers'
/// active-row focus outline) observe the updated [`ActiveDescendant`] before UI layout on the
/// same frame focus changes.
fn sync_listbox_active_descendant(
    focus: Option<Res<InputFocus>>,
    q_listbox: Query<&ActiveDescendant, With<ListBox>>,
    q_listitems: Query<(Has<Selected>, Has<InteractionDisabled>), With<ListItem>>,
    q_parents: Query<&ChildOf>,
    q_children: Query<&Children>,
    mut prev_listbox: Local<Option<Entity>>,
    mut commands: Commands,
) {
    let Some(focus) = focus else {
        return;
    };
    if !focus.is_changed() {
        return;
    }

    let curr_listbox = focus.get().and_then(|focused| {
        q_listbox
            .contains(focused)
            .then_some(focused)
            .or_else(|| {
                q_parents
                    .iter_ancestors(focused)
                    .find(|&ancestor| q_listbox.contains(ancestor))
            })
    });

    if *prev_listbox != curr_listbox {
        if let Some(old_listbox) = *prev_listbox
            && let Ok(active_descendant) = q_listbox.get(old_listbox)
            && active_descendant.0.is_some()
        {
            // Clean up ActiveDescendant state
            commands
                .entity(old_listbox)
                .insert(ActiveDescendant::default());
        }
        *prev_listbox = curr_listbox;
    }

    if let Some(listbox) = curr_listbox
        && let Ok(active_descendant) = q_listbox.get(listbox)
    {
        // Keep an existing valid ListItem (including disabled rows clicked directly);
        // only populate when missing or pointing to a despawned/non-ListItem entity.
        let has_valid_active = active_descendant
            .0
            .is_some_and(|row| q_listitems.contains(row));
        if !has_valid_active {
            // Prefer the first selected enabled row, otherwise the first enabled row.
            let mut first_enabled = None;
            let mut first_selected = None;
            for child_id in q_children.iter_descendants(listbox) {
                let Ok((selected, false)) = q_listitems.get(child_id) else {
                    continue;
                };
                first_enabled.get_or_insert(child_id);
                if selected {
                    first_selected = Some(child_id);
                    break;
                }
            }

            if let Some(row) = first_selected.or(first_enabled) {
                commands.entity(listbox).insert(ActiveDescendant(Some(row)));
            } else if active_descendant.0.is_some() {
                commands.entity(listbox).insert(ActiveDescendant::default());
            }
        }
    }
}

/// Programmatically set which entity is selected (a single row of the list)
/// Wraps a call to send `ValueChange`. No-op if already selected or disabled
#[derive(EntityEvent, Reflect)]
#[reflect(Event)]
pub struct SetSelected {
    /// The list entity
    pub entity: Entity,
    /// The child to set value to
    pub row: Entity,
}

fn listbox_on_set_selected(
    ev: On<SetSelected>,
    q_listbox: Query<(), With<ListBox>>,
    q_listitems: Query<(Has<Selected>, Has<InteractionDisabled>), With<ListItem>>,
    mut commands: Commands,
) {
    if !q_listbox.contains(ev.entity) {
        return;
    }
    let Ok((selected, disabled)) = q_listitems.get(ev.row) else {
        return;
    };
    if disabled {
        return;
    }
    if !selected {
        commands.trigger(ValueChange::<Entity> {
            source: ev.entity,
            value: ev.row,
            is_final: true,
        });
    } else {
        commands.trigger(ReselectListRow {
            source: ev.entity,
            row: ev.row,
        });
    }
}

/// Plugin that adds the observers and systems for the [`ListBox`] widget.
pub struct ListBoxPlugin;

impl Plugin for ListBoxPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<ValueChange<Entity>>()
            .add_observer(listbox_on_key_input)
            .add_observer(listbox_on_row_click)
            .add_observer(listbox_on_set_selected)
            .add_systems(
                PostUpdate,
                sync_listbox_active_descendant
                    .after(MenuFocusSystem)
                    .before(InputFocusSystems::FocusChangeEvents)
                    .before(UiSystems::Content),
            );
    }
}

/// Observer function for updating list row selection state.
pub fn listbox_update_selection(
    value_change: On<ValueChange<Entity>>,
    q_listbox: Query<(), With<ListBox>>,
    q_listitems: Query<(Has<Selected>, Has<InteractionDisabled>), With<ListItem>>,
    q_parents: Query<&ChildOf>,
    q_children: Query<&Children>,
    mut commands: Commands,
) {
    let change = value_change.event();
    let row = change.value;

    // Find the ListBox that this change applies to. Prefer the event source if it's a ListBox,
    // otherwise walk the ancestors of the row to find the containing ListBox.
    let listbox = if q_listbox.contains(change.source) {
        change.source
    } else {
        // requires: q_parents: Query<&ChildOf>
        let mut found = None;
        for ancestor in q_parents.iter_ancestors(row) {
            if q_listbox.contains(ancestor) {
                found = Some(ancestor);
                break;
            }
        }
        match found {
            Some(lb) => lb,
            None => return, // no containing ListBox found
        }
    };

    // Update selection
    for child in q_children.iter_descendants(listbox) {
        let Ok((selected, interaction_disabled)) = q_listitems.get(child) else {
            continue;
        };
        if interaction_disabled {
            continue;
        }
        if child == row {
            if !selected {
                commands.entity(child).insert(Selected);
            }
        } else {
            if selected {
                commands.entity(child).remove::<Selected>();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_input_focus::{AutoFocus, FocusCause, InputFocusPlugin};

    fn setup_app() -> App {
        let mut app = App::new();
        app.add_plugins((InputFocusPlugin, ListBoxPlugin));
        app
    }

    #[test]
    fn autofocus_sets_active_descendant_on_first_frame() {
        let mut app = setup_app();
        let listbox = app.world_mut().spawn((ListBox, AutoFocus)).id();
        let disabled_row = app
            .world_mut()
            .spawn((ListItem, InteractionDisabled, Selected, ChildOf(listbox)))
            .id();
        let enabled_row = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();
        let selected_row = app
            .world_mut()
            .spawn((ListItem, Selected, ChildOf(listbox)))
            .id();
        let _ = (disabled_row, enabled_row);

        app.update();

        assert_eq!(
            app.world().get::<ActiveDescendant>(listbox).unwrap().0,
            Some(selected_row)
        );
    }

    #[test]
    fn focus_change_falls_back_to_first_enabled_and_clears_on_blur() {
        let mut app = setup_app();
        let listbox = app.world_mut().spawn(ListBox).id();
        let _disabled_row = app
            .world_mut()
            .spawn((ListItem, InteractionDisabled, ChildOf(listbox)))
            .id();
        let first_enabled = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();
        let _second_enabled = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();

        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(listbox, FocusCause::Navigated);
        app.update();

        assert_eq!(
            app.world().get::<ActiveDescendant>(listbox).unwrap().0,
            Some(first_enabled)
        );

        app.world_mut().resource_mut::<InputFocus>().clear();
        app.update();

        assert_eq!(
            app.world().get::<ActiveDescendant>(listbox).unwrap().0,
            None
        );
    }

    #[test]
    fn focus_gain_preserves_existing_active_descendant() {
        let mut app = setup_app();
        let listbox = app.world_mut().spawn(ListBox).id();
        let _first_row = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();
        let second_row = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();

        app.world_mut()
            .entity_mut(listbox)
            .insert(ActiveDescendant(Some(second_row)));
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(listbox, FocusCause::Navigated);
        app.update();

        assert_eq!(
            app.world().get::<ActiveDescendant>(listbox).unwrap().0,
            Some(second_row)
        );
    }

    #[test]
    fn sync_without_input_focus_resource_does_not_panic() {
        let mut app = App::new();
        app.add_plugins(ListBoxPlugin);
        let listbox = app.world_mut().spawn(ListBox).id();
        app.world_mut().spawn((ListItem, ChildOf(listbox)));

        app.update();

        assert_eq!(
            app.world().get::<ActiveDescendant>(listbox).unwrap().0,
            None
        );
    }

    #[test]
    fn unrelated_focus_change_does_not_clear_other_listbox() {
        let mut app = setup_app();
        let listbox_a = app.world_mut().spawn(ListBox).id();
        let row_a = app.world_mut().spawn((ListItem, ChildOf(listbox_a))).id();
        let listbox_b = app.world_mut().spawn(ListBox).id();
        let row_b = app.world_mut().spawn((ListItem, ChildOf(listbox_b))).id();
        let other = app.world_mut().spawn_empty().id();

        app.world_mut()
            .entity_mut(listbox_b)
            .insert(ActiveDescendant(Some(row_b)));

        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(listbox_a, FocusCause::Navigated);
        app.update();

        assert_eq!(
            app.world().get::<ActiveDescendant>(listbox_a).unwrap().0,
            Some(row_a)
        );
        assert_eq!(
            app.world().get::<ActiveDescendant>(listbox_b).unwrap().0,
            Some(row_b)
        );

        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(other, FocusCause::Navigated);
        app.update();

        assert_eq!(
            app.world().get::<ActiveDescendant>(listbox_a).unwrap().0,
            None
        );
        assert_eq!(
            app.world().get::<ActiveDescendant>(listbox_b).unwrap().0,
            Some(row_b)
        );

        app.world_mut().resource_mut::<InputFocus>().clear();
        app.update();

        assert_eq!(
            app.world().get::<ActiveDescendant>(listbox_b).unwrap().0,
            Some(row_b)
        );
    }

    #[test]
    fn focusing_descendant_preserves_active_descendant_and_clears_on_blur() {
        let mut app = setup_app();
        let listbox = app.world_mut().spawn(ListBox).id();
        let _row_0 = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();
        let row_1 = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();
        let button = app.world_mut().spawn(ChildOf(row_1)).id();

        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(listbox, FocusCause::Navigated);
        app.update();

        app.world_mut()
            .entity_mut(listbox)
            .insert(ActiveDescendant(Some(row_1)));
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(button, FocusCause::Navigated);
        app.update();

        assert_eq!(
            app.world().get::<ActiveDescendant>(listbox).unwrap().0,
            Some(row_1)
        );

        // Even if the focused descendant is despawned on blur, prev_listbox still clears listbox.
        app.world_mut().entity_mut(button).despawn();
        app.world_mut().resource_mut::<InputFocus>().clear();
        app.update();

        assert_eq!(
            app.world().get::<ActiveDescendant>(listbox).unwrap().0,
            None
        );
    }

    #[test]
    fn focus_gain_repairs_stale_active_descendant() {
        let mut app = setup_app();
        let listbox = app.world_mut().spawn(ListBox).id();
        let row_0 = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();
        let row_1 = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();

        app.world_mut()
            .entity_mut(listbox)
            .insert(ActiveDescendant(Some(row_0)));
        app.world_mut().entity_mut(row_0).despawn();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(listbox, FocusCause::Navigated);
        app.update();

        assert_eq!(
            app.world().get::<ActiveDescendant>(listbox).unwrap().0,
            Some(row_1)
        );
    }
}
