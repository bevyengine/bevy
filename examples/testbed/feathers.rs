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
    #[cfg(not(target_family = "wasm"))]
    let args: Args = argh::from_env();
    #[cfg(target_family = "wasm")]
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
    .add_systems(
        OnEnter(Scene::Checkboxes),
        (checkboxes::setup, checkboxes::scene.spawn()),
    )
    .add_systems(OnExit(Scene::Checkboxes), checkboxes::teardown)
    .add_systems(
        OnEnter(Scene::Radios),
        (radios::setup, radios::scene.spawn()),
    )
    .add_systems(OnExit(Scene::Radios), radios::teardown)
    .add_systems(
        OnEnter(Scene::ToggleSwitches),
        (toggle_switches::setup, toggle_switches::scene.spawn()),
    )
    .add_systems(OnExit(Scene::ToggleSwitches), toggle_switches::teardown)
    .add_systems(
        OnEnter(Scene::DisclosureToggles),
        (disclosure_toggles::setup, disclosure_toggles::scene.spawn()),
    )
    .add_systems(
        OnExit(Scene::DisclosureToggles),
        disclosure_toggles::teardown,
    )
    .add_systems(
        OnEnter(Scene::Sliders),
        (sliders::setup, sliders::scene.spawn()),
    )
    .add_systems(OnExit(Scene::Sliders), sliders::teardown)
    .add_systems(
        OnEnter(Scene::NumberInputs),
        (
            number_inputs::scene.spawn(),
            number_inputs::mark_hovered_inputs,
        )
            .chain(),
    )
    // Picking updates `Hovered` in `PickingSystems::Hover`, and feathers restyles widgets in
    // `PickingSystems::Last`, so overriding it in between makes the override visible.
    .add_systems(PreUpdate, force_hovered.in_set(PickingSystems::PostHover))
    .add_systems(Update, switch_scene);

    match args.scene {
        None => app.init_state::<Scene>(),
        Some(scene) => app.insert_state(scene),
    };

    #[cfg(feature = "bevy_ci_testing")]
    app.insert_resource(bevy::picking::input::PointerInputSettings {
        is_mouse_enabled: false,
        is_touch_enabled: false,
    })
    .add_systems(Update, helpers::switch_scene_in_ci::<Scene>);

    app.run();
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash, States, Default)]
enum Scene {
    #[default]
    /// Actions and Toggles
    Buttons,
    Checkboxes,
    Radios,
    ToggleSwitches,
    DisclosureToggles,
    /// Inputs & Value Entry
    Sliders,
    NumberInputs,
}

impl Scene {
    const ALL_ORDERED: &'static [Scene] = &[
        Scene::Buttons,
        Scene::Checkboxes,
        Scene::Radios,
        Scene::ToggleSwitches,
        Scene::DisclosureToggles,
        Scene::Sliders,
        Scene::NumberInputs,
    ];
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

/// Regression test for [`FeathersCheckbox`]
mod checkboxes {
    use bevy::{
        feathers::{
            controls::FeathersCheckbox,
            display::{caption, label},
            theme::ThemeBackgroundColor,
            tokens,
        },
        input_focus::{AutoFocus, InputFocusVisible},
        prelude::*,
        ui::{Checked, InteractionDisabled, Pressed},
    };

    use super::ForceHovered;

    const LABEL_WIDTH: Val = Val::Px(100.0);

    pub fn setup(mut focus_visible: ResMut<InputFocusVisible>) {
        // Needed so that the `AutoFocus` checkbox displays its focus ring.
        focus_visible.0 = true;
    }

