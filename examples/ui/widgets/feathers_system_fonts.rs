//! Shows feathers text in several scripts, using the system's fonts for the scripts that Firava,
//! the font feathers uses, does not cover.
//!
//! Firava has glyphs for Latin text only. With the `system_font_discovery` feature, text in other
//! scripts falls back to a system font for that script, chosen by the OS. To bundle your own
//! fallback fonts instead, see the `feathers_fallback_fonts` example.

use bevy::{
    feathers::{
        controls::FeathersButton,
        dark_theme::create_dark_theme,
        display::{caption, label},
        theme::{ThemeBackgroundColor, UiTheme},
        tokens, FeathersPlugins,
    },
    prelude::*,
};

fn main() {
    App::new()
        .add_plugins((DefaultPlugins, FeathersPlugins))
        .insert_resource(UiTheme(create_dark_theme()))
        .add_systems(Startup, scene.spawn())
        .run();
}

fn scene() -> impl SceneList {
    bsn_list! {
        Camera2d
        --
        Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            row_gap: px(8),
        }
        ThemeBackgroundColor(tokens::WINDOW_BG)
        Children [
            @label("Latin: The quick brown fox")
            --
            @label("Greek: Η γρήγορη καφέ αλεπού")
            --
            @label("Cyrillic: Быстрая бурая лиса")
            --
            @label("Devanagari: तेज़ भूरी लोमड़ी")
            --
            @label("Thai: สุนัขจิ้งจอกสีน้ำตาล")
            --
            @label("Japanese: 素早い茶色の狐")
            --
            @FeathersButton
            Children [ @caption("Сохранить ⌘S") ]
        ]
    }
}
