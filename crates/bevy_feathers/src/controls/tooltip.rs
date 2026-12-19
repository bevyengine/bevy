use accesskit::Role;
use bevy_a11y::AccessibilityNode;
use bevy_app::Propagate;
use bevy_ecs::{hierarchy::Children, reflect::ReflectComponent};
use bevy_math::Rot2;
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_scene::prelude::*;
use bevy_text::{FontSourceTemplate, FontWeight};
use bevy_ui::{px, AlignItems, Display, FlexDirection, Node, PositionType, UiRect, UiTransform};
use bevy_ui_widgets::{
    popover::{PopoverArrow, PopoverSide},
    TooltipPopup,
};

use crate::{
    constants::{fonts, size},
    font_styles::InheritableFont,
    rounded_corners::RoundedCorners,
    theme::{
        InheritableThemeTextColor, SurfaceLevel, ThemeBackgroundColor, ThemeBorderColor,
        ThemeContext,
    },
    tokens,
};

const ARROW_LENGTH: f32 = 6.0;
const BORDER_WIDTH: f32 = 1.0;
const CORNER_RADIUS: f32 = 4.0;
const ANCHOR_SPACING: f32 = 2.0;
const MAX_WIDTH: f32 = 240.0;

/// A tooltip popup, placed next to its parent or the entity given by a
/// [`PopoverAnchor`](bevy_ui_widgets::popover::PopoverAnchor).
///
/// This is spawnable by inheriting it as a "scene component" with optional [`FeathersTooltipProps`].
#[derive(SceneComponent, Default, Clone)]
#[scene(FeathersTooltipProps)]
#[derive(Reflect)]
#[reflect(Component, Clone, Default)]
pub struct FeathersTooltip;

/// Props used to construct a [`FeathersTooltip`] scene.
pub struct FeathersTooltipProps {
    /// Content of the tooltip. This can contain multiple entities, which are stacked vertically.
    pub caption: Box<dyn SceneList>,
    /// The side of the anchor where the tooltip is shown when there is room for it.
    pub side: PopoverSide,
    /// Draw an arrow pointing at the anchor (default true).
    pub arrow: bool,
}

impl Default for FeathersTooltipProps {
    fn default() -> Self {
        Self {
            caption: Box::new(bsn_list! {}),
            side: PopoverSide::Top,
            arrow: true,
        }
    }
}

impl FeathersTooltip {
    fn scene(props: FeathersTooltipProps) -> impl Scene {
        let gap = if props.arrow {
            ARROW_LENGTH + ANCHOR_SPACING
        } else {
            ANCHOR_SPACING * 2.0
        };
        bsn! {
            Node {
                position_type: PositionType::Absolute,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Start,
                row_gap: px(2),
                max_width: px(MAX_WIDTH),
                padding: UiRect::axes(px(8), px(4)),
                border: px(BORDER_WIDTH),
                border_radius: {RoundedCorners::All.to_border_radius(CORNER_RADIUS)},
            }
            FeathersTooltip
            AccessibilityNode(accesskit::Node::new(Role::Tooltip))
            TooltipPopup {
                side: {props.side},
                gap: {gap},
            }
            ThemeBackgroundColor(tokens::TOOLTIP_BG)
            ThemeBorderColor(tokens::TOOLTIP_BORDER)
            InheritableThemeTextColor(tokens::TOOLTIP_TEXT)
            InheritableFont {
                font: FontSourceTemplate::Families(fonts::SANS),
                font_size: size::COMPACT_FONT,
                weight: FontWeight::NORMAL,
            }
            Propagate::<ThemeContext>(ThemeContext(SurfaceLevel::Floating))
            Children [
                {props.arrow.then(tooltip_arrow)}
                --
                {props.caption}
            ]
        }
    }
}