    pub fn teardown(mut focus_visible: ResMut<InputFocusVisible>) {
        focus_visible.0 = false;
    }

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::Checkboxes})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::Checkboxes})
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
                @interaction_states()
                --
                @focus_ring()
            ]
        }
    }

    /// Every interaction state for both checked and unchecked checkboxes.
    fn interaction_states() -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
            }
            Children [
                @labeled_row("Default", bsn_list! {
                    @FeathersCheckbox {
                        @caption: bsn! { @caption("Unchecked") }
                    }
                    --
                    @FeathersCheckbox {
                        @caption: bsn! { @caption("Checked") }
                    }
                    Checked
                })
                --
                @labeled_row("Hovered", bsn_list! {
                    @FeathersCheckbox {
                        @caption: bsn! { @caption("Unchecked") }
                    }
                    ForceHovered
                    --
                    @FeathersCheckbox {
                        @caption: bsn! { @caption("Checked") }
                    }
                    Checked
                    ForceHovered
                })
                --
                @labeled_row("Pressed", bsn_list! {
                    @FeathersCheckbox {
                        @caption: bsn! { @caption("Unchecked") }
                    }
                    Pressed
                    --
                    @FeathersCheckbox {
                        @caption: bsn! { @caption("Checked") }
                    }
                    Checked
                    Pressed
                })
                --
                @labeled_row("Disabled", bsn_list! {
                    @FeathersCheckbox {
                        @caption: bsn! { @caption("Unchecked") }
                    }
                    InteractionDisabled
                    --
                    @FeathersCheckbox {
                        @caption: bsn! { @caption("Checked") }
                    }
                    Checked
                    InteractionDisabled
                })
            ]
        }
    }

    /// A checkbox displaying its focus ring.
    fn focus_ring() -> impl Scene {
        bsn! {
            @labeled_row("Focused", bsn! {
                @FeathersCheckbox
                AutoFocus
            })
        }
    }

    /// A row with a fixed-width label and a checkbox widget.
    fn labeled_row(name: &'static str, checkboxes: impl SceneList) -> impl Scene {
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
                {checkboxes}
            ]
        }
    }
}

/// Regression test for [`FeathersRadio`]
mod radios {
    use bevy::{
        feathers::{
            controls::FeathersRadio,
            display::{caption, label},
            theme::ThemeBackgroundColor,
            tokens,
        },
        input_focus::{AutoFocus, InputFocusVisible},
        prelude::*,
        ui::{Checked, InteractionDisabled, Pressed},
    };

    use super::ForceHovered;

    const LABEL_WIDTH: Val = Val::Px(100.0);

    pub fn setup(mut focus_visible: ResMut<InputFocusVisible>) {
        // Needed so that the `AutoFocus` radio displays its focus ring.
        focus_visible.0 = true;
    }

    pub fn teardown(mut focus_visible: ResMut<InputFocusVisible>) {
        focus_visible.0 = false;
    }

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::Radios})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::Radios})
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
                @interaction_states()
                --
                @focus_ring()
            ]
        }
    }

    /// Every interaction state for both checked and unchecked radios.
    fn interaction_states() -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
            }
            Children [
                @labeled_row("Default", bsn_list! {
                    @FeathersRadio {
                        @caption: bsn! { @caption("Unchecked") }
                    }
                    --
                    @FeathersRadio {
                        @caption: bsn! { @caption("Checked") }
                    }
                    Checked
                })
                --
                @labeled_row("Hovered", bsn_list! {
                    @FeathersRadio {
                        @caption: bsn! { @caption("Unchecked") }
                    }
                    ForceHovered
                    --
                    @FeathersRadio {
                        @caption: bsn! { @caption("Checked") }
                    }
                    Checked
                    ForceHovered
                })
                --
                @labeled_row("Pressed", bsn_list! {
                    @FeathersRadio {
                        @caption: bsn! { @caption("Unchecked") }
                    }
                    Pressed
                    --
                    @FeathersRadio {
                        @caption: bsn! { @caption("Checked") }
                    }
                    Checked
                    Pressed
                })
                --
                @labeled_row("Disabled", bsn_list! {
                    @FeathersRadio {
                        @caption: bsn! { @caption("Unchecked") }
                    }
                    InteractionDisabled
                    --
                    @FeathersRadio {
                        @caption: bsn! { @caption("Checked") }
                    }
                    Checked
                    InteractionDisabled
                })
            ]
        }
    }

    /// A radio button displaying its focus ring.
    fn focus_ring() -> impl Scene {
        bsn! {
            @labeled_row("Focused", bsn! {
                @FeathersRadio
                AutoFocus
            })
        }
    }

    /// A row with a fixed-width label and a radios widget.
    fn labeled_row(name: &'static str, radios: impl SceneList) -> impl Scene {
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
                {radios}
            ]
        }
    }
}

