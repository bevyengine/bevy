//! A panel listing the observers of the local world, and the plugin that adds it.
//!
//! [`InspectorObserversPlugin`] registers the panel under [`InspectorPanels::OBSERVERS`]. It is
//! part of `DefaultPlugins` with the `inspector` cargo feature, and its tab follows the entity tree
//! and the resource list.
//!
//! Each row shows an observer's system, then dimmed its events, its component scope and what it
//! watches. Clicking a row selects the observer entity. A filter box narrows the list, and a
//! checkbox hides the engine's observers. Observers on or watching only entities of the
//! inspector's UI, which includes the panels an app registers, are never listed.
//!
//! The list reads the local world only, and is refreshed only while it is shown. System names and
//! hiding the engine's observers need the `debug` cargo feature.

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};

use bevy_app::{App, Plugin, PostUpdate, Propagate, PropagateOver};
use bevy_camera::visibility::VisibilitySystems;
use bevy_ecs::{
    change_detection::DetectChanges,
    component::Component,
    entity::Entity,
    event::EntityEvent,
    hierarchy::{ChildOf, Children},
    observer::On,
    query::{Added, With},
    reflect::ReflectComponent,
    schedule::{
        common_conditions::{any_match_filter, resource_changed},
        IntoScheduleConfigs, SystemCondition,
    },
    system::{IntoSystem, Query, Res, ResMut},
    template::template,
    world::World,
};
use bevy_feathers::{
    constants::{fonts, size},
    containers::subpane_body,
    controls::{
        FeathersCheckbox, FeathersTextInput, FeathersTextInputContainer, FeathersTreeItem,
        FeathersTreeView,
    },
    display::{caption, icon},
    theme::{SurfaceLevel, ThemeContext, ThemeTextColor, ThemedText},
    tokens,
};
use bevy_fuzzy::FuzzyPattern;
use bevy_log::warn;
use bevy_platform::collections::HashMap;
use bevy_reflect::{prelude::ReflectDefault, Reflect};
use bevy_scene::{bsn, bsn_list, on, Scene, WorldSceneExt};
use bevy_text::{
    EditableText, FontSize, FontSourceTemplate, FontWeight, LineBreak, Placeholder, TextEditChange,
    TextFont, TextLayout,
};
use bevy_ui::{
    percent, px, widget::Text, AlignItems, Checked, Display, FlexDirection, FlexWrap, Node, UiRect,
    UiSystems,
};
use bevy_ui_widgets::{
    checkbox_self_update, tree_view_self_update, DockSystems, SelectedTreeItem, ValueChange,
};
use bevy_utils::DebugName;

use crate::{
    entity_tree::{row_label, rows_container, write_label, InspectorRowLabel, FILTER_ICON},
    observers::{observer_records, ObserverOrigin, ObserverRecord},
    overlay::{InspectorPanel, InspectorPanelAppExt, InspectorPanelPlacement, InspectorPanels},
    panel_visible, sync_when_shown, InspectableEntity, InspectorPlugin, InspectorSelection,
    InspectorSource, InspectorSources, PanelSync,
};

/// The default maximum number of rows an observer list shows. The count line says how many more match.
pub const MAX_OBSERVER_ROWS: usize = 500;

const LOCAL_ONLY_NOTE: &str = "Observers are listed for the local world only";
const NAMES_NOTE: &str =
    "System, event and component names and hiding engine observers need the debug cargo feature";

/// The tree view that holds the observer list rows.
#[derive(Component, Debug, Clone, Copy, Reflect)]
#[reflect(Component, Debug, Default, Clone)]
#[require(ObserverListFilter)]
pub struct InspectorObserverList {
    /// The number of observer rows shown.
    pub max_rows: usize,
}

impl Default for InspectorObserverList {
    fn default() -> Self {
        Self {
            max_rows: MAX_OBSERVER_ROWS,
        }
    }
}

