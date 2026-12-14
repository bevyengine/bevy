//! The standard `bevy_feathers` dark theme.
use crate::{
    theme::{SurfaceLevel, ThemeProps},
    tokens::{self, semantic},
};
use bevy_color::{Color, Luminance};
use bevy_platform::collections::HashMap;

// Cool-slate neutral dark surfaces and text.
const SURFACE_0: Color = Color::oklcha(0.2414, 0.0095, 285.67, 1.0);
const SURFACE_1: Color = Color::oklcha(0.2866, 0.0072, 285.93, 1.0);
const SURFACE_2: Color = Color::oklcha(0.3373, 0.0071, 274.77, 1.0);
const SOLID: Color = Color::oklcha(0.3992, 0.0101, 278.38, 1.0);
const BORDER: Color = Color::oklcha(0.3757, 0.0017, 286.32, 1.0);
const TEXT_DEFAULT: Color = Color::oklcha(0.7607, 0.0014, 286.37, 1.0);
const TEXT_DIM: Color = Color::oklcha(0.6106, 0.003, 286.31, 1.0);
const ACCENT: Color = Color::oklcha(0.542, 0.1594, 255.4, 1.0);
const X_AXIS: Color = Color::oklcha(0.5232, 0.1404, 13.84, 1.0);
const Y_AXIS: Color = Color::oklcha(0.5866, 0.1543, 129.84, 1.0);
const Z_AXIS: Color = Color::oklcha(0.4847, 0.1249, 253.08, 1.0);
const W_AXIS: Color = Color::oklcha(0.9, 0.01, 95.0, 1.0);

