//! Print out the time that Bevy records for each input message.

use bevy::{
    input::{
        keyboard::KeyboardInput,
        mouse::{MouseButtonInput, MouseMotion, MouseWheel},
    },
    prelude::*,
};

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_systems(
            Update,
            (print_keyboard_timestamps, print_mouse_timestamps).chain(),
        )
        .run();
}

fn print_keyboard_timestamps(mut keyboard_reader: MessageReader<KeyboardInput>) {
    for message in keyboard_reader.read() {
        // Reading the `timestamp` field on `KeyboardInput` provides the time Bevy recorded the keyboard input.
        println!(
            "Keyboard Input {:?}, Recorded at {:?}",
            message.key_code, message.timestamp
        );
    }
}

fn print_mouse_timestamps(
    mut mouse_button_reader: MessageReader<MouseButtonInput>,
    mut mouse_motion_reader: MessageReader<MouseMotion>,
    mut mouse_scroll_reader: MessageReader<MouseWheel>,
) {
    for button in mouse_button_reader.read() {
        println!(
            "MouseButton {:?}, Recorded at {:?}",
            button.button, button.timestamp
        );
    }
    for motion in mouse_motion_reader.read() {
        println!(
            "Mouse Motion Value: {:?}, Recorded at {:?}",
            motion.delta, motion.timestamp
        );
    }
    for scroll in mouse_scroll_reader.read() {
        println!(
            "Mouse Scroll Value: {:?}, Recorded at {:?}",
            scroll.x, scroll.timestamp
        );
    }
}