/// A row of the observer list, and the observer entity it displays.
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component, Debug, Clone)]
pub struct InspectorObserverRow {
    /// The observer entity in the local world.
    pub observer: Entity,
}

/// The query and engine setting that filter an observer list.
#[derive(Component, Debug, Clone, PartialEq, Eq, Reflect)]
#[reflect(Component, Debug, Default, Clone, PartialEq)]
pub struct ObserverListFilter {
    /// The text the observer names must match. Blank shows every observer.
    pub query: String,
    /// Whether observers registered by the engine are hidden.
    pub hide_engine: bool,
}

impl Default for ObserverListFilter {
    fn default() -> Self {
        Self {
            query: String::new(),
            hide_engine: true,
        }
    }
}

#[derive(Component, Default, Clone)]
struct ObserverListFilterInput;

#[derive(Component, Default, Clone)]
struct ObserverListEngineToggle;

#[derive(Component, Default, Clone)]
struct ObserverListCount;

#[derive(Component, Default, Clone)]
struct ObserverListNote;

#[derive(Component, Default, Clone)]
struct ObserverRowSystem;

#[derive(Component, Default, Clone)]
struct ObserverRowDetail;

/// Pacing of the observer list synchronization pass.
pub type ObserverListSync = PanelSync<InspectorObserverList>;

/// Registers the observer list panel and its synchronization systems. It adds
/// [`InspectorPlugin`] if needed.
#[derive(Default)]
pub struct InspectorObserversPlugin;

impl Plugin for InspectorObserversPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(InspectorPlugin)
            .register_inspector_panel(
                InspectorPanels::OBSERVERS,
                InspectorPanel::new(
                    "Observers",
                    InspectorPanelPlacement::within(InspectorPanels::ENTITIES),
                    observer_list_body,
                ),
            )
            .init_resource::<ObserverListSync>()
            .add_systems(
                PostUpdate,
                (
                    panel_visible::<InspectorObserverList>
                        .pipe(sync_when_shown::<InspectorObserverList>),
                    sync_observer_list.run_if(panel_visible::<InspectorObserverList>),
                    show_selection_in_observer_list.run_if(
                        resource_changed::<InspectorSelection>
                            .or_eager(any_match_filter::<Added<InspectorObserverRow>>),
                    ),
                )
                    .chain()
                    .ambiguous_with_all()
                    .after(DockSystems::Panels)
                    .before(UiSystems::Prepare)
                    .before(UiSystems::Stack)
                    .before(VisibilitySystems::VisibilityPropagate),
            );
    }
}

/// The filter box, the count line with the engine checkbox, and the scrolling list of the local
/// world's observers, one row per observer.
pub fn observer_list_body() -> impl Scene {
    let engine_toggle = if DebugName::ENABLED {
        Display::Flex
    } else {
        Display::None
    };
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
                ObserverListFilterInput
                @FeathersTextInput
                TextFont {
                    font_size: size::SMALL_FONT,
                }
                template(|_| Ok(Placeholder::new("Filter...")))
                on(inspector_observer_filter_changed)
            ]
            --
            Node {
                flex_grow: 0.0,
                flex_shrink: 0.0,
                align_items: AlignItems::Center,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(8),
                padding: UiRect::axes(px(8), px(2)),
            }
            Children [
                ObserverListCount
                @status_text()
                Node {
                    flex_grow: 1.0,
                    max_width: percent(100),
                }
                --
                ObserverListEngineToggle
                @FeathersCheckbox {
                    @caption: bsn! { @caption("Hide engine") }
                }
                Checked
                Node {
                    flex_shrink: 0.0,
                    display: {engine_toggle},
                }
                on(checkbox_self_update)
                on(inspector_observer_engine_toggled)
            ]
            --
            ObserverListNote
            @status_text()
            Node {
                display: Display::None,
                padding: UiRect::axes(px(8), px(2)),
            }
            --
            InspectorObserverList
            @FeathersTreeView
            Node {
                flex_grow: 1.0,
                min_height: px(0),
            }
            on(tree_view_self_update)
            on(inspector_observer_selected)
        ]
    }
}

