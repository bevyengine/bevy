//! Mocked input, simulated as if it came from a windowing backend, designed for tools that drive an app from outside, such as
//! end-to-end tests.
//!
//! [`click`], [`move_cursor`], [`scroll`], [`key`] and [`type_text`] queue input in
//! [`InputQueue`], as [`WindowEvent`]s one frame apart, and [`write_due_input`] writes each when its
//! turn comes. Bevy's remote protocol exposes these as its `input.*` methods.

mod us_layout;

use alloc::{
    collections::VecDeque,
    string::{String, ToString},
};
use bevy_time::{Real, Time};
use core::fmt::{self, Display, Formatter};

use bevy_camera::{Camera, NormalizedRenderTarget, RenderTarget};
use bevy_curve::{Curve, EaseFunction};
use bevy_ecs::{
    entity::{ContainsEntity, Entity},
    hierarchy::ChildOf,
    message::MessageWriter,
    query::With,
    resource::Resource,
    system::{Query, Res, ResMut},
    world::World,
};
use bevy_input::{
    keyboard::{Key, KeyCode, KeyboardInput, NativeKeyCode},
    mouse::{MouseButton, MouseButtonInput, MouseScrollUnit, MouseWheel},
    touch::TouchPhase,
    ButtonState,
};
use bevy_math::Vec2;
use bevy_ui::{ComputedUiTargetCamera, ScrollIntoView, ScrollPosition, UiGlobalTransform};
use bevy_window::{PrimaryWindow, RawCursorMoved, Window, WindowEvent};

/// Input waiting for [`write_due_input`], in order, each event with how many frames it comes after
/// the event before it. The first event counts from the frame before it was queued, so with a gap
/// of 1 it's written on the next run.
#[derive(Resource, Default)]
pub struct InputQueue {
    events: VecDeque<(u32, QueuedInput)>,
    /// How many events have ever been written. Every event queued is either written or still in
    /// `events`, so an event's [`QueuedInputId`] is its place in that sequence.
    written: u64,
    /// The window and position of the last cursor move written. A [`move_cursor`] queued when no
    /// other cursor move is waiting starts from here.
    cursor: Option<(Entity, Vec2)>,
}

/// Identifies input queued by [`click`], [`move_cursor`], [`scroll`], [`key`] or [`type_text`], to
/// tell with [`InputQueue::is_written`] when it has been sent to the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct QueuedInputId(u64);

enum QueuedInput {
    /// The cursor moves to `position`.
    ///
    /// With a `node`, `position` is only where the node was when the move was queued. The move is
    /// written frames later, and by then layout may have put the node somewhere else, because it
    /// was scrolled into view or because the app moves it. So the cursor goes to the node's center
    /// as it's drawn when the move is written, and to `position` only if the node has gone.
    Cursor {
        window: Entity,
        node: Option<Entity>,
        position: Vec2,
    },
    Button {
        window: Entity,
        button: MouseButton,
        state: ButtonState,
    },
    Wheel {
        window: Entity,
        unit: MouseScrollUnit,
        delta: Vec2,
    },
    Key {
        window: Entity,
        key_code: KeyCode,
        logical_key: Key,
        text: Option<String>,
        state: ButtonState,
    },
}

impl InputQueue {
    /// Queues `event` to be written `gap` frames after the event queued before it.
    fn push(&mut self, gap: u32, event: QueuedInput) -> QueuedInputId {
        self.events.push_back((gap, event));
        QueuedInputId(self.written + self.events.len() as u64)
    }

    /// Whether [`write_due_input`] has written the input `id` names. The app reads it on the
    /// frame after the write.
    pub fn is_written(&self, id: QueuedInputId) -> bool {
        id.0 <= self.written
    }

    /// Where the cursor is in `window` once the queued input has been written, if the queue has
    /// moved it there.
    fn cursor_in(&self, window: Entity) -> Option<Vec2> {
        let queued = self.events.iter().rev().find_map(|(_, event)| match event {
            QueuedInput::Cursor {
                window, position, ..
            } => Some((*window, *position)),
            _ => None,
        });
        let (cursor_window, position) = queued.or(self.cursor)?;
        (cursor_window == window).then_some(position)
    }
}

/// What [`click`] clicks on, and where [`move_cursor`] and [`scroll`] move the mouse cursor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClickTarget {
    /// The center of a UI node, in the window its camera renders to.
    ///
    /// A node hidden by a scrolled ancestor is scrolled into view first, with [`ScrollIntoView`].
    Node(Entity),
    /// A point in a window, in physical pixels.
    Point {
        /// The window to point in.
        window: Entity,
        /// The point in `window`, in physical pixels from its top left.
        position: Vec2,
    },
}

