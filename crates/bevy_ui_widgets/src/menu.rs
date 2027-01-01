//! Standard widget components for popup menus.
//!
//! Generally menus are structured as follows: there's a "menu" entity which is a container for a
//! "menu button" and a "menu popup". The popup may be pre-rendered and hidden while closed, or
//! it can be dynamically spawned on open and despawned on close - it's up to the widget implementer
//! to decide how they want to manage the popup.
//!
//! The popup should have a [`MenuPopup`] component. The menu button should have a [`MenuButton`]
//! component. The top level menu entity does not have any special component, but should have an
//! observer for menu events. The menu entity receives these events which bubble upward from both
//! the button and the popup. These events control the state of the menu (open and close) as well
//! as help manage focus.
//!
//! There's a tight coupling between menus and input focus: in order to detect clicks outside
//! the popup box (which cause the menu to close), we look for focus changes. This means that menu
//! popups only remain open as long as some child of the popup has focus. This also means that
//! when the popup first opens, focus must be set to a child (usually the first or last menu item
//! depending on what action caused the menu to open). Because opening the popup may not be instant,
//! especially if it's a queued BSN spawn, we can't set focus directly via the focus API. Instead,
//! you can insert a [`MenuFocusState`] component on the popup which will automatically focus
//! the appropriate child item when spawning is complete.
//!
//! Pressing the ESC key also closes the menu, but in that case focus reverts back to the menu
//! button.
//!
//! A [`SubmenuItem`] is a menu item whose first [`MenuPopup`] child is a nested menu. The nested
//! popup opens to the side of the item on hover, on the right (or down) arrow key, on Enter or on a click,
//! and its [`MenuFocusState`] says whether it is open. The left arrow or ESC closes only the nested
//! popup and returns focus to its item, while activating an item inside it closes every menu. An
//! observer on the item can instead spawn the popup with [`MenuFocusState::Opening`] when the item
//! sends [`MenuAction::Open`], and despawn it on [`MenuAction::CloseSubmenu`] or
//! [`MenuAction::CloseAll`].
//!
//! Finally, there's no rule against the menu entity having additional children besides the button
//! and the popup; for example, for something like a combo box widget, you might have a text input
//! widget that is a sibling of the menu button, both of which are contained inside a decorative
//! frame.

use accesskit::{HasPopup, Role};
use bevy_a11y::AccessibilityNode;
use bevy_app::{App, Plugin, PostUpdate};
use bevy_camera::visibility::{Visibility, VisibilitySystems};
use bevy_ecs::{
    change_detection::DetectChangesMut,
    component::Component,
    entity::Entity,
    event::{EntityEvent, PropagateEntityTrigger, SetEntityEventTarget},
    hierarchy::{ChildOf, Children},
    lifecycle::Insert,
    observer::On,
    query::{Changed, Has, Or, QueryData, With},
    reflect::{ReflectComponent, ReflectEvent},
    schedule::{IntoScheduleConfigs, SystemSet},
    system::{Commands, Local, Query, Res, ResMut},
    world::{DeferredWorld, World},
};
use bevy_input::{
    keyboard::{KeyCode, KeyboardInput},
    ButtonState,
};
use bevy_input_focus::{
    tab_navigation::{NavAction, TabGroup, TabNavigation},
    AcquireFocus, FocusCause, Focusable, FocusedInput, InputFocus, InputFocusSystems,
};
use bevy_log::warn;
use bevy_picking::{
    events::{
        PointerCancel, PointerClick, PointerDrag, PointerDragDrop, PointerDragEnd,
        PointerDragEnter, PointerDragLeave, PointerDragOver, PointerDragStart, PointerEvent,
        PointerPress, PointerRelease, PointerScroll, PointerTraversal,
    },
    hover::Hovered,
    pointer::PointerButton,
};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_time::{Real, Time};
use bevy_ui::{Checkable, Checked, Expandable, Expanded, InteractionDisabled, Pressed, UiSystems};
use core::time::Duration;

use crate::{
    text_input::text_input_autoscroll_system, Activate, ActivateOnPress, Button, ValueChange,
};

/// Action type for [`MenuEvent`].
#[derive(Clone, Copy, Debug, Reflect)]
pub enum MenuAction {
    /// Indicates we want to open the menu, if it is not already open, and focus the first or
    /// last item depending on the [`NavAction`].
    Open(NavAction),
    /// Open the menu if it's closed, close it if it's open. Generally sent from a menu button.
    Toggle,
    /// Close the entire menu stack.
    CloseAll,
    /// Close only the nested popup that sent it, leaving the menus around it open. A
    /// [`SubmenuItem`] handles it for its popup.
    CloseSubmenu,
    /// Set focus to the menu button or other owner of the popup stack. This happens when
    /// the menu is closed by pressing the escape key.
    FocusRoot,
}

/// Event used to control the state of the open menu. This bubbles upwards from the menu items
/// and the menu container, through the portal relation, and to the menu owner entity.
#[derive(EntityEvent, Clone, Debug)]
#[entity_event(propagate, auto_propagate)]
#[derive(Reflect)]
#[reflect(Event)]
pub struct MenuEvent {
    /// The [`MenuItem`] or [`MenuPopup`] that triggered this event.
    #[event_target]
    pub source: Entity,

    /// The desired action in response to this event.
    pub action: MenuAction,
}

/// Specifies the layout direction of the menu, for keyboard navigation
#[derive(Default, Debug, Clone, PartialEq, Reflect)]
pub enum MenuLayout {
    /// A vertical stack. Up and down arrows to move between items.
    #[default]
    Column,
    /// A horizontal row. Left and right arrows to move between items.
    Row,
    /// A 2D grid. Arrow keys are not mapped, you'll need to write your own observer.
    Grid,
}

/// Component that defines a popup menu container.
///
/// Menus are automatically dismissed when the user clicks outside the menu bounds. Unlike a modal
/// dialog, where the click event is intercepted, we don't want to actually prevent the click event
/// from triggering its normal action. The easiest way to detect this kind of click is to look for
/// keyboard focus loss. When a menu is opened, one of its children will gain focus, and the menu
/// remains open so long as at least one descendant is focused. Arrow keys can be used to navigate
/// between menu items.
///
/// This means that popup menu *must* contain at least one focusable entity. It also means that two
/// menus cannot be displayed at the same time unless one is an ancestor of the other.
///
/// Some care needs to be taken in implementing a menu button: we normally want menu buttons to
/// toggle the open state of the menu; but clicking on the button will cause focus loss which means
/// that the menu will always be closed by the time the click event is processed.
///
/// Pointer button, drag and scroll events stop at the popup, so its ancestors never see them. Hover
/// and move events still bubble, since a pointer over the popup is also over its ancestors.
#[derive(Component, Debug, Default, Clone)]
#[require(
    AccessibilityNode(accesskit::Node::new(Role::MenuListPopup)),
    TabGroup::modal()
)]
#[require(MenuFocusState::Closed, Hovered)]
#[derive(Reflect)]
#[reflect(Component)]
pub struct MenuPopup {
    /// The layout orientation of the menu
    pub layout: MenuLayout,
}

/// Component that defines a menu item.
#[derive(Component, Debug, Clone, Default)]
#[require(
    AccessibilityNode(accesskit::Node::new(Role::MenuItem)),
    Focusable,
    Hovered
)]
#[derive(Reflect)]
#[reflect(Component)]
pub struct MenuItem;

/// Component that defines a menu item with a [`Checked`] state. Activating it emits a
/// [`ValueChange<bool>`] with the new value instead of [`Activate`], then closes the menu.
#[derive(Component, Debug, Clone, Default)]
#[require(MenuItem, Checkable)]
#[derive(Reflect)]
#[reflect(Component)]
pub struct MenuItemCheckbox;

fn menu_item_checkbox_on_insert(insert: On<Insert<MenuItemCheckbox>>, mut world: DeferredWorld) {
    if let Some(mut accessibility) = world.get_mut::<AccessibilityNode>(insert.entity) {
        accessibility.set_role(Role::MenuItemCheckBox);
    }
}

/// A menu item that opens a nested menu: its first child with a [`MenuPopup`]. The popup's
/// [`MenuFocusState`] decides whether it is open, and its [`Visibility`] and the item's
/// [`Expanded`] follow that state.
#[derive(Component, Debug, Clone, Default, Reflect)]
#[require(MenuItem, Expandable)]
#[reflect(Component, Default, Clone)]
pub struct SubmenuItem;

/// How long the pointer rests on a menu item before its submenu opens, or before the open
/// submenu of another item in the same menu closes.
pub const SUBMENU_HOVER_DELAY: Duration = Duration::from_millis(250);

