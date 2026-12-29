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
    .add_systems(
        OnEnter(Scene::ListViews),
        (list_views::setup, list_views::scene.spawn()),
    )
    .add_systems(OnExit(Scene::ListViews), list_views::teardown)
    .add_systems(
        OnEnter(Scene::TreeViews),
        (tree_views::setup, tree_views::scene.spawn()),
    )
    .add_systems(OnExit(Scene::TreeViews), tree_views::teardown)
    .add_systems(
        Update,
        tree_views::select_marked_items.run_if(in_state(Scene::TreeViews)),
    )
    .add_systems(OnEnter(Scene::Scrollbars), scrollbars::scene.spawn())
    // Picking updates `Hovered` in `PickingSystems::Hover`, and feathers restyles widgets in
    // `PickingSystems::Last`, so overriding it in between makes the override visible.
    .add_systems(PreUpdate, force_hovered.in_set(PickingSystems::PostHover))
    .add_systems(Update, force_hovered_descendants)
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
    /// Collections & Scrolling
    ListViews,
    TreeViews,
    Scrollbars,
}

impl Scene {
    const ALL_ORDERED: &'static [Scene] = &[
        Scene::Buttons,
        Scene::Checkboxes,
        Scene::Radios,
        Scene::ToggleSwitches,
        Scene::Sliders,
        Scene::ListViews,
        Scene::TreeViews,
        Scene::Scrollbars,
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

/// Marker for widgets that track [`Hovered`] on an entity below them rather than on themselves,
/// such as the thumb of a scrollbar or the header line of a tree item. Makes every descendant
/// that tracks [`Hovered`] always appear hovered.
#[derive(Component, Default, Clone)]
struct ForceHoveredDescendants;

/// Adds [`ForceHovered`] to the descendants of [`ForceHoveredDescendants`] entities that track
/// [`Hovered`].
fn force_hovered_descendants(
    q_roots: Query<Entity, With<ForceHoveredDescendants>>,
    q_children: Query<&Children>,
    q_hovered: Query<(), (With<Hovered>, Without<ForceHovered>)>,
    mut commands: Commands,
) {
    for root in &q_roots {
        for descendant in q_children.iter_descendants(root) {
            if q_hovered.contains(descendant) {
                commands.entity(descendant).insert(ForceHovered);
            }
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

/// Regression test for [`FeathersListView`] and [`FeathersListRow`]
mod list_views {
    use bevy::{
        feathers::{
            controls::{FeathersListRow, FeathersListView},
            display::{caption, label},
            theme::ThemeBackgroundColor,
            tokens,
        },
        input_focus::{AutoFocus, InputFocusVisible},
        prelude::*,
        ui::{InteractionDisabled, Selected},
    };

    use super::ForceHovered;

    const LABEL_WIDTH: Val = Val::Px(100.0);
    const LIST_WIDTH: Val = Val::Px(200.0);
    /// Shorter than the rows of the overflowing list, so that its scrollbar shows.
    const OVERFLOW_HEIGHT: Val = Val::Px(100.0);

    pub fn setup(mut focus_visible: ResMut<InputFocusVisible>) {
        // Needed so that the `AutoFocus` list view displays its active row outline.
        focus_visible.0 = true;
    }

    pub fn teardown(mut focus_visible: ResMut<InputFocusVisible>) {
        focus_visible.0 = false;
    }

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::ListViews})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::ListViews})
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
                Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(24),
                }
                Children [
                    @row_states()
                    --
                    @overflow()
                    --
                    @active_row()
                ]
            ]
        }
    }

    /// A list that fits, with a row in every interaction state.
    fn row_states() -> impl Scene {
        bsn! {
            @labeled_row("Fits", bsn! {
                @FeathersListView {
                    @rows: bsn_list! {
                        @FeathersListRow Children [ @caption("Default") ]
                        --
                        @FeathersListRow ForceHovered Children [ @caption("Hovered") ]
                        --
                        @FeathersListRow Selected Children [ @caption("Selected") ]
                        --
                        @FeathersListRow InteractionDisabled Children [ @caption("Disabled") ]
                    }
                }
                Node { width: {LIST_WIDTH} }
            })
        }
    }

    /// A list with more rows than fit, so it shows its scrollbar.
    fn overflow() -> impl Scene {
        bsn! {
            @labeled_row("Overflows", bsn! {
                @FeathersListView {
                    @rows: bsn_list! {
                        @FeathersListRow Children [ @caption("Row 1") ]
                        --
                        @FeathersListRow Children [ @caption("Row 2") ]
                        --
                        @FeathersListRow Children [ @caption("Row 3") ]
                        --
                        @FeathersListRow Children [ @caption("Row 4") ]
                        --
                        @FeathersListRow Children [ @caption("Row 5") ]
                        --
                        @FeathersListRow Children [ @caption("Row 6") ]
                        --
                        @FeathersListRow Children [ @caption("Row 7") ]
                        --
                        @FeathersListRow Children [ @caption("Row 8") ]
                    }
                }
                Node { width: {LIST_WIDTH}, max_height: {OVERFLOW_HEIGHT} }
            })
        }
    }

    /// A focused list displaying the outline on its active row.
    fn active_row() -> impl Scene {
        bsn! {
            @labeled_row("Focused", bsn! {
                @FeathersListView {
                    @rows: bsn_list! {
                        @FeathersListRow Children [ @caption("Active") ]
                        --
                        @FeathersListRow Children [ @caption("Default") ]
                    }
                }
                Node { width: {LIST_WIDTH} }
                AutoFocus
            })
        }
    }

    /// A row with a fixed-width label and a list view widget.
    fn labeled_row(name: &'static str, list_view: impl SceneList) -> impl Scene {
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
                {list_view}
            ]
        }
    }
}

