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
    .add_systems(OnEnter(Scene::ColorSwatches), color_swatches::scene.spawn())
    .add_systems(
        OnEnter(Scene::ColorSwatchGrids),
        (color_swatch_grids::setup, color_swatch_grids::scene.spawn()),
    )
    .add_systems(
        OnExit(Scene::ColorSwatchGrids),
        color_swatch_grids::teardown,
    )
    .add_systems(
        Update,
        color_swatch_grids::fill.run_if(in_state(Scene::ColorSwatchGrids)),
    )
    .add_systems(
        OnEnter(Scene::ColorSliders),
        (color_sliders::setup, color_sliders::scene.spawn()),
    )
    .add_systems(OnExit(Scene::ColorSliders), color_sliders::teardown)
    .add_systems(OnEnter(Scene::ColorPlanes), color_planes::scene.spawn())
    .add_systems(OnEnter(Scene::ColorWheels), color_wheels::scene.spawn())
    .add_systems(OnEnter(Scene::ColorInputs), color_inputs::scene.spawn())
    .add_systems(
        OnEnter(Scene::ColorInputPopup),
        (
            color_input_popup::setup_wheel,
            color_input_popup::scene_wheel.spawn(),
        ),
    )
    .add_systems(OnExit(Scene::ColorInputPopup), color_input_popup::teardown)
    .add_systems(
        OnEnter(Scene::ColorInputPopupRgb),
        (
            color_input_popup::setup_rgb,
            color_input_popup::scene_rgb.spawn(),
        ),
    )
    .add_systems(
        OnExit(Scene::ColorInputPopupRgb),
        color_input_popup::teardown,
    )
    .add_systems(
        Update,
        color_input_popup::open
            .run_if(in_state(Scene::ColorInputPopup).or_else(in_state(Scene::ColorInputPopupRgb))),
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
    /// Color Controls
    ColorSwatches,
    ColorSwatchGrids,
    ColorSliders,
    ColorPlanes,
    ColorWheels,
    ColorInputs,
    ColorInputPopup,
    ColorInputPopupRgb,
}

impl Scene {
    const ALL_ORDERED: &'static [Scene] = &[
        Scene::Buttons,
        Scene::Checkboxes,
        Scene::Radios,
        Scene::ToggleSwitches,
        Scene::DisclosureToggles,
        Scene::Sliders,
        Scene::ColorSwatches,
        Scene::ColorSwatchGrids,
        Scene::ColorSliders,
        Scene::ColorPlanes,
        Scene::ColorWheels,
        Scene::ColorInputs,
        Scene::ColorInputPopup,
        Scene::ColorInputPopupRgb,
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

/// Regression test for [`FeathersColorSwatch`]
mod color_swatches {
    use bevy::{
        feathers::{
            controls::{ColorSwatchValue, FeathersColorSwatch},
            display::label,
            rounded_corners::RoundedCorners,
            theme::ThemeBackgroundColor,
            tokens,
        },
        prelude::*,
    };