pub(crate) fn status_text() -> impl Scene {
    bsn! {
        Text(String::new())
        TextFont {
            font: FontSourceTemplate::Families(fonts::SANS),
            font_size: FontSize::Px(13.0),
            weight: FontWeight::NORMAL,
        }
        PropagateOver<TextFont>
        ThemeTextColor(tokens::LISTROW_TEXT_DISABLED)
    }
}

/// Observer that selects the observer entity of the clicked row.
pub fn inspector_observer_selected(
    change: On<ValueChange<Option<Entity>>>,
    lists: Query<(), With<InspectorObserverList>>,
    rows: Query<&InspectorObserverRow>,
    mut selection: ResMut<InspectorSelection>,
) {
    if !lists.contains(change.source) {
        return;
    }
    selection.0 = change
        .value
        .and_then(|row| rows.get(row).ok())
        .map(|row| InspectableEntity::new(row.observer, InspectorSource::Local));
}

fn inspector_observer_filter_changed(
    change: On<TextEditChange>,
    inputs: Query<&EditableText, With<ObserverListFilterInput>>,
    mut filters: Query<&mut ObserverListFilter>,
) {
    let Ok(input) = inputs.get(change.event_target()) else {
        return;
    };
    for mut filter in &mut filters {
        if filter.query != input.value() {
            filter.query = input.value().to_string();
        }
    }
}

fn inspector_observer_engine_toggled(
    change: On<ValueChange<bool>>,
    toggles: Query<(), With<ObserverListEngineToggle>>,
    mut filters: Query<&mut ObserverListFilter>,
) {
    if toggles.contains(change.source) {
        for mut filter in &mut filters {
            filter.hide_engine = change.value;
        }
    }
}

fn show_selection_in_observer_list(
    selection: Res<InspectorSelection>,
    mut lists: Query<(Entity, &mut SelectedTreeItem), With<InspectorObserverList>>,
    rows: Query<(Entity, &InspectorObserverRow)>,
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
                    shown.observer == selection.entity
                        && parents.iter_ancestors(*row).any(|parent| parent == list)
                })
                .map(|(row, _)| row)
        });
        if item.0 != row {
            item.0 = row;
        }
    }
}

/// Adds, removes and rewrites the rows of the observer list so that they match the observers of
/// the local world and the list's filter.
///
/// The list stays empty unless [`InspectorSources`] includes [`InspectorSource::Local`]. A pass
/// runs on the pacing of [`ObserverListSync`] or when the filter changes, and rows are only
/// rewritten when what they show changes.
pub fn sync_observer_list(world: &mut World) {
    let due = ObserverListSync::tick(world);
    let Some(list) = world
        .query_filtered::<Entity, With<InspectorObserverList>>()
        .iter(world)
        .next()
    else {
        return;
    };
    let entity = world.entity(list);
    let (Some(settings), Some(filter)) = (
        entity.get::<InspectorObserverList>(),
        entity.get_ref::<ObserverListFilter>(),
    ) else {
        return;
    };
    if !due && !filter.is_changed() {
        return;
    }
    let max_rows = settings.max_rows;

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
    let mut engine = 0;
    let mut records = if local {
        observer_records(world, |origin| match origin {
            ObserverOrigin::Inspector => false,
            ObserverOrigin::Engine if filter.hide_engine => {
                engine += 1;
                false
            }
            _ => true,
        })
    } else {
        Vec::new()
    };
    records.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
    let pattern = FuzzyPattern::new(&filter.query);
    let mut rows = Vec::new();
    let (mut more, mut filtered) = (0, 0);
    for record in &records {
        match row_content(record, &pattern) {
            None => filtered += 1,
            Some(_) if rows.len() == max_rows => more += 1,
            Some(row) => rows.push(row),
        }
    }

    let count = count_line(rows.len(), more, filtered, engine);
    write_rows(world, list, &rows);
    show_text::<ObserverListCount>(world, list, Some(&count));
    show_text::<ObserverListNote>(world, list, note(remote, DebugName::ENABLED));
}

