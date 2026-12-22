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

/// Icon paths. Each is an SVG document, for use with [`icon`](crate::display::icon) and
/// [`SvgIcon`](crate::display::SvgIcon).
pub mod icons {
    /// Downward-pointing chevron
    pub const CHEVRON_DOWN: &str = "embedded://bevy_feathers/assets/icons/chevron-down.svg";
    /// Right-pointing chevron
    pub const CHEVRON_RIGHT: &str = "embedded://bevy_feathers/assets/icons/chevron-right.svg";
    /// Two columns of three dots, used as a drag handle
    pub const GRIP_VERTICAL: &str = "embedded://bevy_feathers/assets/icons/grip-vertical.svg";
    /// Diagonal Cross
    pub const X: &str = "embedded://bevy_feathers/assets/icons/x.svg";
}

/// Spacing constants
pub mod space {
    use bevy_ui::Val;

    /// Hairline spacing, used for divider lines
    pub const HAIRLINE: Val = Val::Px(1.0);

    /// Extra-small spacing, used for dense content
    pub const XS: Val = Val::Px(2.0);

    /// Small spacing, used for regular content
    pub const S: Val = Val::Px(4.0);

    /// Medium spacing, used for panels
    pub const M: Val = Val::Px(6.0);

    /// Large spacing, used for large controls
    pub const L: Val = Val::Px(8.0);
}

/// Icon size constants
pub mod icon {
    use bevy_ui::Val;

    /// Extra-small icon size (12px)
    pub const XS: Val = Val::Px(12.0);

    /// Small icon size (16px)
    pub const S: Val = Val::Px(16.0);

    /// Medium icon size (20px)
    pub const M: Val = Val::Px(20.0);

    /// Large icon size (24px)
    pub const L: Val = Val::Px(24.0);
}

/// Border radius constants
pub mod radius {
    use bevy_ui::Val;

    /// Small border radius (2px)
    pub const S: Val = Val::Px(2.0);

    /// Medium border radius (4px)
    pub const M: Val = Val::Px(4.0);

    /// Full border radius (50%) for circular or pill shapes
    pub const FULL: Val = Val::Percent(50.0);
}

/// Border width constants
pub mod border {
    use bevy_ui::Val;

    /// Thin border width (1px)
    pub const THIN: Val = Val::Px(1.0);

    /// Thick border width (2px)
    pub const THICK: Val = Val::Px(2.0);
}

/// Font size constants
pub mod font {
    use bevy_text::FontSize;

    /// Extra-small font size (11px)
    pub const XS: FontSize = FontSize::Px(11.0);

    /// Small font size (12px)
    pub const S: FontSize = FontSize::Px(12.0);

    /// Medium font size (14px), used for most widget captions
    pub const M: FontSize = FontSize::Px(14.0);

    /// Large font size (16px), used for headers and dialog box titles
    pub const L: FontSize = FontSize::Px(16.0);

    /// Extra-large font size (18px)
    pub const XL: FontSize = FontSize::Px(18.0);

    /// Extra-extra-large font size (22px)
    pub const XXL: FontSize = FontSize::Px(22.0);
}

/// Size constants
pub mod size {
    use bevy_text::FontSize;
    use bevy_ui::Val;

    /// Compact row height for dense lists.
    ///
    /// Use only for virtualization; otherwise heights should be derived from line-height
    /// plus top and bottom spacing (e.g. `font::S` + 2 * `space::S` = 20px).
    pub const ROW_HEIGHT_COMPACT: Val = Val::Px(20.0);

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