/// Regression test for [`FeathersTreeView`] and [`FeathersTreeItem`]
mod tree_views {
    use bevy::{
        feathers::{
            controls::{FeathersTreeItem, FeathersTreeView},
            display::{caption, label},
            theme::ThemeBackgroundColor,
            tokens,
        },
        input_focus::{AutoFocus, InputFocusVisible},
        prelude::*,
        ui::{Expanded, InteractionDisabled},
        ui_widgets::{SelectedTreeItem, TreeView},
    };

    use super::ForceHoveredDescendants;

    const LABEL_WIDTH: Val = Val::Px(100.0);
    const TREE_WIDTH: Val = Val::Px(200.0);

    pub fn setup(mut focus_visible: ResMut<InputFocusVisible>) {
        // Needed so that the `AutoFocus` tree item displays its focus ring.
        focus_visible.0 = true;
    }

    pub fn teardown(mut focus_visible: ResMut<InputFocusVisible>) {
        focus_visible.0 = false;
    }

    /// Marker for a tree item that should start out selected.
    ///
    /// The `selected` prop of [`FeathersTreeView`] can't name one of its rows here, because the
    /// rows come from their own `bsn_list!`, which has its own name scope.
    #[derive(Component, Default, Clone)]
    pub struct InitiallySelected;

