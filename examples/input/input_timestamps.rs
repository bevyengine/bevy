//! Print out the time that Bevy records for each input message and how it was measured.

use bevy::{
    input::{
        gamepad::{GamepadAxisChangedEvent, GamepadButtonStateChangedEvent},
        keyboard::KeyboardInput,
        mouse::{MouseButtonInput, MouseMotion, MouseWheel},
        timestamp::InputTimestamp,
    },
    prelude::*,
};

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_systems(
            Update,
            (
                print_keyboard_timestamps,
                print_mouse_timestamps,
                print_touch_timestamps,
                print_gamepad_timestamps,
            )
                .chain(),
        )
        .run();
}

fn print_timestamp(input: impl core::fmt::Debug, timestamp: InputTimestamp) {
    println!(
        "{input:?} at {:?} ({:?})",
        timestamp.elapsed_time, timestamp.source
    );
}

fn print_keyboard_timestamps(mut keyboard_input: MessageReader<KeyboardInput>) {
    for key in keyboard_input.read() {
        print_timestamp(key.key_code, key.timestamp);
    }
}

fn print_mouse_timestamps(
    mut mouse_buttons: MessageReader<MouseButtonInput>,
    mut mouse_motion: MessageReader<MouseMotion>,
    mut mouse_wheel: MessageReader<MouseWheel>,
    mut cursor_moved: MessageReader<CursorMoved>,
) {
    for button in mouse_buttons.read() {
        print_timestamp(button.button, button.timestamp);
    }
    for motion in mouse_motion.read() {
        print_timestamp(motion.delta, motion.timestamp);
    }
    for scroll in mouse_wheel.read() {
        print_timestamp((scroll.x, scroll.y), scroll.timestamp);
    }
    for cursor in cursor_moved.read() {
        print_timestamp(cursor.position, cursor.timestamp);
    }
}

fn print_touch_timestamps(mut touches: MessageReader<TouchInput>) {
    for touch in touches.read() {
        print_timestamp((touch.id, touch.phase), touch.timestamp);
    }
}

fn print_gamepad_timestamps(
    mut buttons: MessageReader<GamepadButtonStateChangedEvent>,
    mut axes: MessageReader<GamepadAxisChangedEvent>,
) {
    for button in buttons.read() {
        print_timestamp((button.button, button.state), button.timestamp);
    }
    for axis in axes.read() {
        print_timestamp((axis.axis, axis.value), axis.timestamp);
    }
}
