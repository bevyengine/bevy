//! A panel listing the entities of the local world that have, or do not have, a set of
//! components, and the plugin that adds it.
//!
//! [`InspectorQueryPlugin`] registers the panel under [`InspectorPanels::QUERY`]. It is part of
//! `DefaultPlugins` with the `inspector` cargo feature, and its tab follows the
//! [entity tree](crate::entity_tree), the [resource list](crate::resource_list) and the
//! [observer list](crate::observer_list).
//!
//! The input takes component names separated by spaces: an entity must have each named component,
//! and must not have one named after `!`. A name is the last segments of a component's type path,
//! such as `Transform` or `camera::Camera3d`, with generic arguments named the same way, and its
//! case only matters to tell two components apart. A name that matches no component, or several,
//! is shown below the input and nothing is listed until it is fixed. Components that are not
//! registered for reflection can only be named with the `debug` cargo feature.
//!
//! Each row shows a matching entity as the entity tree labels it, with its id, sorted by index.
//! Clicking a row selects the entity. Disabled entities are listed unless a disabling component is
//! excluded by name. The inspector's own entities, and the entities of resources, observers and
//! registered systems, are left out unless their component is named.
//!
//! The list reads the local world only, and says so while the inspector reads a remote app. It is
//! refreshed only while it is shown, on the pacing of [`QueryListSync`] and when its
//! [`QueryListText`] changes.

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};

use bevy_app::{App, Plugin, PostUpdate, Propagate};
use bevy_camera::visibility::VisibilitySystems;
use bevy_dev_tools::inspection::label_resolution::LabelResolutionRegistry;
use bevy_ecs::{
    change_detection::DetectChanges,
    component::{Component, ComponentId},
    entity::Entity,
    event::EntityEvent,
    hierarchy::{ChildOf, Children},
    observer::On,
    query::{Added, QueryState, With},
    reflect::{AppTypeRegistry, ReflectComponent},
    schedule::{
        common_conditions::{any_match_filter, resource_changed},
        IntoScheduleConfigs, SystemCondition,
    },
    system::{IntoSystem, Local, Query, Res, ResMut},
    template::template,
    world::World,
};
use bevy_feathers::{
    constants::size,
    containers::subpane_body,
    controls::{FeathersTextInput, FeathersTextInputContainer, FeathersTreeItem, FeathersTreeView},
    display::icon,
    theme::{SurfaceLevel, ThemeContext, ThemeTextColor},
    tokens,
};
use bevy_log::warn;
use bevy_platform::collections::HashMap;
use bevy_reflect::{prelude::ReflectDefault, Reflect};
use bevy_scene::{bsn, bsn_list, on, Scene, WorldSceneExt};
use bevy_text::{EditableText, Placeholder, TextEditChange, TextFont};
use bevy_ui::{px, Display, Node, UiRect, UiSystems};
use bevy_ui_widgets::{tree_view_self_update, DockSystems, SelectedTreeItem, ValueChange};
use bevy_utils::DebugName;

use crate::{
    entity_query::{disabling_components, matching_entities, EntityMatches, QueryComponents},
    entity_tree::{
        resolved_entity_label, row_label, row_label_entity, rows_container, write_label,
        InspectorRowLabel, FILTER_ICON,
    },
    list_helpers::{show_text, status_text},
    overlay::{InspectorPanel, InspectorPanelAppExt, InspectorPanelPlacement, InspectorPanels},
    panel_visible, sync_when_shown, InspectableEntity, InspectorPlugin, InspectorSelection,
    InspectorSource, InspectorSources, PanelSync,
};

/// The default [`InspectorQueryList::max_rows`]. The status line above the list still counts every
/// matching entity.
pub const MAX_QUERY_ROWS: usize = 500;

const LOCAL_ONLY_NOTE: &str = "Entities are queried in the local world only";
const NAMES_NOTE: &str =
    "Components not registered for reflection can only be named with the debug cargo feature";
const EMPTY_HINT: &str =
    "Type component names, with ! before one an entity must not have, as in Transform !Camera3d";

/// The tree view that holds the query list rows.
#[derive(Component, Debug, Clone, Copy, Reflect)]
#[reflect(Component, Debug, Default, Clone)]
#[require(QueryListText)]
pub struct InspectorQueryList {
    /// The number of entity rows shown.
    pub max_rows: usize,
}

