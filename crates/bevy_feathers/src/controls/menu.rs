use alloc::sync::Arc;
use bevy_app::{Plugin, PreUpdate, Propagate};
use bevy_camera::visibility::Visibility;
use bevy_color::Srgba;
use bevy_ecs::{
    change_detection::DetectChanges,
    component::Component,
    entity::Entity,
    hierarchy::{ChildOf, Children},
    lifecycle::{Add, RemovedComponents},
    observer::On,
    query::{Added, Changed, Has, Or, With},
    reflect::ReflectComponent,
    schedule::IntoScheduleConfigs,
    system::{Commands, Query, Res, ResMut},
};
use bevy_log::{info, warn};
use bevy_picking::{cursor::EntityCursor, hover::Hovered, Pickable, PickingSystems};
use bevy_reflect::std_traits::ReflectDefault;
use bevy_reflect::Reflect;
use bevy_scene::prelude::*;
use bevy_text::{FontSourceTemplate, FontWeight};
use bevy_ui::{
    px, AlignItems, AlignSelf, BoxShadow, Checked, Display, Expanded, FlexDirection, GlobalZIndex,
    InteractionDisabled, JustifyContent, Node, OverrideClip, PositionType, Pressed, UiRect,
    UiTargetCamera,
};
use bevy_ui_widgets::{
    popover::{Popover, PopoverAlign, PopoverAnchor, PopoverPlacement, PopoverSide},
    ActivateOnPress, ContextMenu, ContextMenuRequest, MenuAction, MenuButton, MenuEvent,
    MenuFocusState, MenuItem, MenuItemCheckbox, MenuPopup, SubmenuItem,
};

use crate::{
    constants::{fonts, icons, size},
    controls::{check_mark, ButtonVariant, FeathersButton, FeathersToolButton},
    display::icon,
    font_styles::InheritableFont,
    rounded_corners::RoundedCorners,
    theme::{
        InheritableThemeTextColor, SurfaceLevel, ThemeBackgroundColor, ThemeBorderColor,
        ThemeContext,
    },
    tokens,
};
use bevy_input_focus::{
    tab_navigation::NavAction, FocusCause, InputFocus, InputFocusSystems, InputFocusVisible,
};

/// Top-level menu container. This wraps the menu button and provides an anchor for the popover.
///
/// This is spawnable by inheriting it as a "scene component".
#[derive(SceneComponent, Clone, Default, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct FeathersMenu;

impl FeathersMenu {
    fn scene() -> impl Scene {
        bsn! {
            Node {
                height: size::ROW_HEIGHT,
                justify_content: JustifyContent::Stretch,
                align_items: AlignItems::Stretch,
            }
            FeathersMenu
            on(on_menu_event)
        }
    }
}

fn on_menu_event(
    mut ev: On<MenuEvent>,
    q_menu_children: Query<&Children>,
    q_popovers: Query<&mut Visibility, With<FeathersMenuPopup>>,
    q_buttons: Query<(), With<FeathersMenuButton>>,
    mut commands: Commands,
    mut focus: ResMut<InputFocus>,
) {
    match ev.event().action {
        MenuAction::Open(nav) => {
            let Ok(children) = q_menu_children.get(ev.source) else {
                return;
            };
            ev.propagate(false);
            for child in children.iter() {
                if q_popovers.contains(*child) {
                    commands
                        .entity(*child)
                        .try_insert((Visibility::Visible, MenuFocusState::Opening(nav)));
                    return;
                }
            }
            warn!("Menu popup not found");
        }
        MenuAction::Toggle => {
            let Ok(children) = q_menu_children.get(ev.source) else {
                return;
            };
            for child in children.iter() {
                if let Ok(visibility) = q_popovers.get(*child) {
                    ev.propagate(false);
                    if visibility == Visibility::Visible {
                        commands.entity(*child).try_insert(Visibility::Hidden);
                    } else {
                        commands.entity(*child).try_insert((
                            Visibility::Visible,
                            MenuFocusState::Opening(NavAction::First),
                        ));
                    }
                    return;
                }
            }
            warn!("Menu popup not found");
        }
        MenuAction::CloseAll | MenuAction::CloseSubmenu => {
            let Ok(children) = q_menu_children.get(ev.source) else {
                return;
            };
            for child in children.iter() {
                if q_popovers.contains(*child) {
                    ev.propagate(false);
                    commands.entity(*child).try_insert(Visibility::Hidden);
                }
            }
        }
        MenuAction::FocusRoot => {
            let Ok(children) = q_menu_children.get(ev.source) else {
                return;
            };
            for child in children.iter() {
                if q_buttons.contains(*child) {
                    ev.propagate(false);
                    focus.set(*child, FocusCause::Navigated);
                    break;
                }
            }
        }
    }
}

