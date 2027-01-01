#![cfg_attr(docsrs, feature(doc_cfg))]
#![forbid(unsafe_code)]
#![doc(
    html_logo_url = "https://bevy.org/assets/icon.png",
    html_favicon_url = "https://bevy.org/assets/icon.png"
)]
#![no_std]

//! A UI-centric focus system for Bevy.
//!
//! This crate provides a system for managing input focus in Bevy applications, including:
//! * [`Focusable`], a component marking entities that may receive input focus.
//! * [`InputFocus`], a resource for tracking which entity has input focus.
//! * Methods for getting and setting input focus via [`InputFocus`] and [`IsFocusedHelper`].
//! * Events for when entities gain or lose focus: [`FocusGained`] and [`FocusLost`].
//! * A generic [`FocusedInput`] event to send input events which bubble up from the focused entity.
//! * Various navigation frameworks for moving input focus between entities based on user input, such as [`tab_navigation`] and [`directional_navigation`].
#![cfg_attr(
    feature = "bevy_picking",
    doc = "* [`pointer_focus`], which focuses (or blurs) entities in response to pointer clicks, independently of any navigation framework (requires the `bevy_picking` feature)."
)]
//!
//! This crate does *not* provide any integration with UI widgets: this is the responsibility of the widget crate,
//! which should depend on [`bevy_input_focus`](crate).

#[cfg(feature = "std")]
extern crate std;

extern crate alloc;

pub mod directional_navigation;
pub mod navigator;
#[cfg(feature = "bevy_picking")]
pub mod pointer_focus;
pub mod tab_navigation;

// These modules are too small / specific to be exported by the crate,
// but it's nice to have them separate for code organization.
mod autofocus;
pub use autofocus::*;

mod focus_check;
pub use focus_check::*;

mod gained_and_lost;
pub use gained_and_lost::*;

use alloc::vec;
use alloc::vec::Vec;
#[cfg(any(feature = "keyboard", feature = "gamepad", feature = "mouse"))]
use bevy_app::PreUpdate;
use bevy_app::{App, Plugin, PostStartup, PostUpdate};
use bevy_ecs::{
    entity::Entities, prelude::*, query::QueryData, system::SystemParam, traversal::Traversal,
};
#[cfg(feature = "gamepad")]
use bevy_input::gamepad::GamepadButtonChangedEvent;
#[cfg(feature = "keyboard")]
use bevy_input::keyboard::KeyboardInput;
#[cfg(feature = "mouse")]
use bevy_input::mouse::MouseWheel;
use bevy_window::{PrimaryWindow, Window};
use core::fmt::Debug;

#[cfg(feature = "bevy_reflect")]
use bevy_reflect::{prelude::*, Reflect};

/// Marks an entity as able to receive input focus.
///
/// See [`FocusCheck::can_focus`].
#[derive(Component, Default, Debug, Clone, Copy)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Component, Default, Debug, Clone)
)]
pub struct Focusable;

/// Resource representing which entity has input focus, if any. Input events (other than pointer-like inputs) will be
/// dispatched to the current focus entity, or to the primary window if no entity has focus.
///
/// Changing the input focus is as easy as modifying this resource.
///
/// To detect when an entity gains or loses focus, listen for the [`FocusGained`] and [`FocusLost`] events.
///
/// # Examples
///
/// From within a system:
///
/// ```rust
/// use bevy_ecs::prelude::*;
/// use bevy_input_focus::{FocusCause, InputFocus};
///
/// fn clear_focus(mut input_focus: ResMut<InputFocus>) {
///   input_focus.clear();
/// }
/// ```
///
/// With exclusive (or deferred) world access:
///
/// ```rust
/// use bevy_ecs::prelude::*;
/// use bevy_input_focus::{FocusCause, InputFocus};
///
/// fn set_focus_from_world(world: &mut World) {
///     let entity = world.spawn_empty().id();
///
///     // Fetch the resource from the world
///     let mut input_focus = world.resource_mut::<InputFocus>();
///     // Then mutate it!
///     input_focus.set(entity, FocusCause::Navigated);
///
///     // Or you can just insert a fresh copy of the resource
///     // which will overwrite the existing one.
///     world.insert_resource(InputFocus::from_entity(entity));
/// }
/// ```
#[derive(Clone, Debug, Default, Resource, PartialEq)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, Default, Resource, Clone)
)]
pub struct InputFocus {
    /// The entity that currently has input focus, if any.
    current_focus: Option<Entity>,
    /// The set of input focus changes that have been recorded since the last time [`FocusGained`] and [`FocusLost`] events were sent.
    ///
    /// These are stored in a first-in-first-out manner, so the most recent change is at the end of the vector.
    recorded_changes: Vec<Option<(Entity, FocusCause)>>,
    /// The entity that had input focus at the time of the last sent [`FocusGained`] or [`FocusLost`] event, if any.
    ///
    /// This is used to determine which events to send when processing recorded focus changes.
    original_focus: Option<Entity>,
}