impl Default for InspectorQueryList {
    fn default() -> Self {
        Self {
            max_rows: MAX_QUERY_ROWS,
        }
    }
}

/// A row of the query list, and the entity it displays.
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component, Debug, Clone)]
pub struct InspectorQueryRow {
    /// The matched entity in the local world.
    pub entity: Entity,
}

/// The component names a query list matches, as typed in its input.
#[derive(Component, Debug, Clone, Default, PartialEq, Eq, Reflect)]
#[reflect(Component, Debug, Default, Clone, PartialEq)]
pub struct QueryListText(pub String);

#[derive(Component, Default, Clone)]
struct QueryListInput;

#[derive(Component, Default, Clone)]
struct QueryListStatus;

#[derive(Component, Default, Clone)]
struct QueryListNote;

/// Pacing of the query list synchronization pass.
pub type QueryListSync = PanelSync<InspectorQueryList>;

/// Registers the query list panel and its synchronization systems. It adds [`InspectorPlugin`] if
/// needed.
#[derive(Default)]
pub struct InspectorQueryPlugin;

impl Plugin for InspectorQueryPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(InspectorPlugin)
            .register_inspector_panel(
                InspectorPanels::QUERY,
                InspectorPanel::new(
                    "Query",
                    InspectorPanelPlacement::within(InspectorPanels::ENTITIES),
                    query_list_body,
                ),
            )
            .init_resource::<QueryListSync>()
            .add_systems(
                PostUpdate,
                (
                    panel_visible::<InspectorQueryList>.pipe(sync_when_shown::<InspectorQueryList>),
                    sync_query_list.run_if(panel_visible::<InspectorQueryList>),
                    show_selection_in_query_list.run_if(
                        resource_changed::<InspectorSelection>
                            .or_eager(any_match_filter::<Added<InspectorQueryRow>>),
                    ),
                )
                    .chain()
                    .after(DockSystems::Panels)
                    .before(UiSystems::Prepare)
                    .before(UiSystems::Content)
                    .before(UiSystems::Stack)
                    .before(VisibilitySystems::VisibilityPropagate),
            );
    }
}

/// The component names input, the line saying how many entities match, and the scrolling list of
/// the matching entities of the local world.
pub fn query_list_body() -> impl Scene {
    bsn! {
        @subpane_body()
        Node {
            min_height: px(0),
        }
        Children [
            @FeathersTextInputContainer
            Node {
                flex_grow: 0.0,
                flex_shrink: 0.0,
                padding: UiRect {
                    left: px(8.0),
                },
            }
            Propagate::<ThemeContext>(ThemeContext(SurfaceLevel::Base))
            Children [
                @icon(FILTER_ICON)
                --
                QueryListInput
                @FeathersTextInput
                TextFont {
                    font_size: size::SMALL_FONT,
                }
                template(|_| Ok(Placeholder::new("Components...")))
                on(inspector_query_text_changed)
            ]
            --
            QueryListStatus
            @status_text()
            Node {
                padding: UiRect::axes(px(8), px(2)),
            }
            --
            QueryListNote
            @status_text()
            Node {
                display: Display::None,
                padding: UiRect::axes(px(8), px(2)),
            }
            --
            InspectorQueryList
            @FeathersTreeView
            Node {
                flex_grow: 1.0,
                min_height: px(0),
            }
            on(tree_view_self_update)
            on(inspector_query_row_selected)
        ]
    }
}

/// Observer that selects the entity of the clicked row.
pub fn inspector_query_row_selected(
    change: On<ValueChange<Option<Entity>>>,
    lists: Query<(), With<InspectorQueryList>>,
    rows: Query<&InspectorQueryRow>,
    mut selection: ResMut<InspectorSelection>,
) {
    if !lists.contains(change.source) {
        return;
    }
    let next = change
        .value
        .and_then(|row| rows.get(row).ok())
        .map(|row| InspectableEntity::new(row.entity, InspectorSource::Local));
    if selection.0 != next {
        selection.0 = next;
    }
}

fn inspector_query_text_changed(
    change: On<TextEditChange>,
    inputs: Query<&EditableText, With<QueryListInput>>,
    mut texts: Query<&mut QueryListText>,
) {
    let Ok(input) = inputs.get(change.event_target()) else {
        return;
    };
    for mut text in &mut texts {
        if text.0 != input.value() {
            text.0 = input.value().to_string();
        }
    }
}