/// Top-level menu container. This wraps the menu button and provides an anchor for the popover.
/// This is slightly different from the normal [`FeathersMenu`] in that it dynamically spawns
/// the menu popup when the menu is shown and despawns it when it is closed, instead of simply
/// hiding the popup. This is the recommended approach for popups which are large, expensive to
/// keep around, or whose items are dynamically generated.
///
/// The popup function should return a scene whose root entity is a [`FeathersMenuPopup`].
#[derive(SceneComponent, Clone)]
pub struct FeathersLazyMenu {
    /// Callback which constructs the popup
    pub popup: Arc<dyn Fn() -> Box<dyn Scene> + Sync + Send>,
}

impl Default for FeathersLazyMenu {
    fn default() -> Self {
        Self {
            popup: Arc::new(|| {
                warn!("Menu content not specified");
                Box::new(bsn! {})
            }),
        }
    }
}

impl FeathersLazyMenu {
    fn scene() -> impl Scene {
        bsn! {
            Node {
                height: size::ROW_HEIGHT,
                justify_content: JustifyContent::Stretch,
                align_items: AlignItems::Stretch,
            }
            FeathersMenu
            on(on_lazy_menu_event)
        }
    }
}

fn on_lazy_menu_event(
    mut ev: On<MenuEvent>,
    q_menu_lazy: Query<&FeathersLazyMenu>,
    q_menu_children: Query<&Children>,
    q_popovers: Query<(), With<FeathersMenuPopup>>,
    q_buttons: Query<(), With<FeathersMenuButton>>,
    mut commands: Commands,
    mut focus: ResMut<InputFocus>,
) {
    match ev.event().action {
        MenuAction::Open(nav) => {
            let Ok(FeathersLazyMenu { popup }) = q_menu_lazy.get(ev.source) else {
                return;
            };
            ev.propagate(false);
            commands
                .entity(ev.source)
                .queue_spawn_related_scenes::<Children>(bsn! {
                    @popup()
                    MenuFocusState::Opening(nav)
                    Visibility::Visible
                });
        }
        MenuAction::Toggle => {
            let Ok(FeathersLazyMenu { popup }) = q_menu_lazy.get(ev.source) else {
                return;
            };
            let Ok(children) = q_menu_children.get(ev.source) else {
                return;
            };
            let mut menu_open = false;
            for child in children.iter() {
                if q_popovers.contains(*child) {
                    ev.propagate(false);
                    menu_open = true;
                    commands.entity(*child).despawn();
                }
            }

            if !menu_open {
                commands
                    .entity(ev.source)
                    .queue_spawn_related_scenes::<Children>(bsn! {
                        @popup()
                        MenuFocusState::Opening(NavAction::First)
                        Visibility::Visible
                    });
            }
        }
        MenuAction::CloseAll | MenuAction::CloseSubmenu => {
            let Ok(children) = q_menu_children.get(ev.source) else {
                return;
            };
            for child in children.iter() {
                if q_popovers.contains(*child) {
                    ev.propagate(false);
                    commands.entity(*child).despawn();
                }
            }
        }
        MenuAction::FocusRoot => {
            info!("FocusRoot");
            let Ok(children) = q_menu_children.get(ev.source) else {
                return;
            };
            for child in children.iter() {
                if q_buttons.contains(*child) {
                    ev.propagate(false);
                    focus.set(*child, FocusCause::Navigated);
                    break;
                }
            }
        }
    }
}

/// A menu button widget. This produces a button that has a dropdown arrow.
///
/// This is spawnable by inheriting it as a "scene component" with optional [`FeathersMenuButtonProps`].
#[derive(SceneComponent, Default, Clone)]
#[scene(FeathersMenuButtonProps)]
#[derive(Reflect)]
#[reflect(Component, Default, Clone)]
pub struct FeathersMenuButton;

/// Props used to construct a [`FeathersMenuButton`] scene.
pub struct FeathersMenuButtonProps {
    /// Label for this menu button
    pub caption: Box<dyn SceneList>,
    /// Rounded corners options
    pub corners: RoundedCorners,
    /// Include the standard downward-pointing chevron (default true).
    pub arrow: bool,
}

