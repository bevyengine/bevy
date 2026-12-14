//! The standard `bevy_feathers` light theme.
use crate::{
    theme::{SurfaceLevel, ThemeProps},
    tokens::{self, semantic},
};
use bevy_color::{Color, Luminance};
use bevy_platform::collections::HashMap;

// Cool-slate neutral light surfaces and text mirroring the hue family of `dark_theme`.
const SURFACE_0: Color = Color::oklcha(0.920, 0.006, 285.7, 1.0);
const SURFACE_1: Color = Color::oklcha(0.965, 0.004, 285.9, 1.0);
const SURFACE_2: Color = Color::oklcha(0.918, 0.006, 278.4, 1.0);
const SURFACE_FLOATING: Color = Color::oklcha(0.990, 0.003, 285.9, 1.0);
const BORDER: Color = Color::oklcha(0.750, 0.010, 280.0, 1.0);
const SOLID: Color = Color::oklcha(0.855, 0.008, 278.4, 1.0);
const SOLID_HIGHEST: Color = Color::oklcha(0.825, 0.009, 278.4, 1.0);
const FIELD_BASE: Color = Color::oklcha(0.980, 0.003, 285.0, 1.0);
const FIELD_FLOATING: Color = Color::oklcha(0.945, 0.005, 280.0, 1.0);
const TEXT_DEFAULT: Color = Color::oklcha(0.2414, 0.0095, 285.67, 1.0);
const TEXT_DIM: Color = Color::oklcha(0.460, 0.008, 280.0, 1.0);
const ACCENT: Color = Color::oklcha(0.542, 0.1594, 255.4, 1.0);
const X_AXIS: Color = Color::oklcha(0.5232, 0.1404, 13.84, 1.0);
const Y_AXIS: Color = Color::oklcha(0.5866, 0.1543, 129.84, 1.0);
const Z_AXIS: Color = Color::oklcha(0.4847, 0.1249, 253.08, 1.0);
const W_AXIS: Color = Color::oklcha(0.450, 0.010, 95.0, 1.0);