    const LABEL_WIDTH: Val = Val::Px(140.0);
    const SWATCH_WIDTH: Val = Val::Px(64.0);
    const OPAQUE: Color = Color::srgb(0.8, 0.2, 0.2);
    const TRANSLUCENT: Color = Color::srgba(0.8, 0.2, 0.2, 0.5);

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::ColorSwatches})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::ColorSwatches})
            Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
            }
            ThemeBackgroundColor(tokens::WINDOW_BG)
            Children [
                Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(8),
                }
                Children [
                    @labeled_row("Opaque", bsn! {
                        @FeathersColorSwatch
                        Node { width: {SWATCH_WIDTH} }
                        ColorSwatchValue({OPAQUE})
                    })
                    --
                    @labeled_row("Semi-transparent", bsn! {
                        @FeathersColorSwatch
                        Node { width: {SWATCH_WIDTH} }
                        ColorSwatchValue({TRANSLUCENT})
                    })
                    --
                    @labeled_row("Transparent", bsn! {
                        @FeathersColorSwatch
                        Node { width: {SWATCH_WIDTH} }
                        ColorSwatchValue({Color::NONE})
                    })
                    --
                    @labeled_row("Split 50%", bsn! {
                        @FeathersColorSwatch { @opaque_color_percentage: 50.0 }
                        Node { width: {SWATCH_WIDTH} }
                        ColorSwatchValue({TRANSLUCENT})
                    })
                    --
                    @labeled_row("Corners", bsn! {
                        Node { column_gap: px(1) }
                        Children [
                            @FeathersColorSwatch { @corners: RoundedCorners::Left }
                            Node { width: {SWATCH_WIDTH} }
                            ColorSwatchValue({OPAQUE})
                            --
                            @FeathersColorSwatch { @corners: RoundedCorners::None }
                            Node { width: {SWATCH_WIDTH} }
                            ColorSwatchValue({OPAQUE})
                            --
                            @FeathersColorSwatch { @corners: RoundedCorners::Right }
                            Node { width: {SWATCH_WIDTH} }
                            ColorSwatchValue({OPAQUE})
                        ]
                    })
                    --
                    @labeled_row("Radius 0 / 12", bsn! {
                        Node { column_gap: px(8) }
                        Children [
                            @FeathersColorSwatch { @border_radius: 0.0 }
                            Node { width: {SWATCH_WIDTH} }
                            ColorSwatchValue({OPAQUE})
                            --
                            @FeathersColorSwatch { @border_radius: 12.0 }
                            Node { width: {SWATCH_WIDTH} }
                            ColorSwatchValue({OPAQUE})
                        ]
                    })
                ]
            ]
        }
    }

    /// A row with a fixed-width label and a widget.
    fn labeled_row(name: &'static str, widget: impl SceneList) -> impl Scene {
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
                {widget}
            ]
        }
    }
}

/// Regression test for [`FeathersColorSwatchGrid`]
mod color_swatch_grids {
    use bevy::{
        feathers::{
            controls::{ColorSwatchGridUpdate, FeathersColorSwatchGrid},
            display::label,
            theme::ThemeBackgroundColor,
            tokens,
        },
        input_focus::{AutoFocus, InputFocusVisible},
        prelude::*,
    };

    const LABEL_WIDTH: Val = Val::Px(140.0);
    const GRID_WIDTH: Val = Val::Px(240.0);

    /// Eight opaque hues followed by the same hues at 40% alpha.
    const PALETTE: [Color; 16] = [
        Color::srgb(0.9, 0.2, 0.2),
        Color::srgb(0.9, 0.5, 0.1),
        Color::srgb(0.9, 0.9, 0.2),
        Color::srgb(0.3, 0.8, 0.3),
        Color::srgb(0.2, 0.8, 0.8),
        Color::srgb(0.2, 0.4, 0.9),
        Color::srgb(0.6, 0.3, 0.9),
        Color::srgb(0.9, 0.3, 0.7),
        Color::srgba(0.9, 0.2, 0.2, 0.4),
        Color::srgba(0.9, 0.5, 0.1, 0.4),
        Color::srgba(0.9, 0.9, 0.2, 0.4),
        Color::srgba(0.3, 0.8, 0.3, 0.4),
        Color::srgba(0.2, 0.8, 0.8, 0.4),
        Color::srgba(0.2, 0.4, 0.9, 0.4),
        Color::srgba(0.6, 0.3, 0.9, 0.4),
        Color::srgba(0.9, 0.3, 0.7, 0.4),
    ];

    /// How [`fill`] populates a grid: the first `count` colors of [`PALETTE`], with the
    /// `selected` one (if any) showing the selection ring.
    #[derive(Component, Default, Clone)]
    pub struct GridFill {
        count: usize,
        selected: Option<usize>,
    }

    pub fn setup(mut focus_visible: ResMut<InputFocusVisible>) {
        // Needed so that the `AutoFocus` grid displays its focus ring.
        focus_visible.0 = true;
    }

    pub fn teardown(mut focus_visible: ResMut<InputFocusVisible>) {
        focus_visible.0 = false;
    }