/// Why [`click`], [`move_cursor`] or [`scroll`] couldn't queue input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickError {
    /// The click was to be held for zero frames.
    ZeroHold,
    /// The target entity isn't a UI node.
    NotANode(Entity),
    /// The target node is drawn to something other than a window, such as an image.
    NotDrawnToWindow(Entity),
    /// The target node's camera has no window, and there's no primary window either.
    NoWindow(Entity),
    /// The target window isn't a window.
    NotAWindow(Entity),
    /// The cursor was told to make a movement over a span of zero frames.
    ZeroFrames,
}

impl Display for ClickError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroHold => write!(f, "a click is held for at least one frame"),
            Self::NotANode(entity) => write!(f, "{entity} is not a UI node"),
            Self::NotDrawnToWindow(entity) => write!(f, "{entity} is not drawn to a window"),
            Self::NoWindow(entity) => write!(f, "{entity} has no window to be drawn in"),
            Self::NotAWindow(entity) => write!(f, "{entity} is not a window"),
            Self::ZeroFrames => write!(f, "the cursor moves over at least one frame"),
        }
    }
}

impl core::error::Error for ClickError {}

/// Queues a click on `target` with `button`: a press and a release `hold` frames apart, or with
/// [`ButtonAction::Press`] or [`ButtonAction::Release`], only one of them.
///
/// The click is [`WindowEvent`]s, each read on its own frame: the cursor moves to the target, then
/// the button is pressed, released, or both. Picking needs the cursor to move before the press,
/// and an app may treat a press and release on the same frame differently from a click. A click
/// queued while another is pending follows it. A drag is a press, a [`move_cursor`], and a
/// release.
///
/// Returns the id of the button's last event, for [`InputQueue::is_written`].
pub fn click(
    world: &mut World,
    target: ClickTarget,
    button: MouseButton,
    action: ButtonAction,
) -> Result<QueuedInputId, ClickError> {
    if action == (ButtonAction::Tap { hold: 0 }) {
        return Err(ClickError::ZeroHold);
    }
    let aim = aim(world, target)?;
    let event = |state| QueuedInput::Button {
        window: aim.window,
        button,
        state,
    };
    let mut queue = world.get_resource_or_init::<InputQueue>();
    queue.push(aim.gap, aim.cursor());
    Ok(match action {
        ButtonAction::Tap { hold } => {
            queue.push(1, event(ButtonState::Pressed));
            queue.push(hold, event(ButtonState::Released))
        }
        ButtonAction::Press => queue.push(1, event(ButtonState::Pressed)),
        ButtonAction::Release => queue.push(1, event(ButtonState::Released)),
    })
}

/// Queues a move of the mouse cursor to `target` over `frames` frames, without pressing anything,
/// so that hover effects and tooltips respond.
///
/// The move is one [`WindowEvent`] per frame, after any input already queued. The cursor starts
/// where the input queued or written before this left it, or where the window reports the cursor
/// to be if that input did not leave it in the target's window, and `ease` sets how far along the
/// straight line to the target it is on each frame. If neither knows where the cursor is in the
/// target's window, every event is at the target. A node hidden by a scrolled ancestor is scrolled
/// into view first, as for [`click`]. The steps on the way head for where the node was when the
/// move was queued, and only the last one follows the node if layout moves it.
///
/// Returns the id of the last move, for [`InputQueue::is_written`].
pub fn move_cursor(
    world: &mut World,
    target: ClickTarget,
    frames: u8,
    ease: EaseFunction,
) -> Result<QueuedInputId, ClickError> {
    if frames == 0 {
        return Err(ClickError::ZeroFrames);
    }
    let aim = aim(world, target)?;
    let window_cursor = world
        .get::<Window>(aim.window)
        .and_then(Window::physical_cursor_position);
    let mut queue = world.get_resource_or_init::<InputQueue>();
    let start = queue
        .cursor_in(aim.window)
        .or(window_cursor)
        .unwrap_or(aim.position);
    let mut gap = aim.gap;
    for step in 1..frames {
        let along = ease.sample_clamped(f32::from(step) / f32::from(frames));
        queue.push(
            gap,
            QueuedInput::Cursor {
                window: aim.window,
                node: None,
                position: start.lerp(aim.position, along),
            },
        );
        gap = 1;
    }
    Ok(queue.push(gap, aim.cursor()))
}

/// Queues a turn of the mouse wheel over `target`, by `delta` in `unit`s.
///
/// The cursor moves to the target, and the wheel turns on the next frame, after any input already
/// queued, so that picking scrolls what is under the cursor. As with a real wheel, a positive
/// `delta.y` scrolls up, and a positive `delta.x` scrolls right. A node hidden by a scrolled
/// ancestor is scrolled into view first, as for [`click`].
///
/// Returns the id of the wheel's turn, for [`InputQueue::is_written`].
pub fn scroll(
    world: &mut World,
    target: ClickTarget,
    unit: MouseScrollUnit,
    delta: Vec2,
) -> Result<QueuedInputId, ClickError> {
    let aim = aim(world, target)?;
    let mut queue = world.get_resource_or_init::<InputQueue>();
    queue.push(aim.gap, aim.cursor());
    Ok(queue.push(
        1,
        QueuedInput::Wheel {
            window: aim.window,
            unit,
            delta,
        },
    ))
}