impl Default for FeathersMenuButtonProps {
    fn default() -> Self {
        Self {
            caption: Box::new(bsn_list! {}),
            corners: Default::default(),
            arrow: true,
        }
    }
}
impl FeathersMenuButton {
    fn scene(props: FeathersMenuButtonProps) -> impl Scene {
        bsn! {
            @FeathersButton {
                @caption: {props.caption},
                @variant: ButtonVariant::Normal,
                @corners: {props.corners},
            }
            ActivateOnPress
            MenuButton
            FeathersMenuButton
            // Additional children for menu chevron
            Children [
                {
                    props.arrow.then(|| bsn_list! {
                        Node {
                            flex_grow: 1.0,
                        }
                        --
                        @icon(icons::CHEVRON_DOWN)
                    })
                }
            ]
        }
    }
}

/// A menu button widget with the tool button form factor. This produces a button that has a
/// dropdown arrow.
///
/// This is spawnable by inheriting it as a "scene component" with optional [`FeathersMenuButtonProps`].
#[derive(SceneComponent, Default, Clone)]
#[scene(FeathersMenuButtonProps)]
#[derive(Reflect)]
#[reflect(Component, Default, Clone)]
pub struct FeathersMenuToolButton;

impl FeathersMenuToolButton {
    fn scene(props: FeathersMenuButtonProps) -> impl Scene {
        bsn! {
            @FeathersToolButton {
                @caption: {props.caption},
                @variant: ButtonVariant::Normal,
                @corners: {props.corners},
            }
            ActivateOnPress
            MenuButton
            FeathersMenuButton
            // Additional children for menu chevron
            Children [
                {
                    props.arrow.then(|| bsn_list! {
                        Node { min_width: px(2) }
                        --
                        @icon(icons::CHEVRON_DOWN)
                    })
                }
            ]
        }
    }
}

const POPUP_BORDER: f32 = 1.0;
const POPUP_PADDING: f32 = 4.0;

/// A menu popup widget.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct FeathersMenuPopup;

impl FeathersMenuPopup {
    fn scene() -> impl Scene {
        bsn! {
            Node {
                position_type: PositionType::Absolute,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Stretch,
                align_items: AlignItems::Stretch,
                border: px(POPUP_BORDER),
                padding: UiRect::axes(px(0), px(POPUP_PADDING)),
                border_radius: {RoundedCorners::All.to_border_radius(4.0)},
            }
            FeathersMenuPopup
            MenuPopup
            Visibility::Hidden
            ThemeBackgroundColor(tokens::MENU_BG)
            ThemeBorderColor(tokens::MENU_BORDER)
            Propagate::<ThemeContext>(ThemeContext(SurfaceLevel::Floating))
            BoxShadow::new(
                Srgba::BLACK.with_alpha(0.9).into(),
                px(0),
                px(0),
                px(1),
                px(4),
            )
            GlobalZIndex(100)
            Popover {
                positions: vec![
                    PopoverPlacement {
                        side: PopoverSide::Bottom,
                        align: PopoverAlign::Start,
                        gap: 2.0,
                    },
                    PopoverPlacement {
                        side: PopoverSide::Top,
                        align: PopoverAlign::Start,
                        gap: 2.0,
                    },
                ],
                window_margin: 10.0,
            }
            OverrideClip
        }
    }
}

/// A menu item widget.
///
/// This is spawnable by inheriting it as a "scene component" with optional [`FeathersMenuItemProps`].
#[derive(SceneComponent, Default, Clone)]
#[scene(FeathersMenuItemProps)]
#[derive(Reflect)]
#[reflect(Component, Default, Clone)]
pub struct FeathersMenuItem;

/// Props used to construct a [`FeathersMenuItem`] scene.
pub struct FeathersMenuItemProps {
    /// Label for this menu item
    pub caption: Box<dyn SceneList>,
}

impl Default for FeathersMenuItemProps {
    fn default() -> Self {
        Self {
            caption: Box::new(bsn_list! {}),
        }
    }
}

impl FeathersMenuItem {
    fn scene(props: FeathersMenuItemProps) -> impl Scene {
        bsn! {
            Node {
                height: size::ROW_HEIGHT,
                min_width: size::ROW_HEIGHT,
                justify_content: JustifyContent::Start,
                align_items: AlignItems::Center,
                padding: UiRect::horizontal(px(8)),
            }
            FeathersMenuItem
            MenuItem
            Hovered
            EntityCursor::System(bevy_window::SystemCursorIcon::Pointer)
            ThemeBackgroundColor(tokens::MENU_BG) // Same as menu
            InheritableThemeTextColor(tokens::MENUITEM_TEXT)
            InheritableFont {
                font: FontSourceTemplate::Families(fonts::SANS),
                font_size: size::MEDIUM_FONT,
                weight: FontWeight::NORMAL,
            }
            Children [
                {props.caption}
            ]
        }
    }
}

