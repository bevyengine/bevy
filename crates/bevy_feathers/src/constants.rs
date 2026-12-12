//! Various non-themable constants for the Feathers look and feel.

/// Font asset paths
pub mod fonts {
    /// Upright font path: Firava, a variable version of Fira Sans that has every weight.
    pub const REGULAR: &str = "embedded://bevy_feathers/assets/fonts/Firava.ttf";
    /// Italic font path
    pub const ITALIC: &str = "embedded://bevy_feathers/assets/fonts/FiravaItalic.ttf";
    /// Monospace font path
    pub const MONO: &str = "embedded://bevy_feathers/assets/fonts/FiraMono-Medium.ttf";
    /// Supplemental font containing symbols for keyboard modifier keys (command, shift, option,
    /// etc.) which are missing from Firava.
    pub const KEY_SYMBOLS: &str = "embedded://bevy_feathers/assets/fonts/KeySymbols.ttf";
    /// Font family list for regular text: Firava, falling back to the key symbols font for
    /// glyphs that Firava lacks. Font weight and style select the matching Firava face.
    ///
    /// Firava covers Latin scripts only. Text in other scripts, such as Cyrillic, Greek or
    /// Devanagari, uses the fallback families for that script: the system's, with the
    /// `system_font_discovery` feature, or those added with
    /// [`FontCx::add_fallback_family`](bevy_text::FontCx::add_fallback_family).
    ///
    /// These fonts are loaded by [`FeathersCorePlugin`](crate::FeathersCorePlugin).
    pub const SANS: &str = "Firava, Key Symbols";
}

/// Icon paths
pub mod icons {
    /// Downward-pointing chevron
    pub const CHEVRON_DOWN: &str = "embedded://bevy_feathers/assets/icons/chevron-down.png";
    /// Right-pointing chevron
    pub const CHEVRON_RIGHT: &str = "embedded://bevy_feathers/assets/icons/chevron-right.png";
    /// Two columns of three dots, used as a drag handle
    pub const GRIP_VERTICAL: &str = "embedded://bevy_feathers/assets/icons/grip-vertical.png";
    /// Diagonal Cross
    pub const X: &str = "embedded://bevy_feathers/assets/icons/x.png";
}

/// Size constants
pub mod size {
    use bevy_text::FontSize;
    use bevy_ui::Val;

    /// Common row size for buttons, sliders, spinners, etc.
    pub const ROW_HEIGHT: Val = Val::Px(24.0);

    /// Width and height of a checkbox
    pub const CHECKBOX_SIZE: Val = Val::Px(18.0);

    /// Height for pane headers
    pub const HEADER_HEIGHT: Val = Val::Px(30.0);

    /// Width and height of a radio button
    pub const RADIO_SIZE: Val = Val::Px(18.0);

    /// Width of a toggle switch
    pub const TOGGLE_WIDTH: Val = Val::Px(32.0);

    /// Height of a toggle switch
    pub const TOGGLE_HEIGHT: Val = Val::Px(18.0);

    /// Font size used for dialog box titles
    pub const HEADER_FONT: FontSize = FontSize::Px(16.0);

    /// Regular font size, used for most widget captions
    pub const MEDIUM_FONT: FontSize = FontSize::Px(14.0);

    /// Slightly smaller font size, used for text inputs
    pub const COMPACT_FONT: FontSize = FontSize::Px(13.0);

    /// Small font size
    pub const SMALL_FONT: FontSize = FontSize::Px(12.0);

    /// Extra-small font size
    pub const EXTRA_SMALL_FONT: FontSize = FontSize::Px(11.0);
}