#[derive(Debug, Default)]
struct SubmenuHover {
    item: Option<Entity>,
    since: Duration,
    done: bool,
}

/// Component used to manage focus on the popup. Menu popups remain open only so long as they
/// contain focus.
#[derive(Component, Debug, Clone, Default, PartialEq, Reflect)]
#[reflect(Component)]
pub enum MenuFocusState {
    /// A newly opened menu, which needs to have focus set to the first or last item depending on
    /// [`NavAction`].
    Opening(NavAction),
    /// Menu is open, and focus is set to an item within the menu
    Open,
    /// Menu is no longer visible, and can be cleaned up.
    #[default]
    Closed,
}

/// System set for the system that menus use to acquire focus on one of its items upon first opening.
/// It potentially modifies [`InputFocus`].
///
/// These system runs in the [`PostUpdate`] schedule.
#[derive(Debug, PartialEq, Eq, Hash, Clone, SystemSet)]
pub struct MenuFocusSystem;

/// System that sets the focus to an item in the menu when the menu is opening.
fn menu_acquire_focus(
    mut q_menus: Query<(Entity, &mut MenuFocusState), With<MenuPopup>>,
    mut focus: ResMut<InputFocus>,
    tab_navigation: TabNavigation,
) {
    for (menu, mut menu_focus) in q_menus.iter_mut() {
        // When a menu is spawned, attempt to find the first focusable menu item, and set focus
        // to it.
        if let MenuFocusState::Opening(nav) = *menu_focus {
            match tab_navigation.initialize(menu, nav) {
                Ok(next) => {
                    *menu_focus = MenuFocusState::Open;
                    focus.set(next, FocusCause::Navigated);
                }
                Err(e) => {
                    warn!(
                        "No focusable menu items for popup menu: {}, error: {:?}",
                        menu, e
                    );
                }
            }
        }
    }
}

fn menu_on_lose_focus(
    mut q_menus: Query<(Entity, &mut MenuFocusState), With<MenuPopup>>,
    q_parent: Query<&ChildOf>,
    q_submenu: Query<(), With<SubmenuItem>>,
    focus: Res<InputFocus>,
    mut commands: Commands,
) {
    // Close any menu which doesn't contain the focus entity.
    for (menu, mut menu_focus) in q_menus.iter_mut() {
        match *menu_focus {
            MenuFocusState::Opening(_) | MenuFocusState::Open => {
                let submenu = parent_submenu(menu, &q_parent, &q_submenu);
                let contains_focus = match focus.get() {
                    Some(focus_ent) => {
                        focus_ent == menu
                            || Some(focus_ent) == submenu
                            || q_parent.iter_ancestors(focus_ent).any(|ent| ent == menu)
                    }
                    None => false,
                };

                if !contains_focus {
                    *menu_focus = MenuFocusState::Closed;
                    let action = match submenu {
                        Some(_) => MenuAction::CloseSubmenu,
                        None => MenuAction::CloseAll,
                    };
                    commands.trigger(MenuEvent {
                        source: menu,
                        action,
                    });
                }
            }

            _ => {}
        }
    }
}

fn menu_on_key_event(
    mut ev: On<FocusedInput<KeyboardInput>>,
    q_item: Query<
        (
            Has<InteractionDisabled>,
            Has<SubmenuItem>,
            Has<MenuItemCheckbox>,
            Has<Checked>,
        ),
        With<MenuItem>,
    >,
    q_popup: Query<&MenuPopup>,
    q_popup_state: Query<&MenuFocusState, With<MenuPopup>>,
    q_parent: Query<&ChildOf>,
    q_children: Query<&Children, With<SubmenuItem>>,
    q_submenu: Query<(), With<SubmenuItem>>,
    tab_navigation: TabNavigation,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    let entity = ev.event().focused_entity;
    let event = &ev.event().input;
    if event.repeat || event.state != ButtonState::Pressed {
        return;
    }
    let key = event.key_code;
    if let Ok((disabled, submenu, checkbox, checked)) = q_item.get(entity) {
        if disabled || crosses_popup(ev.original_event_target(), entity, &q_parent, &q_popup) {
            return;
        }
        if submenu {
            let layout = holder_layout(entity, &q_parent, &q_popup);
            let popup = submenu_popup(entity, &q_children, &q_popup_state)
                .filter(|_| submenu_is_open(entity, &q_children, &q_popup_state));
            if matches!(key, KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space)
                || Some(key) == open_key(&layout)
            {
                ev.propagate(false);
                commands.trigger(MenuEvent {
                    source: entity,
                    action: MenuAction::Open(NavAction::First),
                });
            } else if let Some(popup) = popup
                && (key == KeyCode::Escape || Some(key) == close_key(&layout))
            {
                ev.propagate(false);
                commands.trigger(MenuEvent {
                    source: popup,
                    action: MenuAction::CloseSubmenu,
                });
            }
            return;
        }
        match key {
            // Activate the item and close the popup
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => {
                ev.propagate(false);
                // Trigger the action for this menu item.
                trigger_item_action(&mut commands, entity, checkbox.then_some(checked));
                // Set the focus to the menu button.
                commands.trigger(MenuEvent {
                    source: entity,
                    action: MenuAction::FocusRoot,
                });
                // Close the stack
                commands.trigger(MenuEvent {
                    source: entity,
                    action: MenuAction::CloseAll,
                });
            }

            _ => (),
        }
    } else if let Ok(menu) = q_popup.get(entity) {
        if crosses_popup(ev.original_event_target(), entity, &q_parent, &q_popup) {
            return;
        }
        let submenu = parent_submenu(entity, &q_parent, &q_submenu);
        let closes_submenu = submenu.is_some_and(|item| {
            key == KeyCode::Escape
                || (Some(key) == close_key(&holder_layout(item, &q_parent, &q_popup))
                    && !navigates(&menu.layout, key))
        });
        match key {
            _ if closes_submenu => {
                ev.propagate(false);
                if let Some(item) = submenu {
                    focus.set(item, FocusCause::Navigated);
                }
                commands.trigger(MenuEvent {
                    source: entity,
                    action: MenuAction::CloseSubmenu,
                });
            }

            // Close the popup
            KeyCode::Escape => {
                ev.propagate(false);
                // Set the focus to the menu button.
                commands.trigger(MenuEvent {
                    source: entity,
                    action: MenuAction::FocusRoot,
                });
                // Close the stack
                commands.trigger(MenuEvent {
                    source: entity,
                    action: MenuAction::CloseAll,
                });
            }

            // Focus the adjacent item in the up direction
            KeyCode::ArrowUp if menu.layout == MenuLayout::Column => {
                ev.propagate(false);
                if let Ok(next) = tab_navigation.navigate(&focus, NavAction::Previous) {
                    focus.set(next, FocusCause::Navigated);
                } else {
                    focus.clear();
                }
            }

            // Focus the adjacent item in the down direction
            KeyCode::ArrowDown if menu.layout == MenuLayout::Column => {
                ev.propagate(false);
                if let Ok(next) = tab_navigation.navigate(&focus, NavAction::Next) {
                    focus.set(next, FocusCause::Navigated);
                } else {
                    focus.clear();
                }
            }

            // Focus the adjacent item in the left direction
            KeyCode::ArrowLeft if menu.layout == MenuLayout::Row => {
                ev.propagate(false);
                if let Ok(next) = tab_navigation.navigate(&focus, NavAction::Previous) {
                    focus.set(next, FocusCause::Navigated);
                } else {
                    focus.clear();
                }
            }

            // Focus the adjacent item in the right direction
            KeyCode::ArrowRight if menu.layout == MenuLayout::Row => {
                ev.propagate(false);
                if let Ok(next) = tab_navigation.navigate(&focus, NavAction::Next) {
                    focus.set(next, FocusCause::Navigated);
                } else {
                    focus.clear();
                }
            }

            // Focus the first item
            KeyCode::Home => {
                ev.propagate(false);
                if let Ok(next) = tab_navigation.navigate(&focus, NavAction::First) {
                    focus.set(next, FocusCause::Navigated);
                } else {
                    focus.clear();
                }
            }

            // Focus the last item
            KeyCode::End => {
                ev.propagate(false);
                if let Ok(next) = tab_navigation.navigate(&focus, NavAction::Last) {
                    focus.set(next, FocusCause::Navigated);
                } else {
                    focus.clear();
                }
            }

            _ => (),
        }
    }
}

fn open_key(layout: &MenuLayout) -> Option<KeyCode> {
    match layout {
        MenuLayout::Column => Some(KeyCode::ArrowRight),
        MenuLayout::Row => Some(KeyCode::ArrowDown),
        MenuLayout::Grid => None,
    }
}