/// A menu item that opens a nested menu to its side, with a chevron at its trailing edge.
///
/// This is spawnable by inheriting it as a "scene component" with optional
/// [`FeathersSubmenuItemProps`].
#[derive(SceneComponent, Default, Clone)]
#[scene(FeathersSubmenuItemProps)]
#[derive(Reflect)]
#[reflect(Component, Default, Clone)]
pub struct FeathersSubmenuItem;

/// Props used to construct a [`FeathersSubmenuItem`] scene.
pub struct FeathersSubmenuItemProps {
    /// Label for this menu item
    pub caption: Box<dyn SceneList>,
    /// The items of the nested menu
    pub items: Box<dyn SceneList>,
}

impl Default for FeathersSubmenuItemProps {
    fn default() -> Self {
        Self {
            caption: Box::new(bsn_list! {}),
            items: Box::new(bsn_list! {}),
        }
    }
}

impl FeathersSubmenuItem {
    fn scene(props: FeathersSubmenuItemProps) -> impl Scene {
        let popover = submenu_popover();
        bsn! {
            @FeathersMenuItem {
                @caption: {props.caption},
            }
            SubmenuItem
            FeathersSubmenuItem
            Children [
                Node {
                    flex_grow: 1.0,
                    min_width: px(16),
                }
                --
                @icon(icons::CHEVRON_RIGHT)
                --
                #submenu_anchor
                Node {
                    position_type: PositionType::Absolute,
                    top: px(-POPUP_BORDER - POPUP_PADDING),
                    bottom: px(-POPUP_BORDER - POPUP_PADDING),
                    left: px(-POPUP_BORDER),
                    right: px(-POPUP_BORDER),
                }
                Pickable::IGNORE
                --
                @FeathersMenuPopup
                popover
                PopoverAnchor::Entity(#submenu_anchor)
                Children [ {props.items} ]
            ]
        }
    }
}

/// A menu item that shows a check mark while it has the [`Checked`] component.
///
/// This is spawnable by inheriting it as a "scene component" with optional [`FeathersMenuItemProps`].
#[derive(SceneComponent, Default, Clone)]
#[scene(FeathersMenuItemProps)]
#[derive(Reflect)]
#[reflect(Component, Default, Clone)]
pub struct FeathersMenuItemCheckbox;

impl FeathersMenuItemCheckbox {
    fn scene(props: FeathersMenuItemProps) -> impl Scene {
        bsn! {
            @FeathersMenuItem
            Node { column_gap: px(4) }
            MenuItemCheckbox
            FeathersMenuItemCheckbox
            Children [
                Node {
                    width: size::CHECKBOX_SIZE,
                    height: size::CHECKBOX_SIZE,
                    border: px(2),
                    flex_shrink: 0.,
                }
                Children [
                    @check_mark()
                    MenuItemCheckMark
                    Visibility::Hidden
                ]
                --
                {props.caption}
            ]
        }
    }
}

fn raise_submenu_popup(
    add: On<Add<Expanded>>,
    q_item: Query<&Children, With<FeathersSubmenuItem>>,
    q_popup: Query<Option<&GlobalZIndex>, With<FeathersMenuPopup>>,
    q_z: Query<&GlobalZIndex>,
    q_parent: Query<&ChildOf>,
    mut commands: Commands,
) {
    let Ok(children) = q_item.get(add.entity) else {
        return;
    };
    let Some((popup, z)) = children
        .iter()
        .find_map(|child| q_popup.get(*child).ok().map(|z| (*child, z)))
    else {
        return;
    };
    let Some(below) = q_parent
        .iter_ancestors(add.entity)
        .find_map(|entity| q_z.get(entity).ok())
    else {
        return;
    };
    let raised = GlobalZIndex(below.0 + 1);
    if z != Some(&raised) {
        commands.entity(popup).insert(raised);
    }
}

fn submenu_popover() -> Popover {
    let at = |side, align| PopoverPlacement {
        side,
        align,
        gap: 0.0,
    };
    Popover {
        positions: vec![
            at(PopoverSide::Right, PopoverAlign::Start),
            at(PopoverSide::Left, PopoverAlign::Start),
            at(PopoverSide::Right, PopoverAlign::End),
            at(PopoverSide::Left, PopoverAlign::End),
        ],
        window_margin: 4.0,
    }
}

/// A context menu opened by `request`, holding `items`.
///
/// Spawn it from an observer of [`ContextMenuRequest`]. The popup opens at the requested point and
/// focuses its first item.
pub fn context_menu(request: &ContextMenuRequest, items: impl SceneList) -> impl Scene {
    let menu = ContextMenu::new(request.entity);
    let popover = ContextMenu::popover();
    let position = request.position;
    let camera = request
        .hit
        .as_ref()
        .map(|hit| hit.camera)
        .map(|camera| bsn! { UiTargetCamera({camera}) });
    bsn! {
        @FeathersMenuPopup
        menu
        popover
        PopoverAnchor::Point({position})
        @{camera}
        Visibility::Visible
        MenuFocusState::Opening(NavAction::First)
        Children [ {items} ]
    }
}

/// Marker for the check mark of a [`FeathersMenuItemCheckbox`]
#[derive(Component, Default, Clone, Reflect)]
#[reflect(Component, Clone, Default)]
struct MenuItemCheckMark;

fn update_menuitem_check_marks(
    q_items: Query<(Has<Checked>, Has<InteractionDisabled>), With<FeathersMenuItemCheckbox>>,
    q_changed: Query<
        Entity,
        (
            With<FeathersMenuItemCheckbox>,
            Or<(Added<Checked>, Added<InteractionDisabled>)>,
        ),
    >,
    mut removed_checked: RemovedComponents<Checked>,
    mut removed_disabled: RemovedComponents<InteractionDisabled>,
    q_children: Query<&Children>,
    q_mark: Query<&ThemeBorderColor, With<MenuItemCheckMark>>,
    mut commands: Commands,
) {
    for item_ent in q_changed
        .iter()
        .chain(removed_checked.read())
        .chain(removed_disabled.read())
    {
        let Ok((checked, disabled)) = q_items.get(item_ent) else {
            continue;
        };
        let Some((mark_ent, mark_color)) = q_children
            .iter_descendants(item_ent)
            .find_map(|ent| q_mark.get(ent).ok().map(|color| (ent, color)))
        else {
            continue;
        };
        let mark_token = match disabled {
            true => tokens::CHECKBOX_MARK_DISABLED,
            false => tokens::CHECKBOX_MARK,
        };
        if mark_color.0 != mark_token {
            commands
                .entity(mark_ent)
                .insert(ThemeBorderColor(mark_token));
        }
        commands.entity(mark_ent).insert(match checked {
            true => Visibility::Inherited,
            false => Visibility::Hidden,
        });
    }
}

fn update_menuitem_styles(
    q_menuitems: Query<
        (
            Entity,
            Has<InteractionDisabled>,
            Has<Pressed>,
            Has<Expanded>,
            &Hovered,
            &ThemeBackgroundColor,
            &InheritableThemeTextColor,
        ),
        (
            With<FeathersMenuItem>,
            Or<(
                Changed<Hovered>,
                Added<Pressed>,
                Added<InteractionDisabled>,
                Added<Expanded>,
            )>,
        ),
    >,
    mut commands: Commands,
    focus: Res<InputFocus>,
    focus_visible: Res<InputFocusVisible>,
) {
    for (item_ent, disabled, pressed, expanded, hovered, bg_color, font_color) in q_menuitems.iter()
    {
        set_menuitem_colors(
            item_ent,
            disabled,
            pressed,
            hovered.0 || expanded,
            Some(item_ent) == focus.get() && focus_visible.0,
            bg_color,
            font_color,
            &mut commands,
        );
    }
}

fn update_menuitem_styles_remove(
    q_menuitems: Query<
        (
            Entity,
            Has<InteractionDisabled>,
            Has<Pressed>,
            Has<Expanded>,
            &Hovered,
            &ThemeBackgroundColor,
            &InheritableThemeTextColor,
        ),
        With<FeathersMenuItem>,
    >,
    mut removed_disabled: RemovedComponents<InteractionDisabled>,
    mut removed_pressed: RemovedComponents<Pressed>,
    mut removed_expanded: RemovedComponents<Expanded>,
    focus: Res<InputFocus>,
    focus_visible: Res<InputFocusVisible>,
    mut commands: Commands,
) {
    removed_disabled
        .read()
        .chain(removed_pressed.read())
        .chain(removed_expanded.read())
        .for_each(|ent| {
            if let Ok((item_ent, disabled, pressed, expanded, hovered, bg_color, font_color)) =
                q_menuitems.get(ent)
            {
                set_menuitem_colors(
                    item_ent,
                    disabled,
                    pressed,
                    hovered.0 || expanded,
                    Some(item_ent) == focus.get() && focus_visible.0,
                    bg_color,
                    font_color,
                    &mut commands,
                );
            }
        });
}

fn update_menuitem_styles_focus_changed(
    q_menuitems: Query<
        (
            Entity,
            Has<InteractionDisabled>,
            Has<Pressed>,
            Has<Expanded>,
            &Hovered,
            &ThemeBackgroundColor,
            &InheritableThemeTextColor,
        ),
        With<FeathersMenuItem>,
    >,
    focus: Res<InputFocus>,
    focus_visible: Res<InputFocusVisible>,
    mut commands: Commands,
) {
    if focus.is_changed() || focus_visible.is_changed() {
        for (item_ent, disabled, pressed, expanded, hovered, bg_color, font_color) in
            q_menuitems.iter()
        {
            set_menuitem_colors(
                item_ent,
                disabled,
                pressed,
                hovered.0 || expanded,
                Some(item_ent) == focus.get() && focus_visible.0,
                bg_color,
                font_color,
                &mut commands,
            );
        }
    }
}

fn set_menuitem_colors(
    button_ent: Entity,
    disabled: bool,
    pressed: bool,
    hovered: bool,
    focused: bool,
    bg_color: &ThemeBackgroundColor,
    font_color: &InheritableThemeTextColor,
    commands: &mut Commands,
) {
    let bg_token = match (focused, pressed, hovered) {
        (true, _, _) => tokens::MENUITEM_BG_FOCUSED,
        (false, true, _) => tokens::MENUITEM_BG_PRESSED,
        (false, false, true) => tokens::MENUITEM_BG_HOVER,
        (false, false, false) => tokens::MENUITEM_BG,
    };

    let font_color_token = match disabled {
        true => tokens::MENUITEM_TEXT_DISABLED,
        false => tokens::MENUITEM_TEXT,
    };

    // Change background color
    if bg_color.0 != bg_token {
        commands
            .entity(button_ent)
            .insert(ThemeBackgroundColor(bg_token));
    }

    // Change font color
    if font_color.0 != font_color_token {
        commands
            .entity(button_ent)
            .insert(InheritableThemeTextColor(font_color_token));
    }
}

/// A decorative divider between menu items
#[derive(SceneComponent, Default, Clone, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct FeathersMenuDivider;

impl FeathersMenuDivider {
    fn scene() -> impl Scene {
        bsn! {
            Node {
                height: px(1),
                justify_content: JustifyContent::Start,
                align_self: AlignSelf::Stretch,
                margin: UiRect::vertical(px(2)),
            }
            ThemeBackgroundColor(tokens::MENU_BORDER) // Same as menu
        }
    }
}

/// Plugin which registers the systems for updating the menu and menu button styles.
pub struct MenuPlugin;

impl Plugin for MenuPlugin {
    fn build(&self, app: &mut bevy_app::App) {
        app.add_observer(raise_submenu_popup);
        app.add_systems(
            PreUpdate,
            (
                update_menuitem_styles,
                update_menuitem_styles_remove,
                update_menuitem_styles_focus_changed,
                update_menuitem_check_marks,
            )
                .in_set(PickingSystems::Last)
                // After Dispatch systems so that these systems use the most updated `InputFocus`.
                .after(InputFocusSystems::Dispatch),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::{App, TaskPoolPlugin};
    use bevy_asset::{AssetApp, AssetPlugin};
    use bevy_ecs::{system::RunSystemOnce, world::World};
    use bevy_scene::{ScenePlugin, WorldSceneExt};

    #[test]
    fn close_all_ignores_popup_despawned_during_menu_event() {
        fn despawn_menu(ev: On<MenuEvent>, mut commands: Commands) {
            commands.entity(ev.source).try_despawn();
        }

        let mut world = World::new();
        world.init_resource::<InputFocus>();

        let menu = world.spawn_empty().id();
        world.spawn((ChildOf(menu), FeathersMenuPopup, Visibility::Visible));

        world.entity_mut(menu).observe(despawn_menu);
        world.entity_mut(menu).observe(on_menu_event);

        world
            .run_system_once(move |mut commands: Commands| {
                commands.trigger(MenuEvent {
                    source: menu,
                    action: MenuAction::CloseAll,
                });
            })
            .unwrap();
    }

    fn scene_app() -> App {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
            bevy_ui::UiPlugin,
            bevy_ui_widgets::MenuPlugin,
        ));
        app.init_asset::<bevy_text::Font>();
        app
    }