/// Create a [`ThemeProps`] object and populate it with the colors for the default dark theme.
pub fn create_dark_theme() -> ThemeProps {
    ThemeProps {
        semantic_base: HashMap::from([
            (semantic::SURFACE_WINDOW, SURFACE_0),
            (semantic::SURFACE_PANE_BODY, SURFACE_1),
            (semantic::SURFACE_PANE_HEADER, SURFACE_0),
            (semantic::SURFACE_SUBPANE_BODY, SURFACE_1),
            (semantic::SURFACE_SUBPANE_HEADER, SURFACE_2),
            (semantic::SURFACE_GROUP, SURFACE_2),
            (semantic::SURFACE_DIALOG, SURFACE_1),
            (semantic::SURFACE_MENU, SURFACE_1),
            (semantic::BORDER_DEFAULT, BORDER),
            (semantic::TEXT_DEFAULT, TEXT_DEFAULT),
            (semantic::TEXT_DIM, TEXT_DIM),
            (semantic::TEXT_ACCENT, ACCENT.lighter(0.15)),
            (semantic::TEXT_DISABLED, TEXT_DEFAULT.with_alpha(0.4)),
            (semantic::TEXT_ON_ACCENT, Color::WHITE),
            (semantic::FILL_ACCENT_DEFAULT, ACCENT),
            (semantic::FILL_ACCENT_HOVER, ACCENT.lighter(0.05)),
            (semantic::FILL_ACCENT_PRESSED, ACCENT.lighter(0.1)),
            (semantic::FILL_ACCENT_DISABLED, SOLID.with_alpha(0.7)),
            (semantic::FILL_SOLID_DEFAULT, SOLID),
            (semantic::FILL_SOLID_HOVER, SOLID.lighter(0.05)),
            (semantic::FILL_SOLID_PRESSED, SOLID.lighter(0.1)),
            (semantic::FILL_SOLID_DISABLED, SURFACE_2.with_alpha(0.7)),
            (semantic::FILL_ITEM_DEFAULT, Color::NONE),
            (semantic::FILL_ITEM_HOVER, SURFACE_1.lighter(0.05)),
            (semantic::FILL_ITEM_PRESSED, SURFACE_1.lighter(0.1)),
            (semantic::FILL_ITEM_SELECTED, ACCENT.with_alpha(0.3)),
            (semantic::FILL_FIELD_DEFAULT, SURFACE_2),
            (semantic::FILL_FIELD_HOVER, SURFACE_2.lighter(0.05)),
            (semantic::FILL_FIELD_PRESSED, SURFACE_2.lighter(0.1)),
            (semantic::FILL_NONE, Color::NONE),
            (semantic::AXIS_X, X_AXIS),
            (semantic::AXIS_Y, Y_AXIS),
            (semantic::AXIS_Z, Z_AXIS),
            (semantic::AXIS_W, W_AXIS),
            (semantic::FOCUS_RING, ACCENT.with_alpha(0.5)),
        ]),
        semantic_overrides: HashMap::from([
            (
                // Only group context is light enough to need overrides. Most controls are tuned to look
                // good against SURFACE_PANE_BODY; although SURFACE_WINDOW is considerably darker,
                // the additional contrast is insufficient to need correction.
                SurfaceLevel::Highest,
                HashMap::from([
                    (semantic::FILL_SOLID_DEFAULT, SOLID.lighter(0.05)),
                    (semantic::FILL_SOLID_HOVER, SOLID.lighter(0.1)),
                    (semantic::FILL_SOLID_PRESSED, SOLID.lighter(0.15)),
                    (
                        semantic::FILL_SOLID_DISABLED,
                        SOLID.lighter(0.05).with_alpha(0.7),
                    ),
                    (semantic::FILL_FIELD_DEFAULT, SOLID),
                    (semantic::FILL_FIELD_HOVER, SOLID.lighter(0.02)), // Field hover is subtle
                    (semantic::FILL_FIELD_PRESSED, SOLID.lighter(0.05)),
                    (semantic::FILL_ITEM_HOVER, SOLID.lighter(0.05)),
                    (semantic::FILL_ITEM_PRESSED, SOLID.lighter(0.1)),
                ]),
            ),
            (
                SurfaceLevel::Higher,
                HashMap::from([
                    (semantic::FILL_FIELD_DEFAULT, SOLID),
                    (semantic::FILL_ITEM_HOVER, SURFACE_2.lighter(0.02)), // Field hover is subtle
                    (semantic::FILL_ITEM_PRESSED, SURFACE_2.lighter(0.05)),
                ]),
            ),
            (
                SurfaceLevel::Floating,
                HashMap::from([
                    (semantic::FILL_SOLID_DEFAULT, SOLID),
                    (semantic::FILL_FIELD_DEFAULT, SOLID),
                    (semantic::FILL_ITEM_HOVER, SURFACE_2.lighter(0.02)), // Field hover is subtle
                    (semantic::FILL_ITEM_PRESSED, SURFACE_2.lighter(0.05)),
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
            (tokens::BUTTON_TEXT, semantic::TEXT_ON_ACCENT),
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
            (tokens::SLIDER_BAR_PRESSED, semantic::FILL_ACCENT_HOVER), // Pressed is too bright
            (tokens::SLIDER_BAR_DISABLED, semantic::FILL_ACCENT_DISABLED),
            (tokens::SLIDER_TEXT, semantic::TEXT_ON_ACCENT),
            (tokens::SLIDER_TEXT_DISABLED, semantic::TEXT_DISABLED),
            // Scrollbar
            (tokens::SCROLLBAR_BG, semantic::FILL_SOLID_DISABLED),
            (tokens::SCROLLBAR_THUMB, semantic::FILL_ACCENT_DEFAULT),
            (tokens::SCROLLBAR_THUMB_HOVER, semantic::FILL_ACCENT_HOVER), // Needed a dim gray here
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
            (tokens::CHECKBOX_BORDER, semantic::FILL_SOLID_DEFAULT),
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
            (tokens::RADIO_BORDER, semantic::FILL_SOLID_DEFAULT),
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
                semantic::FILL_SOLID_PRESSED,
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
            (tokens::SWITCH_SLIDE_BG, semantic::TEXT_DEFAULT),
            (tokens::SWITCH_SLIDE_BG_HOVER, semantic::TEXT_DEFAULT),
            (tokens::SWITCH_SLIDE_BG_PRESSED, semantic::TEXT_DEFAULT),
            (tokens::SWITCH_SLIDE_BG_DISABLED, semantic::TEXT_DISABLED),
            (tokens::SWITCH_SLIDE_BG_CHECKED, semantic::TEXT_DEFAULT),
            (
                tokens::SWITCH_SLIDE_BG_CHECKED_HOVER,
                semantic::TEXT_DEFAULT,
            ),
            (
                tokens::SWITCH_SLIDE_BG_CHECKED_PRESSED,
                semantic::TEXT_DEFAULT,
            ),
            (
                tokens::SWITCH_SLIDE_BG_CHECKED_DISABLED,
                semantic::TEXT_DISABLED,
            ),
            (tokens::SWITCH_SLIDE_BORDER, semantic::TEXT_DEFAULT),
            (tokens::SWITCH_SLIDE_BORDER_HOVER, semantic::TEXT_DEFAULT),
            (tokens::SWITCH_SLIDE_BORDER_PRESSED, semantic::TEXT_DEFAULT),
            (
                tokens::SWITCH_SLIDE_BORDER_DISABLED,
                semantic::TEXT_DISABLED,
            ),
            (tokens::SWITCH_SLIDE_BORDER_CHECKED, semantic::TEXT_DEFAULT),
            (
                tokens::SWITCH_SLIDE_BORDER_CHECKED_HOVER,
                semantic::TEXT_DEFAULT,
            ),
            (
                tokens::SWITCH_SLIDE_BORDER_CHECKED_PRESSED,
                semantic::TEXT_DEFAULT,
            ),
            (
                tokens::SWITCH_SLIDE_BORDER_CHECKED_DISABLED,
                semantic::TEXT_DISABLED,
            ),
            (tokens::COLOR_PLANE_BG, semantic::FILL_FIELD_DEFAULT),
            // Menus
            (tokens::MENU_BG, semantic::SURFACE_MENU),
            (tokens::MENU_BORDER, semantic::BORDER_DEFAULT),
            (tokens::MENUITEM_BG, semantic::FILL_ITEM_DEFAULT),
            (tokens::MENUITEM_BG_HOVER, semantic::FILL_ITEM_HOVER),
            (tokens::MENUITEM_BG_PRESSED, semantic::FILL_ITEM_PRESSED),
            (tokens::MENUITEM_BG_FOCUSED, semantic::FILL_ITEM_PRESSED),
            (tokens::MENUITEM_TEXT, semantic::TEXT_ON_ACCENT),
            (tokens::MENUITEM_TEXT_DISABLED, semantic::TEXT_DISABLED),
            // Text Input
            (tokens::TEXT_INPUT_BG, semantic::FILL_FIELD_DEFAULT),
            (tokens::TEXT_INPUT_LABEL_BG, semantic::FILL_SOLID_DEFAULT),
            (tokens::TEXT_INPUT_TEXT, semantic::TEXT_ON_ACCENT),
            (tokens::TEXT_INPUT_TEXT_DISABLED, semantic::TEXT_DISABLED),
            (tokens::TEXT_INPUT_CURSOR, semantic::FILL_ACCENT_PRESSED),
            (tokens::TEXT_INPUT_SELECTION, semantic::FILL_ACCENT_DEFAULT),
            (tokens::TEXT_INPUT_SELECTION_UNFOCUSED, semantic::FILL_NONE),
            (tokens::TEXT_INPUT_X_AXIS, semantic::AXIS_X),
            (tokens::TEXT_INPUT_Y_AXIS, semantic::AXIS_Y),
            (tokens::TEXT_INPUT_Z_AXIS, semantic::AXIS_Z),
            (tokens::TEXT_INPUT_W_AXIS, semantic::AXIS_W),
            // Pane
            (tokens::PANE_HEADER_BG, semantic::SURFACE_PANE_HEADER),
            (tokens::PANE_HEADER_BORDER, semantic::SURFACE_PANE_BODY),
            (tokens::PANE_HEADER_TEXT, semantic::TEXT_DEFAULT),
            (tokens::PANE_HEADER_DIVIDER, semantic::SURFACE_PANE_BODY),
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
            (tokens::LISTROW_TEXT, semantic::TEXT_ON_ACCENT),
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