/// Create a [`ThemeProps`] object and populate it with the colors for the default light theme.
pub fn create_light_theme() -> ThemeProps {
    ThemeProps {
        semantic_base: HashMap::from([
            (semantic::SURFACE_WINDOW, SURFACE_0),
            (semantic::SURFACE_PANE_BODY, SURFACE_1),
            (semantic::SURFACE_PANE_HEADER, SURFACE_0),
            (semantic::SURFACE_SUBPANE_BODY, SURFACE_1),
            (semantic::SURFACE_SUBPANE_HEADER, SURFACE_2),
            (semantic::SURFACE_GROUP, SURFACE_2),
            (semantic::SURFACE_DIALOG, SURFACE_FLOATING),
            (semantic::SURFACE_MENU, SURFACE_FLOATING),
            (semantic::BORDER_DEFAULT, BORDER),
            (semantic::TEXT_DEFAULT, TEXT_DEFAULT),
            (semantic::TEXT_DIM, TEXT_DIM),
            (semantic::TEXT_ACCENT, ACCENT.darker(0.06)),
            (semantic::TEXT_DISABLED, TEXT_DEFAULT.with_alpha(0.42)),
            (semantic::TEXT_ON_ACCENT, Color::WHITE),
            (semantic::FILL_ACCENT_DEFAULT, ACCENT),
            (semantic::FILL_ACCENT_HOVER, ACCENT.darker(0.05)),
            (semantic::FILL_ACCENT_PRESSED, ACCENT.darker(0.1)),
            (semantic::FILL_ACCENT_DISABLED, SOLID.with_alpha(0.65)),
            (semantic::FILL_SOLID_DEFAULT, SOLID),
            (semantic::FILL_SOLID_HOVER, SOLID.darker(0.05)),
            (semantic::FILL_SOLID_PRESSED, SOLID.darker(0.1)),
            (semantic::FILL_SOLID_DISABLED, SOLID.with_alpha(0.55)),
            (semantic::FILL_ITEM_DEFAULT, Color::NONE),
            (semantic::FILL_ITEM_HOVER, SURFACE_0.darker(0.05)),
            (semantic::FILL_ITEM_PRESSED, SURFACE_0.darker(0.1)),
            (semantic::FILL_ITEM_SELECTED, ACCENT.with_alpha(0.22)),
            (semantic::FILL_FIELD_DEFAULT, FIELD_BASE),
            (semantic::FILL_FIELD_HOVER, FIELD_BASE.darker(0.03)),
            (semantic::FILL_FIELD_PRESSED, FIELD_BASE.darker(0.06)),
            (semantic::FILL_NONE, Color::NONE),
            (semantic::AXIS_X, X_AXIS),
            (semantic::AXIS_Y, Y_AXIS),
            (semantic::AXIS_Z, Z_AXIS),
            (semantic::AXIS_W, W_AXIS),
            (semantic::FOCUS_RING, ACCENT.with_alpha(0.55)),
        ]),
        semantic_overrides: HashMap::from([
            (
                // Groups and subpane headers are slightly deeper than pane bodies, so solid
                // controls step slightly darker while fields stay bright for clear separation.
                SurfaceLevel::Highest,
                HashMap::from([
                    (semantic::FILL_SOLID_DEFAULT, SOLID_HIGHEST),
                    (semantic::FILL_SOLID_HOVER, SOLID_HIGHEST.darker(0.05)),
                    (semantic::FILL_SOLID_PRESSED, SOLID_HIGHEST.darker(0.1)),
                    (
                        semantic::FILL_SOLID_DISABLED,
                        SOLID_HIGHEST.with_alpha(0.55),
                    ),
                    (semantic::FILL_FIELD_DEFAULT, SURFACE_FLOATING),
                    (semantic::FILL_FIELD_HOVER, SURFACE_FLOATING.darker(0.02)),
                    (semantic::FILL_FIELD_PRESSED, SURFACE_FLOATING.darker(0.05)),
                    (semantic::FILL_ITEM_HOVER, SURFACE_2.darker(0.04)),
                    (semantic::FILL_ITEM_PRESSED, SURFACE_2.darker(0.08)),
                ]),
            ),
            (
                SurfaceLevel::Higher,
                HashMap::from([
                    (semantic::FILL_FIELD_DEFAULT, Color::WHITE),
                    (semantic::FILL_FIELD_HOVER, Color::WHITE.darker(0.02)),
                    (semantic::FILL_FIELD_PRESSED, Color::WHITE.darker(0.05)),
                    (semantic::FILL_ITEM_HOVER, SURFACE_1.darker(0.04)),
                    (semantic::FILL_ITEM_PRESSED, SURFACE_1.darker(0.08)),
                ]),
            ),
            (
                SurfaceLevel::Floating,
                HashMap::from([
                    (semantic::FILL_SOLID_DEFAULT, SOLID),
                    (semantic::FILL_FIELD_DEFAULT, FIELD_FLOATING),
                    (semantic::FILL_FIELD_HOVER, FIELD_FLOATING.darker(0.02)),
                    (semantic::FILL_FIELD_PRESSED, FIELD_FLOATING.darker(0.05)),
                    (semantic::FILL_ITEM_HOVER, SURFACE_FLOATING.darker(0.04)),
                    (semantic::FILL_ITEM_PRESSED, SURFACE_FLOATING.darker(0.08)),
                ]),
            ),
        ]),
        token_assignments: HashMap::from([
            (tokens::WINDOW_BG, semantic::SURFACE_WINDOW),
            (tokens::FOCUS_RING, semantic::FOCUS_RING),
            (tokens::TEXT_MAIN, semantic::TEXT_DEFAULT),
            (tokens::TEXT_DIM, semantic::TEXT_DIM),
            (tokens::TEXT_ACCENT, semantic::TEXT_ACCENT),
            // Button (normal)
            (tokens::BUTTON_BG, semantic::FILL_SOLID_DEFAULT),
            (tokens::BUTTON_BG_HOVER, semantic::FILL_SOLID_HOVER),
            (tokens::BUTTON_BG_PRESSED, semantic::FILL_SOLID_PRESSED),
            (tokens::BUTTON_BG_DISABLED, semantic::FILL_SOLID_DISABLED),
            // Button (primary)
            (tokens::BUTTON_PRIMARY_BG, semantic::FILL_ACCENT_DEFAULT),
            (tokens::BUTTON_PRIMARY_BG_HOVER, semantic::FILL_ACCENT_HOVER),
            (
                tokens::BUTTON_PRIMARY_BG_PRESSED,
                semantic::FILL_ACCENT_PRESSED,
            ),
            (
                tokens::BUTTON_PRIMARY_BG_DISABLED,
                semantic::FILL_ACCENT_DISABLED,
            ),
            // Button (plain)
            (tokens::BUTTON_PLAIN_BG, semantic::FILL_NONE),
            (tokens::BUTTON_PLAIN_BG_HOVER, semantic::FILL_ITEM_HOVER),
            (tokens::BUTTON_PLAIN_BG_PRESSED, semantic::FILL_ITEM_PRESSED),
            (tokens::BUTTON_PLAIN_BG_DISABLED, semantic::FILL_NONE),
            // Button text
            (tokens::BUTTON_TEXT, semantic::TEXT_DEFAULT),
            (tokens::BUTTON_TEXT_DISABLED, semantic::TEXT_DISABLED),
            (tokens::BUTTON_PRIMARY_TEXT, semantic::TEXT_ON_ACCENT),
            (
                tokens::BUTTON_PRIMARY_TEXT_DISABLED,
                semantic::TEXT_DISABLED,
            ),
            // Slider
            (tokens::SLIDER_BG, semantic::FILL_FIELD_DEFAULT),
            (tokens::SLIDER_BG_HOVER, semantic::FILL_FIELD_HOVER),
            (tokens::SLIDER_BG_PRESSED, semantic::FILL_FIELD_PRESSED),
            (tokens::SLIDER_BG_DISABLED, semantic::FILL_FIELD_DEFAULT),
            (tokens::SLIDER_BAR, semantic::FILL_ACCENT_DEFAULT),
            (tokens::SLIDER_BAR_HOVER, semantic::FILL_ACCENT_HOVER),
            (tokens::SLIDER_BAR_PRESSED, semantic::FILL_ACCENT_HOVER),
            (tokens::SLIDER_BAR_DISABLED, semantic::FILL_ACCENT_DISABLED),
            (tokens::SLIDER_TEXT, semantic::TEXT_DEFAULT),
            (tokens::SLIDER_TEXT_DISABLED, semantic::TEXT_DISABLED),
            // Scrollbar
            (tokens::SCROLLBAR_BG, semantic::FILL_SOLID_DISABLED),
            (tokens::SCROLLBAR_THUMB, semantic::FILL_ACCENT_DEFAULT),
            (tokens::SCROLLBAR_THUMB_HOVER, semantic::FILL_ACCENT_HOVER),
            (tokens::SPLIT_PANE_HANDLE, semantic::BORDER_DEFAULT),
            (
                tokens::SPLIT_PANE_HANDLE_HOVER,
                semantic::FILL_ACCENT_DEFAULT,
            ),
            (
                tokens::SPLIT_PANE_HANDLE_PRESSED,
                semantic::FILL_ACCENT_PRESSED,
            ),
            (
                tokens::SPLIT_PANE_HANDLE_DISABLED,
                semantic::FILL_SOLID_DISABLED,
            ),
            // Tabs
            (tokens::TAB_STRIP_BG, semantic::SURFACE_PANE_HEADER),
            (tokens::TAB_STRIP_BORDER, semantic::SURFACE_PANE_HEADER),
            (
                tokens::TAB_STRIP_BORDER_PREVIEW,
                semantic::FILL_ACCENT_DEFAULT,
            ),
            (tokens::TAB_BG, semantic::FILL_ITEM_DEFAULT),
            (tokens::TAB_BG_HOVER, semantic::FILL_ITEM_HOVER),
            (tokens::TAB_BG_SELECTED, semantic::SURFACE_PANE_BODY),
            (tokens::TAB_BG_DRAGGING, semantic::FILL_ITEM_DEFAULT),
            (tokens::TAB_STRIPE, semantic::FILL_NONE),
            (tokens::TAB_STRIPE_SELECTED, semantic::FILL_ACCENT_DEFAULT),
            (tokens::TAB_TEXT, semantic::TEXT_DIM),
            (tokens::TAB_TEXT_SELECTED, semantic::TEXT_DEFAULT),
            (tokens::TAB_TEXT_DRAGGING, semantic::TEXT_DISABLED),
            (tokens::TAB_TEXT_DISABLED, semantic::TEXT_DISABLED),
            (
                tokens::TAB_INSERTION_INDICATOR,
                semantic::FILL_ACCENT_DEFAULT,
            ),
            (tokens::TAB_DRAG_PROXY_BG, semantic::SURFACE_SUBPANE_HEADER),
            (tokens::TAB_DRAG_PROXY_BORDER, semantic::FILL_ACCENT_DEFAULT),
            (tokens::TAB_DRAG_PROXY_OUTLINE, semantic::BORDER_DEFAULT),
            (tokens::TAB_DRAG_PROXY_TEXT, semantic::TEXT_DEFAULT),
            // Dock
            (tokens::DOCK_DROP_PREVIEW, semantic::FILL_ITEM_SELECTED),
            // Checkbox
            (tokens::CHECKBOX_BG, semantic::FILL_SOLID_DEFAULT),
            (tokens::CHECKBOX_BG_HOVER, semantic::FILL_SOLID_DEFAULT),
            (tokens::CHECKBOX_BG_PRESSED, semantic::FILL_SOLID_DEFAULT),
            (tokens::CHECKBOX_BG_DISABLED, semantic::FILL_NONE),
            (tokens::CHECKBOX_BG_CHECKED, semantic::FILL_ACCENT_DEFAULT),
            (tokens::CHECKBOX_BG_CHECKED_DISABLED, semantic::FILL_NONE),
            (
                tokens::CHECKBOX_BG_CHECKED_HOVER,
                semantic::FILL_ACCENT_HOVER,
            ),
            (
                tokens::CHECKBOX_BG_CHECKED_PRESSED,
                semantic::FILL_ACCENT_PRESSED,
            ),
            (tokens::CHECKBOX_BORDER, semantic::BORDER_DEFAULT),
            (tokens::CHECKBOX_BORDER_HOVER, semantic::FILL_SOLID_HOVER),
            (
                tokens::CHECKBOX_BORDER_PRESSED,
                semantic::FILL_SOLID_PRESSED,
            ),
            (
                tokens::CHECKBOX_BORDER_DISABLED,
                semantic::FILL_SOLID_DISABLED,
            ),
            (
                tokens::CHECKBOX_BORDER_CHECKED,
                semantic::FILL_ACCENT_DEFAULT,
            ),
            (
                tokens::CHECKBOX_BORDER_CHECKED_HOVER,
                semantic::FILL_ACCENT_HOVER,
            ),
            (
                tokens::CHECKBOX_BORDER_CHECKED_PRESSED,
                semantic::FILL_ACCENT_PRESSED,
            ),
            (
                tokens::CHECKBOX_BORDER_CHECKED_DISABLED,
                semantic::FILL_ACCENT_DISABLED,
            ),
            (tokens::CHECKBOX_MARK, semantic::TEXT_ON_ACCENT),
            (tokens::CHECKBOX_MARK_DISABLED, semantic::TEXT_DISABLED),
            (tokens::CHECKBOX_TEXT, semantic::TEXT_DEFAULT),
            (tokens::CHECKBOX_TEXT_DISABLED, semantic::TEXT_DISABLED),
            // Radio (default look is no background)
            (tokens::RADIO_BG, semantic::FILL_NONE),
            (tokens::RADIO_BG_HOVER, semantic::FILL_NONE),
            (tokens::RADIO_BG_PRESSED, semantic::FILL_NONE),
            (tokens::RADIO_BG_DISABLED, semantic::FILL_NONE),
            (tokens::RADIO_BG_CHECKED, semantic::FILL_NONE),
            (tokens::RADIO_BG_CHECKED_HOVER, semantic::FILL_NONE),
            (tokens::RADIO_BG_CHECKED_PRESSED, semantic::FILL_NONE),
            (tokens::RADIO_BG_CHECKED_DISABLED, semantic::FILL_NONE),
            (tokens::RADIO_BORDER, semantic::BORDER_DEFAULT),
            (tokens::RADIO_BORDER_HOVER, semantic::FILL_SOLID_HOVER),
            (tokens::RADIO_BORDER_PRESSED, semantic::FILL_SOLID_PRESSED),
            (tokens::RADIO_BORDER_DISABLED, semantic::FILL_SOLID_DISABLED),
            (tokens::RADIO_BORDER_CHECKED, semantic::FILL_ACCENT_DEFAULT),
            (
                tokens::RADIO_BORDER_CHECKED_HOVER,
                semantic::FILL_ACCENT_HOVER,
            ),
            (
                tokens::RADIO_BORDER_CHECKED_PRESSED,
                semantic::FILL_ACCENT_PRESSED,
            ),
            (
                tokens::RADIO_BORDER_CHECKED_DISABLED,
                semantic::FILL_ACCENT_DISABLED,
            ),
            (tokens::RADIO_MARK, semantic::FILL_ACCENT_DEFAULT),
            (tokens::RADIO_MARK_HOVER, semantic::FILL_ACCENT_HOVER),
            (tokens::RADIO_MARK_PRESSED, semantic::FILL_ACCENT_PRESSED),
            (tokens::RADIO_MARK_DISABLED, semantic::FILL_ACCENT_DISABLED),
            (tokens::RADIO_TEXT, semantic::TEXT_DEFAULT),
            (tokens::RADIO_TEXT_DISABLED, semantic::TEXT_DISABLED),
            // Toggle Switch
            (tokens::SWITCH_BG, semantic::FILL_SOLID_DEFAULT),
            (tokens::SWITCH_BG_HOVER, semantic::FILL_SOLID_HOVER),
            (tokens::SWITCH_BG_PRESSED, semantic::FILL_SOLID_PRESSED),
            (tokens::SWITCH_BG_DISABLED, semantic::FILL_SOLID_DISABLED),
            (tokens::SWITCH_BG_CHECKED, semantic::FILL_ACCENT_DEFAULT),
            (tokens::SWITCH_BG_CHECKED_HOVER, semantic::FILL_ACCENT_HOVER),
            (
                tokens::SWITCH_BG_CHECKED_PRESSED,
                semantic::FILL_ACCENT_PRESSED,
            ),
            (
                tokens::SWITCH_BG_CHECKED_DISABLED,
                semantic::FILL_ACCENT_DISABLED,
            ),
            (tokens::SWITCH_BORDER, semantic::FILL_SOLID_DEFAULT),
            (tokens::SWITCH_BORDER_HOVER, semantic::FILL_SOLID_HOVER),
            (tokens::SWITCH_BORDER_PRESSED, semantic::FILL_SOLID_PRESSED),
            (tokens::SWITCH_BORDER_DISABLED, semantic::FILL_SOLID_DEFAULT),
            (tokens::SWITCH_BORDER_CHECKED, semantic::FILL_ACCENT_DEFAULT),
            (
                tokens::SWITCH_BORDER_CHECKED_HOVER,
                semantic::FILL_ACCENT_HOVER,
            ),
            (
                tokens::SWITCH_BORDER_CHECKED_PRESSED,
                semantic::FILL_ACCENT_PRESSED,
            ),
            (
                tokens::SWITCH_BORDER_CHECKED_DISABLED,
                semantic::FILL_SOLID_DEFAULT,
            ),
            (tokens::SWITCH_SLIDE_BG, semantic::TEXT_ON_ACCENT),
            (tokens::SWITCH_SLIDE_BG_HOVER, semantic::TEXT_ON_ACCENT),
            (tokens::SWITCH_SLIDE_BG_PRESSED, semantic::TEXT_ON_ACCENT),
            (tokens::SWITCH_SLIDE_BG_DISABLED, semantic::SURFACE_PANE_BODY),
            (tokens::SWITCH_SLIDE_BG_CHECKED, semantic::TEXT_ON_ACCENT),
            (
                tokens::SWITCH_SLIDE_BG_CHECKED_HOVER,
                semantic::TEXT_ON_ACCENT,
            ),
            (
                tokens::SWITCH_SLIDE_BG_CHECKED_PRESSED,
                semantic::TEXT_ON_ACCENT,
            ),
            (
                tokens::SWITCH_SLIDE_BG_CHECKED_DISABLED,
                semantic::SURFACE_PANE_BODY,
            ),
            (tokens::SWITCH_SLIDE_BORDER, semantic::TEXT_ON_ACCENT),
            (tokens::SWITCH_SLIDE_BORDER_HOVER, semantic::TEXT_ON_ACCENT),
            (tokens::SWITCH_SLIDE_BORDER_PRESSED, semantic::TEXT_ON_ACCENT),
            (
                tokens::SWITCH_SLIDE_BORDER_DISABLED,
                semantic::SURFACE_PANE_BODY,
            ),
            (tokens::SWITCH_SLIDE_BORDER_CHECKED, semantic::TEXT_ON_ACCENT),
            (
                tokens::SWITCH_SLIDE_BORDER_CHECKED_HOVER,
                semantic::TEXT_ON_ACCENT,
            ),
            (
                tokens::SWITCH_SLIDE_BORDER_CHECKED_PRESSED,
                semantic::TEXT_ON_ACCENT,
            ),
            (
                tokens::SWITCH_SLIDE_BORDER_CHECKED_DISABLED,
                semantic::SURFACE_PANE_BODY,
            ),
            (tokens::COLOR_PLANE_BG, semantic::FILL_FIELD_DEFAULT),
            // Menus
            (tokens::MENU_BG, semantic::SURFACE_MENU),
            (tokens::MENU_BORDER, semantic::BORDER_DEFAULT),
            (tokens::MENUITEM_BG, semantic::FILL_ITEM_DEFAULT),
            (tokens::MENUITEM_BG_HOVER, semantic::FILL_ITEM_HOVER),
            (tokens::MENUITEM_BG_PRESSED, semantic::FILL_ITEM_PRESSED),
            (tokens::MENUITEM_BG_FOCUSED, semantic::FILL_ITEM_PRESSED),
            (tokens::MENUITEM_TEXT, semantic::TEXT_DEFAULT),
            (tokens::MENUITEM_TEXT_DISABLED, semantic::TEXT_DISABLED),
            // Text Input
            (tokens::TEXT_INPUT_BG, semantic::FILL_FIELD_DEFAULT),
            (tokens::TEXT_INPUT_LABEL_BG, semantic::FILL_SOLID_DEFAULT),
            (tokens::TEXT_INPUT_TEXT, semantic::TEXT_DEFAULT),
            (tokens::TEXT_INPUT_TEXT_DISABLED, semantic::TEXT_DISABLED),
            (tokens::TEXT_INPUT_CURSOR, semantic::FILL_ACCENT_PRESSED),
            (tokens::TEXT_INPUT_SELECTION, semantic::FILL_ITEM_SELECTED),
            (tokens::TEXT_INPUT_SELECTION_UNFOCUSED, semantic::FILL_NONE),
            (tokens::TEXT_INPUT_X_AXIS, semantic::AXIS_X),
            (tokens::TEXT_INPUT_Y_AXIS, semantic::AXIS_Y),
            (tokens::TEXT_INPUT_Z_AXIS, semantic::AXIS_Z),
            (tokens::TEXT_INPUT_W_AXIS, semantic::AXIS_W),
            // Pane
            (tokens::PANE_HEADER_BG, semantic::SURFACE_PANE_HEADER),
            (tokens::PANE_HEADER_BORDER, semantic::SURFACE_PANE_BODY),
            (tokens::PANE_HEADER_TEXT, semantic::TEXT_DEFAULT),
            (tokens::PANE_HEADER_DIVIDER, semantic::BORDER_DEFAULT),
            (tokens::PANE_BODY_BG, semantic::SURFACE_PANE_BODY),
            // Subpane
            (tokens::SUBPANE_HEADER_BG, semantic::SURFACE_SUBPANE_HEADER),
            (
                tokens::SUBPANE_HEADER_BORDER,
                semantic::SURFACE_SUBPANE_HEADER,
            ),
            (tokens::SUBPANE_HEADER_TEXT, semantic::TEXT_DEFAULT),
            (tokens::SUBPANE_BODY_BG, semantic::SURFACE_SUBPANE_BODY),
            (
                tokens::SUBPANE_BODY_BORDER,
                semantic::SURFACE_SUBPANE_HEADER,
            ),
            // Group
            (tokens::GROUP_BG, semantic::SURFACE_GROUP),
            (tokens::GROUP_BORDER, semantic::SURFACE_GROUP),
            (tokens::GROUP_HEADER_TEXT, semantic::TEXT_DEFAULT),
            // Listview
            (tokens::LISTROW_BG, semantic::FILL_ITEM_DEFAULT),
            (tokens::LISTROW_BG_HOVER, semantic::FILL_ITEM_HOVER),
            (tokens::LISTROW_BG_SELECTED, semantic::FILL_ITEM_PRESSED),
            (tokens::LISTROW_TEXT, semantic::TEXT_DEFAULT),
            (tokens::LISTROW_TEXT_DISABLED, semantic::TEXT_DISABLED),
            (tokens::TREE_ROW_BG_SELECTED, semantic::FILL_ITEM_SELECTED),
            (tokens::TREE_GUIDE, semantic::BORDER_DEFAULT),
            (tokens::TREE_GUIDE_SELECTED, semantic::FILL_ACCENT_DEFAULT),
            (tokens::DIALOG_BG, semantic::SURFACE_DIALOG),
            (tokens::DIALOG_BORDER, semantic::BORDER_DEFAULT),
            (tokens::DIALOG_HEADER_BG, semantic::SURFACE_WINDOW),
            (tokens::DIALOG_TEXT, semantic::TEXT_DEFAULT),
            (tokens::DIALOG_HEADER_TEXT, semantic::TEXT_DEFAULT),
        ]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dark_theme::create_dark_theme;

    #[test]
    fn light_theme_matches_dark_theme_tokens() {
        let dark = create_dark_theme();
        let light = create_light_theme();

        assert_eq!(
            light.token_assignments.len(),
            dark.token_assignments.len(),
            "light and dark themes should assign the same number of design tokens"
        );
        for token in dark.token_assignments.keys() {
            assert!(
                light.token_assignments.contains_key(token),
                "light theme is missing design token {token}"
            );
        }

        assert_eq!(
            light.semantic_base.len(),
            dark.semantic_base.len(),
            "light and dark themes should define the same number of semantic tokens"
        );
        for semantic_token in dark.semantic_base.keys() {
            assert!(
                light.semantic_base.contains_key(semantic_token),
                "light theme is missing semantic token {semantic_token}"
            );
        }
    }

    #[test]
    fn all_light_theme_tokens_resolve() {
        let light = create_light_theme();

        for (token, semantic_token) in &light.token_assignments {
            assert!(
                light.semantic_base.contains_key(semantic_token),
                "design token {token} maps to undefined semantic token {semantic_token}"
            );
        }

        for (surface, overrides) in &light.semantic_overrides {
            for semantic_token in overrides.keys() {
                assert!(
                    light.semantic_base.contains_key(semantic_token),
                    "surface override {surface:?} references undefined semantic token {semantic_token}"
                );
            }
        }
    }

    #[test]
    fn light_theme_is_light_counterpoint_to_dark_theme() {
        let dark = create_dark_theme();
        let light = create_light_theme();

        let light_window = light.color(&tokens::WINDOW_BG);
        let dark_window = dark.color(&tokens::WINDOW_BG);
        let light_text = light.color(&tokens::TEXT_MAIN);
        let dark_text = dark.color(&tokens::TEXT_MAIN);

        assert!(
            light_window.luminance() > dark_window.luminance(),
            "light theme window background should be lighter than dark theme"
        );
        assert!(
            light_text.luminance() < light_window.luminance(),
            "light theme main text should be darker than its window background"
        );
        assert!(
            light_text.luminance() < dark_text.luminance(),
            "light theme main text should be darker than dark theme main text"
        );
    }
}
