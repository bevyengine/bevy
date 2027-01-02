use core::{hash::Hash, mem};

use bevy_app::{App, PreUpdate};
use bevy_ecs::{
    change_detection::{DetectChanges, DetectChangesMut, Tick},
    hierarchy::ChildOf,
    query::With,
    resource::Resource,
    schedule::{IntoScheduleConfigs, SystemSet},
    system::{In, IntoSystem, Query, Res, ResMut},
};
use bevy_input::{
    keyboard::{Key, KeyCode},
    ButtonInput, InputSystems,
};
use bevy_input_focus::{InputFocus, InputFocusSystems};
use bevy_picking::PickingSystems;
use bevy_text::EditableText;

use crate::{
    entity_tree::InspectorUi, inspector_shown, time_controls::time_control_keys, InspectorMode,
    InspectorSource, InspectorSources,
};

/// Whether the inspector captures the keyboard this frame, and whether it then hides key state
/// from the app.
#[derive(Resource, Debug, Clone)]
pub struct InspectorKeyboard {
    /// Hides [`ButtonInput<KeyCode>`] and [`ButtonInput<Key>`] from the app's systems from `Update`
    /// on while the inspector captures the keyboard. `true` by default.
    pub hide_keys: bool,
    captured: bool,
}

impl Default for InspectorKeyboard {
    fn default() -> Self {
        Self {
            hide_keys: true,
            captured: false,
        }
    }
}

impl InspectorKeyboard {
    /// Whether the inspector captures the keyboard this frame, see [`inspector_captures_keyboard`].
    pub fn captured(&self) -> bool {
        self.captured
    }
}

/// The `PreUpdate` system that hides key state from the app while the inspector captures the
/// keyboard. Systems that read key state in `PreUpdate` should run after it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct InspectorKeyboardSystems;

/// Returns `true`, from `Update` on, in a frame where the inspector captures the keyboard. It does
/// while shown in [`InspectorMode::Edit`] on the local world, or while one of its text inputs has
/// focus.
pub fn inspector_captures_keyboard(keyboard: Option<Res<InspectorKeyboard>>) -> bool {
    keyboard.is_some_and(|keyboard| keyboard.captured)
}

#[derive(Resource, Default)]
struct KeyboardStash {
    capturing_before: bool,
    hid_before: bool,
    key_codes: Stashed<KeyCode>,
    keys: Stashed<Key>,
}

struct Stashed<T: Clone + Eq + Hash + Send + Sync + 'static> {
    state: Option<ButtonInput<T>>,
    last_changed: Tick,
}

impl<T: Clone + Eq + Hash + Send + Sync + 'static> Default for Stashed<T> {
    fn default() -> Self {
        Self {
            state: None,
            last_changed: Tick::default(),
        }
    }
}

impl<T: Clone + Eq + Hash + Send + Sync + 'static> Stashed<T> {
    fn restore(&mut self, input: Option<ResMut<ButtonInput<T>>>) {
        let Some(mut input) = input else {
            return;
        };
        self.last_changed = input.last_changed();
        if let Some(state) = self.state.take() {
            *input.bypass_change_detection() = state;
        }
    }

    fn hide(&mut self, input: Option<ResMut<ButtonInput<T>>>, starting: bool) {
        let Some(mut input) = input else {
            return;
        };
        let state = mem::take(input.bypass_change_detection());
        let visible = if starting {
            released(&state)
        } else {
            ButtonInput::default()
        };
        let changed = !is_idle(&visible);
        *input.bypass_change_detection() = visible;
        if changed {
            input.set_changed();
        } else {
            input.set_last_changed(self.last_changed);
        }
        self.state = Some(state);
    }

    fn show(input: Option<ResMut<ButtonInput<T>>>) {
        if let Some(mut input) = input
            && !is_idle(&input)
        {
            input.set_changed();
        }
    }
}

pub(crate) fn add_keyboard_capture(app: &mut App) {
    app.init_resource::<InspectorKeyboard>()
        .init_resource::<KeyboardStash>()
        .add_systems(
            PreUpdate,
            (
                restore_keyboard.before(InputSystems),
                inspector_shown
                    .pipe(hide_keyboard)
                    .in_set(InspectorKeyboardSystems)
                    .after(InputSystems)
                    .after(InputFocusSystems::Dispatch)
                    .after(PickingSystems::Last)
                    .after(time_control_keys),
            ),
        );
}