    fn mark_visibility(app: &mut App, item: Entity) -> Visibility {
        app.world_mut()
            .run_system_once(update_menuitem_check_marks)
            .unwrap();
        let world = app.world_mut();
        let mark = world
            .query_filtered::<Entity, With<MenuItemCheckMark>>()
            .iter(world)
            .find(|mark| {
                world
                    .entity(*mark)
                    .get::<ChildOf>()
                    .and_then(|parent| world.entity(parent.parent()).get::<ChildOf>())
                    .is_some_and(|parent| parent.parent() == item)
            })
            .unwrap();
        *world.entity(mark).get::<Visibility>().unwrap()
    }

    #[test]
    fn check_mark_is_visible_only_while_checked() {
        let mut app = scene_app();
        let checked = app
            .world_mut()
            .spawn_scene(bsn! { @FeathersMenuItemCheckbox Checked })
            .unwrap()
            .id();
        let unchecked = app
            .world_mut()
            .spawn_scene(bsn! { @FeathersMenuItemCheckbox })
            .unwrap()
            .id();

        assert_eq!(mark_visibility(&mut app, checked), Visibility::Inherited);
        assert_eq!(mark_visibility(&mut app, unchecked), Visibility::Hidden);

        app.world_mut().entity_mut(checked).remove::<Checked>();
        app.world_mut().entity_mut(unchecked).insert(Checked);
        assert_eq!(mark_visibility(&mut app, checked), Visibility::Hidden);
        assert_eq!(mark_visibility(&mut app, unchecked), Visibility::Inherited);
    }

