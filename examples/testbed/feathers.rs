//! Feathers testbed
//!
//! You can switch scenes by pressing the spacebar

mod helpers;

use argh::FromArgs;
use bevy::{
    feathers::{dark_theme::create_dark_theme, theme::UiTheme, FeathersPlugins},
    picking::{hover::Hovered, PickingSystems},
    prelude::*,
};

use helpers::Next;

#[derive(FromArgs)]
/// feathers testbed
pub struct Args {
    #[argh(positional)]
    scene: Option<Scene>,
}

fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    let args: Args = argh::from_env();
    #[cfg(target_arch = "wasm32")]
    let args: Args = Args::from_args(&[], &[]).unwrap();

    let mut app = App::new();
    app.add_plugins((
        DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                // Keep the window size fixed so screenshots are comparable between runs
                resolution: (1280, 720).into(),
                resizable: false,
                ..Default::default()
            }),
            ..Default::default()
        }),
        FeathersPlugins,
    ))
    .insert_resource(UiTheme(create_dark_theme()))
    .add_systems(
        OnEnter(Scene::Buttons),
        (buttons::setup, buttons::scene.spawn()),
    )
    .add_systems(OnExit(Scene::Buttons), buttons::teardown)
    // Picking updates `Hovered` in `PickingSystems::Hover`, and feathers restyles widgets in
    // `PickingSystems::Last`, so overriding it in between makes the override visible.
    .add_systems(PreUpdate, force_hovered.in_set(PickingSystems::PostHover))
    .add_systems(Update, switch_scene);

    match args.scene {
        None => app.init_state::<Scene>(),
        Some(scene) => app.insert_state(scene),
    };

    #[cfg(feature = "bevy_ci_testing")]
    app.add_systems(Update, helpers::switch_scene_in_ci::<Scene>);

    app.run();
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash, States, Default)]
enum Scene {
    #[default]
    Buttons,
}

impl Scene {
    const ALL_ORDERED: &'static [Scene] = &[Scene::Buttons];
}

impl std::str::FromStr for Scene {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut isit = Self::default();
        while s.to_lowercase() != format!("{isit:?}").to_lowercase() {
            isit = isit.next();
            if isit == Self::default() {
                return Err(format!("Invalid Scene name: {s}"));
            }
        }
        Ok(isit)
    }
}

impl Next for Scene {
    fn next(&self) -> Self {
        Scene::ALL_ORDERED[(Scene::ALL_ORDERED
            .iter()
            .position(|scene| scene == self)
            .unwrap()
            + 1)
            % Scene::ALL_ORDERED.len()]
    }
}

fn switch_scene(
    keyboard: Res<ButtonInput<KeyCode>>,
    scene: Res<State<Scene>>,
    mut next_scene: ResMut<NextState<Scene>>,
) {
    if keyboard.just_pressed(KeyCode::Space) {
        info!("Switching scene");
        next_scene.set(scene.get().next());
    }
}

/// Marker for widgets that should always appear hovered, regardless of the pointer position.
#[derive(Component, Default, Clone)]
struct ForceHovered;

/// Overrides the [`Hovered`] state computed by picking, so that hover styles can be captured in
/// screenshots without moving the pointer.
///
/// Runs after picking has updated [`Hovered`] and before widgets restyle themselves.
fn force_hovered(q_hovered: Query<(Entity, &Hovered), With<ForceHovered>>, mut commands: Commands) {
    for (entity, hovered) in &q_hovered {
        if !hovered.get() {
            commands.entity(entity).insert(Hovered(true));
        }
    }
}

/// Regression test for [`FeathersButton`]
mod buttons {
    use bevy::{
        feathers::{
            controls::{ButtonVariant, FeathersButton},
            display::{caption, label},
            rounded_corners::RoundedCorners,
            theme::ThemeBackgroundColor,
            tokens,
        },
        input_focus::{AutoFocus, InputFocusVisible},
        prelude::*,
        ui::{InteractionDisabled, Pressed},
    };

    use super::ForceHovered;

    const LABEL_WIDTH: Val = Val::Px(100.0);
    const BUTTON_WIDTH: Val = Val::Px(120.0);

    pub fn setup(mut focus_visible: ResMut<InputFocusVisible>) {
        // Needed so that the `AutoFocus` button displays its focus ring.
        focus_visible.0 = true;
    }

    pub fn teardown(mut focus_visible: ResMut<InputFocusVisible>) {
        focus_visible.0 = false;
    }

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::Buttons})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::Buttons})
            Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                row_gap: px(24),
            }
            ThemeBackgroundColor(tokens::WINDOW_BG)
            Children [
                @variant_states()
                --
                @segmented_group()
                --
                @focus_ring()
            ]
        }
    }

    /// A grid of every variant (rows) in every interaction state (columns).
    fn variant_states() -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
            }
            Children [
                @variant_row("Normal", ButtonVariant::Normal)
                --
                @variant_row("Primary", ButtonVariant::Primary)
                --
                @variant_row("Plain", ButtonVariant::Plain)
            ]
        }
    }

    /// Displays each button state for a given button variant
    fn variant_row(name: &'static str, variant: ButtonVariant) -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
            }
            Children [
                Node { width: {LABEL_WIDTH} }
                Children [ @label(name) ]
                --
                @FeathersButton {
                    @caption: bsn! { @caption("Default") },
                    @variant: {variant.clone()},
                }
                Node { width: {BUTTON_WIDTH} }
                --
                @FeathersButton {
                    @caption: bsn! { @caption("Hovered") },
                    @variant: {variant.clone()},
                }
                Node { width: {BUTTON_WIDTH} }
                ForceHovered
                --
                @FeathersButton {
                    @caption: bsn! { @caption("Pressed") },
                    @variant: {variant.clone()},
                }
                Node { width: {BUTTON_WIDTH} }
                Pressed
                --
                @FeathersButton {
                    @caption: bsn! { @caption("Disabled") },
                    @variant: {variant},
                }
                Node { width: {BUTTON_WIDTH} }
                InteractionDisabled
            ]
        }
    }

    /// Three joined buttons, with the middle one selected.
    fn segmented_group() -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(1),
            }
            Children [
                @FeathersButton {
                    @caption: bsn! { @caption("Left") },
                    @corners: RoundedCorners::Left,
                }
                Node { width: {BUTTON_WIDTH} }
                --
                @FeathersButton {
                    @caption: bsn! { @caption("None") },
                    @variant: ButtonVariant::Primary,
                    @corners: RoundedCorners::None,
                }
                Node { width: {BUTTON_WIDTH} }
                --
                @FeathersButton {
                    @caption: bsn! { @caption("Right") },
                    @corners: RoundedCorners::Right,
                }
                Node { width: {BUTTON_WIDTH} }
            ]
        }
    }

    /// A normal button displaying its focus ring.
    fn focus_ring() -> impl Scene {
        bsn! {
            @FeathersButton {
                @caption: bsn! { @caption("Focused") },
            }
            Node { width: {BUTTON_WIDTH} }
            AutoFocus
        }
    }
}