    /// Grids start empty; their cells are only created by `ColorSwatchGridUpdate::update`.
    pub fn fill(
        q_grids: Query<(Entity, &GridFill), Added<FeathersColorSwatchGrid>>,
        mut grid_update: ColorSwatchGridUpdate,
    ) {
        for (grid, fill) in &q_grids {
            let colors = &PALETTE[..fill.count];
            grid_update.update(grid, colors, fill.selected.map(|i| colors[i]));
        }
    }

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::ColorSwatchGrids})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::ColorSwatchGrids})
            Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                row_gap: px(16),
            }
            ThemeBackgroundColor(tokens::WINDOW_BG)
            Children [
                // Opaque and semi-transparent swatches, one selected, and four empty cells.
                @labeled_row("Mixed, selected", bsn! {
                    @FeathersColorSwatchGrid {
                        size: UVec2::new(8, 2),
                    }
                    Node { width: {GRID_WIDTH} }
                    GridFill { count: 12, selected: {Some(2)} }
                })
                --
                @labeled_row("Split 50%", bsn! {
                    @FeathersColorSwatchGrid {
                        size: UVec2::new(8, 2),
                        opaque_color_percentage: 50.0,
                    }
                    Node { width: {GRID_WIDTH} }
                    GridFill { count: 16, selected: {None} }
                })
                --
                @labeled_row("Focused", bsn! {
                    @FeathersColorSwatchGrid {
                        size: UVec2::new(8, 1),
                    }
                    Node { width: {GRID_WIDTH} }
                    GridFill { count: 8, selected: {None} }
                    AutoFocus
                })
            ]
        }
    }

    /// A row with a fixed-width label and a widget.
    fn labeled_row(name: &'static str, widget: impl SceneList) -> impl Scene {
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
                {widget}
            ]
        }
    }
}

/// Regression test for [`FeathersColorSlider`]
mod color_sliders {
    use bevy::{
        feathers::{
            controls::{ColorChannel, FeathersColorSlider, SliderBaseColor},
            display::label,
            theme::ThemeBackgroundColor,
            tokens,
        },
        input_focus::{AutoFocus, InputFocusVisible},
        prelude::*,
    };

    const LABEL_WIDTH: Val = Val::Px(140.0);
    const SLIDER_WIDTH: Val = Val::Px(220.0);
    // Non-white so saturation and hue gradients are visible.
    const BASE: Color = Color::srgb(0.2, 0.6, 0.9);

    pub fn setup(mut focus_visible: ResMut<InputFocusVisible>) {
        // Needed so that the `AutoFocus` slider displays its focus ring.
        focus_visible.0 = true;
    }

    pub fn teardown(mut focus_visible: ResMut<InputFocusVisible>) {
        focus_visible.0 = false;
    }

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::ColorSliders})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::ColorSliders})
            Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                row_gap: px(8),
            }
            ThemeBackgroundColor(tokens::WINDOW_BG)
            Children [
                @slider_row("Red (min)", ColorChannel::Red, 0.0)
                --
                @slider_row("Green (mid)", ColorChannel::Green, 0.5)
                --
                @slider_row("Blue (max)", ColorChannel::Blue, 1.0)
                --
                @slider_row("HSL Hue", ColorChannel::HslHue, 180.0)
                --
                @slider_row("HSL Saturation", ColorChannel::HslSaturation, 0.5)
                --
                @slider_row("HSL Lightness", ColorChannel::HslLightness, 0.5)
                --
                @slider_row("OkHSL Hue", ColorChannel::OkhslHue, 90.0)
                --
                @slider_row("OkHSL Saturation", ColorChannel::OkhslSaturation, 1.0)
                --
                @slider_row("OkHSL Lightness", ColorChannel::OkhslLightness, 0.0)
                --
                @slider_row("Alpha", ColorChannel::Alpha, 0.5)
                --
                @focus_ring()
            ]
        }
    }

    /// A labeled color slider for one channel.
    fn slider_row(name: &'static str, channel: ColorChannel, value: f32) -> impl Scene {
        labeled_row(
            name,
            bsn! {
                @FeathersColorSlider { @channel: channel, @value: value }
                Node { width: {SLIDER_WIDTH}, flex_grow: 0.0 }
                SliderBaseColor({BASE})
            },
        )
    }

    /// A color slider displaying its focus ring.
    fn focus_ring() -> impl Scene {
        labeled_row(
            "Focused",
            bsn! {
                @FeathersColorSlider { @channel: ColorChannel::Red, @value: 0.5 }
                Node { width: {SLIDER_WIDTH}, flex_grow: 0.0 }
                SliderBaseColor({BASE})
                AutoFocus
            },
        )
    }

    /// A row with a fixed-width label and a widget.
    fn labeled_row(name: &'static str, widget: impl SceneList) -> impl Scene {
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
                {widget}
            ]
        }
    }
}