    #[test]
    fn checkbox_item_scene_exposes_role_and_toggled_state() {
        let mut app = scene_app();
        let unchecked = app
            .world_mut()
            .spawn_scene(bsn! { @FeathersMenuItemCheckbox })
            .unwrap()
            .id();
        let checked = app
            .world_mut()
            .spawn_scene(bsn! { @FeathersMenuItemCheckbox Checked })
            .unwrap()
            .id();

        for (item, toggled) in [
            (unchecked, accesskit::Toggled::False),
            (checked, accesskit::Toggled::True),
        ] {
            let node = app
                .world()
                .entity(item)
                .get::<bevy_a11y::AccessibilityNode>()
                .unwrap();
            assert_eq!(node.role(), accesskit::Role::MenuItemCheckBox);
            assert_eq!(node.toggled(), Some(toggled));
        }
    }

    #[test]
    fn submenu_item_scene_nests_a_hidden_popup_with_its_items() {
        let mut app = scene_app();
        app.init_asset::<bevy_image::Image>();
        let item = app
            .world_mut()
            .spawn_scene(bsn! {
                @FeathersSubmenuItem {
                    @items: bsn_list! { @FeathersMenuItem -- @FeathersMenuItem },
                }
            })
            .unwrap()
            .id();

        let world = app.world_mut();
        assert!(world.entity(item).contains::<SubmenuItem>());
        let popup = world
            .entity(item)
            .get::<Children>()
            .unwrap()
            .iter()
            .copied()
            .find(|child| world.entity(*child).contains::<MenuPopup>())
            .unwrap();
        assert_eq!(
            world.entity(popup).get::<Visibility>(),
            Some(&Visibility::Hidden)
        );
        assert_eq!(world.entity(popup).get::<Children>().unwrap().len(), 2);
    }