fn hide_keyboard(
    In(shown): In<bool>,
    mode: Res<InspectorMode>,
    sources: Res<InspectorSources>,
    focus: Option<Res<InputFocus>>,
    text_inputs: Query<(), With<EditableText>>,
    inspector_ui: Query<(), With<InspectorUi>>,
    parents: Query<&ChildOf>,
    mut keyboard: ResMut<InspectorKeyboard>,
    mut stash: ResMut<KeyboardStash>,
    key_codes: Option<ResMut<ButtonInput<KeyCode>>>,
    keys: Option<ResMut<ButtonInput<Key>>>,
) {
    let typing = focus.and_then(|focus| focus.get()).is_some_and(|entity| {
        text_inputs.contains(entity)
            && core::iter::once(entity)
                .chain(parents.iter_ancestors(entity))
                .any(|entity| inspector_ui.contains(entity))
    });
    let editing = *mode == InspectorMode::Edit && sources.sources.contains(&InspectorSource::Local);
    let capturing = shown && (editing || typing);
    let captured = capturing || stash.capturing_before;
    stash.capturing_before = capturing;
    if keyboard.captured != captured {
        keyboard.captured = captured;
    }

    let hide = captured && keyboard.hide_keys;
    let starting = hide && !stash.hid_before;
    let ending = !hide && stash.hid_before;
    stash.hid_before = hide;
    if hide {
        stash.key_codes.hide(key_codes, starting);
        stash.keys.hide(keys, starting);
    } else if ending {
        Stashed::show(key_codes);
        Stashed::show(keys);
    }
}

fn restore_keyboard(
    mut stash: ResMut<KeyboardStash>,
    key_codes: Option<ResMut<ButtonInput<KeyCode>>>,
    keys: Option<ResMut<ButtonInput<Key>>>,
) {
    stash.key_codes.restore(key_codes);
    stash.keys.restore(keys);
}

fn is_idle<T: Clone + Eq + Hash + Send + Sync + 'static>(input: &ButtonInput<T>) -> bool {
    input.get_pressed().len() == 0
        && input.get_just_pressed().len() == 0
        && input.get_just_released().len() == 0
}