impl InputFocus {
    /// Create a new [`InputFocus`] resource with the given entity.
    ///
    /// This is mostly useful for tests.
    ///
    /// WARNING: this will clear any buffered focus changes,
    /// so it may cause missed [`FocusGained`] and [`FocusLost`] events.
    ///
    /// Prefer the [`set`](InputFocus::set) method for normal use, which will preserve buffered changes.
    pub fn from_entity(entity: Entity) -> Self {
        Self {
            current_focus: Some(entity),
            recorded_changes: vec![Some((entity, FocusCause::Navigated))],
            original_focus: None,
        }
    }

    /// Set the entity with input focus.
    ///
    /// When spawning entities, you may want to use the [`AutoFocus`] component instead,
    /// which will automatically set focus to the entity when it is spawned.
    ///
    /// This is particularly useful when working with bsn! scenes, where spawning may be delayed.
    pub fn set(&mut self, entity: Entity, cause: FocusCause) {
        self.current_focus = Some(entity);
        self.recorded_changes.push(Some((entity, cause)));
    }

    /// Returns the entity with input focus, if any.
    pub const fn get(&self) -> Option<Entity> {
        self.current_focus
    }

    /// Clears input focus.
    pub fn clear(&mut self) {
        self.current_focus = None;
        self.recorded_changes.push(None);
    }
}

/// Resource representing whether the input focus indicator should be visible on UI elements.
///
/// Note that this resource is not used by [`bevy_input_focus`](crate) itself, but is provided for
/// convenience to UI widgets or frameworks that want to display a focus indicator.
/// [`InputFocus`] may still be `Some` even if the focus indicator is not visible.
///
/// The value of this resource should be set by your focus navigation solution.
/// For a desktop/web style of user interface this would be set to true when the user presses the tab key,
/// and set to false when the user clicks on a different element.
/// By contrast, a console-style UI intended to be navigated with a gamepad may always have the focus indicator visible.
///
/// To easily access information about whether focus indicators should be shown for a given entity, use the [`IsFocused`] trait.
///
/// By default, this resource is set to `false`.
#[derive(Clone, Debug, Resource, Default)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, Resource, Clone)
)]
pub struct InputFocusVisible(pub bool);

/// A bubble-able user input event that starts at the currently focused entity.
///
/// This event is normally dispatched to the current input focus entity, if any.
/// If no entity has input focus, then the event is dispatched to the window that
/// received it, or to the primary window if the input does not record one.
///
/// To set up your own bubbling input event, add the [`dispatch_focused_input::<MyEvent>`](dispatch_focused_input) system to your app,
/// in the [`InputFocusSystems::Dispatch`] system set during [`PreUpdate`].
#[derive(EntityEvent, Clone, Debug, Component)]
#[entity_event(propagate = WindowTraversal, auto_propagate)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Event, Component, Clone)
)]
pub struct FocusedInput<M: Message + Clone> {
    /// The entity that has received focused input.
    #[event_target]
    pub focused_entity: Entity,
    /// The underlying input message.
    pub input: M,
    /// The window that received the input, or the primary window if the input
    /// does not record one.
    window: Entity,
}

impl<M: Message + Clone> FocusedInput<M> {
    /// Create a new focused input event.
    pub fn new(focused_entity: Entity, input: M, window: Entity) -> Self {
        Self {
            focused_entity,
            input,
            window,
        }
    }
}

