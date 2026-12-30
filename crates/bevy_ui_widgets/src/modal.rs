use accesskit::Role;
use bevy_a11y::AccessibilityNode;
use bevy_app::{App, Plugin};
use bevy_ecs::{
    component::Component,
    event::EntityEvent,
    hierarchy::ChildOf,
    lifecycle::Add,
    observer::On,
    query::With,
    reflect::ReflectComponent,
    system::{Commands, Query, SystemState},
    world::World,
};
use bevy_input::keyboard::{KeyCode, KeyboardInput};
use bevy_input_focus::{
    tab_navigation::{NavAction, TabGroup, TabNavigation},
    FocusCause, FocusedInput, InputFocus, InputFocusVisible,
};
use bevy_log::warn;
use bevy_picking::events::{PointerClick, PointerPress};
use bevy_reflect::Reflect;
use bevy_time::DelayedCommandsExt;

use crate::{Dialog, RequestClose};

/// Component that defines a modal dialog box.
#[derive(Component, Debug, Reflect, Clone, Default)]
#[require(AccessibilityNode(accesskit::Node::new(Role::Dialog)))]
#[require(Dialog)]
#[reflect(Component)]
pub struct ModalDialog;

/// Component that defines the barrier element that covers the screen behind the dialog box.
#[derive(Component, Debug, Reflect, Clone, Default)]
#[reflect(Component)]
pub struct ModalDialogBarrier;

fn set_modal_dialog_tab_group_modal(
    add: On<Add<ModalDialog>>,
    mut q_tab_group: Query<&mut TabGroup>,
) {
    let entity = add.event_target();
    if let Ok(mut tab_group) = q_tab_group.get_mut(entity) {
        tab_group.modal = true;
    }
}

fn modal_dialog_barrier_on_pointer_press(
    mut ev: On<PointerPress>,
    q_barrier: Query<(), With<ModalDialogBarrier>>,
    q_dialog: Query<(), With<ModalDialog>>,
    mut commands: Commands,
) {
    if q_barrier.contains(ev.event_target()) {
        // Clicking outside the dialog closes it.
        ev.propagate(false);
        commands.trigger(RequestClose {
            source: ev.event_target(),
        });
    } else if q_dialog.contains(ev.event_target()) {
        // Clicking on the dialog body does NOT close it - stop propagation.
        ev.propagate(false);
    }
}

fn modal_dialog_barrier_on_pointer_click(
    mut ev: On<PointerClick>,
    q_barrier: Query<(), With<ModalDialogBarrier>>,
    q_dialog: Query<(), With<ModalDialog>>,
) {
    if q_barrier.contains(ev.event_target()) {
        // Clicking outside the dialog closes it.
        ev.propagate(false);
    } else if q_dialog.contains(ev.event_target()) {
        // Clicking on the dialog body does NOT close it - stop propagation.
        ev.propagate(false);
    }
}

// Escape is handled on the dialog rather than the barrier, because a dialog rendered on a
// separate layer may not be a descendant of its barrier.
fn modal_dialog_on_keypress(
    mut ev: On<FocusedInput<KeyboardInput>>,
    q_dialog: Query<(), With<ModalDialog>>,
    mut commands: Commands,
) {
    if q_dialog.contains(ev.event_target()) {
        let event = &ev.event().input;
        if !event.repeat && event.state.is_pressed() && event.key_code == KeyCode::Escape {
            ev.propagate(false);
            commands.trigger(RequestClose {
                source: ev.event_target(),
            });
        }
    }
}

fn modal_dialog_barrier_on_spawn(add: On<Add<ModalDialog>>, mut commands: Commands) {
    let dialog_entity = add.event_target();
    // Need to defer setting focus until children are finished spawning. Note that we don't know,
    // in this module, what API will be used to spawn the dialog, so we have to guess how long
    // this will be.
    commands
        .delayed()
        .secs(0.1)
        .queue(move |world: &mut World| {
            // Check to see if focus is already within dialog (because of autofocus). If it's
            // already set then leave it alone (don't overwrite); otherwise, set focus to the
            // last focusable descendant. Also, if in either case there's a valid focusable entity,
            // then make the focus visible.
            let input_focus = world.resource::<InputFocus>();
            let focus_already_in_modal = input_focus.get().is_some_and(|focused_entity| {
                let mut child_of = world.query::<&ChildOf>();
                child_of
                    .query(world)
                    .iter_ancestors(focused_entity)
                    .any(|e| e == dialog_entity)
            });

            if focus_already_in_modal {
                let mut focus_visible = world.resource_mut::<InputFocusVisible>();
                focus_visible.0 = true;
                return;
            }

            let mut system_state: SystemState<TabNavigation> = SystemState::new(world);
            let tab_navigation = system_state.get(world).unwrap();

            match tab_navigation.initialize(dialog_entity, NavAction::Last) {
                Ok(next) => {
                    let mut focus = world.resource_mut::<InputFocus>();
                    focus.set(next, FocusCause::Navigated);
                    let mut focus_visible = world.resource_mut::<InputFocusVisible>();
                    focus_visible.0 = true;
                }
                Err(e) => {
                    warn!(
                        "No focusable entities in modal dialog: {}, error: {:?}",
                        dialog_entity, e
                    );
                }
            }
        });
}