    /// Selects each [`InitiallySelected`] item in the tree view that contains it.
    pub fn select_marked_items(
        q_items: Query<Entity, Added<InitiallySelected>>,
        q_parents: Query<&ChildOf>,
        q_trees: Query<(), With<TreeView>>,
        mut commands: Commands,
    ) {
        for item in &q_items {
            if let Some(tree) = q_parents
                .iter_ancestors(item)
                .find(|ancestor| q_trees.contains(*ancestor))
            {
                commands.entity(tree).insert(SelectedTreeItem(Some(item)));
            }
        }
    }

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::TreeViews})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::TreeViews})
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
                Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(24),
                }
                Children [
                    @nesting()
                    --
                    @row_states()
                    --
                    @focus_ring()
                ]
            ]
        }
    }

    /// Expanded, collapsed and leaf items, nested three levels deep.
    fn nesting() -> impl Scene {
        bsn! {
            @labeled_row("Nesting", bsn! {
                @FeathersTreeView {
                    @rows: bsn_list! {
                        @FeathersTreeItem {
                            @expandable: true,
                            @label: bsn_list! { @caption("Level 0") },
                            @children: bsn_list! {
                                @FeathersTreeItem {
                                    @expandable: true,
                                    @label: bsn_list! { @caption("Level 1") },
                                    @children: bsn_list! {
                                        @FeathersTreeItem {
                                            @expandable: true,
                                            @label: bsn_list! { @caption("Level 2") },
                                            @children: bsn_list! {
                                                @FeathersTreeItem {
                                                    @label: bsn_list! { @caption("Level 3") },
                                                }
                                            },
                                        }
                                        Expanded
                                        --
                                        @FeathersTreeItem {
                                            @expandable: true,
                                            @label: bsn_list! { @caption("Collapsed") },
                                            @children: bsn_list! {
                                                @FeathersTreeItem {
                                                    @label: bsn_list! { @caption("Hidden") },
                                                }
                                            },
                                        }
                                    },
                                }
                                Expanded
                                --
                                @FeathersTreeItem {
                                    @label: bsn_list! { @caption("Leaf") },
                                }
                            },
                        }
                        Expanded
                    }
                }
                Node { width: {TREE_WIDTH} }
            })
        }
    }

    /// A row in every interaction state.
    fn row_states() -> impl Scene {
        bsn! {
            @labeled_row("States", bsn! {
                @FeathersTreeView {
                    @rows: bsn_list! {
                        @FeathersTreeItem {
                            @label: bsn_list! { @caption("Default") },
                        }
                        --
                        // The tree item tracks hover on its header line.
                        @FeathersTreeItem {
                            @label: bsn_list! { @caption("Hovered") },
                        }
                        ForceHoveredDescendants
                        --
                        @FeathersTreeItem {
                            @label: bsn_list! { @caption("Selected") },
                        }
                        InitiallySelected
                        --
                        @FeathersTreeItem {
                            @label: bsn_list! { @caption("Disabled") },
                        }
                        InteractionDisabled
                    },
                }
                Node { width: {TREE_WIDTH} }
            })
        }
    }

    /// A tree item displaying its focus ring.
    fn focus_ring() -> impl Scene {
        bsn! {
            @labeled_row("Focused", bsn! {
                @FeathersTreeView {
                    @rows: bsn_list! {
                        @FeathersTreeItem {
                            @label: bsn_list! { @caption("Focused") },
                        }
                        AutoFocus
                        --
                        @FeathersTreeItem {
                            @label: bsn_list! { @caption("Default") },
                        }
                    },
                }
                Node { width: {TREE_WIDTH} }
            })
        }
    }

    /// A row with a fixed-width label and a tree view widget.
    fn labeled_row(name: &'static str, tree_view: impl SceneList) -> impl Scene {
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
                {tree_view}
            ]
        }
    }
}

/// Regression test for [`FeathersScrollbar`]
mod scrollbars {
    use bevy::{
        feathers::{
            controls::FeathersScrollbar,
            display::{caption, label},
            theme::ThemeBackgroundColor,
            tokens,
        },
        prelude::*,
        ui_widgets::ControlOrientation,
    };

    use super::ForceHoveredDescendants;

    const LABEL_WIDTH: Val = Val::Px(100.0);
    /// Width and height of the visible part of each scroll area.
    const AREA_SIZE: f32 = 120.0;
    /// Length of each content cell along the scrolling axis.
    const CELL_SIZE: f32 = 30.0;
    /// Cells in content that overflows the scroll area.
    const OVERFLOW_CELLS: usize = 8;
    /// Cells in content that fits in the scroll area.
    const FITTING_CELLS: usize = 2;
    /// Room reserved beside the scroll area for the scrollbar.
    const GUTTER: f32 = 10.0;
    const SCROLLBAR_THICKNESS: f32 = 6.0;

    /// Scroll offsets for content scrolled to its start, middle and end.
    const START: f32 = 0.0;
    const MIDDLE: f32 = END / 2.0;
    const END: f32 = OVERFLOW_CELLS as f32 * CELL_SIZE - AREA_SIZE;

