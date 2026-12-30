use accesskit::Role;
use bevy_a11y::AccessibilityNode;
use bevy_app::{Plugin, PostUpdate, PreUpdate};
use bevy_ecs::{
    change_detection::{DetectChanges, Ref},
    component::Component,
    entity::Entity,
    hierarchy::{ChildOf, Children},
    lifecycle::RemovedComponents,
    query::{Added, Changed, Has, Or, With},
    reflect::ReflectComponent,
    schedule::IntoScheduleConfigs as _,
    system::{Commands, Query, Res},
};
use bevy_input_focus::{InputFocus, InputFocusSystems, InputFocusVisible};
use bevy_picking::{cursor::EntityCursor, hover::Hovered, Pickable, PickingSystems};
use bevy_reflect::{prelude::ReflectDefault, Reflect};
use bevy_scene::{bsn, bsn_list, Scene, SceneComponent, SceneList};
use bevy_text::{FontSize, FontSourceTemplate, FontWeight};
use bevy_ui::{
    px, AlignItems, BorderRadius, Display, FlexDirection, InteractionDisabled, JustifyContent,
    Node, Overflow, OverflowAxis, PositionType, Selected, UiRect,
};
use bevy_ui_widgets::{
    ActiveDescendant, ControlOrientation, ListBox, ListItem, MenuFocusSystem, ScrollArea,
};

use crate::{
    constants::{fonts, size},
    controls::{FeathersScrollbar, ScrollbarGutter},
    font_styles::InheritableFont,
    theme::{InheritableThemeTextColor, ThemeBackgroundColor, ThemeBorderColor},
    tokens, FeathersSystems,
};

/// A container that displays a scrolling list of items.
///
/// A more complete explanation of how to control this widget can be found in the documentation
/// for [`ListBox`] and [`bevy_ui_widgets`].
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(FeathersListViewProps)]
#[reflect(Component, Clone, Default)]
pub struct FeathersListView;

/// Props used to construct a [`FeathersListView`] scene.
pub struct FeathersListViewProps {
    /// The list of items to be displayed in the list view.
    pub rows: Box<dyn SceneList>,
}

impl Default for FeathersListViewProps {
    fn default() -> Self {
        Self {
            rows: Box::new(bsn_list! {}),
        }
    }
}

impl FeathersListView {
    /// Scene function for list view.
    pub fn scene(props: FeathersListViewProps) -> impl Scene {
        bsn! {
            // Outer frame that holds the scrollbar
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                justify_content: JustifyContent::Start,
                padding: UiRect {
                    right: px(14) // Room for scrollbar
                },
            }
            ScrollbarGutter(px(14))
            ListBox
            AccessibilityNode(accesskit::Node::new(Role::ListBox))
            Children [
                // Inner part that scrolls
                #inner
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    align_items: AlignItems::Stretch,
                    justify_content: JustifyContent::Start,
                    overflow: Overflow{x: OverflowAxis::Clip, y: OverflowAxis::Scroll},
                }
                ScrollArea
                Children [
                    {props.rows}
                ]
                --
                @FeathersScrollbar {
                    @target: #inner,
                    @orientation: {ControlOrientation::Vertical}
                }
                Node {
                    position_type: PositionType::Absolute,
                    right: px(0),
                    top: px(0),
                    bottom: px(0),
                    width: px(6),
                }
            ]
        }
    }
}

/// A selectable row in a list of items
#[derive(SceneComponent, Default, Clone, Reflect)]
#[reflect(Component, Clone, Default)]
pub struct FeathersListRow;

impl FeathersListRow {
    /// Scene function for list row.
    pub fn scene() -> impl Scene {
        bsn! {
            Node {
                min_height: size::ROW_HEIGHT,
                min_width: size::ROW_HEIGHT,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::Start,
                align_items: AlignItems::Center,
                padding: UiRect::axes(px(8), px(2)),
            }
            AccessibilityNode(accesskit::Node::new(Role::ListItem))
            InheritableThemeTextColor(tokens::LISTROW_TEXT)
            ThemeBackgroundColor(tokens::LISTROW_BG)
            InheritableFont {
                font: FontSourceTemplate::Families(fonts::SANS),
                font_size: FontSize::Px(14.0),
                weight: FontWeight::NORMAL,
            }
            Hovered
            ListItem
        }
    }
}

/// Marker for the listrow check mark
#[derive(Component, Default, Clone, Reflect)]
#[reflect(Component, Clone, Default)]
struct ActiveRowOutline;

fn update_listrow_styles(
    q_listrows: Query<
        (
            Entity,
            Has<InteractionDisabled>,
            Has<Selected>,
            &Hovered,
            &ThemeBackgroundColor,
            &InheritableThemeTextColor,
        ),
        (
            With<FeathersListRow>,
            Or<(
                Changed<Hovered>,
                Added<Selected>,
                Added<InteractionDisabled>,
            )>,
        ),
    >,
    mut commands: Commands,
) {
    for (listrow_ent, disabled, selected, hovered, bg_color, font_color) in q_listrows.iter() {
        set_listrow_styles(
            listrow_ent,
            disabled,
            selected,
            hovered.0,
            bg_color,
            font_color,
            &mut commands,
        );
    }
}