fn close_key(layout: &MenuLayout) -> Option<KeyCode> {
    match layout {
        MenuLayout::Column => Some(KeyCode::ArrowLeft),
        MenuLayout::Row => Some(KeyCode::ArrowUp),
        MenuLayout::Grid => None,
    }
}

fn navigates(layout: &MenuLayout, key: KeyCode) -> bool {
    match layout {
        MenuLayout::Column => matches!(key, KeyCode::ArrowUp | KeyCode::ArrowDown),
        MenuLayout::Row => matches!(key, KeyCode::ArrowLeft | KeyCode::ArrowRight),
        MenuLayout::Grid => false,
    }
}

fn holder_layout(
    item: Entity,
    q_parent: &Query<&ChildOf>,
    q_popup: &Query<&MenuPopup>,
) -> MenuLayout {
    q_parent
        .iter_ancestors(item)
        .find_map(|entity| q_popup.get(entity).ok())
        .map(|popup| popup.layout.clone())
        .unwrap_or_default()
}

fn parent_submenu(
    popup: Entity,
    q_parent: &Query<&ChildOf>,
    q_submenu: &Query<(), With<SubmenuItem>>,
) -> Option<Entity> {
    q_parent
        .get(popup)
        .ok()
        .map(ChildOf::parent)
        .filter(|parent| q_submenu.contains(*parent))
}

fn submenu_popup<D: QueryData>(
    item: Entity,
    q_children: &Query<&Children, With<SubmenuItem>>,
    q_popup: &Query<D, With<MenuPopup>>,
) -> Option<Entity> {
    q_children
        .get(item)
        .ok()?
        .iter()
        .copied()
        .find(|child| q_popup.contains(*child))
}

fn submenu_is_open(
    item: Entity,
    q_children: &Query<&Children, With<SubmenuItem>>,
    q_popup: &Query<&MenuFocusState, With<MenuPopup>>,
) -> bool {
    submenu_popup(item, q_children, q_popup)
        .and_then(|popup| q_popup.get(popup).ok())
        .is_some_and(|state| *state != MenuFocusState::Closed)
}

fn has_items(
    popup: Entity,
    q_descendants: &Query<&Children>,
    q_item: &Query<(), With<MenuItem>>,
) -> bool {
    q_descendants
        .iter_descendants(popup)
        .any(|entity| q_item.contains(entity))
}

fn crosses_popup(
    descendant: Entity,
    ancestor: Entity,
    q_parent: &Query<&ChildOf>,
    q_popup: &Query<&MenuPopup>,
) -> bool {
    core::iter::once(descendant)
        .chain(q_parent.iter_ancestors(descendant))
        .take_while(|entity| *entity != ancestor)
        .any(|entity| q_popup.contains(entity))
}

fn submenu_item_on_insert(insert: On<Insert<SubmenuItem>>, mut world: DeferredWorld) {
    if let Some(mut accessibility) = world.get_mut::<AccessibilityNode>(insert.entity) {
        accessibility.set_has_popup(HasPopup::Menu);
    }
}

fn submenu_on_menu_event(
    mut ev: On<MenuEvent>,
    q_submenu: Query<(), With<SubmenuItem>>,
    q_children: Query<&Children, With<SubmenuItem>>,
    mut q_popup: Query<&mut MenuFocusState, With<MenuPopup>>,
) {
    let item = ev.event_target();
    if !q_submenu.contains(item) {
        return;
    }
    let from_item = ev.original_event_target() == item;
    let popup = submenu_popup(item, &q_children, &q_popup);
    let Some(mut state) = popup.and_then(|popup| q_popup.get_mut(popup).ok()) else {
        if from_item && matches!(ev.action, MenuAction::Open(_) | MenuAction::Toggle) {
            ev.propagate(false);
        }
        return;
    };
    match ev.action {
        MenuAction::Open(nav) if from_item => {
            ev.propagate(false);
            *state = MenuFocusState::Opening(nav);
        }
        MenuAction::Toggle if from_item => {
            ev.propagate(false);
            *state = match *state {
                MenuFocusState::Closed => MenuFocusState::Opening(NavAction::First),
                _ => MenuFocusState::Closed,
            };
        }
        MenuAction::CloseSubmenu if !from_item => {
            ev.propagate(false);
            state.set_if_neq(MenuFocusState::Closed);
        }
        MenuAction::CloseAll => {
            state.set_if_neq(MenuFocusState::Closed);
        }
        _ => {}
    }
}

fn update_submenus(
    q_submenus: Query<(Entity, Has<Expanded>), With<SubmenuItem>>,
    q_children: Query<&Children, With<SubmenuItem>>,
    mut q_popup: Query<(&mut MenuFocusState, Option<&mut Visibility>), With<MenuPopup>>,
    q_descendants: Query<&Children>,
    q_item: Query<(), With<MenuItem>>,
    mut commands: Commands,
) {
    for (item, expanded) in &q_submenus {
        let popup = submenu_popup(item, &q_children, &q_popup);
        let mut open = false;
        if let Some(popup) = popup
            && let Ok((mut state, visibility)) = q_popup.get_mut(popup)
        {
            if matches!(*state, MenuFocusState::Opening(_))
                && !has_items(popup, &q_descendants, &q_item)
            {
                *state = MenuFocusState::Closed;
            }
            open = *state != MenuFocusState::Closed;
            if let Some(mut visibility) = visibility {
                visibility.set_if_neq(if open {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                });
            }
        }
        if open && !expanded {
            commands.entity(item).insert(Expanded);
        } else if !open && expanded {
            commands.entity(item).remove::<Expanded>();
        }
    }
}

fn open_submenu_on_hover(
    mut hover: Local<SubmenuHover>,
    time: Option<Res<Time<Real>>>,
    q_hover_changed: Query<(), (Changed<Hovered>, Or<(With<MenuItem>, With<MenuPopup>)>)>,
    q_hovered: Query<(Entity, &Hovered, Option<&Children>), With<MenuItem>>,
    q_popup_hovered: Query<&Hovered, With<MenuPopup>>,
    q_children: Query<&Children, With<SubmenuItem>>,
    q_submenus: Query<Entity, With<SubmenuItem>>,
    q_popup_state: Query<&MenuFocusState, With<MenuPopup>>,
    q_popup: Query<(), With<MenuPopup>>,
    q_item: Query<(Has<InteractionDisabled>, Has<SubmenuItem>), With<MenuItem>>,
    q_parent: Query<&ChildOf>,
    mut commands: Commands,
) {
    let Some(time) = time else {
        return;
    };
    if !q_hover_changed.is_empty() {
        let item = q_hovered
            .iter()
            .find(|(_, hovered, children)| {
                hovered.get()
                    && !children.is_some_and(|children| {
                        children
                            .iter()
                            .any(|child| q_popup_hovered.get(*child).is_ok_and(Hovered::get))
                    })
            })
            .map(|(item, ..)| item);
        if item != hover.item {
            *hover = SubmenuHover {
                item,
                since: time.elapsed(),
                done: false,
            };
        }
    }
    let Some(item) = hover.item else {
        return;
    };
    if hover.done || time.elapsed().saturating_sub(hover.since) < SUBMENU_HOVER_DELAY {
        return;
    }
    hover.done = true;
    let Ok((disabled, submenu)) = q_item.get(item) else {
        return;
    };
    let nearest_popup = |entity: Entity| {
        q_parent
            .iter_ancestors(entity)
            .find(|e| q_popup.contains(*e))
    };
    let menu = nearest_popup(item);
    let sibling_open = menu.is_some()
        && q_submenus.iter().any(|sibling| {
            sibling != item
                && nearest_popup(sibling) == menu
                && submenu_is_open(sibling, &q_children, &q_popup_state)
        });
    if sibling_open {
        commands.queue(move |world: &mut World| {
            if let Some(mut focus) = world.get_resource_mut::<InputFocus>() {
                focus.set(item, FocusCause::Navigated);
            }
        });
    }
    if submenu && !disabled && !submenu_is_open(item, &q_children, &q_popup_state) {
        commands.trigger(MenuEvent {
            source: item,
            action: MenuAction::Open(NavAction::First),
        });
    }
}

fn popup_stops_pointer_event<E>(mut ev: On<E>, q_popup: Query<(), With<MenuPopup>>)
where
    E: PointerEvent
        + EntityEvent<Trigger = PropagateEntityTrigger<true, E, PointerTraversal>>
        + SetEntityEventTarget,
{
    if q_popup.contains(ev.event_target()) {
        ev.propagate(false);
    }
}

