//! a test that confirms that 'bevy' does not panic while changing from Windowed to Fullscreen when viewport is set

use bevy::{camera::Viewport, prelude::*, window::WindowMode};

//Having a viewport set to the same size as a window used to cause panic on some occasions when switching to Fullscreen
const WINDOW_WIDTH: u32 = 1366;
const WINDOW_HEIGHT: u32 = 768;

fn main() {
    //Specify Window Size.
    let window = Window {
        resolution: (WINDOW_WIDTH, WINDOW_HEIGHT).into(),
        ..default()
    };
    let primary_window = Some(window);

    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window,
            ..default()
        }))
        .add_systems(Startup, startup)
        .add_systems(Update, toggle_window_mode)
        .run();
}

fn startup(mut cmds: Commands) {
    //Match viewport to Window size.
    let physical_position = UVec2::new(0, 0);
    let physical_size = UVec2::new(WINDOW_WIDTH, WINDOW_HEIGHT);
    let viewport = Some(Viewport {
        physical_position,
        physical_size,
        ..default()
    });

    cmds.spawn(Camera2d).insert(Camera {
        viewport,
        ..default()
    });
}

fn toggle_window_mode(mut qry_window: Query<&mut Window>) {
    let Ok(mut window) = qry_window.single_mut() else {
        return;
    };

    window.mode = match window.mode {
        WindowMode::Windowed => {
            // it takes a while for the window to change from `Windowed` to `Fullscreen` and back
            std::thread::sleep(std::time::Duration::from_secs(4));
            WindowMode::Fullscreen(MonitorSelection::Current, VideoModeSelection::Current)
        }
        _ => {
            std::thread::sleep(std::time::Duration::from_secs(4));
            WindowMode::Windowed
        }
    };
}
