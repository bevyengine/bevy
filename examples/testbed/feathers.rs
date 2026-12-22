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
        OnEnter(Scene::Sliders),
        (sliders::setup, sliders::scene.spawn()),
    )
    .add_systems(OnExit(Scene::Sliders), sliders::teardown)
    .add_systems(OnEnter(Scene::Panes), panes::scene.spawn())
    .add_systems(OnEnter(Scene::Surfaces), surfaces::scene.spawn())
    .add_systems(OnEnter(Scene::Labels), labels::scene.spawn())
    .add_systems(OnEnter(Scene::Icons), icons::scene.spawn())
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
    /// Inputs & Value Entry
    Sliders,
    /// Containers, Surfaces & Display
    Panes,
    Surfaces,
    Labels,
    Icons,
}

impl Scene {
    const ALL_ORDERED: &'static [Scene] = &[
        Scene::Buttons,
        Scene::Checkboxes,
        Scene::Radios,
        Scene::ToggleSwitches,
        Scene::Sliders,
        Scene::Panes,
        Scene::Surfaces,
        Scene::Labels,
        Scene::Icons,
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

/// Regression test for `pane`, `pane_header`, `pane_header_divider`, `pane_body` and `flex_spacer`
mod panes {
    use bevy::{
        feathers::{
            constants::icons,
            containers::{flex_spacer, pane, pane_body, pane_header, pane_header_divider},
            controls::{ButtonVariant, FeathersButton, FeathersToolButton},
            display::{caption, icon, label, label_dim},
            theme::ThemeBackgroundColor,
            tokens,
        },
        prelude::*,
    };

    const BUTTON_WIDTH: Val = Val::Px(120.0);

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::Panes})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::Panes})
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
                // The same pane at two widths: the flex spacer should keep the
                // tool button against the right edge in both.
                @titled_pane(px(320))
                --
                @titled_pane(px(480))
            ]
        }
    }

    /// A pane with a title, a divider, a section caption and a trailing tool button in its
    /// header, and some content in its body.
    fn titled_pane(width: Val) -> impl Scene {
        bsn! {
            @pane()
            Node { width: {width} }
            Children [
                @pane_header() Children [
                    @caption("Pane Title")
                    --
                    @pane_header_divider()
                    --
                    @caption("Section")
                    --
                    @flex_spacer()
                    --
                    @FeathersToolButton {
                        @variant: ButtonVariant::Plain,
                        @caption: bsn! { @icon(icons::X) },
                    }
                ]
                --
                @pane_body() Children [
                    @label("Pane body")
                    --
                    @label_dim("Child content")
                    --
                    @FeathersButton {
                        @caption: bsn! { @caption("Button") },
                    }
                    Node { width: {BUTTON_WIDTH}, align_self: AlignSelf::Start }
                ]
            ]
        }
    }
}

/// Regression test for the surface levels of `pane`, `subpane` and `group`
mod surfaces {
    use bevy::{
        feathers::{
            containers::{
                flex_spacer, group, group_body, group_header, pane, pane_body, pane_header,
                subpane, subpane_body, subpane_header,
            },
            controls::{FeathersButton, FeathersSlider},
            display::{caption, label_small},
            theme::ThemeBackgroundColor,
            tokens,
        },
        prelude::*,
        ui_widgets::SliderValue,
    };

    const PANE_WIDTH: Val = Val::Px(560.0);
    const LEVEL_WIDTH: Val = Val::Px(50.0);
    const BUTTON_WIDTH: Val = Val::Px(80.0);
    const SLIDER_WIDTH: Val = Val::Px(140.0);

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::Surfaces})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::Surfaces})
            Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
            }
            ThemeBackgroundColor(tokens::WINDOW_BG)
            Children [ @nested_surfaces() ]
        }
    }

    /// A pane holding a subpane holding a group. The same reference controls sit at every level,
    /// so the colors each `ThemeContext` gives them can be compared at a glance.
    fn nested_surfaces() -> impl Scene {
        bsn! {
            @pane()
            Node { width: {PANE_WIDTH} }
            Children [
                @pane_header() Children [
                    @caption("Pane")
                    --
                    @flex_spacer()
                    --
                    @reference_controls("Base")
                ]
                --
                @pane_body() Children [
                    @reference_controls("Higher")
                    --
                    @subpane() Children [
                        @subpane_header() Children [
                            @caption("Subpane")
                            --
                            @flex_spacer()
                            --
                            @reference_controls("Highest")
                        ]
                        --
                        @subpane_body() Children [
                            @reference_controls("Higher")
                            --
                            @group() Children [
                                @group_header() Children [
                                    @caption("Group")
                                ]
                                --
                                @group_body() Children [
                                    @reference_controls("Highest")
                                ]
                            ]
                        ]
                    ]
                ]
            ]
        }
    }

    /// The surface level's name, a button and a half-filled slider.
    fn reference_controls(level: &'static str) -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
            }
            Children [
                Node { width: {LEVEL_WIDTH} }
                Children [ @label_small(level) ]
                --
                @FeathersButton {
                    @caption: bsn! { @caption("Button") },
                }
                Node { width: {BUTTON_WIDTH} }
                --
                @FeathersSlider { @max: 100.0 }
                Node { width: {SLIDER_WIDTH}, flex_grow: 0.0 }
                SliderValue(50.0)
            ]
        }
    }
}