fn popup_keeps_focus(mut ev: On<AcquireFocus>, q_popup: Query<(), With<MenuPopup>>) {
    if q_popup.contains(ev.focused_entity) {
        ev.propagate(false);
    }
}

fn menu_item_on_pointer_click(
    mut ev: On<PointerClick>,
    mut q_state: Query<
        (
            Has<Pressed>,
            Has<InteractionDisabled>,
            Has<SubmenuItem>,
            Has<MenuItemCheckbox>,
            Has<Checked>,
        ),
        With<MenuItem>,
    >,
    q_children: Query<&Children, With<SubmenuItem>>,
    q_popup_state: Query<&MenuFocusState, With<MenuPopup>>,
    focus: Option<ResMut<InputFocus>>,
    mut commands: Commands,
) {
    if ev.button != PointerButton::Primary {
        return;
    }
    if let Ok((pressed, disabled, submenu, checkbox, checked)) = q_state.get_mut(ev.entity) {
        ev.propagate(false);
        if !pressed || disabled {
            return;
        }
        let open = submenu_is_open(ev.entity, &q_children, &q_popup_state);
        if submenu && open {
            if let Some(mut focus) = focus {
                focus.set(ev.entity, FocusCause::Navigated);
            }
        } else if submenu {
            commands.trigger(MenuEvent {
                source: ev.entity,
                action: MenuAction::Open(NavAction::First),
            });
        } else {
            // Trigger the menu action.
            trigger_item_action(&mut commands, ev.entity, checkbox.then_some(checked));
            // Set the focus to the menu button.
            commands.trigger(MenuEvent {
                source: ev.entity,
                action: MenuAction::FocusRoot,
            });
            // Close the stack
            commands.trigger(MenuEvent {
                source: ev.entity,
                action: MenuAction::CloseAll,
            });
        }
    }
}

fn trigger_item_action(commands: &mut Commands, entity: Entity, checked: Option<bool>) {
    match checked {
        Some(checked) => commands.trigger(ValueChange {
            source: entity,
            value: !checked,
            is_final: true,
        }),
        None => commands.trigger(Activate { entity }),
    }
}

fn menu_item_on_pointer_down(
    mut ev: On<PointerPress>,
    mut q_state: Query<(Entity, Has<InteractionDisabled>, Has<Pressed>), With<MenuItem>>,
    mut commands: Commands,
) {
    if ev.button != PointerButton::Primary {
        return;
    }
    if let Ok((item, disabled, pressed)) = q_state.get_mut(ev.entity) {
        ev.propagate(false);
        if !disabled && !pressed {
            commands.entity(item).insert(Pressed);
        }
    }
}

fn menu_item_on_pointer_up(
    mut ev: On<PointerRelease>,
    mut q_state: Query<(Entity, Has<InteractionDisabled>, Has<Pressed>), With<MenuItem>>,
    mut commands: Commands,
) {
    if ev.button != PointerButton::Primary {
        return;
    }
    if let Ok((item, disabled, pressed)) = q_state.get_mut(ev.entity) {
        ev.propagate(false);
        if !disabled && pressed {
            commands.entity(item).remove::<Pressed>();
        }
    }
}

fn menu_item_on_pointer_drag_end(
    mut ev: On<PointerDragEnd>,
    mut q_state: Query<(Entity, Has<InteractionDisabled>, Has<Pressed>), With<MenuItem>>,
    mut commands: Commands,
) {
    if let Ok((item, disabled, pressed)) = q_state.get_mut(ev.entity) {
        ev.propagate(false);
        if !disabled && pressed {
            commands.entity(item).remove::<Pressed>();
        }
    }
}

fn menu_item_on_pointer_cancel(
    mut ev: On<PointerCancel>,
    mut q_state: Query<(Entity, Has<InteractionDisabled>, Has<Pressed>), With<MenuItem>>,
    mut commands: Commands,
) {
    if let Ok((item, disabled, pressed)) = q_state.get_mut(ev.entity) {
        ev.propagate(false);
        if !disabled && pressed {
            commands.entity(item).remove::<Pressed>();
        }
    }
}

/// Headless menu button widget. This is meant to be combined with the `Button` component, and
/// adds a few more key codes - arrow keys to open the popup.
#[derive(Component, Default, Debug, Clone)]
#[require(
    AccessibilityNode(accesskit::Node::new(Role::Button)),
    Button,
    ActivateOnPress
)]
#[derive(Reflect)]
#[reflect(Component)]
pub struct MenuButton;

fn menubutton_on_activate(
    activate: On<Activate>,
    q_menu_button: Query<Has<InteractionDisabled>, With<MenuButton>>,
    mut commands: Commands,
) {
    if let Ok(disabled) = q_menu_button.get(activate.entity)
        && !disabled
    {
        commands.trigger(MenuEvent {
            source: activate.entity,
            action: MenuAction::Toggle,
        });
    }
}

fn menubutton_on_key_event(
    mut event: On<FocusedInput<KeyboardInput>>,
    q_menu_button: Query<Has<InteractionDisabled>, With<MenuButton>>,
    mut commands: Commands,
) {
    if let Ok(disabled) = q_menu_button.get(event.focused_entity) {
        if disabled {
            return;
        }
        let input_event = &event.input;
        if !input_event.repeat && input_event.state == ButtonState::Pressed {
            match input_event.key_code {
                // Focus the last item in the menu
                KeyCode::ArrowUp | KeyCode::ArrowLeft => {
                    event.propagate(false);
                    commands.trigger(MenuEvent {
                        action: MenuAction::Open(NavAction::Last),
                        source: event.focused_entity,
                    });
                }

                // Focus the first item in the menu
                KeyCode::ArrowDown | KeyCode::ArrowRight => {
                    event.propagate(false);
                    commands.trigger(MenuEvent {
                        action: MenuAction::Open(NavAction::First),
                        source: event.focused_entity,
                    });
                }

                _ => {}
            }
        }
    }
}

/// Plugin that adds the observers for the [`MenuItem`] component.
pub struct MenuPlugin;

