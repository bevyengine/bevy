use crate::{
    converter::{convert_axis, convert_button},
    Gilrs, GilrsGamepads,
};
use bevy_ecs::prelude::Commands;
use bevy_ecs::system::ResMut;
use bevy_ecs::{message::MessageWriter, system::Res};
use bevy_input::{
    gamepad::{
        GamepadConnection, GamepadConnectionEvent, RawGamepadAxisChangedEvent,
        RawGamepadButtonChangedEvent, RawGamepadEvent,
    },
    timestamp::{InputTimestamp, TimestampSource},
};
use bevy_platform::time::Instant;
use bevy_time::{Real, Time};
use gilrs::{ev::filter::axis_dpad_to_button, EventType, Filter};
use std::time::SystemTime;

/// How precisely gilrs times button and axis events on this platform.
///
/// This information is taken from `gilrs-core`'s
/// [platform backends](https://gitlab.com/gilrs-project/gilrs/-/tree/gilrs-core-v0.6.8/gilrs-core/src/platform).
/// On Linux, evdev reports when the kernel saw each input.
/// Elsewhere, gilrs records when its own polling thread or callback saw the input.
const INPUT_TIMESTAMP_SOURCE: TimestampSource = if cfg!(target_os = "linux") {
    TimestampSource::Device
} else {
    TimestampSource::Received
};

/// Converts gilrs's wall-clock event times onto the [`Time<Real>::elapsed`](bevy_time::Time::elapsed) clock.
struct EventClock {
    instant: Instant,
    #[cfg(not(target_arch = "wasm32"))]
    system_time: SystemTime,
    first_update: Option<Instant>,
}

impl EventClock {
    fn now(time: &Time<Real>) -> Self {
        Self {
            instant: Instant::now(),
            #[cfg(not(target_arch = "wasm32"))]
            system_time: SystemTime::now(),
            first_update: time.first_update(),
        }
    }

    /// Creates a timestamp from gilrs's `event_time`, measured by `source`.
    #[cfg(not(target_arch = "wasm32"))]
    fn timestamp(&self, event_time: SystemTime, source: TimestampSource) -> InputTimestamp {
        // On Linux, gilrs reports events it resynchronizes after the kernel's buffer overflows as
        // occurring at the epoch: they were only observed by this poll.
        if event_time == SystemTime::UNIX_EPOCH {
            return InputTimestamp::from_instant(
                self.instant,
                self.first_update,
                TimestampSource::Received,
            );
        }

        // Events timed after this poll (if the system clock changes) are clamped to it.
        let instant = self
            .system_time
            .duration_since(event_time)
            .ok()
            .and_then(|age| self.instant.checked_sub(age))
            .unwrap_or(self.instant);

        InputTimestamp::from_instant(instant, self.first_update, source)
    }

    /// Creates a timestamp at the time of this poll, measured by `source`.
    ///
    /// On the web, gilrs times events when they're polled, and the system clock can't be read.
    #[cfg(target_arch = "wasm32")]
    fn timestamp(&self, _event_time: SystemTime, source: TimestampSource) -> InputTimestamp {
        InputTimestamp::from_instant(self.instant, self.first_update, source)
    }
}

pub fn gilrs_event_startup_system(
    mut commands: Commands,
    mut gilrs: ResMut<Gilrs>,
    mut gamepads: ResMut<GilrsGamepads>,
    mut events: MessageWriter<GamepadConnectionEvent>,
    time: Res<Time<Real>>,
) {
    gilrs.with(|gilrs| {
        for (id, gamepad) in gilrs.gamepads() {
            // Create entity and add to mapping
            let entity = commands.spawn_empty().id();
            gamepads.id_to_entity.insert(id, entity);
            gamepads.entity_to_id.insert(entity, id);
            events.write(GamepadConnectionEvent {
                gamepad: entity,
                connection: GamepadConnection::Connected {
                    name: gamepad.name().to_string(),
                    vendor_id: gamepad.vendor_id(),
                    product_id: gamepad.product_id(),
                },
                timestamp: InputTimestamp::frame(&time),
            });
        }
    });
}

pub fn gilrs_event_system(
    mut commands: Commands,
    mut gilrs: ResMut<Gilrs>,
    mut gamepads: ResMut<GilrsGamepads>,
    mut events: MessageWriter<RawGamepadEvent>,
    mut connection_events: MessageWriter<GamepadConnectionEvent>,
    mut button_events: MessageWriter<RawGamepadButtonChangedEvent>,
    mut axis_event: MessageWriter<RawGamepadAxisChangedEvent>,
    time: Res<Time<Real>>,
) {
    let clock = EventClock::now(&time);
    gilrs.with(|gilrs| {
        while let Some(gilrs_event) = gilrs.next_event().filter_ev(&axis_dpad_to_button, gilrs) {
            gilrs.update(&gilrs_event);
            match gilrs_event.event {
                EventType::Connected => {
                    let pad = gilrs.gamepad(gilrs_event.id);
                    let entity = gamepads.get_entity(gilrs_event.id).unwrap_or_else(|| {
                        let entity = commands.spawn_empty().id();
                        gamepads.id_to_entity.insert(gilrs_event.id, entity);
                        gamepads.entity_to_id.insert(entity, gilrs_event.id);
                        entity
                    });

                    let event = GamepadConnectionEvent::new(
                        entity,
                        GamepadConnection::Connected {
                            name: pad.name().to_string(),
                            vendor_id: pad.vendor_id(),
                            product_id: pad.product_id(),
                        },
                        clock.timestamp(gilrs_event.time, TimestampSource::Received),
                    );
                    events.write(event.clone().into());
                    connection_events.write(event);
                }
                EventType::Disconnected => {
                    let gamepad = gamepads
                        .id_to_entity
                        .get(&gilrs_event.id)
                        .copied()
                        .expect("mapping should exist from connection");
                    let event = GamepadConnectionEvent::new(
                        gamepad,
                        GamepadConnection::Disconnected,
                        clock.timestamp(gilrs_event.time, TimestampSource::Received),
                    );
                    events.write(event.clone().into());
                    connection_events.write(event);
                }
                EventType::ButtonChanged(gilrs_button, raw_value, code) => {
                    let button = convert_button(gilrs_button, code);
                    let timestamp = clock.timestamp(gilrs_event.time, INPUT_TIMESTAMP_SOURCE);
                    let gamepad = gamepads
                        .id_to_entity
                        .get(&gilrs_event.id)
                        .copied()
                        .expect("mapping should exist from connection");
                    events.write(
                        RawGamepadButtonChangedEvent::new(gamepad, button, raw_value, timestamp)
                            .into(),
                    );
                    button_events.write(RawGamepadButtonChangedEvent::new(
                        gamepad, button, raw_value, timestamp,
                    ));
                }
                EventType::AxisChanged(gilrs_axis, raw_value, code) => {
                    let Some(axis) = convert_axis(gilrs_axis, code) else {
                        continue;
                    };
                    let timestamp = clock.timestamp(gilrs_event.time, INPUT_TIMESTAMP_SOURCE);
                    let gamepad = gamepads
                        .id_to_entity
                        .get(&gilrs_event.id)
                        .copied()
                        .expect("mapping should exist from connection");
                    events.write(
                        RawGamepadAxisChangedEvent::new(gamepad, axis, raw_value, timestamp).into(),
                    );
                    axis_event.write(RawGamepadAxisChangedEvent::new(
                        gamepad, axis, raw_value, timestamp,
                    ));
                }
                _ => (),
            };
        }
        gilrs.inc();
    });
}
