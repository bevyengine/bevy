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
//! Finally, there's no rule against the menu entity having additional children besides the button
//! and the popup; for example, for something like a combo box widget, you might have a text input
//! widget that is a sibling of the menu button, both of which are contained inside a decorative
//! frame.

use accesskit::Role;
use bevy_a11y::AccessibilityNode;
use bevy_app::{App, Plugin, PostUpdate};
use bevy_camera::visibility::VisibilitySystems;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    event::EntityEvent,
    hierarchy::ChildOf,
    lifecycle::Insert,
    observer::On,
    query::{Has, With},
    reflect::{ReflectComponent, ReflectEvent},
    schedule::{IntoScheduleConfigs, SystemSet},
    system::{Commands, Query, Res, ResMut},
    world::DeferredWorld,
};
use bevy_input::{
    keyboard::{KeyCode, KeyboardInput},
    ButtonState,
};
use bevy_input_focus::{
    tab_navigation::{NavAction, TabGroup, TabNavigation},
    FocusCause, Focusable, FocusedInput, InputFocus, InputFocusSystems,
};
use bevy_log::warn;
use bevy_picking::{
    events::{PointerCancel, PointerClick, PointerDragEnd, PointerPress, PointerRelease},
    pointer::PointerButton,
};
use bevy_reflect::Reflect;
use bevy_ui::{Checkable, Checked, InteractionDisabled, Pressed, UiSystems};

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
#[derive(Component, Debug, Default, Clone)]
#[require(
    AccessibilityNode(accesskit::Node::new(Role::MenuListPopup)),
    TabGroup::modal()
)]
#[require(MenuFocusState::Closed)]
#[derive(Reflect)]
#[reflect(Component)]
pub struct MenuPopup {
    /// The layout orientation of the menu
    pub layout: MenuLayout,
}

/// Component that defines a menu item.
#[derive(Component, Debug, Clone, Default)]
#[require(AccessibilityNode(accesskit::Node::new(Role::MenuItem)), Focusable)]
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
    focus: Res<InputFocus>,
    mut commands: Commands,
) {
    // Close any menu which doesn't contain the focus entity.
    for (menu, mut menu_focus) in q_menus.iter_mut() {
        match *menu_focus {
            MenuFocusState::Opening(_) | MenuFocusState::Open => {
                // TODO: Change this logic when we support submenus. Don't want to send multiple close
                // events. Perhaps what we can do is add `MenuLostFocus` to the whole stack.
                let contains_focus = match focus.get() {
                    Some(focus_ent) => {
                        focus_ent == menu
                            || q_parent.iter_ancestors(focus_ent).any(|ent| ent == menu)
                    }
                    None => false,
                };

                if !contains_focus {
                    *menu_focus = MenuFocusState::Closed;
                    commands.trigger(MenuEvent {
                        source: menu,
                        action: MenuAction::CloseAll,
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
            Has<MenuItemCheckbox>,
            Has<Checked>,
        ),
        With<MenuItem>,
    >,
    q_popup: Query<&MenuPopup>,
    tab_navigation: TabNavigation,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    if let Ok((disabled, checkbox, checked)) = q_item.get(ev.focused_entity) {
        if !disabled {
            let event = &ev.event().input;
            let entity = ev.event().focused_entity;
            if !event.repeat && event.state == ButtonState::Pressed {
                match event.key_code {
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
            }
        }
    } else if let Ok(menu) = q_popup.get(ev.focused_entity) {
        let event = &ev.event().input;
        if !event.repeat && event.state == ButtonState::Pressed {
            match event.key_code {
                // Close the popup
                KeyCode::Escape => {
                    ev.propagate(false);
                    // Close the stack
                    commands.trigger(MenuEvent {
                        source: ev.focused_entity,
                        action: MenuAction::CloseAll,
                    });
                    // Set the focus to the menu button.
                    commands.trigger(MenuEvent {
                        source: ev.focused_entity,
                        action: MenuAction::FocusRoot,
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
}

fn menu_item_on_pointer_click(
    mut ev: On<PointerClick>,
    mut q_state: Query<
        (
            Has<Pressed>,
            Has<InteractionDisabled>,
            Has<MenuItemCheckbox>,
            Has<Checked>,
        ),
        With<MenuItem>,
    >,
    mut commands: Commands,
) {
    if ev.button != PointerButton::Primary {
        return;
    }
    if let Ok((pressed, disabled, checkbox, checked)) = q_state.get_mut(ev.entity) {
        ev.propagate(false);
        if pressed && !disabled {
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
        app.add_systems(
            PostUpdate,
            (
                menu_acquire_focus.in_set(MenuFocusSystem),
                menu_on_lose_focus,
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
        .add_observer(menubutton_on_activate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::{bundle::Bundle, resource::Resource};
    use bevy_input::{keyboard::Key, InputPlugin};
    use bevy_input_focus::{tab_navigation::TabIndex, InputDispatchPlugin, InputFocusPlugin};
    use bevy_math::Vec2;
    use bevy_picking::{
        backend::HitData,
        events::Pointer,
        pointer::{Location, PointerId},
    };
    use bevy_window::{PrimaryWindow, Window, WindowRef};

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

    fn press_enter(app: &mut App, window: Entity) {
        app.world_mut().write_message(KeyboardInput {
            key_code: KeyCode::Enter,
            logical_key: Key::Enter,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window,
        });
        app.update();
    }

    fn click(app: &mut App, target: Entity, window: Entity) {
        let pointer = Pointer::new(
            PointerId::Mouse,
            Location {
                target: bevy_camera::NormalizedRenderTarget::Window(
                    WindowRef::Entity(window).normalize(Some(window)).unwrap(),
                ),
                position: Vec2::ZERO,
            },
        );
        let hit = HitData::new(window, 0.0, None, None);
        app.world_mut().trigger(PointerPress {
            entity: target,
            pointer: pointer.clone(),
            button: PointerButton::Primary,
            hit: hit.clone(),
            count: 1,
        });
        app.world_mut().flush();
        app.world_mut().trigger(PointerClick {
            entity: target,
            pointer,
            button: PointerButton::Primary,
            hit,
            duration: core::time::Duration::from_millis(10),
            count: 1,
        });
        app.update();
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

        press_enter(&mut app, window);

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

        press_enter(&mut app, window);
        click(&mut app, item, window);

        let events = app.world().resource::<ItemEvents>();
        assert!(events.value_changes.is_empty());
        assert_eq!(events.activations, 0);
        assert_eq!(app.world().resource::<CloseAllCount>().0, 0);
    }
}