fn sort_key(record: &ObserverRecord) -> (Option<&str>, bool, u32) {
    let unnamed_global = record.live_targets.is_none() && record.events.contains(&None);
    let index = record.entity.index().index();
    (record.system.as_deref(), unnamed_global, index)
}

fn count_line(listed: usize, more: usize, filtered: usize, engine: usize) -> String {
    let mut line = format!("{listed} observer{}", if listed == 1 { "" } else { "s" });
    for (count, what) in [
        (more, "more"),
        (filtered, "filtered"),
        (engine, "engine hidden"),
    ] {
        if count > 0 {
            line.push_str(&format!(", {count} {what}"));
        }
    }
    line
}

fn note(remote: bool, names: bool) -> Option<&'static str> {
    match (remote, names) {
        (true, _) => Some(LOCAL_ONLY_NOTE),
        (false, false) => Some(NAMES_NOTE),
        (false, true) => None,
    }
}

fn summary(record: &ObserverRecord) -> String {
    let names = |names: &[Option<String>], unnamed: &str| {
        let names: Vec<&str> = names
            .iter()
            .map(|n| n.as_deref().unwrap_or(unnamed))
            .collect();
        names.join(", ")
    };
    let mut summary = names(&record.events, "Event");
    if !record.components.is_empty() {
        summary = format!("{summary} ({})", names(&record.components, "Component"));
    }
    format!("{summary} -> {}", targets_text(record))
}

fn targets_text(record: &ObserverRecord) -> String {
    let Some(live) = record.live_targets else {
        return "global".to_string();
    };
    match record.listed_targets.as_slice() {
        _ if live == 0 => "no live entity".to_string(),
        [(_, only)] if live == 1 => only.clone(),
        _ => format!("{live} entities"),
    }
}

type Row = (Entity, InspectorRowLabel, InspectorRowLabel);

fn row_content(record: &ObserverRecord, pattern: &FuzzyPattern) -> Option<Row> {
    let system = record
        .system
        .clone()
        .unwrap_or_else(|| format!("Observer {}", record.entity));
    let summary = summary(record);
    let mut haystack = format!("{system} {summary}");
    for (_, label) in &record.listed_targets {
        haystack.push(' ');
        haystack.push_str(label);
    }
    let matched = pattern.match_str(&haystack)?.indices;
    let system_len = system.chars().count();
    let summary_range = system_len + 1..system_len + 1 + summary.chars().count();
    let detail_matched = matched
        .iter()
        .filter(|i| summary_range.contains(*i))
        .map(|i| i - summary_range.start)
        .collect();
    Some((
        record.entity,
        InspectorRowLabel {
            text: system,
            matched: matched.into_iter().filter(|i| *i < system_len).collect(),
        },
        InspectorRowLabel {
            text: summary,
            matched: detail_matched,
        },
    ))
}