/// Regression test for [`FeathersToggleSwitch`]
mod toggle_switches {
    use bevy::{
        feathers::{
            controls::FeathersToggleSwitch, display::label, theme::ThemeBackgroundColor, tokens,
        },
        input_focus::{AutoFocus, InputFocusVisible},
        prelude::*,
        ui::{Checked, InteractionDisabled, Pressed},
    };

    use super::ForceHovered;

    const LABEL_WIDTH: Val = Val::Px(100.0);

    pub fn setup(mut focus_visible: ResMut<InputFocusVisible>) {
        // Needed so that the `AutoFocus` toggle switch displays its focus ring.
        focus_visible.0 = true;
    }

    pub fn teardown(mut focus_visible: ResMut<InputFocusVisible>) {
        focus_visible.0 = false;
    }

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::ToggleSwitches})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::ToggleSwitches})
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
                @interaction_states()
                --
                @focus_ring()
            ]
        }
    }

    /// Every interaction state for both checked and unchecked toggle switches.
    fn interaction_states() -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
            }
            Children [
                @labeled_row("Default", bsn_list! {
                    @FeathersToggleSwitch
                    --
                    @FeathersToggleSwitch
                    Checked
                })
                --
                @labeled_row("Hovered", bsn_list! {
                    @FeathersToggleSwitch
                    ForceHovered
                    --
                    @FeathersToggleSwitch
                    Checked
                    ForceHovered
                })
                --
                @labeled_row("Pressed", bsn_list! {
                    @FeathersToggleSwitch
                    Pressed
                    --
                    @FeathersToggleSwitch
                    Checked
                    Pressed
                })
                --
                @labeled_row("Disabled", bsn_list! {
                    @FeathersToggleSwitch
                    InteractionDisabled
                    --
                    @FeathersToggleSwitch
                    Checked
                    InteractionDisabled
                })
            ]
        }
    }

    /// A toggle switch displaying its focus ring.
    fn focus_ring() -> impl Scene {
        bsn! {
            @labeled_row("Focused", bsn! {
                @FeathersToggleSwitch
                AutoFocus
            })
        }
    }

    /// A row with a fixed-width label and a toggle switch widget.
    fn labeled_row(name: &'static str, toggle_switches: impl SceneList) -> impl Scene {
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
                {toggle_switches}
            ]
        }
    }
}

/// Regression test for [`FeathersDisclosureToggle`]
mod disclosure_toggles {
    use bevy::{
        feathers::{
            controls::FeathersDisclosureToggle, display::label, theme::ThemeBackgroundColor, tokens,
        },
        input_focus::{AutoFocus, InputFocusVisible},
        prelude::*,
        ui::{Checked, InteractionDisabled, Pressed},
    };

    use super::ForceHovered;

    const LABEL_WIDTH: Val = Val::Px(100.0);

    pub fn setup(mut focus_visible: ResMut<InputFocusVisible>) {
        // Needed so that the `AutoFocus` disclosure toggle displays its focus ring.
        focus_visible.0 = true;
    }

    pub fn teardown(mut focus_visible: ResMut<InputFocusVisible>) {
        focus_visible.0 = false;
    }

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::DisclosureToggles})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::DisclosureToggles})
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
                @interaction_states()
                --
                @focus_ring()
            ]
        }
    }

    /// Every interaction state for both checked and unchecked disclosure toggles.
    ///
    /// The disclosure toggle has no hover or pressed styling, so those rows are expected to look
    /// the same as the default row.
    fn interaction_states() -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
            }
            Children [
                @labeled_row("Default", bsn_list! {
                    @FeathersDisclosureToggle
                    --
                    @FeathersDisclosureToggle
                    Checked
                })
                --
                @labeled_row("Hovered", bsn_list! {
                    @FeathersDisclosureToggle
                    ForceHovered
                    --
                    @FeathersDisclosureToggle
                    Checked
                    ForceHovered
                })
                --
                @labeled_row("Pressed", bsn_list! {
                    @FeathersDisclosureToggle
                    Pressed
                    --
                    @FeathersDisclosureToggle
                    Checked
                    Pressed
                })
                --
                @labeled_row("Disabled", bsn_list! {
                    @FeathersDisclosureToggle
                    InteractionDisabled
                    --
                    @FeathersDisclosureToggle
                    Checked
                    InteractionDisabled
                })
            ]
        }
    }

    /// A disclosure toggle displaying its focus ring.
    fn focus_ring() -> impl Scene {
        bsn! {
            @labeled_row("Focused", bsn! {
                @FeathersDisclosureToggle
                AutoFocus
            })
        }
    }

    /// A row with a fixed-width label and a disclosure toggle widget.
    fn labeled_row(name: &'static str, disclosure_toggles: impl SceneList) -> impl Scene {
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
                {disclosure_toggles}
            ]
        }
    }
}