/// Where the cursor goes for a [`ClickTarget`], and how many frames after the input before it.
struct Aim {
    gap: u32,
    window: Entity,
    node: Option<Entity>,
    position: Vec2,
}

impl Aim {
    fn cursor(&self) -> QueuedInput {
        QueuedInput::Cursor {
            window: self.window,
            node: self.node,
            position: self.position,
        }
    }
}

/// Finds where the cursor goes for `target`, scrolling a node into view first.
fn aim(world: &mut World, target: ClickTarget) -> Result<Aim, ClickError> {
    match target {
        ClickTarget::Node(entity) => {
            let (window, position) = locate(world, entity)?;
            Ok(Aim {
                // Layout moves a scrolled node on the next frame; the cursor follows it there.
                gap: 1 + u32::from(scroll_into_view(world, entity)),
                window,
                node: Some(entity),
                position,
            })
        }
        ClickTarget::Point { window, position } => {
            if world.get::<Window>(window).is_none() {
                return Err(ClickError::NotAWindow(window));
            }
            Ok(Aim {
                gap: 1,
                window,
                node: None,
                position,
            })
        }
    }
}

/// What [`click`] does with a mouse button, or [`key`] with a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonAction {
    /// Presses the button, and releases it `hold` frames later.
    Tap {
        /// How many frames the button stays pressed.
        hold: u32,
    },
    /// Presses the button and leaves it pressed, such as a modifier held across other input, or a
    /// mouse button held through a drag.
    Press,
    /// Releases a pressed button.
    Release,
}

/// Why [`key`] or [`type_text`] couldn't queue input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyError {
    /// The key was to be held for zero frames.
    ZeroHold,
    /// There was no text to type.
    EmptyText,
    /// No logical key was given, and the key code isn't one a US keyboard layout maps.
    UnknownKey(KeyCode),
    /// No window was given, and there's no primary window.
    NoPrimaryWindow,
    /// The target window isn't a window.
    NotAWindow(Entity),
}

impl Display for KeyError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroHold => write!(f, "a key is held for at least one frame"),
            Self::EmptyText => write!(f, "there is no text to type"),
            Self::UnknownKey(key_code) => write!(
                f,
                "{key_code:?} has no logical key on a US keyboard; give one explicitly"
            ),
            Self::NoPrimaryWindow => write!(f, "there is no primary window"),
            Self::NotAWindow(entity) => write!(f, "{entity} is not a window"),
        }
    }
}

impl core::error::Error for KeyError {}

/// Queues a key press, release, or both, in `window` or the primary window.
///
/// `logical_key` and `text` are what the key means in the user's keyboard layout. When
/// `logical_key` is `None`, both come from a US layout, and `text` only overrides the text. Each
/// event is read on its own frame, after any input already queued.
///
/// Returns the id of the last event, for [`InputQueue::is_written`].
pub fn key(
    world: &mut World,
    window: Option<Entity>,
    key_code: KeyCode,
    logical_key: Option<Key>,
    text: Option<&str>,
    action: ButtonAction,
) -> Result<QueuedInputId, KeyError> {
    if action == (ButtonAction::Tap { hold: 0 }) {
        return Err(KeyError::ZeroHold);
    }
    let window = keyboard_window(world, window)?;
    let (logical_key, text) = match logical_key {
        Some(logical_key) => (logical_key, text.map(ToString::to_string)),
        None => {
            let (logical_key, plain) =
                us_layout::logical_key(key_code).ok_or(KeyError::UnknownKey(key_code))?;
            let text = text
                .map(ToString::to_string)
                .or(plain.map(|plain| plain.to_string()));
            (logical_key, text)
        }
    };
    let event = |state| QueuedInput::Key {
        window,
        key_code,
        logical_key: logical_key.clone(),
        text: text.clone(),
        state,
    };
    let mut queue = world.get_resource_or_init::<InputQueue>();
    Ok(match action {
        ButtonAction::Tap { hold } => {
            queue.push(1, event(ButtonState::Pressed));
            queue.push(hold, event(ButtonState::Released))
        }
        ButtonAction::Press => queue.push(1, event(ButtonState::Pressed)),
        ButtonAction::Release => queue.push(1, event(ButtonState::Released)),
    })
}