/// Regression test for [`FeathersColorPlane`]
mod color_planes {
    use bevy::{
        feathers::{
            controls::{ColorPlaneValue, FeathersColorPlane},
            display::label,
            theme::ThemeBackgroundColor,
            tokens,
        },
        prelude::*,
    };

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::ColorPlanes})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::ColorPlanes})
            Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                justify_content: JustifyContent::Center,
                align_content: AlignContent::Center,
                column_gap: px(16),
                row_gap: px(16),
            }
            ThemeBackgroundColor(tokens::WINDOW_BG)
            Children [
                // Off-center thumbs, and a non-default fixed `z` channel so the gradient isn't flat.
                @labeled_plane("RedGreen", bsn! {
                    @FeathersColorPlane::RedGreen
                    Node { height: px(160) }
                    ColorPlaneValue({Vec3::new(0.25, 0.75, 0.5)})
                })
                --
                @labeled_plane("HueSaturation", bsn! {
                    @FeathersColorPlane::HueSaturation
                    Node { height: px(160) }
                    ColorPlaneValue({Vec3::new(0.6, 0.8, 0.4)})
                })
                --
                @labeled_plane("HueLightness", bsn! {
                    @FeathersColorPlane::HueLightness
                    Node { height: px(160) }
                    ColorPlaneValue({Vec3::new(0.1, 0.3, 0.8)})
                })
                --
                @labeled_plane("OkhslHueSaturation", bsn! {
                    @FeathersColorPlane::OkhslHueSaturation
                    Node { height: px(160) }
                    ColorPlaneValue({Vec3::new(0.75, 0.5, 0.7)})
                })
                --
                @labeled_plane("OkhslHueLightness", bsn! {
                    @FeathersColorPlane::OkhslHueLightness
                    Node { height: px(160) }
                    ColorPlaneValue({Vec3::new(0.4, 0.6, 0.9)})
                })
            ]
        }
    }

    /// A label above a color plane.
    fn labeled_plane(name: &'static str, plane: impl SceneList) -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                width: px(220),
            }
            Children [
                @label(name)
                --
                {plane}
            ]
        }
    }
}

/// Regression test for [`FeathersColorWheel`]
mod color_wheels {
    use bevy::{
        feathers::{
            controls::{ColorWheelValue, FeathersColorWheel},
            display::label,
            theme::ThemeBackgroundColor,
            tokens,
        },
        prelude::*,
    };

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::ColorWheels})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::ColorWheels})
            Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                column_gap: px(24),
            }
            ThemeBackgroundColor(tokens::WINDOW_BG)
            Children [
                // Different hues move the ring thumb; whiteness/blackness move the triangle thumb.
                @labeled_wheel("Pure red", 0.0, 0.0, 0.0)
                --
                @labeled_wheel("Green, muted", 120.0, 0.3, 0.2)
                --
                @labeled_wheel("Blue, whitish", 240.0, 0.6, 0.1)
                --
                @labeled_wheel("Magenta, dark", 300.0, 0.1, 0.7)
            ]
        }
    }

    /// A label above a color wheel with the given value.
    fn labeled_wheel(name: &'static str, hue: f32, whiteness: f32, blackness: f32) -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
            }
            Children [
                @label(name)
                --
                @FeathersColorWheel
                Node { height: px(200) }
                ColorWheelValue { hue: hue, whiteness: whiteness, blackness: blackness }
            ]
        }
    }
}