/// Regression test for [`FeathersSlider`]
mod sliders {
    use bevy::{
        feathers::{controls::FeathersSlider, display::label, theme::ThemeBackgroundColor, tokens},
        input_focus::{AutoFocus, InputFocusVisible},
        prelude::*,
        ui::{InteractionDisabled, Pressed},
        ui_widgets::{SliderPrecision, SliderValue},
    };

    use super::ForceHovered;

    const LABEL_WIDTH: Val = Val::Px(100.0);
    const SLIDER_WIDTH: Val = Val::Px(220.0);

    pub fn setup(mut focus_visible: ResMut<InputFocusVisible>) {
        // Needed so that the `AutoFocus` slider displays its focus ring.
        focus_visible.0 = true;
    }

    pub fn teardown(mut focus_visible: ResMut<InputFocusVisible>) {
        focus_visible.0 = false;
    }

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::Sliders})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::Sliders})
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
                @interaction_states()
                --
                @values_and_precision()
                --
                @focus_ring()
            ]
        }
    }

    /// Every interaction state at 50% fill so both bar and track colors are visible.
    fn interaction_states() -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
            }
            Children [
                @labeled_row("Default", bsn! {
                    @FeathersSlider { @max: 100.0 }
                    Node { width: {SLIDER_WIDTH}, flex_grow: 0.0 }
                    SliderValue(50.0)
                })
                --
                @labeled_row("Hovered", bsn! {
                    @FeathersSlider { @max: 100.0 }
                    Node { width: {SLIDER_WIDTH}, flex_grow: 0.0 }
                    SliderValue(50.0)
                    ForceHovered
                })
                --
                @labeled_row("Pressed", bsn! {
                    @FeathersSlider { @max: 100.0 }
                    Node { width: {SLIDER_WIDTH}, flex_grow: 0.0 }
                    SliderValue(50.0)
                    Pressed
                })
                --
                @labeled_row("Disabled", bsn! {
                    @FeathersSlider { @max: 100.0 }
                    Node { width: {SLIDER_WIDTH}, flex_grow: 0.0 }
                    SliderValue(50.0)
                    InteractionDisabled
                })
            ]
        }
    }

    /// Fill extremes, decimal precision, and negative ranges.
    fn values_and_precision() -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
            }
            Children [
                @labeled_row("Min", bsn! {
                    @FeathersSlider { @max: 100.0 }
                    Node { width: {SLIDER_WIDTH}, flex_grow: 0.0 }
                    SliderValue(0.0)
                })
                --
                @labeled_row("Precision", bsn! {
                    @FeathersSlider { @max: 1.0 }
                    Node { width: {SLIDER_WIDTH}, flex_grow: 0.0 }
                    SliderValue(0.5)
                    SliderPrecision(2)
                })
                --
                @labeled_row("Negative", bsn! {
                    @FeathersSlider { @min: -100.0, @max: 100.0 }
                    Node { width: {SLIDER_WIDTH}, flex_grow: 0.0 }
                    SliderValue(-25.0)
                    SliderPrecision(1)
                })
                --
                @labeled_row("Max", bsn! {
                    @FeathersSlider { @max: 100.0 }
                    Node { width: {SLIDER_WIDTH}, flex_grow: 0.0 }
                    SliderValue(100.0)
                })
            ]
        }
    }

    /// A slider displaying its focus ring.
    fn focus_ring() -> impl Scene {
        bsn! {
            @labeled_row("Focused", bsn! {
                @FeathersSlider { @max: 100.0 }
                Node { width: {SLIDER_WIDTH}, flex_grow: 0.0 }
                SliderValue(50.0)
                AutoFocus
            })
        }
    }

    /// A row with a fixed-width label and a slider widget.
    fn labeled_row(name: &'static str, slider: impl SceneList) -> impl Scene {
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
                {slider}
            ]
        }
    }
}