/// An event which is used to set input focus. Trigger this on an entity, and it will bubble
/// until it finds a focusable entity, and then set focus to it.
#[derive(EntityEvent, Debug, Clone)]
#[entity_event(propagate = WindowTraversal, auto_propagate)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Event, Clone, Debug)
)]
pub struct AcquireFocus {
    /// The entity that has acquired focus.
    #[event_target]
    pub focused_entity: Entity,
    /// The primary window entity.
    pub window: Entity,
}

#[derive(QueryData)]
/// These are for accessing components defined on the targeted entity
pub struct WindowTraversal {
    child_of: Option<&'static ChildOf>,
    window: Option<&'static Window>,
}

impl<M: Message + Clone> Traversal<FocusedInput<M>> for WindowTraversal {
    fn traverse(item: Self::Item<'_, '_>, event: &FocusedInput<M>) -> Option<Entity> {
        let WindowTraversalItem { child_of, window } = item;

        // Send event to parent, if it has one.
        if let Some(child_of) = child_of {
            return Some(child_of.parent());
        };

        // Otherwise, send it to the window entity (unless this is a window entity).
        if window.is_none() {
            return Some(event.window);
        }

        None
    }
}

impl Traversal<AcquireFocus> for WindowTraversal {
    fn traverse(item: Self::Item<'_, '_>, event: &AcquireFocus) -> Option<Entity> {
        let WindowTraversalItem { child_of, window } = item;

        // Send event to parent, if it has one.
        if let Some(child_of) = child_of {
            return Some(child_of.parent());
        };

        // Otherwise, send it to the window entity (unless this is a window entity).
        if window.is_none() {
            return Some(event.window);
        }

        None
    }
}

/// Observer which clears input focus when an [`AcquireFocus`] request bubbles all the way up
/// to a [`Window`] without finding a focusable target.
///
/// This makes "click outside to unfocus" work even when no navigation framework is installed: an
/// [`AcquireFocus`] triggered on a non-focusable entity bubbles via [`WindowTraversal`] until it
/// reaches the window, where this observer clears focus.
///
/// Clearing focus relies on the request actually *reaching* the window via [`WindowTraversal`].
/// That traversal walks up [`ChildOf`] relationships, and — as a fallback — routes to
/// [`AcquireFocus::window`] once it runs off the end of the ancestor chain. Because of this
/// window fallback, the request target does *not* need to be a descendant of the window entity:
/// any non-window entity eventually reaches the window, where focus is cleared.
///
/// The `focus.get()` guard avoids spurious mutations so change detection only fires on real changes.
/// Verify against the `acquire_focus_*` tests before altering any of this.
pub fn on_window_acquire_focus_clear(
    mut acquire_focus: On<AcquireFocus>,
    windows: Query<(), With<Window>>,
    mut focus: ResMut<InputFocus>,
) {
    if windows.contains(acquire_focus.focused_entity) {
        // Stop and clear focus
        acquire_focus.propagate(false);
        // Don't mutate unless we need to, for change detection
        if focus.get().is_some() {
            focus.clear();
        }
    }
}

/// Observer which focuses the first target of an [`AcquireFocus`] request that passes [`FocusCheck`].
pub fn acquire_focus(
    mut acquire_focus: On<AcquireFocus>,
    focus_check: FocusCheck,
    windows: Query<(), With<Window>>,
    mut focus: ResMut<InputFocus>,
) {
    if focus_check.can_focus(acquire_focus.focused_entity)
        && !windows.contains(acquire_focus.focused_entity)
    {
        acquire_focus.propagate(false);
        if focus.get() != Some(acquire_focus.focused_entity) {
            focus.set(acquire_focus.focused_entity, FocusCause::Navigated);
        }
    }
}

/// Plugin which sets up the core input focus system.
///
/// This includes the[`InputFocus`] and [`InputFocusVisible`] resources,
/// [`set_initial_focus`] system to initialize the focus to the primary window, if any, at startup,
/// and [`process_recorded_focus_changes`] to send [`FocusGained`] and [`FocusLost`] events when the focused entity changes.
#[derive(Default)]
pub struct InputFocusPlugin;

impl Plugin for InputFocusPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PostStartup, set_initial_focus)
            .init_resource::<InputFocus>()
            .init_resource::<InputFocusVisible>()
            .add_observer(acquire_focus)
            .add_observer(on_window_acquire_focus_clear)
            .add_systems(
                PostUpdate,
                process_recorded_focus_changes.in_set(InputFocusSystems::FocusChangeEvents),
            );
    }
}

