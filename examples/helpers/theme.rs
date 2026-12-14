use bevy::{
    color::palettes, feathers::theme::ThemeProps, platform::collections::HashMap, prelude::*,
};

/// Creates a basic example theme props for the radio buttons and number inputs.
pub fn basic_example_theme(text_color: Color) -> ThemeProps {
    let mut color = HashMap::new();

    // Radio Button tokens
    color.insert(bevy::feathers::tokens::RADIO_TEXT, text_color);
    color.insert(bevy::feathers::tokens::RADIO_MARK, Color::BLACK);
    color.insert(bevy::feathers::tokens::RADIO_MARK_HOVER, Color::BLACK);
    color.insert(bevy::feathers::tokens::RADIO_MARK_PRESSED, Color::BLACK);

    color.insert(bevy::feathers::tokens::RADIO_BG, Color::WHITE);
    color.insert(
        bevy::feathers::tokens::RADIO_BG_HOVER,
        palettes::basic::GRAY.into(),
    );
    color.insert(
        bevy::feathers::tokens::RADIO_BG_PRESSED,
        palettes::basic::GRAY.into(),
    );
    color.insert(bevy::feathers::tokens::RADIO_BG_CHECKED, Color::WHITE);
    color.insert(bevy::feathers::tokens::RADIO_BG_CHECKED_HOVER, Color::BLACK);
    color.insert(
        bevy::feathers::tokens::RADIO_BG_CHECKED_PRESSED,
        Color::BLACK,
    );

    color.insert(bevy::feathers::tokens::RADIO_BORDER, Color::BLACK);
    color.insert(
        bevy::feathers::tokens::RADIO_BORDER_HOVER,
        palettes::basic::GRAY.into(),
    );
    color.insert(
        bevy::feathers::tokens::RADIO_BORDER_PRESSED,
        palettes::basic::BLACK.into(),
    );
    color.insert(bevy::feathers::tokens::RADIO_BORDER_CHECKED, Color::BLACK);
    color.insert(
        bevy::feathers::tokens::RADIO_BORDER_CHECKED_HOVER,
        Color::BLACK,
    );
    color.insert(
        bevy::feathers::tokens::RADIO_BORDER_CHECKED_PRESSED,
        Color::BLACK,
    );

    // Number Input tokens
    color.insert(bevy::feathers::tokens::TEXT_INPUT_TEXT, text_color);
    color.insert(bevy::feathers::tokens::TEXT_INPUT_BG, Color::BLACK);
    color.insert(bevy::feathers::tokens::TEXT_INPUT_LABEL_BG, Color::BLACK);

    color.insert(bevy::feathers::tokens::SLIDER_BAR, Color::WHITE);
    color.insert(bevy::feathers::tokens::SLIDER_BAR_HOVER, Color::WHITE);
    color.insert(bevy::feathers::tokens::SLIDER_BAR_PRESSED, Color::WHITE);
    color.insert(bevy::feathers::tokens::SLIDER_BG, Color::BLACK);
    color.insert(bevy::feathers::tokens::SLIDER_BG_HOVER, Color::BLACK);
    color.insert(bevy::feathers::tokens::SLIDER_BG_PRESSED, Color::BLACK);

    let gray_0: Color = palettes::tailwind::SLATE_900.into();
    let gray_1: Color = palettes::tailwind::SLATE_800.into();
    let gray_2: Color = palettes::tailwind::SLATE_700.into();
    let accent: Color = palettes::tailwind::BLUE_600.into();

    color.insert(bevy::feathers::tokens::TEXT_INPUT_CURSOR, accent.lighter(0.2));
    color.insert(bevy::feathers::tokens::TEXT_INPUT_SELECTION, accent);
    color.insert(
        bevy::feathers::tokens::TEXT_INPUT_SELECTION_UNFOCUSED,
        Color::NONE,
    );

    // Checkbox tokens
    color.insert(bevy::feathers::tokens::CHECKBOX_TEXT, text_color);
    color.insert(bevy::feathers::tokens::CHECKBOX_BG, Color::BLACK);
    color.insert(bevy::feathers::tokens::CHECKBOX_MARK, Color::WHITE);
    color.insert(bevy::feathers::tokens::CHECKBOX_BORDER, Color::BLACK);
    color.insert(bevy::feathers::tokens::CHECKBOX_BORDER_HOVER, gray_2);
    color.insert(
        bevy::feathers::tokens::CHECKBOX_BORDER_CHECKED_HOVER,
        gray_0,
    );
    color.insert(bevy::feathers::tokens::CHECKBOX_BORDER_PRESSED, gray_1);
    color.insert(
        bevy::feathers::tokens::CHECKBOX_BORDER_CHECKED_PRESSED,
        gray_1,
    );
    color.insert(
        bevy::feathers::tokens::CHECKBOX_BORDER_CHECKED,
        Color::BLACK,
    );
    color.insert(bevy::feathers::tokens::CHECKBOX_BG_HOVER, gray_0);
    color.insert(bevy::feathers::tokens::CHECKBOX_BG_CHECKED, Color::BLACK);
    color.insert(
        bevy::feathers::tokens::CHECKBOX_BG_CHECKED_HOVER,
        Color::BLACK,
    );
    color.insert(bevy::feathers::tokens::CHECKBOX_BG_CHECKED_PRESSED, gray_1);
    color.insert(bevy::feathers::tokens::CHECKBOX_BG_PRESSED, Color::BLACK);
    // Feathers Button / Select
    color.insert(bevy::feathers::tokens::BUTTON_BG, Color::NONE);
    color.insert(bevy::feathers::tokens::BUTTON_BG_HOVER, Color::NONE);
    color.insert(bevy::feathers::tokens::BUTTON_BG_PRESSED, Color::NONE);
    color.insert(bevy::feathers::tokens::MENU_BG, gray_0);
    color.insert(bevy::feathers::tokens::MENU_BORDER, gray_0);
    color.insert(bevy::feathers::tokens::MENUITEM_BG_HOVER, Color::NONE);
    color.insert(bevy::feathers::tokens::MENUITEM_BG_PRESSED, Color::NONE);
    color.insert(bevy::feathers::tokens::MENUITEM_BG_FOCUSED, Color::NONE);
    color.insert(bevy::feathers::tokens::LISTROW_BG, Color::NONE);
    color.insert(bevy::feathers::tokens::LISTROW_BG_HOVER, Color::BLACK);
    color.insert(bevy::feathers::tokens::LISTROW_BG_SELECTED, Color::BLACK);
    color.insert(bevy::feathers::tokens::TREE_ROW_BG_SELECTED, Color::BLACK);
    color.insert(bevy::feathers::tokens::BUTTON_TEXT, text_color);
    color.insert(bevy::feathers::tokens::LISTROW_TEXT, text_color);

    // Slider tokens
    color.insert(bevy::feathers::tokens::SLIDER_BG, Color::BLACK);
    color.insert(bevy::feathers::tokens::SLIDER_BG_HOVER, gray_0);
    color.insert(bevy::feathers::tokens::SLIDER_BG_PRESSED, gray_1);
    color.insert(bevy::feathers::tokens::SLIDER_BAR, accent);
    color.insert(bevy::feathers::tokens::SLIDER_BAR_HOVER, accent.lighter(0.05));
    color.insert(
        bevy::feathers::tokens::SLIDER_BAR_PRESSED,
        accent.lighter(0.1),
    );
    color.insert(bevy::feathers::tokens::SLIDER_TEXT, text_color);

    // Main text color
    color.insert(bevy::feathers::tokens::TEXT_MAIN, text_color);
    ThemeProps::new_non_contextual(color)
}