fn update_listrow_styles_remove(
    q_listrows: Query<
        (
            Entity,
            Has<InteractionDisabled>,
            Has<Selected>,
            &Hovered,
            &ThemeBackgroundColor,
            &InheritableThemeTextColor,
        ),
        With<FeathersListRow>,
    >,
    mut removed_disabled: RemovedComponents<InteractionDisabled>,
    mut removed_selected: RemovedComponents<Selected>,
    mut commands: Commands,
) {
    removed_disabled
        .read()
        .chain(removed_selected.read())
        .for_each(|ent| {
            if let Ok((listrow_ent, disabled, selected, hovered, bg_color, font_color)) =
                q_listrows.get(ent)
            {
                set_listrow_styles(
                    listrow_ent,
                    disabled,
                    selected,
                    hovered.0,
                    bg_color,
                    font_color,
                    &mut commands,
                );
            }
        });
}

fn set_listrow_styles(
    listrow_ent: Entity,
    disabled: bool,
    selected: bool,
    hovered: bool,
    bg_color: &ThemeBackgroundColor,
    font_color: &InheritableThemeTextColor,
    commands: &mut Commands,
) {
    let outline_bg_token = match (disabled, selected, hovered) {
        (false, true, _) => tokens::LISTROW_BG_SELECTED,
        (false, false, true) => tokens::LISTROW_BG_HOVER,
        _ => tokens::LISTROW_BG,
    };

    let font_color_token = match disabled {
        true => tokens::LISTROW_TEXT_DISABLED,
        false => tokens::LISTROW_TEXT,
    };

    let cursor_shape = match disabled {
        true => bevy_window::SystemCursorIcon::NotAllowed,
        false => bevy_window::SystemCursorIcon::Pointer,
    };

    // Change outline background
    if bg_color.0 != outline_bg_token {
        commands
            .entity(listrow_ent)
            .insert(ThemeBackgroundColor(outline_bg_token));
    }

    // Change font color
    if font_color.0 != font_color_token {
        commands
            .entity(listrow_ent)
            .insert(InheritableThemeTextColor(font_color_token));
    }

    // Change cursor shape
    commands
        .entity(listrow_ent)
        .insert(EntityCursor::System(cursor_shape));
}

fn on_change_focus(
    focus: Res<InputFocus>,
    focus_visible: Res<InputFocusVisible>,
    q_listbox: Query<Ref<ActiveDescendant>, With<ListBox>>,
    q_row_outline: Query<(Entity, &ChildOf), With<ActiveRowOutline>>,
    mut commands: Commands,
) {
    let focused_listbox = focus.get().and_then(|entity| q_listbox.get(entity).ok());
    let active_changed = focused_listbox
        .as_ref()
        .is_some_and(DetectChanges::is_changed);

    if focus.is_changed() || focus_visible.is_changed() || active_changed {
        let active_row = focused_listbox.and_then(|active| active.0);
        // Highlight the active descendant of the current focused listbox, clear all others.
        highlight_active(&q_row_outline, &mut commands, active_row, focus_visible.0);
    }
}

fn highlight_active(
    q_row_outline: &Query<'_, '_, (Entity, &ChildOf), With<ActiveRowOutline>>,
    commands: &mut Commands<'_, '_>,
    active_row: Option<Entity>,
    show_highlight: bool,
) {
    // Despawn all active outlines that aren't the current active descendant.
    let mut needs_spawn = show_highlight;
    for (outline_id, ChildOf(outline_parent)) in q_row_outline.iter() {
        let is_active = Some(*outline_parent) == active_row;
        if is_active && show_highlight {
            // If we already have a highlight for the active element, then do nothing.
            needs_spawn = false;
        } else {
            // If this isn't the active highlight, or we are not showing highlights, then
            // despawn any highlight entities.
            commands.entity(outline_id).despawn();
        }
    }

    if let Some(active_item) = active_row
        && needs_spawn
        && let Ok(mut entity_commands) = commands.get_entity(active_item)
    {
        entity_commands.with_child((
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                right: px(0),
                top: px(0),
                bottom: px(0),
                border: UiRect::all(px(2)),
                border_radius: BorderRadius::all(px(3)),
                ..Default::default()
            },
            ThemeBorderColor(tokens::FOCUS_RING),
            ActiveRowOutline,
            Pickable::IGNORE,
        ));
    }
}

/// Plugin which registers the systems for updating the listrow styles.
pub struct ListViewPlugin;