/// Queues the key presses that type `text` on a US keyboard, in `window` or the primary window.
///
/// Each character is a press and a release of its key, with Shift pressed around it when the
/// character needs it, each event on its own frame. A character a US keyboard can't type is sent
/// with an unidentified key code, as its own logical key and text, so it still reaches a text
/// field.
///
/// Returns the id of the last event, for [`InputQueue::is_written`].
pub fn type_text(
    world: &mut World,
    window: Option<Entity>,
    text: &str,
) -> Result<QueuedInputId, KeyError> {
    if text.is_empty() {
        return Err(KeyError::EmptyText);
    }
    let window = keyboard_window(world, window)?;
    let mut queue = world.get_resource_or_init::<InputQueue>();
    let mut last = None;
    for character in text.chars() {
        let (key_code, shifted) = us_layout::character_key(character)
            .unwrap_or((KeyCode::Unidentified(NativeKeyCode::Unidentified), false));
        let typed = character.to_string();
        let logical_key = if character == ' ' {
            Key::Space
        } else {
            Key::Character(typed.as_str().into())
        };
        let shift = |state| QueuedInput::Key {
            window,
            key_code: KeyCode::ShiftLeft,
            logical_key: Key::Shift,
            text: None,
            state,
        };
        let event = |state| QueuedInput::Key {
            window,
            key_code,
            logical_key: logical_key.clone(),
            text: Some(typed.clone()),
            state,
        };
        if shifted {
            queue.push(1, shift(ButtonState::Pressed));
        }
        queue.push(1, event(ButtonState::Pressed));
        last = Some(queue.push(1, event(ButtonState::Released)));
        if shifted {
            last = Some(queue.push(1, shift(ButtonState::Released)));
        }
    }
    Ok(last.expect("the text isn't empty"))
}

/// `window`, or the primary window.
fn keyboard_window(world: &mut World, window: Option<Entity>) -> Result<Entity, KeyError> {
    match window {
        Some(window) if world.get::<Window>(window).is_some() => Ok(window),
        Some(window) => Err(KeyError::NotAWindow(window)),
        None => world
            .query_filtered::<Entity, With<PrimaryWindow>>()
            .single(world)
            .map_err(|_| KeyError::NoPrimaryWindow),
    }
}

/// The window `entity` is drawn in, and its center in physical pixels.
fn locate(world: &mut World, entity: Entity) -> Result<(Entity, Vec2), ClickError> {
    let (Some(transform), Some(camera)) = (
        world.get::<UiGlobalTransform>(entity),
        world.get::<ComputedUiTargetCamera>(entity),
    ) else {
        return Err(ClickError::NotANode(entity));
    };
    let camera = camera.get();
    let center = transform.translation
        + camera
            .and_then(|camera| world.get::<Camera>(camera))
            .and_then(Camera::physical_viewport_rect)
            .map_or(Vec2::ZERO, |viewport| viewport.min.as_vec2());
    let primary = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(world)
        .ok();
    let window = match camera {
        Some(camera) => match world
            .get::<RenderTarget>(camera)
            .and_then(|target| target.normalize(primary))
        {
            Some(NormalizedRenderTarget::Window(window)) => Some(window.entity()),
            _ => return Err(ClickError::NotDrawnToWindow(entity)),
        },
        None => primary,
    };
    match window {
        Some(window) if world.get::<Window>(window).is_some() => Ok((window, center)),
        _ => Err(ClickError::NoWindow(entity)),
    }
}

/// Triggers [`ScrollIntoView`] on `entity`, and returns whether any ancestor scrolled.
fn scroll_into_view(world: &mut World, entity: Entity) -> bool {
    let positions = |world: &World| {
        core::iter::successors(world.get::<ChildOf>(entity), |child_of| {
            world.get::<ChildOf>(child_of.parent())
        })
        .filter_map(|child_of| world.get::<ScrollPosition>(child_of.parent()))
        .map(|position| position.0)
        .collect::<Vec<_>>()
    };
    let before = positions(world);
    world.trigger(ScrollIntoView::new(entity));
    positions(world) != before
}