fn show_selection_in_query_list(
    selection: Res<InspectorSelection>,
    mut lists: Query<(Entity, &mut SelectedTreeItem), With<InspectorQueryList>>,
    rows: Query<(Entity, &InspectorQueryRow)>,
    parents: Query<&ChildOf>,
) {
    let selected = selection
        .0
        .as_ref()
        .filter(|selection| selection.source == InspectorSource::Local);
    for (list, mut item) in &mut lists {
        let row = selected.and_then(|selection| {
            rows.iter()
                .find(|(row, shown)| {
                    shown.entity == selection.entity
                        && parents.iter_ancestors(*row).any(|parent| parent == list)
                })
                .map(|(row, _)| row)
        });
        if item.0 != row {
            item.0 = row;
        }
    }
}

#[derive(Default)]
struct ListedQuery {
    text: Option<String>,
    registered: (usize, usize),
    parsed: Option<Result<QueryComponents, Vec<String>>>,
    built: Option<(QueryComponents, Vec<ComponentId>, QueryState<Entity>)>,
}

fn sync_query_list(world: &mut World, mut listed: Local<ListedQuery>) {
    let due = QueryListSync::tick(world);
    let Some(list) = world
        .query_filtered::<Entity, With<InspectorQueryList>>()
        .iter(world)
        .next()
    else {
        return;
    };
    let entity = world.entity(list);
    let (Some(settings), Some(text)) = (
        entity.get::<InspectorQueryList>(),
        entity.get_ref::<QueryListText>(),
    ) else {
        return;
    };
    if !due && !text.is_changed() {
        return;
    }
    let max_rows = settings.max_rows;
    let text = text.0.clone();

    let types = world.get_resource::<AppTypeRegistry>();
    let types = types.map_or(0, |registry| registry.read().iter().count());
    let registered = (world.components().num_registered(), types);
    if listed.text.as_ref() != Some(&text) || listed.registered != registered {
        listed.parsed = (!text.trim().is_empty()).then(|| QueryComponents::parse(world, &text));
        listed.text = Some(text);
        listed.registered = registered;
    }
    let local = world
        .resource::<InspectorSources>()
        .sources
        .contains(&InspectorSource::Local);
    let remote = !local
        || world
            .resource::<InspectorSelection>()
            .0
            .as_ref()
            .is_some_and(|selection| selection.source != InspectorSource::Local);
    let (status, matches) = match listed.parsed.clone() {
        _ if !local => (None, EntityMatches::default()),
        None => (Some(EMPTY_HINT.to_string()), EntityMatches::default()),
        Some(Err(problems)) => (Some(problems.join("\n")), EntityMatches::default()),
        Some(Ok(components)) => {
            let matches = run_query(world, &mut listed, components, max_rows);
            (Some(count_line(&matches)), matches)
        }
    };

    write_rows(world, list, &row_contents(world, &matches.entities));
    show_text::<QueryListStatus>(world, list, status.as_deref());
    show_text::<QueryListNote>(world, list, note(remote, DebugName::ENABLED));
}

fn note(remote: bool, names: bool) -> Option<&'static str> {
    match (remote, names) {
        (true, _) => Some(LOCAL_ONLY_NOTE),
        (false, false) => Some(NAMES_NOTE),
        (false, true) => None,
    }
}

fn run_query(
    world: &mut World,
    listed: &mut ListedQuery,
    components: QueryComponents,
    max_rows: usize,
) -> EntityMatches {
    let disabling = disabling_components(world);
    if listed
        .built
        .as_ref()
        .is_none_or(|(built, filters, _)| *built != components || *filters != disabling)
    {
        let state = components.build(world);
        listed.built = Some((components, disabling, state));
    }
    match &mut listed.built {
        Some((.., state)) => matching_entities(world, state, max_rows),
        None => EntityMatches::default(),
    }
}

fn count_line(matches: &EntityMatches) -> String {
    let mut line = match matches.total {
        1 => "1 entity matches".to_string(),
        total => format!("{total} entities match"),
    };
    if matches.entities.len() < matches.total {
        line.push_str(&format!(", the first {} shown", matches.entities.len()));
    }
    line
}