/// Plugin which sets up systems for dispatching bubbling keyboard and gamepad button events to the focused entity.
///
/// To add bubbling to your own input events, add the [`dispatch_focused_input::<MyEvent>`](dispatch_focused_input) system to your app,
/// as described in the docs for [`FocusedInput`].
#[derive(Default)]
pub struct InputDispatchPlugin;

impl Plugin for InputDispatchPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(not(any(feature = "keyboard", feature = "gamepad", feature = "mouse")))]
        let _ = app;
        #[cfg(any(feature = "keyboard", feature = "gamepad", feature = "mouse"))]
        app.add_systems(
            PreUpdate,
            (
                #[cfg(feature = "keyboard")]
                dispatch_windowed_focused_input::<KeyboardInput>,
                #[cfg(feature = "gamepad")]
                dispatch_focused_input::<GamepadButtonChangedEvent>,
                #[cfg(feature = "mouse")]
                dispatch_windowed_focused_input::<MouseWheel>,
            )
                .chain()
                .in_set(InputFocusSystems::Dispatch)
                .after(bevy_input::InputSystems),
        );
    }
}

/// System sets for [`bevy_input_focus`](crate).
///
/// These systems run in the [`PreUpdate`] schedule.
#[derive(SystemSet, Debug, PartialEq, Eq, Hash, Clone)]
pub enum InputFocusSystems {
    /// System which dispatches bubbled input events to the focused entity, or to the primary window.
    ///
    /// Occurs in the [`PreUpdate`] schedule, after [`InputSystems`](bevy_input::InputSystems).
    Dispatch,
    /// System which processes recorded focus changes and sends the appropriate [`FocusGained`] and [`FocusLost`] events.
    ///
    /// Occurs in the [`PostUpdate`] schedule.
    FocusChangeEvents,
}

/// If no entity is focused, sets the focus to the primary window, if any.
pub fn set_initial_focus(
    mut input_focus: ResMut<InputFocus>,
    window: Single<Entity, With<PrimaryWindow>>,
) {
    if input_focus.get().is_none() {
        input_focus.set(*window, FocusCause::Navigated);
    }
}

/// System which dispatches bubbled input events to the focused entity, or to the primary window
/// if no entity has focus.
///
/// If the currently focused entity no longer exists (has been despawned), this system will
/// automatically clear the focus and dispatch events to the primary window instead.
pub fn dispatch_focused_input<M: Message + Clone>(
    mut input_reader: MessageReader<M>,
    mut focus: ResMut<InputFocus>,
    windows: Query<Entity, With<PrimaryWindow>>,
    entities: &Entities,
    mut commands: Commands,
) {
    if let Ok(window) = windows.single() {
        // If an element has input focus, then dispatch the input event to that element.
        if let Some(focused_entity) = focus.get() {
            // Check if the focused entity is still alive
            if entities.contains(focused_entity) {
                for ev in input_reader.read() {
                    commands.trigger(FocusedInput {
                        focused_entity,
                        input: ev.clone(),
                        window,
                    });
                }
            } else {
                // If the focused entity no longer exists, clear focus and dispatch to window
                focus.clear();
                for ev in input_reader.read() {
                    commands.trigger(FocusedInput {
                        focused_entity: window,
                        input: ev.clone(),
                        window,
                    });
                }
            }
        } else {
            // If no element has input focus, then dispatch the input event to the primary window.
            // There should be only one primary window.
            for ev in input_reader.read() {
                commands.trigger(FocusedInput {
                    focused_entity: window,
                    input: ev.clone(),
                    window,
                });
            }
        }
    }
}

/// An input message that records the window which received it.
///
/// Such messages are dispatched by [`dispatch_windowed_focused_input`], which
/// does not need a [`PrimaryWindow`].
pub trait WindowedInput: Message + Clone {
    /// The window that received this input.
    fn window(&self) -> Entity;
}

#[cfg(feature = "keyboard")]
impl WindowedInput for KeyboardInput {
    fn window(&self) -> Entity {
        self.window
    }
}

#[cfg(feature = "mouse")]
impl WindowedInput for MouseWheel {
    fn window(&self) -> Entity {
        self.window
    }
}