/// Regression test for [`FeathersNumberInput`].
mod number_inputs {
    use bevy::{
        feathers::{
            controls::{
                FeathersNumberInput, FeathersTextInput, HardLimit, LengthMeters,
                NumberInputPrecision, NumberInputUnits, SoftLimit,
            },
            display::label,
            theme::ThemeBackgroundColor,
            tokens,
        },
        prelude::*,
        ui::InteractionDisabled,
        ui_widgets::NumericValue,
    };

    use super::ForceHovered;

    const LABEL_WIDTH: Val = Val::Px(100.0);
    const INPUT_WIDTH: Val = Val::Px(140.0);

    // Number inputs observe hover on the editable child, not the container.
    pub fn mark_hovered_inputs(
        inputs: Query<(), (With<FeathersNumberInput>, With<ForceHovered>)>,
        text_inputs: Query<(Entity, &ChildOf), With<FeathersTextInput>>,
        mut commands: Commands,
    ) {
        for (entity, parent) in &text_inputs {
            if inputs.contains(parent.parent()) {
                commands.entity(entity).insert(ForceHovered);
            }
        }
    }

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::NumberInputs})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::NumberInputs})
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
                @interaction_states()
                --
                @values_and_limits()
            ]
        }
    }

    /// Compare default, hovered, and disabled inputs in the same row.
    fn interaction_states() -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
            }
            Children [
                @interaction_row("Default", || bsn! {})
                --
                @interaction_row("Hovered", || bsn! { ForceHovered })
                --
                @interaction_row("Disabled", || bsn! { InteractionDisabled })
            ]
        }
    }

    /// Compare plain, axis-labeled, and internally labeled inputs in the same state.
    fn interaction_row<S: Scene>(name: &'static str, state: impl Fn() -> S) -> impl Scene {
        labeled_row(
            name,
            bsn_list! {
                @FeathersNumberInput
                @field(50.0)
                @{state()}
                --
                @FeathersNumberInput {
                    @sigil_color: tokens::TEXT_INPUT_X_AXIS,
                    @label_text: "X",
                }
                @field(50.0)
                @{state()}
                --
                @FeathersNumberInput {
                    @interior_label_text: "Size",
                }
                @field(50.0)
                @{state()}
            },
        )
    }

    /// Compare precision, units, negative values, and limits.
    fn values_and_limits() -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
            }
            Children [
                @labeled_row("Precision", bsn! {
                    @FeathersNumberInput
                    @field(12.3456)
                    NumberInputPrecision(4)
                })
                --
                @labeled_row("Units", bsn! {
                    @FeathersNumberInput
                    @field(2.5)
                    NumberInputUnits::new(&LengthMeters)
                })
                --
                @labeled_row("Negative", bsn! {
                    @FeathersNumberInput
                    @field(-25.0)
                })
                --
                @labeled_row("Soft limit", bsn! {
                    @FeathersNumberInput
                    @field(40.0)
                    SoftLimit::f32(0.0..=100.0)
                })
                --
                // Hover at each hard limit to show only the available chevron.
                @labeled_row("Hard min", bsn! {
                    @FeathersNumberInput
                    @field(0.0)
                    HardLimit::f32(0.0..=100.0)
                    ForceHovered
                })
                --
                @labeled_row("Hard max", bsn! {
                    @FeathersNumberInput
                    @field(100.0)
                    HardLimit::f32(0.0..=100.0)
                    ForceHovered
                })
            ]
        }
    }

    /// A number input with a fixed width and a given value.
    fn field(value: f32) -> impl Scene {
        bsn! {
            Node { width: {INPUT_WIDTH}, flex_grow: 0.0 }
            NumericValue::F32(value)
        }
    }

    /// A row with a fixed-width label and a number input widget.
    fn labeled_row(name: &'static str, number_inputs: impl SceneList) -> impl Scene {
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
                {number_inputs}
            ]
        }
    }
}