    #[test]
    fn context_menu_scene_opens_at_the_requested_point() {
        let mut app = scene_app();
        let owner = app.world_mut().spawn_empty().id();
        let request = ContextMenuRequest {
            entity: owner,
            target: owner,
            position: bevy_math::Vec2::new(40.0, 30.0),
            hit: None,
        };
        let popup = app
            .world_mut()
            .spawn_scene(context_menu(&request, bsn_list! { @FeathersMenuItem }))
            .unwrap()
            .id();

        let entity = app.world().entity(popup);
        assert_eq!(entity.get::<ContextMenu>().unwrap().owner, owner);
        assert!(entity.contains::<MenuPopup>());
        assert_eq!(
            entity.get::<PopoverAnchor>(),
            Some(&PopoverAnchor::Point(bevy_math::Vec2::new(40.0, 30.0)))
        );
        assert_eq!(entity.get::<Visibility>(), Some(&Visibility::Visible));
        assert_eq!(
            entity.get::<MenuFocusState>(),
            Some(&MenuFocusState::Opening(NavAction::First))
        );
    }

    fn nested_popup(world: &World, item: Entity) -> Entity {
        world
            .entity(item)
            .get::<Children>()
            .unwrap()
            .iter()
            .copied()
            .find(|child| world.entity(*child).contains::<MenuPopup>())
            .unwrap()
    }