/// Regression test for `label`, `label_dim`, `label_small` and `caption`
mod labels {
    use bevy::{
        feathers::{
            controls::FeathersButton,
            display::{caption, label, label_dim, label_small},
            theme::ThemeBackgroundColor,
            tokens,
        },
        prelude::*,
        ui::InteractionDisabled,
    };

    const LABEL_WIDTH: Val = Val::Px(100.0);
    const BUTTON_WIDTH: Val = Val::Px(140.0);

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::Labels})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::Labels})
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
                @specimens()
                --
                @inherited_captions()
            ]
        }
    }

    /// Each label style, one per row.
    fn specimens() -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
            }
            Children [
                @labeled_row("Main", bsn! { @label("Main Label") })
                --
                @labeled_row("Dimmed", bsn! { @label_dim("Dimmed Label") })
                --
                @labeled_row("Small", bsn! { @label_small("Small Label") })
            ]
        }
    }

    /// A caption takes its color from its parent, so the same caption is shown in an enabled
    /// and a disabled button.
    fn inherited_captions() -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
            }
            Children [
                @labeled_row("Enabled", bsn! {
                    @FeathersButton {
                        @caption: bsn! { @caption("Inherited Caption") },
                    }
                    Node { width: {BUTTON_WIDTH} }
                })
                --
                @labeled_row("Disabled", bsn! {
                    @FeathersButton {
                        @caption: bsn! { @caption("Inherited Caption") },
                    }
                    Node { width: {BUTTON_WIDTH} }
                    InteractionDisabled
                })
            ]
        }
    }

    /// A row with a fixed-width label and a specimen.
    fn labeled_row(name: &'static str, specimen: impl SceneList) -> impl Scene {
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
                {specimen}
            ]
        }
    }
}

/// Regression test for `icon` and `icon_untinted`
mod icons {
    use bevy::{
        feathers::{
            constants::icons,
            controls::{ButtonVariant, FeathersToolButton},
            display::{icon, icon_untinted, label},
            theme::{InheritableThemeTextColor, ThemeBackgroundColor},
            tokens,
        },
        prelude::*,
        ui::InteractionDisabled,
    };

    const LABEL_WIDTH: Val = Val::Px(100.0);

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::Icons})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::Icons})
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
                @tinted()
                --
                @untinted()
            ]
        }
    }

    /// Every icon, tinted by the text color of the context it is in.
    fn tinted() -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
            }
            Children [
                @labeled_row("Default", bsn_list! {
                    @icon_button(icons::CHEVRON_DOWN, ButtonVariant::Normal)
                    --
                    @icon_button(icons::CHEVRON_RIGHT, ButtonVariant::Normal)
                    --
                    @icon_button(icons::GRIP_VERTICAL, ButtonVariant::Normal)
                    --
                    @icon_button(icons::X, ButtonVariant::Normal)
                })
                --
                @labeled_row("Disabled", bsn_list! {
                    @icon_button(icons::CHEVRON_DOWN, ButtonVariant::Normal)
                    InteractionDisabled
                    --
                    @icon_button(icons::CHEVRON_RIGHT, ButtonVariant::Normal)
                    InteractionDisabled
                    --
                    @icon_button(icons::GRIP_VERTICAL, ButtonVariant::Normal)
                    InteractionDisabled
                    --
                    @icon_button(icons::X, ButtonVariant::Normal)
                    InteractionDisabled
                })
                --
                @labeled_row("Primary", bsn_list! {
                    @icon_button(icons::CHEVRON_DOWN, ButtonVariant::Primary)
                    --
                    @icon_button(icons::CHEVRON_RIGHT, ButtonVariant::Primary)
                    --
                    @icon_button(icons::GRIP_VERTICAL, ButtonVariant::Primary)
                    --
                    @icon_button(icons::X, ButtonVariant::Primary)
                })
                --
                @labeled_row("Accent", bsn! {
                    Node {
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                    }
                    InheritableThemeTextColor(tokens::TEXT_ACCENT)
                    Children [
                        @icon(icons::CHEVRON_DOWN)
                        --
                        @icon(icons::CHEVRON_RIGHT)
                        --
                        @icon(icons::GRIP_VERTICAL)
                        --
                        @icon(icons::X)
                    ]
                })
            ]
        }
    }

    /// Untinted icons keep the colors of their document, even in a primary or disabled button.
    fn untinted() -> impl Scene {
        bsn! {
            @labeled_row("Untinted", bsn_list! {
                @untinted_icon_button(icons::X, ButtonVariant::Normal)
                --
                @untinted_icon_button(icons::X, ButtonVariant::Primary)
                --
                @untinted_icon_button(icons::X, ButtonVariant::Normal)
                InteractionDisabled
            })
        }
    }

    /// A tool button showing an icon tinted by the button's text color.
    fn icon_button(svg: &'static str, variant: ButtonVariant) -> impl Scene {
        bsn! {
            @FeathersToolButton {
                @variant: {variant},
                @caption: bsn! { @icon(svg) },
            }
        }
    }

    /// A tool button showing an icon that ignores the button's text color.
    fn untinted_icon_button(svg: &'static str, variant: ButtonVariant) -> impl Scene {
        bsn! {
            @FeathersToolButton {
                @variant: {variant},
                @caption: bsn! { @icon_untinted(svg) },
            }
        }
    }

    /// A row with a fixed-width label and its icons.
    fn labeled_row(name: &'static str, content: impl SceneList) -> impl Scene {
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
                {content}
            ]
        }
    }
}