impl Plugin for ListViewPlugin {
    fn build(&self, app: &mut bevy_app::App) {
        app.add_systems(
            PreUpdate,
            (update_listrow_styles, update_listrow_styles_remove).in_set(PickingSystems::Last),
        );
        app.add_systems(
            PostUpdate,
            on_change_focus
                .after(MenuFocusSystem)
                .before(InputFocusSystems::FocusChangeEvents)
                .in_set(FeathersSystems),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::App;
    use bevy_input_focus::{AutoFocus, InputFocusPlugin};
    use bevy_ui::UiSystems;
    use bevy_ui_widgets::ListBoxPlugin;

    fn setup_app() -> App {
        let mut app = App::new();
        app.add_plugins((InputFocusPlugin, ListBoxPlugin, ListViewPlugin));
        app.configure_sets(PostUpdate, FeathersSystems.in_set(UiSystems::Content));
        app
    }

    fn outline_parents(app: &mut App) -> Vec<Entity> {
        let world = app.world_mut();
        let mut query = world.query_filtered::<&ChildOf, With<ActiveRowOutline>>();
        query.iter(world).map(ChildOf::parent).collect()
    }

    #[test]
    fn autofocus_spawns_active_row_outline_on_first_frame() {
        let mut app = setup_app();
        app.world_mut().resource_mut::<InputFocusVisible>().0 = true;

        let listbox = app.world_mut().spawn((ListBox, AutoFocus)).id();
        let row_0 = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();
        let _row_1 = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();

        app.update();

        assert_eq!(outline_parents(&mut app), vec![row_0]);
    }

    #[test]
    fn active_descendant_change_updates_outline_without_focus_change() {
        let mut app = setup_app();
        app.world_mut().resource_mut::<InputFocusVisible>().0 = true;

        let listbox = app.world_mut().spawn((ListBox, AutoFocus)).id();
        let row_0 = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();
        let row_1 = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();

        app.update();
        assert_eq!(outline_parents(&mut app), vec![row_0]);

        // Mutate only ActiveDescendant without touching InputFocus or InputFocusVisible.
        app.world_mut()
            .entity_mut(listbox)
            .insert(ActiveDescendant(Some(row_1)));
        app.update();
        assert_eq!(outline_parents(&mut app), vec![row_1]);

        // Clearing ActiveDescendant removes the outline.
        app.world_mut()
            .entity_mut(listbox)
            .insert(ActiveDescendant(None));
        app.update();
        assert!(outline_parents(&mut app).is_empty());
    }

    #[test]
    fn focus_visibility_and_blur_toggle_outline() {
        let mut app = setup_app();
        app.world_mut().resource_mut::<InputFocusVisible>().0 = true;

        let listbox = app.world_mut().spawn((ListBox, AutoFocus)).id();
        let row_0 = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();

        app.update();
        assert_eq!(outline_parents(&mut app), vec![row_0]);

        // Hiding focus visibility removes the outline.
        app.world_mut().resource_mut::<InputFocusVisible>().0 = false;
        app.update();
        assert!(outline_parents(&mut app).is_empty());

        // Showing focus visibility restores the outline on the active row.
        app.world_mut().resource_mut::<InputFocusVisible>().0 = true;
        app.update();
        assert_eq!(outline_parents(&mut app), vec![row_0]);

        // Losing focus removes the outline.
        app.world_mut().resource_mut::<InputFocus>().clear();
        app.update();
        assert!(outline_parents(&mut app).is_empty());
    }

    #[test]
    fn stale_active_descendant_does_not_panic() {
        let mut app = setup_app();
        app.world_mut().resource_mut::<InputFocusVisible>().0 = true;

        let listbox = app.world_mut().spawn((ListBox, AutoFocus)).id();
        let row_0 = app.world_mut().spawn((ListItem, ChildOf(listbox))).id();

        app.update();
        assert_eq!(outline_parents(&mut app), vec![row_0]);

        app.world_mut().entity_mut(row_0).despawn();
        app.world_mut().resource_mut::<InputFocusVisible>().0 = true;
        app.update();
        assert!(outline_parents(&mut app).is_empty());
    }

    #[test]
    fn no_post_update_ambiguities_with_focus_and_menu_plugins() {
        use bevy_ecs::schedule::{LogLevel, ScheduleBuildSettings};
        use bevy_ui_widgets::{MenuPlugin, TabPlugin, TreePlugin};

        let mut app = App::new();
        app.add_plugins((
            InputFocusPlugin,
            MenuPlugin,
            TabPlugin,
            TreePlugin,
            ListBoxPlugin,
            ListViewPlugin,
        ));
        app.configure_sets(PostUpdate, FeathersSystems.in_set(UiSystems::Content));
        app.configure_schedules(ScheduleBuildSettings {
            ambiguity_detection: LogLevel::Warn,
            auto_insert_apply_deferred: false,
            ..Default::default()
        });

        app.world_mut()
            .schedule_scope(PostUpdate, |world, schedule| {
                schedule.initialize(world).unwrap().unwrap();
                assert!(
                    schedule.graph().conflicting_systems().is_empty(),
                    "unexpected PostUpdate ambiguities: {:?}",
                    schedule.graph().conflicting_systems()
                );
            });
    }
}