/// System which dispatches bubbled input events to the focused entity, or to the
/// window that received them if no entity has focus.
///
/// Unlike [`dispatch_focused_input`], this works without a [`PrimaryWindow`],
/// and with several windows: each event bubbles up to the window that received it.
///
/// If the currently focused entity no longer exists (has been despawned), this
/// system will automatically clear the focus and dispatch events to the window
/// that received them instead.
pub fn dispatch_windowed_focused_input<M: WindowedInput>(
    mut input_reader: MessageReader<M>,
    mut focus: ResMut<InputFocus>,
    entities: &Entities,
    mut commands: Commands,
) {
    for ev in input_reader.read() {
        let window = ev.window();
        let focused_entity = match focus.get() {
            // If an element has input focus, and it still exists, use it.
            Some(focused_entity) if entities.contains(focused_entity) => focused_entity,
            // If the focused entity no longer exists, clear the focus and
            // dispatch to the window.
            Some(_) => {
                focus.clear();
                window
            }
            // If no element has input focus, dispatch to the window.
            None => window,
        };
        commands.trigger(FocusedInput {
            focused_entity,
            input: ev.clone(),
            window,
        });
    }
}

/// Trait which defines methods to check if an entity currently has focus.
///
/// This is implemented for [`World`] and [`IsFocusedHelper`].
/// [`DeferredWorld`](bevy_ecs::world::DeferredWorld) indirectly implements it through [`Deref`].
///
/// For use within systems, use [`IsFocusedHelper`].
///
/// Modify the [`InputFocus`] resource to change the focused entity.
///
/// [`Deref`]: std::ops::Deref
pub trait IsFocused {
    /// Returns true if the given entity has input focus.
    fn is_focused(&self, entity: Entity) -> bool;

    /// Returns true if the given entity or any of its descendants has input focus.
    ///
    /// Note that for unusual layouts, the focus may not be within the entity's visual bounds.
    fn is_focus_within(&self, entity: Entity) -> bool;

    /// Returns true if the given entity has input focus and the focus indicator should be visible.
    fn is_focus_visible(&self, entity: Entity) -> bool;

    /// Returns true if the given entity, or any descendant, has input focus and the focus
    /// indicator should be visible.
    fn is_focus_within_visible(&self, entity: Entity) -> bool;
}

/// A system param that helps get information about the current focused entity.
///
/// When working with the entire [`World`], consider using the [`IsFocused`] instead.
#[derive(SystemParam)]
pub struct IsFocusedHelper<'w, 's> {
    parent_query: Query<'w, 's, &'static ChildOf>,
    input_focus: Option<Res<'w, InputFocus>>,
    input_focus_visible: Option<Res<'w, InputFocusVisible>>,
}

impl IsFocused for IsFocusedHelper<'_, '_> {
    fn is_focused(&self, entity: Entity) -> bool {
        self.input_focus
            .as_deref()
            .and_then(InputFocus::get)
            .is_some_and(|e| e == entity)
    }

    fn is_focus_within(&self, entity: Entity) -> bool {
        let Some(focus) = self.input_focus.as_deref().and_then(InputFocus::get) else {
            return false;
        };
        if focus == entity {
            return true;
        }
        self.parent_query.iter_ancestors(focus).any(|e| e == entity)
    }

    fn is_focus_visible(&self, entity: Entity) -> bool {
        self.input_focus_visible.as_deref().is_some_and(|vis| vis.0) && self.is_focused(entity)
    }

    fn is_focus_within_visible(&self, entity: Entity) -> bool {
        self.input_focus_visible.as_deref().is_some_and(|vis| vis.0) && self.is_focus_within(entity)
    }
}

impl IsFocused for World {
    fn is_focused(&self, entity: Entity) -> bool {
        self.get_resource::<InputFocus>()
            .and_then(InputFocus::get)
            .is_some_and(|f| f == entity)
    }

    fn is_focus_within(&self, entity: Entity) -> bool {
        let Some(focus) = self.get_resource::<InputFocus>().and_then(InputFocus::get) else {
            return false;
        };
        let mut e = focus;
        loop {
            if e == entity {
                return true;
            }
            if let Some(parent) = self.entity(e).get::<ChildOf>().map(ChildOf::parent) {
                e = parent;
            } else {
                return false;
            }
        }
    }