/// Regression test for [`FeathersColorInput`], closed
mod color_inputs {
    use bevy::{
        feathers::{
            controls::{ColorInputValue, FeathersColorInput},
            display::label,
            theme::ThemeBackgroundColor,
            tokens,
        },
        prelude::*,
    };

    const LABEL_WIDTH: Val = Val::Px(140.0);

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::ColorInputs})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::ColorInputs})
            Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                row_gap: px(8),
            }
            ThemeBackgroundColor(tokens::WINDOW_BG)
            Children [
                @labeled_row("Opaque", bsn! {
                    @FeathersColorInput
                    ColorInputValue({Color::srgb(0.8, 0.2, 0.2)})
                })
                --
                @labeled_row("Semi-transparent", bsn! {
                    @FeathersColorInput
                    ColorInputValue({Color::srgba(0.8, 0.2, 0.2, 0.5)})
                })
                --
                @labeled_row("Split 50%", bsn! {
                    @FeathersColorInput { @opaque_color_percentage: 50.0 }
                    ColorInputValue({Color::srgba(0.8, 0.2, 0.2, 0.5)})
                })
            ]
        }
    }

    /// A row with a fixed-width label and a widget.
    fn labeled_row(name: &'static str, widget: impl SceneList) -> impl Scene {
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
                {widget}
            ]
        }
    }
}

/// Regression test for [`FeathersColorInput`], with its picker popup open in each mode that
/// shows different controls: Wheel (wheel, HSL sliders) and RGB (plane, RGB sliders, hex input)
mod color_input_popup {
    use bevy::{
        feathers::{
            controls::{ColorInputMode, ColorInputSettings, ColorInputValue, FeathersColorInput},
            theme::ThemeBackgroundColor,
            tokens,
        },
        input_focus::tab_navigation::NavAction,
        prelude::*,
        ui_widgets::{MenuAction, MenuEvent},
    };

    /// Marks the color input whose popup [`open`] opens as soon as it spawns.
    #[derive(Component, Default, Clone)]
    pub struct OpenOnSpawn;

    pub fn setup_wheel(settings: ResMut<ColorInputSettings>) {
        pin_settings(settings, ColorInputMode::Wheel);
    }

    pub fn setup_rgb(settings: ResMut<ColorInputSettings>) {
        pin_settings(settings, ColorInputMode::RGPlane);
    }

    /// `ColorInputSettings` is global, so pin the mode and recent colors for each scene.
    fn pin_settings(mut settings: ResMut<ColorInputSettings>, mode: ColorInputMode) {
        *settings = ColorInputSettings {
            mode,
            recent_colors: vec![
                Color::srgb(0.9, 0.2, 0.2),
                Color::srgb(0.9, 0.5, 0.1),
                Color::srgb(0.3, 0.8, 0.3),
                Color::srgb(0.2, 0.4, 0.9),
                Color::srgba(0.6, 0.3, 0.9, 0.4),
            ],
        };
    }

    pub fn teardown(mut settings: ResMut<ColorInputSettings>) {
        *settings = default();
    }

    pub fn open(q_inputs: Query<Entity, Added<OpenOnSpawn>>, mut commands: Commands) {
        for input in &q_inputs {
            commands.trigger(MenuEvent {
                source: input,
                action: MenuAction::Open(NavAction::First),
            });
        }
    }

    pub fn scene_wheel() -> impl SceneList {
        scene(super::Scene::ColorInputPopup)
    }

    pub fn scene_rgb() -> impl SceneList {
        scene(super::Scene::ColorInputPopupRgb)
    }

    fn scene(state: super::Scene) -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({state})
            Camera2d
            --
            DespawnOnExit<super::Scene>({state})
            Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                // Leave room below the button for the popup.
                padding: UiRect::top(px(16)),
            }
            ThemeBackgroundColor(tokens::WINDOW_BG)
            Children [
                @FeathersColorInput
                ColorInputValue({Color::srgba(0.2, 0.6, 0.9, 0.8)})
                OpenOnSpawn
            ]
        }
    }
}