fn row_contents(world: &World, entities: &[Entity]) -> Vec<(Entity, InspectorRowLabel)> {
    let priorities = world.get_resource::<LabelResolutionRegistry>();
    entities
        .iter()
        .map(|entity| {
            let text = match resolved_entity_label(world, priorities, *entity) {
                Some(label) => format!("{label} ({entity})"),
                None => entity.to_string(),
            };
            let matched = Vec::new();
            (*entity, InspectorRowLabel { text, matched })
        })
        .collect()
}

fn write_rows(world: &mut World, list: Entity, planned: &[(Entity, InspectorRowLabel)]) {
    let rows = rows_container(world, list);
    let mut existing: HashMap<Entity, Entity> = world
        .get::<Children>(rows)
        .into_iter()
        .flatten()
        .filter_map(|row| Some((world.get::<InspectorQueryRow>(*row)?.entity, *row)))
        .collect();
    let mut order = HashMap::<Entity, usize>::default();
    for (entity, label) in planned {
        let row = match existing.remove(entity) {
            Some(row) => row,
            None => match world.spawn_scene(query_row()) {
                Ok(mut row) => {
                    let entity = *entity;
                    row.insert((InspectorQueryRow { entity }, ChildOf(rows)));
                    row.id()
                }
                Err(error) => {
                    warn!("failed to spawn an inspector query row: {error}");
                    continue;
                }
            },
        };
        order.insert(row, order.len());
        if let Some(shown) = row_label_entity(world, row)
            && world.get::<InspectorRowLabel>(shown) != Some(label)
        {
            write_label(world, shown, label.clone());
        }
    }
    for row in existing.into_values() {
        world.despawn(row);
    }
    if let Some(mut selected) = world.get_mut::<SelectedTreeItem>(list)
        && selected.0.is_some_and(|row| !order.contains_key(&row))
    {
        selected.0 = None;
    }
    let key = |row: &Entity| order.get(row).copied().unwrap_or(usize::MAX);
    if world
        .get::<Children>(rows)
        .is_some_and(|children| !children.iter().map(key).is_sorted())
        && let Some(mut children) = world.get_mut::<Children>(rows)
    {
        children.sort_by_key(key);
    }
}