fn tooltip_arrow() -> impl SceneList {
    let side = ARROW_LENGTH * core::f32::consts::SQRT_2;
    let inset = BORDER_WIDTH * core::f32::consts::SQRT_2;
    bsn_list! {
        Node {
            position_type: PositionType::Absolute,
            width: px(0),
            height: px(0),
        }
        PopoverArrow {
            corner_margin: {CORNER_RADIUS + ARROW_LENGTH},
        }
        Children [
            @arrow_diamond(0.0, side)
            ThemeBackgroundColor(tokens::TOOLTIP_BORDER)
            --
            @arrow_diamond(inset, side)
            ThemeBackgroundColor(tokens::TOOLTIP_BG)
        ]
    }
}

fn arrow_diamond(inset: f32, side: f32) -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(-side * 0.5),
            top: px(inset - side * 0.5),
            width: px(side),
            height: px(side),
        }
        UiTransform {
            rotation: Rot2::FRAC_PI_4,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::{App, TaskPoolPlugin};
    use bevy_asset::{AssetApp, AssetPlugin};
    use bevy_ecs::entity::Entity;
    use bevy_scene::{ScenePlugin, WorldSceneExt};
    use bevy_ui::{widget::Text, BackgroundColor, BorderColor};
    use bevy_ui_widgets::popover::PopoverAnchor;

    use crate::{
        dark_theme::create_dark_theme,
        theme::{self, ThemeToken, UiTheme},
    };

    fn scene_app() -> App {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
        ));
        app.init_asset::<bevy_text::Font>();
        app.insert_resource(UiTheme(create_dark_theme()))
            .add_observer(theme::on_changed_background)
            .add_observer(theme::on_changed_border);
        app
    }

    fn background(app: &App, entity: Entity) -> bevy_color::Color {
        app.world().get::<BackgroundColor>(entity).unwrap().0
    }

    fn token_color(app: &App, token: &ThemeToken) -> bevy_color::Color {
        app.world().resource::<UiTheme>().color(token)
    }

    #[test]
    fn scene_applies_tokens_side_and_arrow() {
        let mut app = scene_app();
        let tooltip = app
            .world_mut()
            .spawn_scene(bsn! {
                @FeathersTooltip {
                    @caption: bsn! { Text("Save") },
                    @side: PopoverSide::Right,
                }
            })
            .unwrap()
            .id();

        let world = app.world();
        let root = world.entity(tooltip);
        assert_eq!(root.get::<TooltipPopup>().unwrap().side, PopoverSide::Right);
        assert_eq!(root.get::<PopoverAnchor>(), Some(&PopoverAnchor::Parent));
        assert_eq!(
            root.get::<AccessibilityNode>().unwrap().role(),
            Role::Tooltip
        );
        assert_eq!(root.get::<Node>().unwrap().max_width, px(MAX_WIDTH));
        assert_eq!(
            background(&app, tooltip),
            token_color(&app, &tokens::TOOLTIP_BG)
        );
        assert_eq!(
            root.get::<BorderColor>().unwrap().top,
            token_color(&app, &tokens::TOOLTIP_BORDER)
        );
        assert_eq!(
            root.get::<InheritableThemeTextColor>().unwrap().0,
            tokens::TOOLTIP_TEXT
        );

        let children = root.get::<Children>().unwrap();
        assert_eq!(children.len(), 2);
        let arrow = world.entity(children[0]);
        assert!(arrow.contains::<PopoverArrow>());
        let diamonds = arrow.get::<Children>().unwrap();
        assert_eq!(
            background(&app, diamonds[0]),
            token_color(&app, &tokens::TOOLTIP_BORDER)
        );
        assert_eq!(
            background(&app, diamonds[1]),
            token_color(&app, &tokens::TOOLTIP_BG)
        );
        assert!(world.entity(children[1]).contains::<Text>());
    }

    #[test]
    fn scene_without_arrow_has_only_the_caption() {
        let mut app = scene_app();
        let tooltip = app
            .world_mut()
            .spawn_scene(bsn! {
                @FeathersTooltip {
                    @caption: bsn! { Text("Save") },
                    @arrow: false,
                }
            })
            .unwrap()
            .id();
        let world = app.world();
        let children = world.get::<Children>(tooltip).unwrap();
        assert_eq!(children.len(), 1);
        assert!(!world.entity(children[0]).contains::<PopoverArrow>());
    }
}