    fn is_focus_visible(&self, entity: Entity) -> bool {
        self.get_resource::<InputFocusVisible>()
            .is_some_and(|vis| vis.0)
            && self.is_focused(entity)
    }

    fn is_focus_within_visible(&self, entity: Entity) -> bool {
        self.get_resource::<InputFocusVisible>()
            .is_some_and(|vis| vis.0)
            && self.is_focus_within(entity)
    }
}

#[cfg(test)]
mod tests {
    use core::time::Duration;

    use super::*;

    use alloc::string::String;
    use bevy_app::Startup;
    use bevy_camera::visibility::InheritedVisibility;
    use bevy_ecs::{observer::On, system::RunSystemOnce, world::DeferredWorld};
    use bevy_input::{
        keyboard::{Key, KeyCode},
        ButtonState, InputPlugin,
    };

    #[derive(Component, Default)]
    struct GatherKeyboardEvents(String);

    fn gather_keyboard_events(
        event: On<FocusedInput<KeyboardInput>>,
        mut query: Query<&mut GatherKeyboardEvents>,
    ) {
        if let Ok(mut gather) = query.get_mut(event.focused_entity)
            && let Key::Character(c) = &event.input.logical_key
        {
            gather.0.push_str(c.as_str());
        }
    }

    fn key_a_message(window: Entity) -> KeyboardInput {
        KeyboardInput {
            key_code: KeyCode::KeyA,
            logical_key: Key::Character("A".into()),
            state: ButtonState::Pressed,
            text: Some("A".into()),
            repeat: false,
            window,
            timestamp: Duration::default(),
        }
    }

    #[test]
    fn test_no_panics_if_resource_missing() {
        let mut app = App::new();
        // Note that we do not insert InputFocus here!

        let entity = app.world_mut().spawn_empty().id();

        assert!(!app.world().is_focused(entity));

        app.world_mut()
            .run_system_once(move |helper: IsFocusedHelper| {
                assert!(!helper.is_focused(entity));
                assert!(!helper.is_focus_within(entity));
                assert!(!helper.is_focus_visible(entity));
                assert!(!helper.is_focus_within_visible(entity));
            })
            .unwrap();

        app.world_mut()
            .run_system_once(move |world: DeferredWorld| {
                assert!(!world.is_focused(entity));
                assert!(!world.is_focus_within(entity));
                assert!(!world.is_focus_visible(entity));
                assert!(!world.is_focus_within_visible(entity));
            })
            .unwrap();
    }

    #[test]
    fn initial_focus_unset_if_no_primary_window() {
        let mut app = App::new();
        app.add_plugins((InputPlugin, InputFocusPlugin));

        app.update();

        assert_eq!(app.world().resource::<InputFocus>().get(), None);
    }

