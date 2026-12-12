//! Shows how to add fallback fonts for scripts that Firava, the font feathers uses, does not cover,
//! without the `system_font_discovery` feature.
//!
//! Firava has glyphs for Latin text only. Here Fira Sans supplies Greek and Cyrillic. An app for
//! an audience in India or Thailand would add a font for Devanagari (`*b"Deva"`) or Thai (`*b"Thai"`)
//! the same way.

use bevy::{
    feathers::{
        controls::FeathersButton,
        dark_theme::create_dark_theme,
        display::{caption, label},
        theme::{ThemeBackgroundColor, UiTheme},
        tokens, FeathersPlugins,
    },
    prelude::*,
    text::FontCx,
};

/// Keeps the fallback font loaded.
#[derive(Resource)]
struct FallbackFont(
    #[expect(dead_code, reason = "only held to keep the font loaded")] Handle<Font>,
);

fn main() {
    App::new()
        .add_plugins((DefaultPlugins, FeathersPlugins))
        .insert_resource(UiTheme(create_dark_theme()))
        .add_systems(Startup, (add_fallback_fonts, scene.spawn()))
        .run();
}

fn add_fallback_fonts(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut font_cx: ResMut<FontCx>,
) {
    // Fallbacks are found by family name, so this can run before the font has loaded.
    commands.insert_resource(FallbackFont(asset_server.load("fonts/FiraSans-Bold.ttf")));
    // Scripts are ISO 15924 codes.
    font_cx.add_fallback_family(*b"Grek", "Fira Sans");
    font_cx.add_fallback_family(*b"Cyrl", "Fira Sans");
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
            @label("Latin, in Firava: The quick brown fox")
            --
            @label("Greek, in Fira Sans: Η γρήγορη καφέ αλεπού")
            --
            @label("Cyrillic, in Fira Sans: Быстрая бурая лиса")
            --
            @FeathersButton
            Children [ @caption("Сохранить ⌘S") ]
        ]
    }
}