/// Counts down the [`InputQueue`]'s first event by a frame, then writes the events that are due as
/// [`WindowEvent`]s.
///
/// Run it once a frame, after [`Last`](bevy_app::Last), so what it writes is read at the start of
/// the next frame: picking reads the cursor in `First`, and `bevy_window` splits the rest into
/// typed messages in `PreUpdate`. A cursor move to a node goes to the node's center as it is drawn
/// when the event is written.
///
/// This system is scheduled by `RemotePlugin`. If ran more than once a frame, input events won't
/// wait their expected delays
pub fn write_due_input(
    mut queue: ResMut<InputQueue>,
    nodes: Query<(&UiGlobalTransform, &ComputedUiTargetCamera)>,
    cameras: Query<&Camera>,
    mut window_events: MessageWriter<WindowEvent>,
    time: Res<Time<Real>>,
) {
    if let Some((delay, _)) = queue.events.front_mut() {
        *delay = delay.saturating_sub(1);
    }
    while queue.events.front().is_some_and(|(delay, _)| *delay == 0) {
        let Some((_, mut event)) = queue.events.pop_front() else {
            break;
        };
        queue.written += 1;
        if let QueuedInput::Cursor {
            window,
            node,
            position,
        } = &mut event
        {
            if let Some((transform, camera)) = node.and_then(|node| nodes.get(node).ok()) {
                *position = transform.translation
                    + camera
                        .get()
                        .and_then(|camera| cameras.get(camera).ok())
                        .and_then(Camera::physical_viewport_rect)
                        .map_or(Vec2::ZERO, |viewport| viewport.min.as_vec2());
            }
            queue.cursor = Some((*window, *position));
        }
        window_events.write(match event {
            QueuedInput::Cursor {
                window, position, ..
            } => WindowEvent::CursorMoved(RawCursorMoved {
                window,
                physical_position: position.as_dvec2(),
            }),
            QueuedInput::Button {
                window,
                button,
                state,
            } => WindowEvent::MouseButtonInput(MouseButtonInput {
                button,
                state,
                window,
                timestamp: time.elapsed(),
            }),
            QueuedInput::Wheel {
                window,
                unit,
                delta,
            } => WindowEvent::MouseWheel(MouseWheel {
                unit,
                x: delta.x,
                y: delta.y,
                window,
                phase: TouchPhase::Moved,
            }),
            QueuedInput::Key {
                window,
                key_code,
                logical_key,
                text,
                state,
            } => WindowEvent::KeyboardInput(KeyboardInput {
                key_code,
                logical_key,
                state,
                text: text.map(|text| text.as_str().into()),
                repeat: false,
                window,
                timestamp: time.elapsed(),
            }),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_camera::Viewport;
    use bevy_diagnostic::FrameCount;
    use bevy_ecs::{message::Messages, observer::On};
    use bevy_math::UVec2;
    use bevy_reflect::structs::GetField;

    /// A world at frame 10, with a primary window.
    fn world() -> (World, Entity) {
        let mut world = World::new();
        world.init_resource::<InputQueue>();
        world.init_resource::<Messages<WindowEvent>>();
        world.init_resource::<Time<Real>>();
        world.insert_resource(FrameCount(10));
        let window = world.spawn((Window::default(), PrimaryWindow)).id();
        (world, window)
    }

    fn node(world: &mut World, x: f32, y: f32) -> Entity {
        world
            .spawn((
                UiGlobalTransform::from_translation(Vec2::new(x, y)),
                ComputedUiTargetCamera::default(),
            ))
            .id()
    }

    /// Runs frames from the current one through `last`, and returns what each wrote, with the frame
    /// that reads it.
    fn frames_through(world: &mut World, last: u32) -> Vec<(u32, String)> {
        let mut written = Vec::new();
        loop {
            let frame = world.resource::<FrameCount>().0;
            world.run_system_cached(write_due_input).unwrap();
            let events = world
                .resource_mut::<Messages<WindowEvent>>()
                .drain()
                .collect::<Vec<_>>();
            written.extend(events.into_iter().map(|event| (frame, described(event))));
            if frame >= last {
                return written;
            }
            world.resource_mut::<FrameCount>().0 += 1;
        }
    }

    fn described(event: WindowEvent) -> String {
        match event {
            WindowEvent::CursorMoved(moved) => {
                let at = moved.physical_position;
                format!("move {} {}", at.x, at.y)
            }
            WindowEvent::MouseButtonInput(input) => format!("{:?} {:?}", input.state, input.button),
            WindowEvent::MouseWheel(wheel) => {
                format!("wheel {} {} {:?}", wheel.x, wheel.y, wheel.unit)
            }
            WindowEvent::KeyboardInput(input) => format!(
                "{:?} {:?} {:?} {:?}",
                input.state,
                input.key_code,
                input.logical_key,
                input.text.as_deref()
            ),
            other => format!("{other:?}"),
        }
    }

    fn events(list: &[(u32, &str)]) -> Vec<(u32, String)> {
        list.iter()
            .map(|&(frame, event)| (frame, event.to_string()))
            .collect()
    }

    #[test]
    fn a_click_is_three_events_on_three_frames() {
        let (mut world, _) = world();
        let start = node(&mut world, 400.0, 300.0);

        let release = click(
            &mut world,
            ClickTarget::Node(start),
            MouseButton::Left,
            ButtonAction::Tap { hold: 1 },
        )
        .unwrap();

        assert!(!world.resource::<InputQueue>().is_written(release));
        assert_eq!(
            frames_through(&mut world, 13),
            events(&[
                (10, "move 400 300"),
                (11, "Pressed Left"),
                (12, "Released Left")
            ])
        );
        assert!(world.resource::<InputQueue>().is_written(release));
    }

    #[test]
    fn hold_is_the_frames_from_press_to_release() {
        let (mut world, _) = world();
        let start = node(&mut world, 400.0, 300.0);

        let release = click(
            &mut world,
            ClickTarget::Node(start),
            MouseButton::Left,
            ButtonAction::Tap { hold: 3 },
        )
        .unwrap();

        assert!(!world.resource::<InputQueue>().is_written(release));
        assert_eq!(
            frames_through(&mut world, 14),
            events(&[
                (10, "move 400 300"),
                (11, "Pressed Left"),
                (14, "Released Left")
            ])
        );
        assert!(world.resource::<InputQueue>().is_written(release));
    }

    #[test]
    fn clicks_queue_one_after_another() {
        let (mut world, _) = world();
        let start = node(&mut world, 400.0, 300.0);
        let quit = node(&mut world, 400.0, 500.0);

        click(
            &mut world,
            ClickTarget::Node(start),
            MouseButton::Left,
            ButtonAction::Tap { hold: 1 },
        )
        .unwrap();
        let release = click(
            &mut world,
            ClickTarget::Node(quit),
            MouseButton::Left,
            ButtonAction::Tap { hold: 1 },
        )
        .unwrap();

        assert!(!world.resource::<InputQueue>().is_written(release));
        assert_eq!(
            frames_through(&mut world, 15)[3..],
            events(&[
                (13, "move 400 500"),
                (14, "Pressed Left"),
                (15, "Released Left")
            ])
        );
        assert!(world.resource::<InputQueue>().is_written(release));
    }

    #[test]
    fn a_point_in_a_window_is_clicked_with_any_button() {
        let (mut world, window) = world();
        let target = ClickTarget::Point {
            window,
            position: Vec2::new(5.0, 6.0),
        };

        click(
            &mut world,
            target,
            MouseButton::Right,
            ButtonAction::Tap { hold: 1 },
        )
        .unwrap();

        assert_eq!(
            frames_through(&mut world, 12),
            events(&[
                (10, "move 5 6"),
                (11, "Pressed Right"),
                (12, "Released Right")
            ])
        );
    }

    #[test]
    fn a_scrolled_node_is_clicked_where_layout_moves_it() {
        let (mut world, _) = world();
        let view = world.spawn(ScrollPosition::default()).id();
        let start = node(&mut world, 100.0, 250.0);
        world.entity_mut(start).insert(ChildOf(view));
        // Stands in for `bevy_ui`'s observer, which `UiPlugin` adds.
        world.add_observer(
            move |_: On<ScrollIntoView>, mut positions: Query<&mut ScrollPosition>| {
                positions.get_mut(view).unwrap().y = 160.0;
            },
        );

        let release = click(
            &mut world,
            ClickTarget::Node(start),
            MouseButton::Left,
            ButtonAction::Tap { hold: 1 },
        )
        .unwrap();
        // What layout does on frame 10, having seen the scroll.
        frames_through(&mut world, 10);
        world
            .entity_mut(start)
            .insert(UiGlobalTransform::from_translation(Vec2::new(100.0, 90.0)));
        world.resource_mut::<FrameCount>().0 += 1;

        assert!(!world.resource::<InputQueue>().is_written(release));
        assert_eq!(
            frames_through(&mut world, 13),
            events(&[
                (11, "move 100 90"),
                (12, "Pressed Left"),
                (13, "Released Left")
            ])
        );
        assert!(world.resource::<InputQueue>().is_written(release));
    }

    #[test]
    fn a_node_in_an_offset_viewport_is_clicked_in_window_coordinates() {
        let (mut world, _) = world();
        let camera = world
            .spawn((
                Camera {
                    viewport: Some(Viewport {
                        physical_position: UVec2::new(200, 100),
                        physical_size: UVec2::new(400, 300),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                RenderTarget::default(),
            ))
            .id();
        let start = node(&mut world, 50.0, 40.0);
        // `bevy_ui` sets this while propagating target cameras, which needs its plugins.
        *world
            .get_mut::<ComputedUiTargetCamera>(start)
            .unwrap()
            .get_field_mut::<Option<Entity>>("camera")
            .unwrap() = Some(camera);

        click(
            &mut world,
            ClickTarget::Node(start),
            MouseButton::Left,
            ButtonAction::Tap { hold: 1 },
        )
        .unwrap();
        // Moved before the cursor event is written, which follows it.
        world
            .entity_mut(start)
            .insert(UiGlobalTransform::from_translation(Vec2::new(60.0, 40.0)));

        assert_eq!(
            frames_through(&mut world, 10),
            events(&[(10, "move 260 140")])
        );
    }

    #[test]
    fn a_click_needs_a_target_and_a_hold() {
        let (mut world, window) = world();
        let start = node(&mut world, 400.0, 300.0);
        let other = world.spawn_empty().id();
        let point = |window| ClickTarget::Point {
            window,
            position: Vec2::ONE,
        };

        for (target, hold, error) in [
            (ClickTarget::Node(start), 0, ClickError::ZeroHold),
            (ClickTarget::Node(other), 1, ClickError::NotANode(other)),
            (point(other), 1, ClickError::NotAWindow(other)),
        ] {
            assert_eq!(
                click(
                    &mut world,
                    target,
                    MouseButton::Left,
                    ButtonAction::Tap { hold }
                ),
                Err(error)
            );
        }
        world.despawn(window);
        assert_eq!(
            click(
                &mut world,
                point(window),
                MouseButton::Left,
                ButtonAction::Tap { hold: 1 }
            ),
            Err(ClickError::NotAWindow(window))
        );
        assert_eq!(
            click(
                &mut world,
                ClickTarget::Node(start),
                MouseButton::Left,
                ButtonAction::Tap { hold: 1 }
            ),
            Err(ClickError::NoWindow(start))
        );
        assert!(frames_through(&mut world, 12).is_empty());
    }

    #[test]
    fn moving_the_cursor_and_scrolling_turns_the_wheel_there() {
        let (mut world, window) = world();
        let list = node(&mut world, 400.0, 300.0);

        move_cursor(&mut world, ClickTarget::Node(list), 1, EaseFunction::Linear).unwrap();
        let turn = scroll(
            &mut world,
            ClickTarget::Point {
                window,
                position: Vec2::new(5.0, 6.0),
            },
            MouseScrollUnit::Line,
            Vec2::new(0.0, -3.0),
        )
        .unwrap();

        assert!(!world.resource::<InputQueue>().is_written(turn));
        assert_eq!(
            frames_through(&mut world, 12),
            events(&[
                (10, "move 400 300"),
                (11, "move 5 6"),
                (12, "wheel 0 -3 Line"),
            ])
        );
        assert!(world.resource::<InputQueue>().is_written(turn));
    }

    #[test]
    fn a_drag_is_a_press_an_eased_move_and_a_release() {
        let (mut world, _) = world();
        let card = node(&mut world, 100.0, 200.0);
        let column = node(&mut world, 500.0, 200.0);

        let left = MouseButton::Left;
        click(
            &mut world,
            ClickTarget::Node(card),
            left,
            ButtonAction::Press,
        )
        .unwrap();
        let ease = EaseFunction::QuadraticIn;
        move_cursor(&mut world, ClickTarget::Node(column), 4, ease).unwrap();
        let release = click(
            &mut world,
            ClickTarget::Node(column),
            left,
            ButtonAction::Release,
        )
        .unwrap();

        assert_eq!(
            frames_through(&mut world, 17),
            events(&[
                (10, "move 100 200"),
                (11, "Pressed Left"),
                (12, "move 125 200"),
                (13, "move 200 200"),
                (14, "move 325 200"),
                (15, "move 500 200"),
                (16, "move 500 200"),
                (17, "Released Left"),
            ])
        );
        assert!(world.resource::<InputQueue>().is_written(release));
        assert_eq!(
            move_cursor(&mut world, ClickTarget::Node(card), 0, ease),
            Err(ClickError::ZeroFrames)
        );
    }

    #[test]
    fn a_move_starts_where_the_last_one_ended_once_the_queue_has_drained() {
        let (mut world, window) = world();
        let point = |x| ClickTarget::Point {
            window,
            position: Vec2::new(x, 50.0),
        };

        // With nothing to start from, the cursor is at the target on every frame.
        move_cursor(&mut world, point(100.0), 2, EaseFunction::Linear).unwrap();
        assert_eq!(
            frames_through(&mut world, 12),
            events(&[(10, "move 100 50"), (11, "move 100 50")])
        );

        move_cursor(&mut world, point(500.0), 4, EaseFunction::Linear).unwrap();
        assert_eq!(
            frames_through(&mut world, 15),
            events(&[
                (12, "move 200 50"),
                (13, "move 300 50"),
                (14, "move 400 50"),
                (15, "move 500 50"),
            ])
        );
    }

    #[test]
    fn a_move_to_a_scrolled_node_waits_for_layout_and_ends_on_the_node() {
        let (mut world, window) = world();
        let view = world.spawn(ScrollPosition::default()).id();
        let row = node(&mut world, 100.0, 250.0);
        world.entity_mut(row).insert(ChildOf(view));
        // Stands in for `bevy_ui`'s observer, which `UiPlugin` adds.
        world.add_observer(
            move |_: On<ScrollIntoView>, mut positions: Query<&mut ScrollPosition>| {
                positions.get_mut(view).unwrap().y = 160.0;
            },
        );
        let start = ClickTarget::Point {
            window,
            position: Vec2::new(100.0, 50.0),
        };
        move_cursor(&mut world, start, 1, EaseFunction::Linear).unwrap();
        frames_through(&mut world, 10);
        world.resource_mut::<FrameCount>().0 += 1;

        move_cursor(&mut world, ClickTarget::Node(row), 2, EaseFunction::Linear).unwrap();
        // What layout does on frame 11, having seen the scroll.
        frames_through(&mut world, 11);
        world
            .entity_mut(row)
            .insert(UiGlobalTransform::from_translation(Vec2::new(100.0, 90.0)));
        world.resource_mut::<FrameCount>().0 += 1;

        assert_eq!(
            frames_through(&mut world, 13),
            events(&[(12, "move 100 150"), (13, "move 100 90")])
        );
    }

    fn tap(world: &mut World, key_code: KeyCode, hold: u32) -> Result<QueuedInputId, KeyError> {
        key(
            world,
            None,
            key_code,
            None,
            None,
            ButtonAction::Tap { hold },
        )
    }

    #[test]
    fn a_key_takes_its_meaning_from_a_us_layout() {
        let (mut world, _) = world();

        tap(&mut world, KeyCode::KeyA, 1).unwrap();
        tap(&mut world, KeyCode::Escape, 3).unwrap();

        assert_eq!(
            frames_through(&mut world, 15),
            events(&[
                (10, r#"Pressed KeyA Character("a") Some("a")"#),
                (11, r#"Released KeyA Character("a") Some("a")"#),
                (12, "Pressed Escape Escape None"),
                (15, "Released Escape Escape None"),
            ])
        );
    }

    #[test]
    fn a_key_can_be_given_its_meaning_and_pressed_and_released_apart() {
        let (mut world, window) = world();
        let mut numpad_plus = |action| {
            let plus = Key::Character("+".into());
            key(
                &mut world,
                Some(window),
                KeyCode::NumpadAdd,
                Some(plus),
                Some("+"),
                action,
            )
        };

        numpad_plus(ButtonAction::Press).unwrap();
        let release = numpad_plus(ButtonAction::Release).unwrap();

        assert!(!world.resource::<InputQueue>().is_written(release));
        assert_eq!(
            frames_through(&mut world, 11),
            events(&[
                (10, r#"Pressed NumpadAdd Character("+") Some("+")"#),
                (11, r#"Released NumpadAdd Character("+") Some("+")"#),
            ])
        );
        assert!(world.resource::<InputQueue>().is_written(release));
    }

    #[test]
    fn typing_holds_shift_where_a_character_needs_it() {
        let (mut world, _) = world();

        let release = type_text(&mut world, None, "a B").unwrap();

        assert!(!world.resource::<InputQueue>().is_written(release));
        assert_eq!(
            frames_through(&mut world, 17),
            events(&[
                (10, r#"Pressed KeyA Character("a") Some("a")"#),
                (11, r#"Released KeyA Character("a") Some("a")"#),
                (12, r#"Pressed Space Space Some(" ")"#),
                (13, r#"Released Space Space Some(" ")"#),
                (14, "Pressed ShiftLeft Shift None"),
                (15, r#"Pressed KeyB Character("B") Some("B")"#),
                (16, r#"Released KeyB Character("B") Some("B")"#),
                (17, "Released ShiftLeft Shift None"),
            ])
        );
        assert!(world.resource::<InputQueue>().is_written(release));
    }

    #[test]
    fn a_character_off_the_layout_is_still_typed() {
        let (mut world, _) = world();

        type_text(&mut world, None, "é").unwrap();

        assert_eq!(
            frames_through(&mut world, 10),
            events(&[(
                10,
                r#"Pressed Unidentified(Unidentified) Character("é") Some("é")"#
            )])
        );
    }

    #[test]
    fn key_input_needs_a_window_and_something_to_send() {
        let (mut world, window) = world();
        let other = world.spawn_empty().id();

        assert_eq!(tap(&mut world, KeyCode::KeyA, 0), Err(KeyError::ZeroHold));
        assert_eq!(
            tap(&mut world, KeyCode::NumpadAdd, 1),
            Err(KeyError::UnknownKey(KeyCode::NumpadAdd))
        );
        assert_eq!(type_text(&mut world, None, ""), Err(KeyError::EmptyText));
        assert_eq!(
            type_text(&mut world, Some(other), "a"),
            Err(KeyError::NotAWindow(other))
        );
        world.despawn(window);
        assert_eq!(
            type_text(&mut world, None, "a"),
            Err(KeyError::NoPrimaryWindow)
        );
        assert!(frames_through(&mut world, 12).is_empty());
    }
}