    #[test]
    fn submenu_item_stays_highlighted_while_its_submenu_is_open() {
        let mut app = scene_app();
        app.init_asset::<bevy_image::Image>()
            .init_resource::<InputFocus>()
            .init_resource::<InputFocusVisible>();
        let item = app
            .world_mut()
            .spawn_scene(bsn! {
                @FeathersSubmenuItem {
                    @items: bsn_list! { @FeathersMenuItem },
                }
            })
            .unwrap()
            .id();
        let background = |app: &App| {
            app.world()
                .get::<ThemeBackgroundColor>(item)
                .unwrap()
                .0
                .clone()
        };
        let expanded = |app: &App| {
            app.world()
                .get::<bevy_a11y::AccessibilityNode>(item)
                .unwrap()
                .is_expanded()
        };
        assert_eq!(expanded(&app), Some(false));

        app.world_mut().entity_mut(item).insert(Expanded);
        app.world_mut()
            .run_system_once(update_menuitem_styles)
            .unwrap();
        assert_eq!(background(&app), tokens::MENUITEM_BG_HOVER);
        assert_eq!(expanded(&app), Some(true));

        app.world_mut().entity_mut(item).remove::<Expanded>();
        app.world_mut()
            .run_system_once(update_menuitem_styles_remove)
            .unwrap();
        assert_eq!(background(&app), tokens::MENUITEM_BG);
        assert_eq!(expanded(&app), Some(false));
    }

    #[test]
    fn open_submenus_draw_above_the_menus_that_hold_them() {
        let mut app = scene_app();
        app.init_asset::<bevy_image::Image>()
            .add_observer(raise_submenu_popup);
        let outer = app
            .world_mut()
            .spawn_scene(bsn! {
                @FeathersMenuPopup
                Children [
                    @FeathersSubmenuItem {
                        @items: bsn_list! {
                            @FeathersSubmenuItem {
                                @items: bsn_list! { @FeathersMenuItem },
                            }
                        },
                    }
                ]
            })
            .unwrap()
            .id();
        let world = app.world_mut();
        let first = world.entity(outer).get::<Children>().unwrap()[0];
        let middle = nested_popup(world, first);
        let second = world.entity(middle).get::<Children>().unwrap()[0];
        let inner = nested_popup(world, second);

        world.entity_mut(first).insert(Expanded);
        world.flush();
        world.entity_mut(second).insert(Expanded);
        world.flush();

        assert_eq!(world.get::<GlobalZIndex>(outer), Some(&GlobalZIndex(100)));
        assert_eq!(world.get::<GlobalZIndex>(middle), Some(&GlobalZIndex(101)));
        assert_eq!(world.get::<GlobalZIndex>(inner), Some(&GlobalZIndex(102)));
    }

    #[test]
    fn each_submenu_popup_is_anchored_to_its_own_item() {
        let mut app = scene_app();
        app.init_asset::<bevy_image::Image>();
        let outer = app
            .world_mut()
            .spawn_scene(bsn! {
                @FeathersMenuPopup
                Children [
                    @FeathersSubmenuItem { @items: bsn_list! { @FeathersMenuItem } }
                    --
                    @FeathersSubmenuItem { @items: bsn_list! { @FeathersMenuItem } }
                ]
            })
            .unwrap()
            .id();
        let world = app.world();
        for item in world.entity(outer).get::<Children>().unwrap().iter() {
            let popup = nested_popup(world, *item);
            let PopoverAnchor::Entity(anchor) = *world.get::<PopoverAnchor>(popup).unwrap() else {
                panic!("submenu popup is not anchored to an entity");
            };
            assert_eq!(
                world.get::<ChildOf>(anchor).map(ChildOf::parent),
                Some(*item)
            );
            assert!(world.get::<Pickable>(anchor).is_some());
        }
    }
}