/// Plugin that adds the observers for the [`ModalDialog`] widget.
pub struct ModalDialogPlugin;

impl Plugin for ModalDialogPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(set_modal_dialog_tab_group_modal)
            .add_observer(modal_dialog_barrier_on_spawn)
            .add_observer(modal_dialog_barrier_on_pointer_press)
            .add_observer(modal_dialog_barrier_on_pointer_click)
            .add_observer(modal_dialog_on_keypress);
    }
}

#[cfg(test)]
mod tests {
    use bevy_input::timestamp::InputTimestamp;

    use super::*;
    use bevy_ecs::{entity::Entity, resource::Resource, system::ResMut};
    use bevy_input::{keyboard::Key, ButtonState, InputPlugin};
    use bevy_input_focus::{tab_navigation::TabIndex, InputDispatchPlugin, InputFocusPlugin};
    use bevy_time::TimePlugin;
    use bevy_window::{PrimaryWindow, Window};

    /// Original targets of every [`RequestClose`] seen by the test observer. Propagation retargets
    /// the event, so the original target is what identifies the dialog that sent it.
    #[derive(Resource, Default)]
    struct CloseRequests(Vec<Entity>);

    /// Builds a headless app with the focus plugins and the modal dialog observers.
    ///
    /// [`InputDispatchPlugin`] routes raw [`KeyboardInput`] messages to the focused entity as
    /// `FocusedInput<KeyboardInput>` events. [`TimePlugin`] is needed because spawning a
    /// [`ModalDialog`] queues a delayed command.
    fn modal_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((
            InputPlugin,
            InputFocusPlugin,
            InputDispatchPlugin,
            TimePlugin,
            ModalDialogPlugin,
        ));
        app.init_resource::<CloseRequests>();
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        app.update();
        (app, window)
    }

    fn send_escape(app: &mut App, window: Entity, state: ButtonState) {
        app.world_mut().write_message(KeyboardInput {
            key_code: KeyCode::Escape,
            logical_key: Key::Escape,
            state,
            text: None,
            repeat: false,
            window,
            timestamp: InputTimestamp::default(),
        });
        app.update();
    }

    fn record_close(close: On<RequestClose>, mut requests: ResMut<CloseRequests>) {
        requests.0.push(close.original_event_target());
    }

    /// A dialog that is not a descendant of its barrier (e.g. one rendered on a separate layer)
    /// still requests to close when Escape is pressed with focus inside it.
    #[test]
    fn escape_requests_close_for_dialog_outside_barrier() {
        let (mut app, window) = modal_app();
        app.world_mut().spawn((ModalDialogBarrier, ChildOf(window)));
        let dialog = app
            .world_mut()
            .spawn((ModalDialog, ChildOf(window)))
            .observe(record_close)
            .id();
        let button = app.world_mut().spawn((TabIndex(0), ChildOf(dialog))).id();
        app.update();

        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(button, FocusCause::Navigated);
        send_escape(&mut app, window, ButtonState::Pressed);

        assert_eq!(
            app.world().resource::<CloseRequests>().0,
            vec![dialog],
            "Escape should request to close the dialog"
        );
    }

    /// When the dialog is a child of the barrier, the close request starts at the dialog and
    /// propagates up to the barrier, so owners observing the barrier are still notified.
    #[test]
    fn escape_close_request_propagates_to_barrier() {
        let (mut app, window) = modal_app();
        let barrier = app
            .world_mut()
            .spawn((ModalDialogBarrier, ChildOf(window)))
            .observe(record_close)
            .id();
        let dialog = app.world_mut().spawn((ModalDialog, ChildOf(barrier))).id();
        let button = app.world_mut().spawn((TabIndex(0), ChildOf(dialog))).id();
        app.update();

        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(button, FocusCause::Navigated);
        send_escape(&mut app, window, ButtonState::Pressed);

        assert_eq!(
            app.world().resource::<CloseRequests>().0,
            vec![dialog],
            "the barrier should receive exactly one close request from the dialog"
        );
    }

    /// Releasing Escape does not send a second close request, e.g. while a dialog is still open
    /// because its owner asks for confirmation first.
    #[test]
    fn escape_release_does_not_request_close() {
        let (mut app, window) = modal_app();
        let dialog = app
            .world_mut()
            .spawn((ModalDialog, ChildOf(window)))
            .observe(record_close)
            .id();
        let button = app.world_mut().spawn((TabIndex(0), ChildOf(dialog))).id();
        app.update();

        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(button, FocusCause::Navigated);
        send_escape(&mut app, window, ButtonState::Pressed);
        send_escape(&mut app, window, ButtonState::Released);

        assert_eq!(
            app.world().resource::<CloseRequests>().0,
            vec![dialog],
            "only the key press should request to close the dialog"
        );
    }
}