fn write_rows(world: &mut World, list: Entity, planned: &[Row]) {
    let rows = rows_container(world, list);
    let mut existing: HashMap<Entity, Entity> = world
        .get::<Children>(rows)
        .into_iter()
        .flatten()
        .filter_map(|row| Some((world.get::<InspectorObserverRow>(*row)?.observer, *row)))
        .collect();
    let mut order = HashMap::<Entity, usize>::default();
    for (observer, system, detail) in planned {
        let row = match existing.remove(observer) {
            Some(row) => row,
            None => match world.spawn_scene(observer_row()) {
                Ok(mut row) => {
                    let observer = *observer;
                    row.insert((InspectorObserverRow { observer }, ChildOf(rows)));
                    row.id()
                }
                Err(error) => {
                    warn!("failed to spawn an inspector observer row: {error}");
                    continue;
                }
            },
        };
        order.insert(row, order.len());
        for (label, text) in [
            (find_with::<ObserverRowSystem>(world, row, None), system),
            (find_with::<ObserverRowDetail>(world, row, None), detail),
        ] {
            if let Some(label) = label
                && world.get::<InspectorRowLabel>(label) != Some(text)
            {
                write_label(world, label, text.clone());
            }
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
    if let Some(mut children) = world.get_mut::<Children>(rows) {
        children.sort_by_key(|row| order.get(row).copied().unwrap_or(usize::MAX));
    }
}

pub(crate) fn show_text<C: Component>(world: &mut World, list: Entity, text: Option<&str>) {
    let Some(body) = world.get::<ChildOf>(list).map(ChildOf::parent) else {
        return;
    };
    let Some(entity) = find_with::<C>(world, body, Some(list)) else {
        return;
    };
    let display = if text.is_some() {
        Display::Flex
    } else {
        Display::None
    };
    if let Some(mut node) = world.get_mut::<Node>(entity)
        && node.display != display
    {
        node.display = display;
    }
    if let Some(text) = text
        && let Some(mut shown) = world.get_mut::<Text>(entity)
        && shown.0 != text
    {
        shown.0 = text.to_string();
    }
}

pub(crate) fn find_with<C: Component>(
    world: &World,
    root: Entity,
    skip: Option<Entity>,
) -> Option<Entity> {
    let mut stack = alloc::vec![root];
    while let Some(entity) = stack.pop() {
        if Some(entity) == skip {
            continue;
        }
        if world.get::<C>(entity).is_some() {
            return Some(entity);
        }
        stack.extend(world.get::<Children>(entity).into_iter().flatten());
    }
    None
}

fn observer_row() -> impl Scene {
    bsn! {
        @FeathersTreeItem {
            @label: bsn_list! {
                Node {
                    flex_direction: FlexDirection::Column,
                    flex_basis: px(0),
                    flex_grow: 1.0,
                    min_width: px(0),
                }
                ThemedText
                Children [
                    ObserverRowSystem
                    @row_label(String::new())
                    ThemeTextColor(tokens::LISTROW_TEXT)
                    Node {
                        width: percent(100),
                    }
                    TextLayout {
                        linebreak: LineBreak::WordOrCharacter,
                    }
                    --
                    ObserverRowDetail
                    @row_label(String::new())
                    ThemeTextColor(tokens::LISTROW_TEXT_DISABLED)
                    Node {
                        width: percent(100),
                    }
                    TextLayout {
                        linebreak: LineBreak::WordOrCharacter,
                    }
                ]
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entity_tree::InspectorUi,
        observers::tests::{all_records, on_explode, spawn_observed},
    };
    use bevy_app::TaskPoolPlugin;
    use bevy_asset::{AssetApp, AssetPlugin};
    use bevy_camera::visibility::Visibility;
    use bevy_ecs::{observer::Observer, world::Mut};

    fn test_app() -> (App, Entity, Entity) {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy_time::TimePlugin,
            AssetPlugin::default(),
            bevy_scene::ScenePlugin,
            InspectorObserversPlugin,
        ));
        app.init_asset::<bevy_image::Image>();
        app.init_asset::<bevy_image::Svg>();
        app.init_asset::<bevy_text::Font>();
        let body = app.world_mut().spawn(InspectorUi).id();
        let count = (ObserverListCount, Text::default(), ChildOf(body));
        let count = app.world_mut().spawn(count).id();
        let filter = ObserverListFilter {
            query: String::new(),
            hide_engine: false,
        };
        let list = (InspectorObserverList::default(), filter, ChildOf(body));
        let mut list = app.world_mut().spawn((list, SelectedTreeItem::default()));
        let list = list.observe(inspector_observer_selected).id();
        (app, list, count)
    }

    fn sync(app: &mut App) {
        app.world_mut()
            .resource_mut::<ObserverListSync>()
            .set_dirty();
        app.update();
    }

    fn filter(app: &mut App, list: Entity) -> Mut<'_, ObserverListFilter> {
        app.world_mut().get_mut::<ObserverListFilter>(list).unwrap()
    }

    fn set_query(app: &mut App, list: Entity, query: &str) {
        filter(app, list).query = query.into();
        app.update();
    }

    fn rows(app: &App, list: Entity) -> Vec<(Entity, Entity)> {
        let world = app.world();
        let rows = world.get::<Children>(rows_container(world, list));
        let observer = |row: Entity| world.get::<InspectorObserverRow>(row).unwrap().observer;
        rows.into_iter()
            .flatten()
            .map(|row| (*row, observer(*row)))
            .collect()
    }

    fn listed_of(app: &App, list: Entity, ours: &[Entity]) -> Vec<Entity> {
        let shown = rows(app, list).into_iter().map(|(_, observer)| observer);
        shown.filter(|observer| ours.contains(observer)).collect()
    }

    fn row_of(app: &App, list: Entity, observer: Entity) -> Entity {
        let mut rows = rows(app, list).into_iter();
        rows.find_map(|(row, shown)| (shown == observer).then_some(row))
            .unwrap()
    }

    fn label<C: Component>(app: &App, row: Entity) -> InspectorRowLabel {
        let label = find_with::<C>(app.world(), row, None).unwrap();
        app.world().get::<InspectorRowLabel>(label).unwrap().clone()
    }

    #[test]
    fn rows_are_sorted_by_system_name_and_follow_spawned_and_despawned_observers() {
        let (mut app, list, _) = test_app();
        let ours @ [explode, health, pings] = spawn_observed(app.world_mut());
        sync(&mut app);

        assert_eq!(listed_of(&app, list, &ours), ours);
        let health_row = row_of(&app, list, health);
        let system = label::<ObserverRowSystem>(&app, health_row).text;
        assert_eq!(system, "on_health_added");
        let detail = label::<ObserverRowDetail>(&app, health_row).text;
        assert_eq!(detail, "Add (Health) -> Player");
        let detail = label::<ObserverRowDetail>(&app, row_of(&app, list, pings)).text;
        assert_eq!(detail, "Ping -> 3 entities");

        let late = app.world_mut().add_observer(on_explode).id();
        app.world_mut().despawn(pings);
        sync(&mut app);
        let ours = [explode, late, health, pings];
        assert_eq!(listed_of(&app, list, &ours), [explode, late, health]);
        assert_eq!(row_of(&app, list, health), health_row);
    }

    #[test]
    fn the_filter_narrows_by_system_event_component_and_target() {
        let (mut app, list, _) = test_app();
        let ours @ [explode, health, pings] = spawn_observed(app.world_mut());
        sync(&mut app);

        set_query(&mut app, list, "on_explode");
        assert_eq!(listed_of(&app, list, &ours), [explode]);
        let matched = label::<ObserverRowSystem>(&app, row_of(&app, list, explode)).matched;
        assert_eq!(matched, (0..10).collect::<Vec<_>>());
        for (query, observer) in [("Ping", pings), ("(Health)", health), ("Bell 2", pings)] {
            set_query(&mut app, list, query);
            assert_eq!(listed_of(&app, list, &ours), [observer], "{query}");
        }
        set_query(&mut app, list, "");
        assert_eq!(listed_of(&app, list, &ours), ours);
    }

    #[test]
    fn the_count_line_counts_listed_filtered_capped_and_hidden_engine_observers() {
        let (mut app, list, count) = test_app();
        spawn_observed(app.world_mut());
        sync(&mut app);
        let text = |app: &App| app.world().get::<Text>(count).unwrap().0.clone();
        let all = rows(&app, list).len();
        assert_eq!(text(&app), format!("{all} observers"));

        set_query(&mut app, list, "on_health_added");
        assert_eq!(text(&app), format!("1 observer, {} filtered", all - 1));

        let mut settings = app.world_mut().get_mut::<InspectorObserverList>(list);
        settings.as_mut().unwrap().max_rows = 1;
        set_query(&mut app, list, "");
        assert_eq!(text(&app), format!("1 observer, {} more", all - 1));

        filter(&mut app, list).hide_engine = true;
        app.update();
        assert!(rows(&app, list).is_empty());
        assert_eq!(text(&app), format!("0 observers, {all} engine hidden"));
    }

    #[test]
    fn a_hidden_list_is_refreshed_only_once_it_is_shown_again() {
        let (mut app, list, _) = test_app();
        sync(&mut app);
        let body = app.world().get::<ChildOf>(list).unwrap().parent();
        app.world_mut().entity_mut(body).insert(Visibility::Hidden);
        let late = app.world_mut().add_observer(on_explode).id();
        sync(&mut app);
        assert!(listed_of(&app, list, &[late]).is_empty());

        let mut body = app.world_mut().entity_mut(body);
        body.insert(Visibility::Inherited);
        app.update();
        assert_eq!(listed_of(&app, list, &[late]), [late]);
    }

    #[test]
    fn clicking_a_row_selects_the_observer_and_its_despawn_clears_the_highlight() {
        let (mut app, list, _) = test_app();
        let [_, _, pings] = spawn_observed(app.world_mut());
        sync(&mut app);

        let row = row_of(&app, list, pings);
        let value = Some(row);
        let is_final = true;
        app.world_mut().trigger(ValueChange {
            source: list,
            value,
            is_final,
        });
        app.update();
        let selected = InspectableEntity::new(pings, InspectorSource::Local);
        assert_eq!(
            app.world().resource::<InspectorSelection>().0,
            Some(selected)
        );
        let highlighted = app.world().get::<SelectedTreeItem>(list).unwrap().0;
        assert_eq!(highlighted, Some(row));

        app.world_mut().despawn(pings);
        sync(&mut app);
        assert_eq!(app.world().get::<SelectedTreeItem>(list).unwrap().0, None);
    }

    #[test]
    fn without_names_rows_are_named_after_their_entity_and_unnamed_global_ones_sort_last() {
        let mut world = World::new();
        let ours @ [explode, health, pings] = spawn_observed(&mut world);
        let mut records = all_records(&world, false);
        records.retain(|record| ours.contains(&record.entity));
        records.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
        let order: Vec<Entity> = records.iter().map(|record| record.entity).collect();
        assert_eq!(order, [health, pings, explode]);

        let (_, system, detail) = row_content(&records[0], &FuzzyPattern::new("")).unwrap();
        assert_eq!(system.text, format!("Observer {health}"));
        assert_eq!(detail.text, "Add (Component) -> Player");
        let (_, _, detail) = row_content(&records[2], &FuzzyPattern::new("")).unwrap();
        assert_eq!(detail.text, "Event -> global");
        assert_eq!(note(false, false), Some(NAMES_NOTE));
        assert_eq!(note(true, false), Some(LOCAL_ONLY_NOTE));
        assert_eq!(note(false, true), None);
    }

    #[test]
    fn a_single_unnamed_target_reads_as_an_entity_with_its_id() {
        let mut world = World::new();
        let target = world.spawn_empty().id();
        let observer = Observer::new(on_explode).with_entity(target);
        let observer = world.spawn(observer).id();
        world.flush();
        let record = all_records(&world, true)
            .into_iter()
            .find(|record| record.entity == observer)
            .unwrap();

        let (_, _, detail) = row_content(&record, &FuzzyPattern::new("")).unwrap();
        assert_eq!(detail.text, format!("Explode -> Entity {target}"));
    }
}