fn released<T: Clone + Eq + Hash + Send + Sync + 'static>(
    state: &ButtonInput<T>,
) -> ButtonInput<T> {
    let mut visible = ButtonInput::default();
    let held = state
        .get_pressed()
        .filter(|key| !state.just_pressed((*key).clone()));
    for key in held.chain(state.get_just_released()) {
        visible.press(key.clone());
        visible.release(key.clone());
        visible.clear_just_pressed(key.clone());
    }
    visible
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::InspectorOverlay;
    use bevy_camera::visibility::Visibility;
    use bevy_ecs::{entity::Entity, message::MessageWriter, observer::On, system::RunSystemOnce};
    use bevy_input::{keyboard::KeyboardInput, ButtonState, InputPlugin};
    use bevy_input_focus::{FocusCause, FocusedInput, InputDispatchPlugin};
    use bevy_ui_widgets::TextInput;
    use bevy_window::{PrimaryWindow, Window};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Frame {
        w: (bool, bool, bool),
        any_key: bool,
        changed: bool,
    }

    #[derive(Resource, Default)]
    struct Seen(Vec<Frame>);

    fn record(keys: Res<ButtonInput<KeyCode>>, mut seen: ResMut<Seen>) {
        seen.0.push(Frame {
            w: (
                keys.pressed(KeyCode::KeyW),
                keys.just_pressed(KeyCode::KeyW),
                keys.just_released(KeyCode::KeyW),
            ),
            any_key: !is_idle(&keys),
            changed: keys.is_changed(),
        });
    }

    fn capture_app(mode: InspectorMode) -> (App, Entity) {
        let mut app = crate::inspector_test_app();
        app.add_plugins((InputPlugin, InputDispatchPlugin))
            .insert_resource(mode)
            .init_resource::<InspectorSources>()
            .init_resource::<Seen>()
            .add_systems(bevy_app::Update, record);
        add_keyboard_capture(&mut app);
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        let overlay = app
            .world_mut()
            .spawn((InspectorOverlay, InspectorUi, Visibility::Inherited))
            .id();
        (app, overlay)
    }

    fn send(app: &mut App, key_code: KeyCode, logical_key: Key, state: ButtonState) {
        send_input(app, key_code, logical_key, state, false);
    }

    fn send_input(
        app: &mut App,
        key_code: KeyCode,
        logical_key: Key,
        state: ButtonState,
        repeat: bool,
    ) {
        let text = match &logical_key {
            Key::Character(text) => Some(text.clone()),
            _ => None,
        };
        app.world_mut()
            .run_system_once(move |mut messages: MessageWriter<KeyboardInput>| {
                messages.write(KeyboardInput {
                    key_code,
                    logical_key: logical_key.clone(),
                    state,
                    text: text.clone(),
                    repeat,
                    window: Entity::PLACEHOLDER,
                    timestamp: core::time::Duration::ZERO,
                });
            })
            .unwrap();
        app.update();
    }

    fn press_w(app: &mut App) {
        send(
            app,
            KeyCode::KeyW,
            Key::Character("w".into()),
            ButtonState::Pressed,
        );
    }

    fn release_w(app: &mut App) {
        send(
            app,
            KeyCode::KeyW,
            Key::Character("w".into()),
            ButtonState::Released,
        );
    }

    fn last_frame(app: &App) -> Frame {
        *app.world().resource::<Seen>().0.last().unwrap()
    }

    fn last_seen(app: &App) -> (bool, bool, bool) {
        last_frame(app).w
    }

    fn captures(app: &mut App) -> bool {
        app.world_mut()
            .run_system_once(inspector_captures_keyboard)
            .unwrap()
    }

    fn set_mode(app: &mut App, mode: InspectorMode) {
        app.world_mut().insert_resource(mode);
    }

    #[test]
    fn key_press_in_edit_mode_is_hidden_from_update() {
        let (mut app, _) = capture_app(InspectorMode::Edit);
        press_w(&mut app);
        assert_eq!(last_seen(&app), (false, false, false));
        assert!(captures(&mut app));
        app.update();
        assert_eq!(last_seen(&app), (false, false, false));
        release_w(&mut app);
        assert_eq!(last_seen(&app), (false, false, false));
    }

    #[test]
    fn key_press_in_preview_mode_reaches_update() {
        let (mut app, _) = capture_app(InspectorMode::Preview);
        press_w(&mut app);
        assert_eq!(last_seen(&app), (true, true, false));
        assert!(!captures(&mut app));
        release_w(&mut app);
        assert_eq!(last_seen(&app), (false, false, true));
    }

    #[test]
    fn hidden_overlay_does_not_capture_keys() {
        let (mut app, overlay) = capture_app(InspectorMode::Edit);
        app.world_mut()
            .entity_mut(overlay)
            .insert(Visibility::Hidden);
        press_w(&mut app);
        assert_eq!(last_seen(&app), (true, true, false));
    }

    #[test]
    fn key_held_when_capture_ends_is_held_without_a_new_press() {
        let (mut app, _) = capture_app(InspectorMode::Edit);
        press_w(&mut app);
        set_mode(&mut app, InspectorMode::Preview);
        app.update();
        assert_eq!(last_seen(&app), (false, false, false));
        assert!(captures(&mut app));
        app.update();
        assert_eq!(last_seen(&app), (true, false, false));
        assert!(!captures(&mut app));
        release_w(&mut app);
        assert_eq!(last_seen(&app), (false, false, true));
        app.update();
        assert_eq!(last_seen(&app), (false, false, false));
    }

    #[test]
    fn key_held_when_capture_starts_is_released_once_and_not_stuck() {
        let (mut app, _) = capture_app(InspectorMode::Preview);
        press_w(&mut app);
        assert_eq!(last_seen(&app), (true, true, false));
        set_mode(&mut app, InspectorMode::Edit);
        app.update();
        assert_eq!(last_seen(&app), (false, false, true));
        app.update();
        assert_eq!(last_seen(&app), (false, false, false));
        release_w(&mut app);
        set_mode(&mut app, InspectorMode::Preview);
        app.update();
        app.update();
        assert_eq!(last_seen(&app), (false, false, false));
        press_w(&mut app);
        assert_eq!(last_seen(&app), (true, true, false));
    }

    #[test]
    fn held_key_during_capture_does_not_flag_a_change() {
        let (mut app, _) = capture_app(InspectorMode::Edit);
        app.update();
        press_w(&mut app);
        app.update();
        assert!(!last_frame(&app).changed);
        send_input(
            &mut app,
            KeyCode::KeyW,
            Key::Character("w".into()),
            ButtonState::Pressed,
            true,
        );
        assert!(!last_frame(&app).changed);
        set_mode(&mut app, InspectorMode::Preview);
        app.update();
        app.update();
        assert_eq!(last_seen(&app), (true, false, false));
        assert!(last_frame(&app).changed);
    }

    #[test]
    fn key_that_moves_focus_out_of_an_inspector_text_input_is_hidden() {
        let (mut app, input) = text_input_app(InspectorMode::Preview);
        app.world_mut().entity_mut(input).observe(
            |input: On<FocusedInput<KeyboardInput>>, mut focus: ResMut<InputFocus>| {
                if input.input.key_code == KeyCode::Tab {
                    focus.clear();
                }
            },
        );
        send(&mut app, KeyCode::Tab, Key::Tab, ButtonState::Pressed);
        assert_eq!(app.world().resource::<InputFocus>().get(), None);
        assert!(!last_frame(&app).any_key);
        app.update();
        assert!(!captures(&mut app));
    }

    #[test]
    fn opting_out_leaves_keys_to_the_app_and_still_reports_capture() {
        let (mut app, _) = capture_app(InspectorMode::Edit);
        app.world_mut()
            .resource_mut::<InspectorKeyboard>()
            .hide_keys = false;
        press_w(&mut app);
        assert_eq!(last_seen(&app), (true, true, false));
        assert!(captures(&mut app));
        assert!(app.world().resource::<InspectorKeyboard>().captured());
    }

    #[test]
    fn held_modifier_reaches_inspector_widgets_on_a_later_frame() {
        #[derive(Resource, Default)]
        struct ShiftWithTab(Option<bool>);

        let (mut app, overlay) = capture_app(InspectorMode::Edit);
        app.init_resource::<ShiftWithTab>();
        let widget = app
            .world_mut()
            .spawn(ChildOf(overlay))
            .observe(
                |input: On<FocusedInput<KeyboardInput>>,
                 keys: Res<ButtonInput<KeyCode>>,
                 mut seen: ResMut<ShiftWithTab>| {
                    if input.input.key_code == KeyCode::Tab {
                        seen.0 = Some(keys.pressed(KeyCode::ShiftLeft));
                    }
                },
            )
            .id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(widget, FocusCause::Navigated);
        send(
            &mut app,
            KeyCode::ShiftLeft,
            Key::Shift,
            ButtonState::Pressed,
        );
        app.update();
        send(&mut app, KeyCode::Tab, Key::Tab, ButtonState::Pressed);
        assert_eq!(app.world().resource::<ShiftWithTab>().0, Some(true));
    }

    fn add_text_inputs(app: &mut App) {
        app.add_plugins(bevy_ui_widgets::TextInputPlugin)
            .add_message::<bevy_window::Ime>()
            .add_message::<bevy_picking::events::PointerRelease>()
            .init_resource::<bevy_picking::events::PointerState>()
            .init_resource::<bevy_ui::UiScale>()
            .init_resource::<bevy_time::Time<bevy_time::Real>>();
    }

    fn text_input_app(mode: InspectorMode) -> (App, Entity) {
        let (mut app, overlay) = capture_app(mode);
        add_text_inputs(&mut app);
        let input = app.world_mut().spawn((TextInput, ChildOf(overlay))).id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(input, FocusCause::Navigated);
        app.update();
        (app, input)
    }

    fn queued_edits(app: &App, input: Entity) -> usize {
        app.world()
            .get::<EditableText>(input)
            .unwrap()
            .pending_edits
            .len()
    }

    #[test]
    fn inspector_text_input_receives_typing_in_edit_mode() {
        let (mut app, input) = text_input_app(InspectorMode::Edit);
        press_w(&mut app);
        assert_eq!(queued_edits(&app, input), 1);
        assert_eq!(last_seen(&app), (false, false, false));
    }

    #[test]
    fn typing_in_an_inspector_text_input_in_preview_mode_is_hidden_from_update() {
        let (mut app, input) = text_input_app(InspectorMode::Preview);
        press_w(&mut app);
        assert_eq!(queued_edits(&app, input), 1);
        assert_eq!(last_seen(&app), (false, false, false));
        assert!(captures(&mut app));
    }

    #[test]
    fn app_text_input_in_preview_mode_does_not_capture_keys() {
        let (mut app, _) = capture_app(InspectorMode::Preview);
        add_text_inputs(&mut app);
        let input = app.world_mut().spawn(TextInput).id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(input, FocusCause::Navigated);
        press_w(&mut app);
        assert_eq!(queued_edits(&app, input), 1);
        assert_eq!(last_seen(&app), (true, true, false));
    }

    #[test]
    fn focus_on_a_widget_without_text_does_not_capture_keys_in_preview_mode() {
        let (mut app, overlay) = capture_app(InspectorMode::Preview);
        let button = app.world_mut().spawn(ChildOf(overlay)).id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(button, FocusCause::Navigated);
        press_w(&mut app);
        assert_eq!(last_seen(&app), (true, true, false));
    }
}