impl Plugin for MenuPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<ValueChange<bool>>()
            .add_systems(
                PostUpdate,
                (open_submenu_on_hover, update_submenus)
                    .chain()
                    .before(VisibilitySystems::VisibilityPropagate),
            )
            .add_systems(
                PostUpdate,
                (
                    menu_acquire_focus.in_set(MenuFocusSystem),
                    menu_on_lose_focus,
                    update_submenus,
                )
                    .chain()
                    .after(VisibilitySystems::VisibilityPropagate)
                    .before(InputFocusSystems::FocusChangeEvents)
                    .before(text_input_autoscroll_system)
                    .before(UiSystems::PostLayout),
            )
            .add_observer(menu_item_checkbox_on_insert)
            .add_observer(menu_on_key_event)
            .add_observer(menu_item_on_pointer_down)
            .add_observer(menu_item_on_pointer_up)
            .add_observer(menu_item_on_pointer_click)
            .add_observer(menu_item_on_pointer_drag_end)
            .add_observer(menu_item_on_pointer_cancel)
            .add_observer(menubutton_on_key_event)
            .add_observer(menubutton_on_activate)
            .add_observer(submenu_on_menu_event)
            .add_observer(submenu_item_on_insert)
            .add_observer(popup_stops_pointer_event::<PointerPress>)
            .add_observer(popup_stops_pointer_event::<PointerRelease>)
            .add_observer(popup_stops_pointer_event::<PointerClick>)
            .add_observer(popup_stops_pointer_event::<PointerCancel>)
            .add_observer(popup_stops_pointer_event::<PointerDragStart>)
            .add_observer(popup_stops_pointer_event::<PointerDrag>)
            .add_observer(popup_stops_pointer_event::<PointerDragEnd>)
            .add_observer(popup_stops_pointer_event::<PointerDragEnter>)
            .add_observer(popup_stops_pointer_event::<PointerDragOver>)
            .add_observer(popup_stops_pointer_event::<PointerDragLeave>)
            .add_observer(popup_stops_pointer_event::<PointerDragDrop>)
            .add_observer(popup_stops_pointer_event::<PointerScroll>)
            .add_observer(popup_keeps_focus);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::{PreUpdate, TaskPoolPlugin};
    use bevy_asset::AssetPlugin;
    use bevy_camera::visibility::VisibilityPlugin;
    use bevy_ecs::{bundle::Bundle, children, resource::Resource};
    use bevy_input::InputPlugin;
    use bevy_input_focus::{tab_navigation::TabIndex, InputDispatchPlugin, InputFocusPlugin};
    use bevy_mesh::MeshPlugin;
    use bevy_window::{PrimaryWindow, Window};

    /// Counts `MenuEvent`s with `CloseAll`, so tests can assert the menu asked to close.
    #[derive(Resource, Default)]
    struct CloseAllCount(usize);

    fn count_close_all(event: On<MenuEvent>, mut count: ResMut<CloseAllCount>) {
        // `MenuEvent` bubbles up the `ChildOf` chain, so this observer runs once per ancestor. Count
        // only the original target hop to get one increment per triggered event.
        if matches!(event.action, MenuAction::CloseAll)
            && event.event_target() == event.original_event_target()
        {
            count.0 += 1;
        }
    }

    #[derive(Resource, Default)]
    struct ItemEvents {
        activations: usize,
        value_changes: Vec<bool>,
    }

    fn menu_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((
            InputPlugin,
            InputFocusPlugin,
            InputDispatchPlugin,
            MenuPlugin,
        ));
        app.init_resource::<CloseAllCount>();
        app.init_resource::<ItemEvents>();
        app.add_observer(count_close_all);
        app.add_observer(|_: On<Activate>, mut events: ResMut<ItemEvents>| {
            events.activations += 1;
        });
        app.add_observer(
            |change: On<ValueChange<bool>>, mut events: ResMut<ItemEvents>| {
                events.value_changes.push(change.value);
            },
        );
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        app.update();
        (app, window)
    }

    /// Spawns an open popup (state `Open`) with a single focusable menu item, and focuses that item —
    /// the steady state of a menu that is open and holding focus.
    fn spawn_open_menu(app: &mut App, window: Entity) -> (Entity, Entity) {
        spawn_open_menu_with(app, window, MenuItem)
    }

    fn spawn_open_menu_with(app: &mut App, window: Entity, item: impl Bundle) -> (Entity, Entity) {
        let popup = app
            .world_mut()
            .spawn((MenuPopup::default(), MenuFocusState::Open, ChildOf(window)))
            .id();
        let item = app
            .world_mut()
            .spawn((item, TabIndex(0), ChildOf(popup)))
            .id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(item, FocusCause::Navigated);
        app.update();
        (popup, item)
    }

    /// While a menu item holds focus, the menu stays open.
    #[test]
    fn menu_stays_open_while_item_focused() {
        let (mut app, window) = menu_app();
        let (popup, _item) = spawn_open_menu(&mut app, window);

        app.update();

        assert_eq!(
            *app.world().entity(popup).get::<MenuFocusState>().unwrap(),
            MenuFocusState::Open,
            "menu must remain open while one of its items holds focus"
        );
        assert_eq!(app.world().resource::<CloseAllCount>().0, 0);
    }

    /// When focus leaves the popup subtree (e.g. clicking the trigger or outside), the menu
    /// transitions to `Closed` and requests `CloseAll` — exactly once, no reopen flicker.
    #[test]
    fn menu_closes_when_focus_leaves() {
        let (mut app, window) = menu_app();
        let (popup, _item) = spawn_open_menu(&mut app, window);

        // Move focus outside the popup (as clicking the trigger button / empty space would).
        let outside = app.world_mut().spawn((TabIndex(0), ChildOf(window))).id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(outside, FocusCause::Navigated);
        app.update();

        assert_eq!(
            *app.world().entity(popup).get::<MenuFocusState>().unwrap(),
            MenuFocusState::Closed,
            "menu must close once focus leaves its subtree"
        );
        assert_eq!(
            app.world().resource::<CloseAllCount>().0,
            1,
            "closing must fire exactly one CloseAll (no open/close/reopen flicker)"
        );

        // A subsequent frame must not fire another CloseAll now that the menu is Closed.
        app.update();
        assert_eq!(app.world().resource::<CloseAllCount>().0, 1);
    }

    /// When focus is cleared entirely (`None`), the menu also closes.
    #[test]
    fn menu_closes_when_focus_cleared() {
        let (mut app, window) = menu_app();
        let (popup, _item) = spawn_open_menu(&mut app, window);

        app.world_mut().resource_mut::<InputFocus>().clear();
        app.update();

        assert_eq!(
            *app.world().entity(popup).get::<MenuFocusState>().unwrap(),
            MenuFocusState::Closed,
        );
        assert_eq!(app.world().resource::<CloseAllCount>().0, 1);
    }

    fn submenu_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((
            InputPlugin,
            InputFocusPlugin,
            InputDispatchPlugin,
            bevy_input_focus::pointer_focus::PointerFocusPlugin,
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            MeshPlugin,
            VisibilityPlugin,
            MenuPlugin,
        ))
        .init_resource::<bevy_picking::hover::HoverMap>()
        .add_systems(PreUpdate, bevy_picking::hover::update_is_hovered);
        app.init_resource::<CloseAllCount>();
        app.add_observer(count_close_all);
        let mut time = Time::<Real>::default();
        time.update_with_duration(Duration::ZERO);
        app.insert_resource(time);
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        app.update();
        (app, window)
    }

    #[derive(Resource, Default)]
    struct OwnerLog(Vec<String>);

    #[derive(Component, Default)]
    struct PointerLog(Vec<&'static str>);

    struct Submenu {
        owner: Entity,
        menu: Entity,
        plain: Entity,
        item: Entity,
        popup: Entity,
        first: Entity,
        second: Entity,
        divider: Entity,
        padding: Entity,
    }

    fn spawn_submenu(app: &mut App) -> Submenu {
        spawn_submenu_in(app, MenuLayout::Column)
    }

    fn spawn_submenu_in(app: &mut App, layout: MenuLayout) -> Submenu {
        app.init_resource::<OwnerLog>();
        let world = app.world_mut();
        let owner = world
            .spawn((Visibility::Inherited, PointerLog::default()))
            .observe(|mut ev: On<MenuEvent>, mut log: ResMut<OwnerLog>| {
                ev.propagate(false);
                log.0.push(format!("{:?}", ev.action));
            })
            .id();
        let menu = world
            .spawn((
                MenuPopup { layout },
                MenuFocusState::Open,
                Visibility::Inherited,
                ChildOf(owner),
            ))
            .id();
        let plain = world
            .spawn((MenuItem, TabIndex(0), Visibility::Inherited, ChildOf(menu)))
            .id();
        let item = world
            .spawn((
                SubmenuItem,
                TabIndex(0),
                Visibility::Inherited,
                ChildOf(menu),
            ))
            .id();
        let popup = world
            .spawn((MenuPopup::default(), Visibility::Hidden, ChildOf(item)))
            .id();
        let first = world
            .spawn((MenuItem, TabIndex(0), Visibility::Inherited, ChildOf(popup)))
            .id();
        let second = world
            .spawn((MenuItem, TabIndex(0), Visibility::Inherited, ChildOf(popup)))
            .id();
        let divider = world.spawn((Visibility::Inherited, ChildOf(popup))).id();
        let padding = world.spawn((Visibility::Inherited, ChildOf(menu))).id();
        world
            .resource_mut::<InputFocus>()
            .set(plain, FocusCause::Navigated);
        app.update();
        Submenu {
            owner,
            menu,
            plain,
            item,
            popup,
            first,
            second,
            divider,
            padding,
        }
    }

    fn focus(app: &mut App, entity: Entity) {
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(entity, FocusCause::Navigated);
        app.update();
    }

    fn press_key(app: &mut App, key_code: KeyCode, window: Entity) {
        use bevy_input::keyboard::{Key, NativeKey};
        use bevy_input::timestamp::InputTimestamp;
        let logical_key = match key_code {
            KeyCode::ArrowLeft => Key::ArrowLeft,
            KeyCode::ArrowRight => Key::ArrowRight,
            KeyCode::ArrowDown => Key::ArrowDown,
            KeyCode::Enter => Key::Enter,
            KeyCode::Escape => Key::Escape,
            _ => Key::Unidentified(NativeKey::Unidentified),
        };
        app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window,
            timestamp: InputTimestamp::default(),
        });
        app.update();
    }

    fn pointer(window: Entity) -> bevy_picking::events::Pointer {
        use bevy_camera::NormalizedRenderTarget;
        use bevy_picking::{events::Pointer, pointer::Location, pointer::PointerId};
        use bevy_window::WindowRef;
        Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::Window(
                    WindowRef::Entity(window).normalize(Some(window)).unwrap(),
                ),
                position: bevy_math::Vec2::ZERO,
            },
        )
    }

    fn click(app: &mut App, target: Entity, window: Entity) {
        use bevy_picking::backend::HitData;
        let hit = HitData::new(window, 0.0, None, None);
        let pointer = pointer(window);
        let button = PointerButton::Primary;
        let world = app.world_mut();
        world.trigger(PointerPress {
            entity: target,
            pointer: pointer.clone(),
            button,
            hit: hit.clone(),
            count: 1,
        });
        world.flush();
        world.trigger(PointerClick {
            entity: target,
            pointer: pointer.clone(),
            button,
            hit: hit.clone(),
            duration: Duration::from_millis(10),
            count: 1,
        });
        world.flush();
        world.trigger(PointerRelease {
            entity: target,
            pointer,
            button,
            hit,
        });
        app.update();
    }

    fn hover(app: &mut App, target: Entity, window: Entity) {
        use bevy_picking::{backend::HitData, hover::HoverMap, pointer::PointerId};
        let hit = HitData::new(window, 0.0, None, None);
        let mut map = app.world_mut().resource_mut::<HoverMap>();
        map.0.clear();
        map.0
            .insert(PointerId::Mouse, [(target, hit)].into_iter().collect());
        app.update();
    }

    fn wait(app: &mut App, duration: Duration) {
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .update_with_duration(duration);
        app.update();
    }

    fn state(app: &App, popup: Entity) -> MenuFocusState {
        app.world().get::<MenuFocusState>(popup).unwrap().clone()
    }

    fn assert_open(app: &App, sub: &Submenu) {
        assert_eq!(state(app, sub.popup), MenuFocusState::Open);
        assert_eq!(
            app.world().get::<Visibility>(sub.popup),
            Some(&Visibility::Inherited)
        );
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.first));
    }

    fn assert_closed(app: &App, sub: &Submenu) {
        assert_eq!(state(app, sub.popup), MenuFocusState::Closed);
        assert_eq!(
            app.world().get::<Visibility>(sub.popup),
            Some(&Visibility::Hidden)
        );
    }

    #[test]
    fn right_arrow_on_submenu_item_opens_it_and_focuses_its_first_item() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        focus(&mut app, sub.item);

        press_key(&mut app, KeyCode::ArrowRight, window);

        assert_open(&app, &sub);
        assert_eq!(state(&app, sub.menu), MenuFocusState::Open);
    }

    #[test]
    fn enter_on_submenu_item_opens_it() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        focus(&mut app, sub.item);

        press_key(&mut app, KeyCode::Enter, window);

        assert_open(&app, &sub);
        assert!(app.world().resource::<OwnerLog>().0.is_empty());
    }

    #[test]
    fn clicking_submenu_item_opens_it() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);

        click(&mut app, sub.item, window);

        assert_open(&app, &sub);
    }

    #[test]
    fn hovering_submenu_item_opens_it_after_a_delay() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);

        hover(&mut app, sub.item, window);
        wait(&mut app, SUBMENU_HOVER_DELAY / 2);
        assert_closed(&app, &sub);

        wait(&mut app, SUBMENU_HOVER_DELAY);
        assert_open(&app, &sub);
    }

    #[test]
    fn moving_between_parts_of_a_submenu_item_keeps_its_hover_delay() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        let world = app.world_mut();
        let label = world.spawn(ChildOf(sub.item)).id();
        let icon = world.spawn(ChildOf(sub.item)).id();

        hover(&mut app, label, window);
        wait(&mut app, SUBMENU_HOVER_DELAY / 2);
        hover(&mut app, icon, window);
        assert_closed(&app, &sub);

        wait(&mut app, SUBMENU_HOVER_DELAY / 2);
        assert_open(&app, &sub);
    }

    #[test]
    fn hovering_another_item_closes_the_open_submenu() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        focus(&mut app, sub.item);
        press_key(&mut app, KeyCode::ArrowRight, window);

        hover(&mut app, sub.plain, window);
        wait(&mut app, SUBMENU_HOVER_DELAY);

        assert_closed(&app, &sub);
        assert_eq!(state(&app, sub.menu), MenuFocusState::Open);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.plain));
    }

    #[test]
    fn left_arrow_closes_only_the_submenu_and_focuses_its_item() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        focus(&mut app, sub.item);
        press_key(&mut app, KeyCode::ArrowRight, window);
        press_key(&mut app, KeyCode::ArrowDown, window);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.second));

        press_key(&mut app, KeyCode::ArrowLeft, window);

        assert_closed(&app, &sub);
        assert_eq!(state(&app, sub.menu), MenuFocusState::Open);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.item));
        assert!(app.world().resource::<OwnerLog>().0.is_empty());
    }

    #[test]
    fn escape_closes_only_the_submenu_and_focuses_its_item() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        focus(&mut app, sub.item);
        press_key(&mut app, KeyCode::ArrowRight, window);

        press_key(&mut app, KeyCode::Escape, window);

        assert_closed(&app, &sub);
        assert_eq!(state(&app, sub.menu), MenuFocusState::Open);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.item));
        assert!(app.world().resource::<OwnerLog>().0.is_empty());
        assert_eq!(app.world().resource::<CloseAllCount>().0, 0);
    }

    #[test]
    fn activating_an_item_in_a_submenu_closes_every_menu() {
        #[derive(Resource, Default)]
        struct Activated(Vec<Entity>);

        let (mut app, window) = submenu_app();
        app.init_resource::<Activated>().add_observer(
            |activate: On<Activate>, mut activated: ResMut<Activated>| {
                activated.0.push(activate.entity);
            },
        );
        let sub = spawn_submenu(&mut app);
        focus(&mut app, sub.item);
        press_key(&mut app, KeyCode::ArrowRight, window);

        click(&mut app, sub.second, window);

        assert_eq!(app.world().resource::<Activated>().0, vec![sub.second]);
        assert_closed(&app, &sub);
        let log = &app.world().resource::<OwnerLog>().0;
        assert_eq!(log.first().map(String::as_str), Some("FocusRoot"));
        assert!(log.iter().any(|action| action == "CloseAll"));
    }

    fn press(app: &mut App, target: Entity, window: Entity) {
        use bevy_picking::backend::HitData;
        app.world_mut().trigger(PointerPress {
            entity: target,
            pointer: pointer(window),
            button: PointerButton::Primary,
            hit: HitData::new(window, 0.0, None, None),
            count: 1,
        });
        app.update();
    }

    #[test]
    fn pointer_events_on_a_popup_stop_at_the_popup() {
        use bevy_picking::backend::HitData;
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        let mut owner = app.world_mut().entity_mut(sub.owner);
        owner
            .observe(|ev: On<PointerPress>, mut log: Query<&mut PointerLog>| {
                log.get_mut(ev.entity).unwrap().0.push("press");
            })
            .observe(|ev: On<PointerRelease>, mut log: Query<&mut PointerLog>| {
                log.get_mut(ev.entity).unwrap().0.push("release");
            })
            .observe(|ev: On<PointerClick>, mut log: Query<&mut PointerLog>| {
                log.get_mut(ev.entity).unwrap().0.push("click");
            })
            .observe(
                |ev: On<PointerDragStart>, mut log: Query<&mut PointerLog>| {
                    log.get_mut(ev.entity).unwrap().0.push("drag start");
                },
            )
            .observe(|ev: On<PointerDrag>, mut log: Query<&mut PointerLog>| {
                log.get_mut(ev.entity).unwrap().0.push("drag");
            })
            .observe(|ev: On<PointerDragEnd>, mut log: Query<&mut PointerLog>| {
                log.get_mut(ev.entity).unwrap().0.push("drag end");
            })
            .observe(|ev: On<PointerCancel>, mut log: Query<&mut PointerLog>| {
                log.get_mut(ev.entity).unwrap().0.push("cancel");
            })
            .observe(|ev: On<PointerScroll>, mut log: Query<&mut PointerLog>| {
                log.get_mut(ev.entity).unwrap().0.push("scroll");
            });
        let hit = HitData::new(window, 0.0, None, None);
        let button = PointerButton::Primary;
        let target = sub.padding;
        let world = app.world_mut();
        world.trigger(PointerPress {
            entity: target,
            pointer: pointer(window),
            button,
            hit: hit.clone(),
            count: 1,
        });
        world.trigger(PointerDragStart {
            entity: target,
            pointer: pointer(window),
            button,
            hit: hit.clone(),
        });
        world.trigger(PointerDrag {
            entity: target,
            pointer: pointer(window),
            button,
            distance: bevy_math::Vec2::ONE,
            delta: bevy_math::Vec2::ONE,
        });
        world.trigger(PointerDragEnd {
            entity: target,
            pointer: pointer(window),
            button,
            distance: bevy_math::Vec2::ONE,
        });
        world.trigger(PointerCancel {
            entity: target,
            pointer: pointer(window),
            hit: hit.clone(),
        });
        world.trigger(PointerScroll {
            entity: target,
            pointer: pointer(window),
            unit: bevy_input::mouse::MouseScrollUnit::Line,
            x: 0.0,
            y: 1.0,
            hit: hit.clone(),
            phase: bevy_input::touch::TouchPhase::Moved,
        });
        world.trigger(PointerClick {
            entity: target,
            pointer: pointer(window),
            button,
            hit: hit.clone(),
            duration: Duration::from_millis(10),
            count: 1,
        });
        world.trigger(PointerRelease {
            entity: target,
            pointer: pointer(window),
            button,
            hit,
        });
        app.update();

        assert!(app
            .world()
            .get::<PointerLog>(sub.owner)
            .unwrap()
            .0
            .is_empty());
        assert_eq!(state(&app, sub.menu), MenuFocusState::Open);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.plain));
    }

    #[test]
    fn pressing_a_part_of_a_submenu_that_is_not_an_item_keeps_it_open() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        focus(&mut app, sub.item);
        press_key(&mut app, KeyCode::ArrowRight, window);

        press(&mut app, sub.divider, window);

        assert_open(&app, &sub);
        assert_eq!(state(&app, sub.menu), MenuFocusState::Open);
    }

    #[test]
    fn right_arrow_in_a_row_moves_past_a_submenu_item_and_down_opens_it() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu_in(&mut app, MenuLayout::Row);
        focus(&mut app, sub.item);

        press_key(&mut app, KeyCode::ArrowRight, window);
        assert_closed(&app, &sub);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.plain));

        focus(&mut app, sub.item);
        press_key(&mut app, KeyCode::ArrowDown, window);
        assert_open(&app, &sub);
    }

    #[test]
    fn escape_closes_a_submenu_of_a_row_and_up_moves_within_it() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu_in(&mut app, MenuLayout::Row);
        focus(&mut app, sub.item);
        press_key(&mut app, KeyCode::ArrowDown, window);
        press_key(&mut app, KeyCode::ArrowDown, window);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.second));

        press_key(&mut app, KeyCode::ArrowUp, window);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.first));
        assert_eq!(state(&app, sub.popup), MenuFocusState::Open);

        press_key(&mut app, KeyCode::ArrowLeft, window);
        assert_eq!(state(&app, sub.popup), MenuFocusState::Open);

        press_key(&mut app, KeyCode::Escape, window);
        assert_closed(&app, &sub);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.item));
        assert_eq!(state(&app, sub.menu), MenuFocusState::Open);
    }

    #[test]
    fn left_arrow_on_a_submenu_item_with_its_submenu_open_closes_it() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        focus(&mut app, sub.item);
        press_key(&mut app, KeyCode::ArrowRight, window);
        click(&mut app, sub.item, window);

        press_key(&mut app, KeyCode::ArrowLeft, window);

        assert_closed(&app, &sub);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.item));
        assert_eq!(state(&app, sub.menu), MenuFocusState::Open);
    }

    #[test]
    fn clicking_the_item_of_an_open_submenu_keeps_it_open_and_focuses_the_item() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        hover(&mut app, sub.item, window);
        wait(&mut app, SUBMENU_HOVER_DELAY);
        assert_open(&app, &sub);

        click(&mut app, sub.item, window);

        assert_eq!(state(&app, sub.popup), MenuFocusState::Open);
        assert_eq!(
            app.world().get::<Visibility>(sub.popup),
            Some(&Visibility::Inherited)
        );
        assert!(app.world().entity(sub.item).contains::<Expanded>());
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.item));
    }

    #[test]
    fn crossing_a_sibling_for_less_than_the_delay_keeps_the_submenu_open() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        focus(&mut app, sub.item);
        press_key(&mut app, KeyCode::ArrowRight, window);

        hover(&mut app, sub.plain, window);
        wait(&mut app, SUBMENU_HOVER_DELAY / 2);
        hover(&mut app, sub.second, window);
        wait(&mut app, SUBMENU_HOVER_DELAY);

        assert_eq!(state(&app, sub.popup), MenuFocusState::Open);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.first));
    }

    fn spawn_disabled_sibling(app: &mut App, sub: &Submenu) -> (Entity, Entity) {
        let world = app.world_mut();
        let item = world
            .spawn((
                SubmenuItem,
                InteractionDisabled,
                TabIndex(0),
                Visibility::Inherited,
                ChildOf(sub.menu),
            ))
            .id();
        let popup = world
            .spawn((MenuPopup::default(), Visibility::Hidden, ChildOf(item)))
            .id();
        world.spawn((MenuItem, TabIndex(0), Visibility::Inherited, ChildOf(popup)));
        app.update();
        (item, popup)
    }

    #[test]
    fn disabled_submenu_item_does_not_open() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        let (item, popup) = spawn_disabled_sibling(&mut app, &sub);
        focus(&mut app, item);

        press_key(&mut app, KeyCode::ArrowRight, window);
        press_key(&mut app, KeyCode::Enter, window);
        click(&mut app, item, window);
        hover(&mut app, item, window);
        wait(&mut app, SUBMENU_HOVER_DELAY);

        assert_eq!(state(&app, popup), MenuFocusState::Closed);
        assert!(!app.world().entity(item).contains::<Expanded>());
    }

    #[test]
    fn hovering_a_disabled_submenu_item_closes_the_open_submenu() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        let (item, popup) = spawn_disabled_sibling(&mut app, &sub);
        focus(&mut app, sub.item);
        press_key(&mut app, KeyCode::ArrowRight, window);

        hover(&mut app, item, window);
        wait(&mut app, SUBMENU_HOVER_DELAY);

        assert_closed(&app, &sub);
        assert_eq!(state(&app, popup), MenuFocusState::Closed);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(item));
    }

    #[test]
    fn submenu_item_with_an_empty_popup_does_not_open() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        let world = app.world_mut();
        let item = world
            .spawn((
                SubmenuItem,
                TabIndex(0),
                Visibility::Inherited,
                ChildOf(sub.menu),
            ))
            .id();
        let popup = world
            .spawn((MenuPopup::default(), Visibility::Hidden, ChildOf(item)))
            .id();
        focus(&mut app, item);

        press_key(&mut app, KeyCode::ArrowRight, window);
        press_key(&mut app, KeyCode::Enter, window);
        click(&mut app, item, window);

        assert_eq!(state(&app, popup), MenuFocusState::Closed);
        assert_eq!(
            app.world().get::<Visibility>(popup),
            Some(&Visibility::Hidden)
        );
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(item));
        assert_eq!(state(&app, sub.menu), MenuFocusState::Open);
        assert!(app.world().resource::<OwnerLog>().0.is_empty());
    }

    fn lazy_item() -> impl Bundle {
        (MenuItem, TabIndex(0), Visibility::Inherited)
    }

    fn spawn_popup_on_open(
        ev: On<MenuEvent>,
        q_children: Query<&Children>,
        q_popup: Query<(), With<MenuPopup>>,
        mut commands: Commands,
    ) {
        let item = ev.event_target();
        let popup = q_children
            .get(item)
            .ok()
            .and_then(|children| children.iter().copied().find(|c| q_popup.contains(*c)));
        match (ev.action, popup) {
            (MenuAction::Open(nav), None) if ev.original_event_target() == item => {
                commands.spawn((
                    MenuPopup::default(),
                    MenuFocusState::Opening(nav),
                    Visibility::Hidden,
                    ChildOf(item),
                    children![lazy_item(), lazy_item()],
                ));
            }
            (MenuAction::CloseSubmenu | MenuAction::CloseAll, Some(popup)) => {
                commands.entity(popup).despawn();
            }
            _ => {}
        }
    }

    fn spawn_items_on_open(
        ev: On<MenuEvent>,
        q_children: Query<&Children>,
        q_popup: Query<(), With<MenuPopup>>,
        mut commands: Commands,
    ) {
        let item = ev.event_target();
        let Some(popup) = q_children
            .get(item)
            .ok()
            .and_then(|children| children.iter().copied().find(|c| q_popup.contains(*c)))
        else {
            return;
        };
        match ev.action {
            MenuAction::Open(_) if ev.original_event_target() == item => {
                commands
                    .entity(popup)
                    .despawn_related::<Children>()
                    .with_children(|popup| {
                        popup.spawn(lazy_item());
                        popup.spawn(lazy_item());
                    });
            }
            MenuAction::CloseSubmenu | MenuAction::CloseAll => {
                commands.entity(popup).despawn_related::<Children>();
            }
            _ => {}
        }
    }

    fn lazy_popup(app: &App, item: Entity) -> Option<Entity> {
        app.world()
            .get::<Children>(item)?
            .iter()
            .copied()
            .find(|child| app.world().entity(*child).contains::<MenuPopup>())
    }

    fn first_lazy_item(app: &App, item: Entity) -> Option<Entity> {
        let popup = lazy_popup(app, item)?;
        app.world().get::<Children>(popup)?.first().copied()
    }

    fn assert_lazy_open(app: &App, item: Entity) {
        let popup = lazy_popup(app, item).expect("the popup is spawned on open");
        assert_eq!(state(app, popup), MenuFocusState::Open);
        assert_eq!(
            app.world().get::<Visibility>(popup),
            Some(&Visibility::Inherited)
        );
        assert!(app.world().entity(item).contains::<Expanded>());
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            first_lazy_item(app, item)
        );
    }

    #[test]
    fn submenu_whose_popup_spawns_on_open_opens_takes_focus_and_closes() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        let item = app
            .world_mut()
            .spawn((
                SubmenuItem,
                TabIndex(0),
                Visibility::Inherited,
                ChildOf(sub.menu),
            ))
            .observe(spawn_popup_on_open)
            .id();
        focus(&mut app, item);

        press_key(&mut app, KeyCode::ArrowRight, window);
        assert_lazy_open(&app, item);

        press_key(&mut app, KeyCode::ArrowLeft, window);
        assert_eq!(lazy_popup(&app, item), None);
        assert!(!app.world().entity(item).contains::<Expanded>());
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(item));

        hover(&mut app, item, window);
        wait(&mut app, SUBMENU_HOVER_DELAY);
        assert_lazy_open(&app, item);

        hover(&mut app, sub.plain, window);
        wait(&mut app, SUBMENU_HOVER_DELAY);
        assert_eq!(lazy_popup(&app, item), None);
        assert!(!app.world().entity(item).contains::<Expanded>());
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(sub.plain));

        click(&mut app, item, window);
        assert_lazy_open(&app, item);
        let leaf = first_lazy_item(&app, item).unwrap();
        click(&mut app, leaf, window);
        assert_eq!(lazy_popup(&app, item), None);
        assert!(!app.world().entity(item).contains::<Expanded>());
        let log = &app.world().resource::<OwnerLog>().0;
        assert!(log.iter().any(|action| action == "CloseAll"));
        assert!(!log.iter().any(|action| action.starts_with("Open")));
    }

    #[test]
    fn submenu_whose_items_spawn_on_open_opens_takes_focus_and_closes() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        let world = app.world_mut();
        let item = world
            .spawn((
                SubmenuItem,
                TabIndex(0),
                Visibility::Inherited,
                ChildOf(sub.menu),
            ))
            .observe(spawn_items_on_open)
            .id();
        let popup = world
            .spawn((MenuPopup::default(), Visibility::Hidden, ChildOf(item)))
            .id();
        focus(&mut app, item);

        press_key(&mut app, KeyCode::ArrowRight, window);
        assert_lazy_open(&app, item);

        press_key(&mut app, KeyCode::Escape, window);
        assert_eq!(state(&app, popup), MenuFocusState::Closed);
        assert_eq!(
            app.world().get::<Visibility>(popup),
            Some(&Visibility::Hidden)
        );
        assert!(app.world().get::<Children>(popup).is_none());
        assert!(!app.world().entity(item).contains::<Expanded>());
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(item));

        hover(&mut app, item, window);
        wait(&mut app, SUBMENU_HOVER_DELAY);
        assert_lazy_open(&app, item);
        assert!(app.world().resource::<OwnerLog>().0.is_empty());
    }

    #[test]
    fn submenus_nest_three_levels_deep() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        let world = app.world_mut();
        let inner_item = world
            .spawn((
                SubmenuItem,
                TabIndex(0),
                Visibility::Inherited,
                ChildOf(sub.popup),
            ))
            .id();
        let inner_popup = world
            .spawn((
                MenuPopup::default(),
                Visibility::Hidden,
                ChildOf(inner_item),
            ))
            .id();
        let leaf = world
            .spawn((
                MenuItem,
                TabIndex(0),
                Visibility::Inherited,
                ChildOf(inner_popup),
            ))
            .id();
        focus(&mut app, sub.item);
        press_key(&mut app, KeyCode::ArrowRight, window);
        focus(&mut app, inner_item);

        press_key(&mut app, KeyCode::ArrowRight, window);
        assert_eq!(state(&app, inner_popup), MenuFocusState::Open);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(leaf));

        press_key(&mut app, KeyCode::ArrowLeft, window);
        assert_eq!(state(&app, inner_popup), MenuFocusState::Closed);
        assert_eq!(state(&app, sub.popup), MenuFocusState::Open);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(inner_item));

        press_key(&mut app, KeyCode::ArrowRight, window);
        click(&mut app, leaf, window);
        assert_eq!(state(&app, inner_popup), MenuFocusState::Closed);
        assert_closed(&app, &sub);
        let log = &app.world().resource::<OwnerLog>().0;
        assert!(log.iter().any(|action| action == "CloseAll"));
    }

    #[test]
    fn submenu_item_has_a_popup_and_is_expanded_while_open() {
        let (mut app, window) = submenu_app();
        let sub = spawn_submenu(&mut app);
        let node = app.world().get::<AccessibilityNode>(sub.item).unwrap();
        assert_eq!(node.has_popup(), Some(HasPopup::Menu));
        assert!(app.world().entity(sub.item).contains::<Expandable>());
        assert!(!app.world().entity(sub.item).contains::<Expanded>());

        focus(&mut app, sub.item);
        press_key(&mut app, KeyCode::ArrowRight, window);
        assert!(app.world().entity(sub.item).contains::<Expanded>());

        press_key(&mut app, KeyCode::ArrowLeft, window);
        assert!(!app.world().entity(sub.item).contains::<Expanded>());
    }

    #[test]
    fn checkbox_item_exposes_role_and_toggled_state() {
        let mut app = App::new();
        app.add_plugins((bevy_ui::UiPlugin, MenuPlugin));
        let unchecked = app.world_mut().spawn(MenuItemCheckbox).id();
        let checked = app.world_mut().spawn((MenuItemCheckbox, Checked)).id();
        let listed_after_item = app.world_mut().spawn((MenuItem, MenuItemCheckbox)).id();
        let inserted_later = app.world_mut().spawn(MenuItem).id();
        app.world_mut()
            .entity_mut(inserted_later)
            .insert(MenuItemCheckbox);

        for (item, toggled) in [
            (unchecked, accesskit::Toggled::False),
            (checked, accesskit::Toggled::True),
            (listed_after_item, accesskit::Toggled::False),
            (inserted_later, accesskit::Toggled::False),
        ] {
            let node = app.world().entity(item).get::<AccessibilityNode>().unwrap();
            assert_eq!(node.role(), Role::MenuItemCheckBox);
            assert_eq!(node.toggled(), Some(toggled));
        }
    }

    #[test]
    fn enter_on_checkbox_item_requests_flipped_value_and_closes_menu() {
        let (mut app, window) = menu_app();
        let (_, item) = spawn_open_menu_with(&mut app, window, (MenuItemCheckbox, Checked));

        press_key(&mut app, KeyCode::Enter, window);

        let events = app.world().resource::<ItemEvents>();
        assert_eq!(events.value_changes, [false]);
        assert_eq!(events.activations, 0);
        assert!(app.world().entity(item).contains::<Checked>());
        assert_eq!(app.world().resource::<CloseAllCount>().0, 1);
    }

    #[test]
    fn click_on_checkbox_item_requests_flipped_value_and_closes_menu() {
        let (mut app, window) = menu_app();
        let (_, item) = spawn_open_menu_with(&mut app, window, MenuItemCheckbox);

        click(&mut app, item, window);

        let events = app.world().resource::<ItemEvents>();
        assert_eq!(events.value_changes, [true]);
        assert_eq!(events.activations, 0);
        assert!(!app.world().entity(item).contains::<Checked>());
        assert_eq!(app.world().resource::<CloseAllCount>().0, 1);
    }

    #[test]
    fn disabled_checkbox_item_ignores_enter_and_click() {
        let (mut app, window) = menu_app();
        let (_, item) =
            spawn_open_menu_with(&mut app, window, (MenuItemCheckbox, InteractionDisabled));

        press_key(&mut app, KeyCode::Enter, window);
        click(&mut app, item, window);

        let events = app.world().resource::<ItemEvents>();
        assert!(events.value_changes.is_empty());
        assert_eq!(events.activations, 0);
        assert_eq!(app.world().resource::<CloseAllCount>().0, 0);
    }
}