    pub fn scene() -> impl SceneList {
        bsn_list! {
            DespawnOnExit<super::Scene>({super::Scene::Scrollbars})
            Camera2d
            --
            DespawnOnExit<super::Scene>({super::Scene::Scrollbars})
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
                Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(24),
                }
                Children [
                    @positions("Vertical", ControlOrientation::Vertical)
                    --
                    @positions("Horizontal", ControlOrientation::Horizontal)
                    --
                    @auto_hide()
                ]
            ]
        }
    }

    /// Overflowing content at its start, middle and end, and a hovered thumb.
    fn positions(name: &'static str, orientation: ControlOrientation) -> impl Scene {
        bsn! {
            @labeled_row(name, bsn_list! {
                @labeled_below("Start", bsn! {
                    @scroll_box(orientation, OVERFLOW_CELLS, START, true)
                })
                --
                @labeled_below("Middle", bsn! {
                    @scroll_box(orientation, OVERFLOW_CELLS, MIDDLE, true)
                })
                --
                @labeled_below("End", bsn! {
                    @scroll_box(orientation, OVERFLOW_CELLS, END, true)
                })
                --
                // The scrollbar tracks hover on its thumb.
                @labeled_below("Hovered", bsn! {
                    @scroll_box(orientation, OVERFLOW_CELLS, MIDDLE, true)
                    ForceHoveredDescendants
                })
            })
        }
    }

    /// Content that fits, with `auto_hide` on and off.
    fn auto_hide() -> impl Scene {
        bsn! {
            @labeled_row("Fits", bsn_list! {
                @labeled_below("Auto hide on", bsn! {
                    @scroll_box(ControlOrientation::Vertical, FITTING_CELLS, START, true)
                })
                --
                @labeled_below("Auto hide off", bsn! {
                    @scroll_box(ControlOrientation::Vertical, FITTING_CELLS, START, false)
                })
            })
        }
    }

    /// A scroll area holding `cells` numbered cells, scrolled by `offset`, with a scrollbar along
    /// its right or bottom edge.
    fn scroll_box(
        orientation: ControlOrientation,
        cells: usize,
        offset: f32,
        auto_hide: bool,
    ) -> impl Scene {
        let (flex_direction, scroll_position, overflow, padding) = match orientation {
            ControlOrientation::Vertical => (
                FlexDirection::Column,
                Vec2::new(0.0, offset),
                Overflow::scroll_y(),
                UiRect::right(px(GUTTER)),
            ),
            ControlOrientation::Horizontal => (
                FlexDirection::Row,
                Vec2::new(offset, 0.0),
                Overflow::scroll_x(),
                UiRect::bottom(px(GUTTER)),
            ),
        };
        let (left, top) = match orientation {
            ControlOrientation::Vertical => (Val::Auto, px(0)),
            ControlOrientation::Horizontal => (px(0), Val::Auto),
        };
        let (width, height) = match orientation {
            ControlOrientation::Vertical => (px(SCROLLBAR_THICKNESS), Val::Auto),
            ControlOrientation::Horizontal => (Val::Auto, px(SCROLLBAR_THICKNESS)),
        };
        let content = (1..=cells)
            .map(|n| cell(orientation, n))
            .collect::<Vec<_>>();

        bsn! {
            Node { padding: {padding} }
            Children [
                #area
                Node {
                    width: px(AREA_SIZE),
                    height: px(AREA_SIZE),
                    flex_direction: {flex_direction},
                    overflow: {overflow},
                }
                ScrollPosition({scroll_position})
                ThemeBackgroundColor(tokens::PANE_BODY_BG)
                Children [ {content} ]
                --
                @FeathersScrollbar {
                    @target: #area,
                    @orientation: {orientation},
                    @auto_hide: {auto_hide},
                }
                Node {
                    position_type: PositionType::Absolute,
                    left: {left},
                    top: {top},
                    right: px(0),
                    bottom: px(0),
                    width: {width},
                    height: {height},
                }
            ]
        }
    }

    /// A numbered cell of scroll area content, so the scroll position is easy to see.
    fn cell(orientation: ControlOrientation, n: usize) -> impl Scene {
        let (width, height) = match orientation {
            ControlOrientation::Vertical => (percent(100), px(CELL_SIZE)),
            ControlOrientation::Horizontal => (px(CELL_SIZE), percent(100)),
        };
        bsn! {
            Node {
                width: {width},
                height: {height},
                flex_shrink: 0.0,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
            }
            Children [ @caption({n.to_string()}) ]
        }
    }

    /// A widget with a label below it.
    fn labeled_below(name: &'static str, widget: impl SceneList) -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                row_gap: px(4),
            }
            Children [
                {widget}
                --
                @label(name)
            ]
        }
    }

    /// A row with a fixed-width label and scrollbar widgets.
    fn labeled_row(name: &'static str, scroll_boxes: impl SceneList) -> impl Scene {
        bsn! {
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(16),
            }
            Children [
                Node { width: {LABEL_WIDTH} }
                Children [ @label(name) ]
                --
                {scroll_boxes}
            ]
        }
    }
}