    #[test]
    fn initial_focus_set_to_primary_window() {
        let mut app = App::new();
        app.add_plugins((InputPlugin, InputFocusPlugin));

        let entity_window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        app.update();

        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(entity_window)
        );
    }

    #[test]
    fn initial_focus_not_overridden() {
        let mut app = App::new();
        app.add_plugins((InputPlugin, InputFocusPlugin));

        app.world_mut().spawn((Window::default(), PrimaryWindow));

        app.add_systems(Startup, |mut commands: Commands| {
            commands.spawn(AutoFocus);
        });

        app.update();

        let autofocus_entity = app
            .world_mut()
            .query_filtered::<Entity, With<AutoFocus>>()
            .single(app.world())
            .unwrap();

        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(autofocus_entity)
        );
    }

    #[test]
    fn test_keyboard_events() {
        fn get_gathered(app: &App, entity: Entity) -> &str {
            app.world()
                .entity(entity)
                .get::<GatherKeyboardEvents>()
                .unwrap()
                .0
                .as_str()
        }

        let mut app = App::new();

        app.add_plugins((InputPlugin, InputFocusPlugin, InputDispatchPlugin))
            .add_observer(gather_keyboard_events);

        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();

        // Run the world for a single frame to set up the initial focus
        app.update();

        let entity_a = app
            .world_mut()
            .spawn((GatherKeyboardEvents::default(), AutoFocus))
            .id();

        let child_of_b = app
            .world_mut()
            .spawn((GatherKeyboardEvents::default(),))
            .id();

        let entity_b = app
            .world_mut()
            .spawn((GatherKeyboardEvents::default(),))
            .add_child(child_of_b)
            .id();

        assert!(app.world().is_focused(entity_a));
        assert!(!app.world().is_focused(entity_b));
        assert!(!app.world().is_focused(child_of_b));
        assert!(!app.world().is_focus_visible(entity_a));
        assert!(!app.world().is_focus_visible(entity_b));
        assert!(!app.world().is_focus_visible(child_of_b));

        // entity_a should receive this event
        app.world_mut().write_message(key_a_message(window));
        app.update();

        assert_eq!(get_gathered(&app, entity_a), "A");
        assert_eq!(get_gathered(&app, entity_b), "");
        assert_eq!(get_gathered(&app, child_of_b), "");

        app.world_mut().insert_resource(InputFocus::default());

        assert!(!app.world().is_focused(entity_a));
        assert!(!app.world().is_focus_visible(entity_a));

        // This event should be lost
        app.world_mut().write_message(key_a_message(window));
        app.update();

        assert_eq!(get_gathered(&app, entity_a), "A");
        assert_eq!(get_gathered(&app, entity_b), "");
        assert_eq!(get_gathered(&app, child_of_b), "");

        app.world_mut()
            .insert_resource(InputFocus::from_entity(entity_b));
        assert!(app.world().is_focused(entity_b));
        assert!(!app.world().is_focused(child_of_b));

        app.world_mut()
            .run_system_once(move |mut input_focus: ResMut<InputFocus>| {
                input_focus.set(child_of_b, FocusCause::Navigated);
            })
            .unwrap();
        assert!(app.world().is_focus_within(entity_b));

        // These events should be received by entity_b and child_of_b
        app.world_mut()
            .write_message_batch(core::iter::repeat_n(key_a_message(window), 4));
        app.update();

        assert_eq!(get_gathered(&app, entity_a), "A");
        assert_eq!(get_gathered(&app, entity_b), "AAAA");
        assert_eq!(get_gathered(&app, child_of_b), "AAAA");

        app.world_mut().resource_mut::<InputFocusVisible>().0 = true;

        app.world_mut()
            .run_system_once(move |helper: IsFocusedHelper| {
                assert!(!helper.is_focused(entity_a));
                assert!(!helper.is_focus_within(entity_a));
                assert!(!helper.is_focus_visible(entity_a));
                assert!(!helper.is_focus_within_visible(entity_a));

                assert!(!helper.is_focused(entity_b));
                assert!(helper.is_focus_within(entity_b));
                assert!(!helper.is_focus_visible(entity_b));
                assert!(helper.is_focus_within_visible(entity_b));

                assert!(helper.is_focused(child_of_b));
                assert!(helper.is_focus_within(child_of_b));
                assert!(helper.is_focus_visible(child_of_b));
                assert!(helper.is_focus_within_visible(child_of_b));
            })
            .unwrap();

        app.world_mut()
            .run_system_once(move |world: DeferredWorld| {
                assert!(!world.is_focused(entity_a));
                assert!(!world.is_focus_within(entity_a));
                assert!(!world.is_focus_visible(entity_a));
                assert!(!world.is_focus_within_visible(entity_a));

                assert!(!world.is_focused(entity_b));
                assert!(world.is_focus_within(entity_b));
                assert!(!world.is_focus_visible(entity_b));
                assert!(world.is_focus_within_visible(entity_b));

                assert!(world.is_focused(child_of_b));
                assert!(world.is_focus_within(child_of_b));
                assert!(world.is_focus_visible(child_of_b));
                assert!(world.is_focus_within_visible(child_of_b));
            })
            .unwrap();
    }

    #[test]
    fn dispatch_clears_focus_when_focused_entity_despawned() {
        let mut app = App::new();
        app.add_plugins((InputPlugin, InputFocusPlugin, InputDispatchPlugin));

        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        app.update();

        let entity = app.world_mut().spawn_empty().id();
        app.world_mut()
            .insert_resource(InputFocus::from_entity(entity));
        app.world_mut().entity_mut(entity).despawn();

        assert_eq!(app.world().resource::<InputFocus>().get(), Some(entity));

        // Send input event - this should clear focus instead of panicking
        app.world_mut().write_message(key_a_message(window));
        app.update();

        assert_eq!(app.world().resource::<InputFocus>().get(), None);
    }

    #[test]
    fn dispatch_keyboard_input_without_primary_window() {
        let mut app = App::new();
        app.add_plugins((InputPlugin, InputFocusPlugin, InputDispatchPlugin));

        let window = app.world_mut().spawn(Window::default()).id();
        let entity = app.world_mut().spawn(ChildOf(window)).id();
        app.world_mut()
            .insert_resource(InputFocus::from_entity(entity));

        #[derive(Resource, Default)]
        struct Received(Vec<Entity>);
        app.init_resource::<Received>();
        app.add_observer(
            |input: On<FocusedInput<KeyboardInput>>, mut received: ResMut<Received>| {
                received.0.push(input.event_target());
            },
        );

        app.world_mut().write_message(key_a_message(window));
        app.update();

        // The event reaches the focused entity, then bubbles up to its window.
        assert_eq!(app.world().resource::<Received>().0, vec![entity, window]);
    }

    #[test]
    fn dispatch_keyboard_input_without_primary_window_or_focus() {
        let mut app = App::new();
        app.add_plugins((InputPlugin, InputFocusPlugin, InputDispatchPlugin));

        let window = app.world_mut().spawn(Window::default()).id();
        app.world_mut().spawn(ChildOf(window));
        assert_eq!(app.world().resource::<InputFocus>().get(), None);

        #[derive(Resource, Default)]
        struct Received(Vec<Entity>);
        app.init_resource::<Received>();
        app.add_observer(
            |input: On<FocusedInput<KeyboardInput>>, mut received: ResMut<Received>| {
                received.0.push(input.event_target());
            },
        );

        app.world_mut().write_message(key_a_message(window));
        app.update();

        // With nothing focused, the event goes only to the window that received it.
        assert_eq!(app.world().resource::<Received>().0, vec![window]);
    }

    /// Sets up an app with a primary window and the input-focus plugins, with initial focus resolved.
    fn acquire_focus_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((InputPlugin, InputFocusPlugin));
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        // Resolve initial focus (focus goes to the primary window).
        app.update();
        (app, window)
    }

    #[test]
    fn acquire_focus_clears_focus_when_reaching_window() {
        let (mut app, window) = acquire_focus_app();

        // Start with some entity focused.
        let previously_focused = app.world_mut().spawn_empty().id();
        app.world_mut()
            .insert_resource(InputFocus::from_entity(previously_focused));

        // Click away onto a non-focusable child of the window: the request bubbles up through
        // `WindowTraversal` to the window, which clears focus. This is the behavior that
        // "click outside to unfocus" depends on, and it works without any navigation framework
        // (e.g. `tab_navigation`) installed.
        let non_focusable = app.world_mut().spawn(ChildOf(window)).id();
        app.world_mut().trigger(AcquireFocus {
            focused_entity: non_focusable,
            window,
        });
        app.update();

        assert_eq!(app.world().resource::<InputFocus>().get(), None);
    }

    #[test]
    fn acquire_focus_focuses_focusable_without_navigation_plugin() {
        let (mut app, window) = acquire_focus_app();
        let focusable = app.world_mut().spawn(Focusable).id();

        app.world_mut().trigger(AcquireFocus {
            focused_entity: focusable,
            window,
        });

        assert_eq!(app.world().resource::<InputFocus>().get(), Some(focusable));
    }

    #[test]
    fn acquire_focus_on_child_focuses_focusable_parent() {
        let (mut app, window) = acquire_focus_app();
        let parent = app.world_mut().spawn(Focusable).id();
        let child = app.world_mut().spawn(ChildOf(parent)).id();

        app.world_mut().trigger(AcquireFocus {
            focused_entity: child,
            window,
        });

        assert_eq!(app.world().resource::<InputFocus>().get(), Some(parent));
    }

    #[test]
    fn acquire_focus_passes_over_hidden_entity() {
        let (mut app, window) = acquire_focus_app();
        let parent = app.world_mut().spawn(Focusable).id();
        let hidden = app
            .world_mut()
            .spawn((Focusable, InheritedVisibility::HIDDEN, ChildOf(parent)))
            .id();

        app.world_mut().trigger(AcquireFocus {
            focused_entity: hidden,
            window,
        });

        assert_eq!(app.world().resource::<InputFocus>().get(), Some(parent));
    }
}