fn query_row() -> impl Scene {
    bsn! {
        @FeathersTreeItem {
            @label: bsn_list! {
                @row_label(String::new())
                ThemeTextColor(tokens::LISTROW_TEXT)
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_tree::InspectorUi;
    use bevy_app::TaskPoolPlugin;
    use bevy_asset::{AssetApp, AssetPlugin};
    use bevy_camera::visibility::Visibility;
    use bevy_ecs::{entity_disabling::Disabled, name::Name};
    use bevy_ui::widget::Text;

    #[derive(Component)]
    struct Health;

    #[derive(Component)]
    struct Armor;

    fn test_app() -> (App, Entity, Entity) {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy_time::TimePlugin,
            AssetPlugin::default(),
            bevy_scene::ScenePlugin,
            InspectorQueryPlugin,
        ));
        app.init_asset::<bevy_image::Image>();
        app.init_asset::<bevy_image::Svg>();
        app.init_asset::<bevy_text::Font>();
        app.world_mut().register_component::<Health>();
        app.world_mut().register_component::<Armor>();
        let body = app.world_mut().spawn(InspectorUi).id();
        let status = (
            QueryListStatus,
            Text::default(),
            Node::default(),
            ChildOf(body),
        );
        let status = app.world_mut().spawn(status).id();
        let list = (InspectorQueryList::default(), SelectedTreeItem::default());
        let mut list = app.world_mut().spawn((list, ChildOf(body)));
        let list = list.observe(inspector_query_row_selected).id();
        (app, list, status)
    }

    fn sync(app: &mut App) {
        app.world_mut().resource_mut::<QueryListSync>().set_dirty();
        app.update();
    }

    fn type_text(app: &mut App, list: Entity, text: &str) {
        app.world_mut().get_mut::<QueryListText>(list).unwrap().0 = text.into();
        app.update();
    }

    fn status(app: &App, status: Entity) -> Option<String> {
        let world = app.world();
        let shown = world.get::<Node>(status).unwrap().display != Display::None;
        shown.then(|| world.get::<Text>(status).unwrap().0.clone())
    }

    fn rows(app: &App, list: Entity) -> Vec<(Entity, Entity)> {
        let world = app.world();
        let rows = world.get::<Children>(rows_container(world, list));
        let entity = |row: Entity| world.get::<InspectorQueryRow>(row).unwrap().entity;
        rows.into_iter()
            .flatten()
            .map(|row| (*row, entity(*row)))
            .collect()
    }

    fn listed(app: &App, list: Entity) -> Vec<Entity> {
        rows(app, list)
            .into_iter()
            .map(|(_, entity)| entity)
            .collect()
    }

    fn row_of(app: &App, list: Entity, entity: Entity) -> Entity {
        let mut rows = rows(app, list).into_iter();
        rows.find_map(|(row, shown)| (shown == entity).then_some(row))
            .unwrap()
    }

    fn label(app: &App, row: Entity) -> String {
        let label = row_label_entity(app.world(), row).unwrap();
        let label = app.world().get::<InspectorRowLabel>(label).unwrap();
        label.text.clone()
    }

    #[test]
    fn an_empty_input_shows_how_to_write_a_query_and_lists_nothing() {
        let (mut app, list, line) = test_app();
        app.world_mut().spawn(Health);
        sync(&mut app);
        assert_eq!(status(&app, line).as_deref(), Some(EMPTY_HINT));
        type_text(&mut app, list, "   ");
        assert_eq!(status(&app, line).as_deref(), Some(EMPTY_HINT));
        assert!(rows(&app, list).is_empty());
    }

    #[test]
    fn rows_list_the_entities_with_and_without_the_named_components_by_index() {
        let (mut app, list, line) = test_app();
        let world = app.world_mut();
        let knight = world.spawn((Name::new("Knight"), Health, Armor)).id();
        let rat = world.spawn(Health).id();
        world.spawn(Armor);
        type_text(&mut app, list, "Health");

        assert_eq!(listed(&app, list), [knight, rat]);
        let knight_row = row_of(&app, list, knight);
        assert_eq!(label(&app, knight_row), format!("Knight ({knight})"));
        assert_eq!(status(&app, line).as_deref(), Some("2 entities match"));

        type_text(&mut app, list, "health !ARMOR");
        assert_eq!(listed(&app, list), [rat]);
        assert_eq!(status(&app, line).as_deref(), Some("1 entity matches"));

        app.world_mut()
            .get_mut::<InspectorQueryList>(list)
            .unwrap()
            .max_rows = 1;
        type_text(&mut app, list, "Health");
        assert_eq!(listed(&app, list), [knight]);
        let line_text = status(&app, line);
        assert_eq!(
            line_text.as_deref(),
            Some("2 entities match, the first 1 shown")
        );
    }

    #[test]
    fn an_unknown_name_is_shown_and_lists_nothing_until_it_is_registered() {
        #[derive(Component)]
        struct Late;
        let (mut app, list, line) = test_app();
        app.world_mut().spawn(Health);
        type_text(&mut app, list, "Health");
        assert_eq!(rows(&app, list).len(), 1);

        type_text(&mut app, list, "Health Late");
        assert!(rows(&app, list).is_empty());
        let problem = "\"Late\" matches no component";
        assert_eq!(status(&app, line).as_deref(), Some(problem));
        type_text(&mut app, list, "Health !health");
        let problem = "\"Health\" is both required and excluded";
        assert_eq!(status(&app, line).as_deref(), Some(problem));

        type_text(&mut app, list, "Health Late");

        let late = app.world_mut().spawn((Health, Late)).id();
        sync(&mut app);
        assert_eq!(listed(&app, list), [late]);
    }

    #[test]
    fn a_refresh_keeps_rows_and_follows_spawns_despawns_and_renames() {
        let (mut app, list, _) = test_app();
        let first = app.world_mut().spawn((Name::new("First"), Health)).id();
        let second = app.world_mut().spawn((Name::new("Second"), Health)).id();
        type_text(&mut app, list, "Health");
        let first_row = row_of(&app, list, first);
        let second_row = row_of(&app, list, second);

        let third = app.world_mut().spawn(Health).id();
        app.world_mut().despawn(first);
        let renamed = Name::new("Renamed");
        app.world_mut().entity_mut(second).insert(renamed);
        sync(&mut app);

        assert_eq!(listed(&app, list), [second, third]);
        assert_eq!(row_of(&app, list, second), second_row);
        assert!(app.world().get_entity(first_row).is_err());
        assert_eq!(label(&app, second_row), format!("Renamed ({second})"));
    }

    #[test]
    fn an_unchanged_result_leaves_the_rows_untouched() {
        let (mut app, list, _) = test_app();
        app.world_mut().spawn(Health);
        app.world_mut().spawn(Health);
        type_text(&mut app, list, "Health");
        let rows = rows_container(app.world(), list);
        let changed = |app: &App| {
            let children = app.world().entity(rows).get_change_ticks::<Children>();
            children.unwrap().changed
        };
        let before = changed(&app);
        sync(&mut app);
        assert_eq!(changed(&app), before);
    }

    #[test]
    fn clicking_a_row_selects_its_entity_and_the_selection_marks_its_row() {
        let (mut app, list, _) = test_app();
        let first = app.world_mut().spawn(Health).id();
        let second = app.world_mut().spawn(Health).id();
        type_text(&mut app, list, "Health");

        let row = row_of(&app, list, first);
        let value = Some(row);
        let is_final = true;
        app.world_mut().trigger(ValueChange {
            source: list,
            value,
            is_final,
        });
        app.update();
        let selected = InspectableEntity::new(first, InspectorSource::Local);
        let selection = &app.world().resource::<InspectorSelection>().0;
        assert_eq!(selection.as_ref(), Some(&selected));

        app.world_mut().resource_mut::<InspectorSelection>().0 =
            Some(InspectableEntity::new(second, InspectorSource::Local));
        app.update();
        let highlighted = app.world().get::<SelectedTreeItem>(list).unwrap().0;
        assert_eq!(highlighted, Some(row_of(&app, list, second)));

        app.world_mut().despawn(second);
        sync(&mut app);
        assert_eq!(app.world().get::<SelectedTreeItem>(list).unwrap().0, None);
    }

    #[test]
    fn disabled_entities_are_listed_unless_excluded_by_name() {
        let (mut app, list, _) = test_app();
        let active = app.world_mut().spawn(Health).id();
        let disabled = app.world_mut().spawn((Health, Disabled)).id();
        type_text(&mut app, list, "Health");
        assert_eq!(listed(&app, list), [active, disabled]);
        type_text(&mut app, list, "Health !Disabled");
        assert_eq!(listed(&app, list), [active]);
    }

    #[test]
    fn a_hidden_list_is_refreshed_only_once_it_is_shown_again() {
        let (mut app, list, _) = test_app();
        type_text(&mut app, list, "Health");
        let body = app.world().get::<ChildOf>(list).unwrap().parent();
        app.world_mut().entity_mut(body).insert(Visibility::Hidden);
        let late = app.world_mut().spawn(Health).id();
        sync(&mut app);
        assert!(rows(&app, list).is_empty());

        app.world_mut()
            .entity_mut(body)
            .insert(Visibility::Inherited);
        app.update();
        assert_eq!(listed(&app, list), [late]);
    }

    #[test]
    fn the_note_names_a_remote_source_before_missing_names() {
        assert_eq!(note(true, false), Some(LOCAL_ONLY_NOTE));
        assert_eq!(note(false, false), Some(NAMES_NOTE));
        assert_eq!(note(false, true), None);
    }

    #[cfg(feature = "remote")]
    #[test]
    fn a_remote_source_shows_the_local_only_note_and_no_rows() {
        let (mut app, list, line) = test_app();
        let body = app.world().get::<ChildOf>(list).unwrap().parent();
        let note = (
            QueryListNote,
            Text::default(),
            Node::default(),
            ChildOf(body),
        );
        let note = app.world_mut().spawn(note).id();
        app.world_mut().spawn(Health);
        type_text(&mut app, list, "Health");
        assert_eq!(rows(&app, list).len(), 1);
        assert_eq!(status(&app, note), None);

        app.insert_resource(InspectorSources::remote_main("localhost", 1));
        sync(&mut app);
        assert!(rows(&app, list).is_empty());
        assert_eq!(status(&app, line), None);
        assert_eq!(status(&app, note).as_deref(), Some(LOCAL_ONLY_NOTE));
    }
}
