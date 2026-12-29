//! A panel listing the diagnostics of the local world, and the plugin that adds it.
//!
//! [`InspectorDiagnosticsPlugin`] registers the panel under [`InspectorPanels::DIAGNOSTICS`]. It
//! is part of `DefaultPlugins` with the `inspector` cargo feature, and its tab follows the details
//! panel.
//!
//! Each row shows the path of a diagnostic of the [`DiagnosticsStore`], sorted by path, and below
//! it the latest and smoothed values and a graph. The graph splits the whole history the
//! diagnostic keeps into bars, each the mean of its values. Bars are scaled from zero to the
//! largest value, or from the smallest to the largest value when there are negative values. A
//! disabled diagnostic reads dim and draws no graph.
//!
//! The plugin also adds [`FrameTimeDiagnosticsPlugin`] and [`EntityCountDiagnosticsPlugin`] unless
//! the app adds them itself or [`InspectorDiagnosticsPlugin::add_default_diagnostics`] is `false`.
//!
//! The list reads the local world only, and is refreshed only while it is shown.

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};

use bevy_app::{App, Plugin, PostUpdate};
use bevy_camera::visibility::VisibilitySystems;
use bevy_diagnostic::{
    Diagnostic, DiagnosticPath, DiagnosticsStore, EntityCountDiagnosticsPlugin,
    FrameTimeDiagnosticsPlugin,
};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    hierarchy::{ChildOf, Children},
    reflect::ReflectComponent,
    schedule::IntoScheduleConfigs,
    system::IntoSystem,
    world::World,
};
use bevy_feathers::{
    containers::subpane_body,
    controls::{FeathersTreeItem, FeathersTreeView},
    display::caption,
    theme::{ThemeBackgroundColor, ThemeTextColor, ThemedText},
    tokens,
};
use bevy_log::warn;
use bevy_platform::collections::HashMap;
use bevy_reflect::{prelude::ReflectDefault, Reflect};
use bevy_scene::{bsn, bsn_list, Scene, WorldSceneExt};
use bevy_text::{LineBreak, TextLayout};
use bevy_ui::{
    percent, px, widget::Text, AlignItems, Display, FlexDirection, Node, Overflow, UiRect,
    UiSystems,
};
use bevy_ui_widgets::DockSystems;

use crate::{
    entity_tree::{row_label, rows_container},
    list_helpers::{find_with, show_text, status_text},
    overlay::{InspectorPanel, InspectorPanelAppExt, InspectorPanelPlacement, InspectorPanels},
    panel_visible, sync_when_shown, InspectorPlugin, InspectorSelection, InspectorSource,
    InspectorSources, PanelSync,
};

/// The default maximum number of rows the diagnostic list shows.
pub const MAX_DIAGNOSTIC_ROWS: usize = 40;

const GRAPH_BARS: usize = 24;
const GRAPH_HEIGHT: f32 = 14.0;
const LOCAL_ONLY_NOTE: &str = "Diagnostics are listed for the local world only";

/// The tree view that holds the diagnostic list rows.
#[derive(Component, Debug, Clone, Copy, Reflect)]
#[reflect(Component, Debug, Default, Clone)]
pub struct InspectorDiagnosticList {
    /// The number of diagnostic rows shown.
    pub max_rows: usize,
}

impl Default for InspectorDiagnosticList {
    fn default() -> Self {
        Self {
            max_rows: MAX_DIAGNOSTIC_ROWS,
        }
    }
}

/// Pacing of the diagnostic list synchronization pass.
pub type DiagnosticListSync = PanelSync<InspectorDiagnosticList>;

#[derive(Component, Clone, Debug)]
pub(crate) struct DiagnosticRow {
    pub(crate) path: DiagnosticPath,
    name: Entity,
    value: Entity,
    smoothed: Entity,
    bars: Vec<Entity>,
    dim: bool,
}

#[derive(Component, Default, Clone)]
struct DiagnosticListCount;

#[derive(Component, Default, Clone)]
struct DiagnosticListNote;

#[derive(Component, Default, Clone)]
struct DiagnosticRowName;

#[derive(Component, Default, Clone)]
struct DiagnosticRowValue;

#[derive(Component, Default, Clone)]
struct DiagnosticRowSmoothed;

#[derive(Component, Default, Clone)]
struct DiagnosticRowGraph;

struct RowContent {
    path: DiagnosticPath,
    dim: bool,
    value: String,
    smoothed: String,
    heights: Vec<u8>,
}

/// Registers the diagnostic list panel and its synchronization systems. It adds
/// [`InspectorPlugin`] if needed.
///
/// By default it also adds [`FrameTimeDiagnosticsPlugin`] and [`EntityCountDiagnosticsPlugin`]
/// when [`App::finish`] runs, so the panel has frame time, FPS, frame count and entity count to
/// show. A plugin the app adds itself, before or after this one, is left as it is. To add
/// neither, set [`add_default_diagnostics`](Self::add_default_diagnostics) to `false`, for example
/// with `DefaultPlugins.set(InspectorDiagnosticsPlugin { add_default_diagnostics: false })`.
pub struct InspectorDiagnosticsPlugin {
    /// Whether [`FrameTimeDiagnosticsPlugin`] and [`EntityCountDiagnosticsPlugin`] are added when
    /// the app has not added them.
    pub add_default_diagnostics: bool,
}

impl Default for InspectorDiagnosticsPlugin {
    fn default() -> Self {
        Self {
            add_default_diagnostics: true,
        }
    }
}

impl Plugin for InspectorDiagnosticsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(InspectorPlugin)
            .register_inspector_panel(
                InspectorPanels::DIAGNOSTICS,
                InspectorPanel::new(
                    "Diagnostics",
                    InspectorPanelPlacement::within(InspectorPanels::DETAILS),
                    diagnostic_list_body,
                ),
            )
            .init_resource::<DiagnosticListSync>()
            .add_systems(
                PostUpdate,
                (
                    panel_visible::<InspectorDiagnosticList>
                        .pipe(sync_when_shown::<InspectorDiagnosticList>),
                    sync_diagnostic_list.run_if(panel_visible::<InspectorDiagnosticList>),
                )
                    .chain()
                    .after(DockSystems::Panels)
                    .before(UiSystems::Prepare)
                    .before(UiSystems::Stack)
                    .before(VisibilitySystems::VisibilityPropagate),
            );
    }

    fn finish(&self, app: &mut App) {
        if !self.add_default_diagnostics {
            return;
        }
        if !app.is_plugin_added::<FrameTimeDiagnosticsPlugin>() {
            app.add_plugins(FrameTimeDiagnosticsPlugin::default());
        }
        if !app.is_plugin_added::<EntityCountDiagnosticsPlugin>() {
            app.add_plugins(EntityCountDiagnosticsPlugin::default());
        }
    }
}

/// The count line and the scrolling list of the local world's diagnostics, one row per
/// diagnostic.
pub fn diagnostic_list_body() -> impl Scene {
    bsn! {
        @subpane_body()
        Node {
            min_height: px(0),
        }
        Children [
            DiagnosticListCount
            @status_text()
            Node {
                padding: UiRect::axes(px(8), px(2)),
            }
            --
            DiagnosticListNote
            @status_text()
            Node {
                display: Display::None,
                padding: UiRect::axes(px(8), px(2)),
            }
            --
            InspectorDiagnosticList
            @FeathersTreeView
            Node {
                flex_grow: 1.0,
                min_height: px(0),
            }
        ]
    }
}

fn sync_diagnostic_list(world: &mut World) {
    if !DiagnosticListSync::tick(world) {
        return;
    }
    let Some((list, max_rows)) = world
        .query::<(Entity, &InspectorDiagnosticList)>()
        .iter(world)
        .next()
        .map(|(list, settings)| (list, settings.max_rows))
    else {
        return;
    };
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
    let store = world.get_resource::<DiagnosticsStore>();
    let (rows, count) = match local {
        true => {
            let (rows, count) = plan_rows(store, max_rows);
            (rows, Some(count))
        }
        false => (Vec::new(), None),
    };

    write_rows(world, list, &rows);
    show_text::<DiagnosticListCount>(world, list, count.as_deref());
    show_text::<DiagnosticListNote>(world, list, remote.then_some(LOCAL_ONLY_NOTE));
}

fn plan_rows(store: Option<&DiagnosticsStore>, max_rows: usize) -> (Vec<RowContent>, String) {
    let mut diagnostics: Vec<&Diagnostic> =
        store.into_iter().flat_map(DiagnosticsStore::iter).collect();
    diagnostics.sort_by(|a, b| a.path().as_str().cmp(b.path().as_str()));
    let more = diagnostics.len().saturating_sub(max_rows);
    diagnostics.truncate(max_rows);
    let disabled = diagnostics.iter().filter(|d| !d.is_enabled).count();
    let rows: Vec<RowContent> = diagnostics.into_iter().map(row_content).collect();
    let mut count = format!(
        "{} diagnostic{}",
        rows.len(),
        if rows.len() == 1 { "" } else { "s" }
    );
    for (number, what) in [(more, "more"), (disabled, "disabled")] {
        if number > 0 {
            count.push_str(&format!(", {number} {what}"));
        }
    }
    (rows, count)
}

fn row_content(diagnostic: &Diagnostic) -> RowContent {
    let enabled = diagnostic.is_enabled;
    let len = if enabled { diagnostic.history_len() } else { 0 };
    let means = bucket_means(diagnostic.values().copied(), len);
    let measured = means.iter().any(|mean| mean.is_finite());
    let value = diagnostic.value().filter(|_| enabled);
    let smoothed = diagnostic.smoothed().filter(|_| measured);
    let suffix = &diagnostic.suffix;
    RowContent {
        path: diagnostic.path().clone(),
        dim: !enabled,
        value: format_value(value, suffix),
        smoothed: format!("smoothed {}", format_value(smoothed, suffix)),
        heights: graph_heights(&means),
    }
}

fn bucket_means(values: impl Iterator<Item = f64>, len: usize) -> Vec<f64> {
    let buckets = len.min(GRAPH_BARS);
    let mut means = alloc::vec![(0.0_f64, 0_u32); buckets];
    for (index, value) in values.take(len).enumerate() {
        if value.is_finite() {
            let (mean, count) = &mut means[index * buckets / len];
            *count += 1;
            *mean += (value - *mean) / f64::from(*count);
        }
    }
    means
        .into_iter()
        .map(|(mean, count)| if count == 0 { f64::NAN } else { mean })
        .collect()
}

fn graph_heights(values: &[f64]) -> Vec<u8> {
    let (low, high) = values
        .iter()
        .filter(|value| value.is_finite())
        .fold((0.0_f64, f64::NEG_INFINITY), |(low, high), value| {
            (low.min(*value), high.max(*value))
        });
    let range = high / 2.0 - low / 2.0;
    values
        .iter()
        .map(|value| {
            let scaled = match value.is_finite() {
                true if range > 0.0 => (value / 2.0 - low / 2.0) / range,
                true if *value != 0.0 => 1.0,
                _ => 0.0,
            };
            (scaled.clamp(0.0, 1.0) * 100.0).round() as u8
        })
        .collect()
}

fn format_value(value: Option<f64>, suffix: &str) -> String {
    let number = match value {
        None => return "-".to_string(),
        Some(value) if value.is_nan() => return "-".to_string(),
        Some(value) if value.is_infinite() => {
            (if value > 0.0 { "inf" } else { "-inf" }).to_string()
        }
        Some(0.0) => "0".to_string(),
        Some(value) => format_number(value),
    };
    match suffix.chars().next() {
        None => number,
        Some(first) if first == '%' || first.is_whitespace() => format!("{number}{suffix}"),
        Some(_) => format!("{number} {suffix}"),
    }
}

fn format_number(value: f64) -> String {
    let rounded = |decimals: usize| {
        let text = format!("{value:.decimals$}");
        let magnitude = text.parse::<f64>().map_or(value, f64::abs);
        (text, magnitude)
    };
    let exponent = || format!("{value:.2e}");
    if value.abs() >= 1e9 {
        return exponent();
    }
    let (whole, magnitude) = rounded(0);
    if magnitude >= 1e9 {
        return exponent();
    }
    if magnitude >= 1000.0 || value.fract() == 0.0 {
        return whole;
    }
    for (decimals, from) in [(1, 100.0), (2, 0.01)] {
        let (text, magnitude) = rounded(decimals);
        if magnitude >= from {
            return text;
        }
    }
    exponent()
}

fn write_rows(world: &mut World, list: Entity, planned: &[RowContent]) {
    let container = rows_container(world, list);
    let mut existing: HashMap<DiagnosticPath, Entity> = world
        .get::<Children>(container)
        .into_iter()
        .flatten()
        .filter_map(|row| Some((world.get::<DiagnosticRow>(*row)?.path.clone(), *row)))
        .collect();
    let mut order = HashMap::<Entity, usize>::default();
    for content in planned {
        let row = match existing.remove(&content.path) {
            Some(row) => row,
            None => match spawn_row(world, container, &content.path) {
                Some(row) => row,
                None => continue,
            },
        };
        order.insert(row, order.len());
        write_row(world, row, content);
    }
    for row in existing.into_values() {
        world.despawn(row);
    }
    if let Some(mut children) = world.get_mut::<Children>(container)
        && children
            .iter()
            .enumerate()
            .any(|(position, row)| order.get(row) != Some(&position))
    {
        children.sort_by_key(|row| order.get(row).copied().unwrap_or(usize::MAX));
    }
}

fn spawn_row(world: &mut World, container: Entity, path: &DiagnosticPath) -> Option<Entity> {
    let row = match world.spawn_scene(diagnostic_row(path.as_str().to_string())) {
        Ok(row) => row.id(),
        Err(error) => {
            warn!("failed to spawn an inspector diagnostic row: {error}");
            return None;
        }
    };
    let parts = (
        find_with::<DiagnosticRowName>(world, row, None),
        find_with::<DiagnosticRowValue>(world, row, None),
        find_with::<DiagnosticRowSmoothed>(world, row, None),
        find_with::<DiagnosticRowGraph>(world, row, None),
    );
    let (Some(name), Some(value), Some(smoothed), Some(graph)) = parts else {
        world.despawn(row);
        return None;
    };
    let bars = (0..GRAPH_BARS)
        .map(|_| world.spawn((graph_bar(), ChildOf(graph))).id())
        .collect();
    let path = path.clone();
    world.entity_mut(row).insert((
        DiagnosticRow {
            path,
            name,
            value,
            smoothed,
            bars,
            dim: false,
        },
        ChildOf(container),
    ));
    Some(row)
}

fn graph_bar() -> (Node, ThemeBackgroundColor) {
    let node = Node {
        flex_grow: 1.0,
        flex_basis: px(0),
        height: percent(0),
        ..Default::default()
    };
    (node, ThemeBackgroundColor(tokens::SLIDER_BAR))
}

fn write_row(world: &mut World, row: Entity, content: &RowContent) {
    let Some(parts) = world.get::<DiagnosticRow>(row).cloned() else {
        return;
    };
    if parts.dim != content.dim {
        let color = match content.dim {
            true => tokens::LISTROW_TEXT_DISABLED,
            false => tokens::LISTROW_TEXT,
        };
        for text in [parts.name, parts.value] {
            world.entity_mut(text).insert(ThemeTextColor(color.clone()));
        }
        if let Some(mut row) = world.get_mut::<DiagnosticRow>(row) {
            row.dim = content.dim;
        }
    }
    for (entity, text) in [
        (parts.value, &content.value),
        (parts.smoothed, &content.smoothed),
    ] {
        if let Some(mut shown) = world.get_mut::<Text>(entity)
            && shown.0 != *text
        {
            shown.0 = text.clone();
        }
    }
    let empty = parts.bars.len().saturating_sub(content.heights.len());
    for (index, bar) in parts.bars.into_iter().enumerate() {
        let height = index
            .checked_sub(empty)
            .and_then(|index| content.heights.get(index))
            .copied()
            .unwrap_or(0);
        if let Some(mut node) = world.get_mut::<Node>(bar)
            && node.height != percent(height)
        {
            node.height = percent(height);
        }
    }
}

fn diagnostic_row(name: String) -> impl Scene {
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
                    DiagnosticRowName
                    @row_label(name)
                    ThemeTextColor(tokens::LISTROW_TEXT)
                    Node {
                        width: percent(100),
                    }
                    --
                    Node {
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                        overflow: Overflow::clip(),
                    }
                    Children [
                        DiagnosticRowValue
                        @caption(String::new())
                        ThemeTextColor(tokens::LISTROW_TEXT)
                        Node {
                            flex_shrink: 0.0,
                        }
                        TextLayout {
                            linebreak: LineBreak::NoWrap,
                        }
                        --
                        DiagnosticRowSmoothed
                        @caption(String::new())
                        ThemeTextColor(tokens::LISTROW_TEXT_DISABLED)
                        Node {
                            flex_shrink: 0.0,
                        }
                        TextLayout {
                            linebreak: LineBreak::NoWrap,
                        }
                        --
                        DiagnosticRowGraph
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            height: px(GRAPH_HEIGHT),
                            align_items: AlignItems::FlexEnd,
                            column_gap: px(1),
                            overflow: Overflow::clip(),
                        }
                        ThemeBackgroundColor(tokens::SLIDER_BG)
                    ]
                ]
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_tree::InspectorUi;
    use bevy_camera::visibility::Visibility;
    use bevy_diagnostic::{DiagnosticMeasurement, RegisterDiagnostic};
    use bevy_ecs::change_detection::{DetectChanges, Tick};
    use bevy_feathers::theme::ThemeToken;
    use bevy_platform::time::Instant;
    use bevy_ui::Val;
    use core::time::Duration;

    const FPS: DiagnosticPath = FrameTimeDiagnosticsPlugin::FPS;
    const FRAME_TIME: DiagnosticPath = FrameTimeDiagnosticsPlugin::FRAME_TIME;

    #[derive(Debug, PartialEq)]
    struct Shown {
        path: String,
        value: String,
        smoothed: String,
        heights: Vec<u8>,
        color: Option<ThemeToken>,
    }

    fn test_app() -> (App, Entity) {
        let mut app = crate::inspector_test_app();
        let plugin = InspectorDiagnosticsPlugin {
            add_default_diagnostics: false,
        };
        app.add_plugins((bevy_time::TimePlugin, plugin));
        app.world_mut().remove_resource::<DiagnosticsStore>();
        let body = app.world_mut().spawn(InspectorUi).id();
        let count = (DiagnosticListCount, Text::default(), Node::default());
        let note = (DiagnosticListNote, Text::default(), Node::default());
        app.world_mut().spawn((count, ChildOf(body)));
        app.world_mut().spawn((note, ChildOf(body)));
        let list = (InspectorDiagnosticList::default(), ChildOf(body));
        let list = app.world_mut().spawn(list).id();
        (app, list)
    }

    fn register(app: &mut App, path: DiagnosticPath, suffix: &'static str, values: &[f64]) {
        let diagnostic = Diagnostic::new(path.clone())
            .with_suffix(suffix)
            .with_smoothing_factor(2.0);
        app.register_diagnostic(diagnostic);
        measure(app, &path, values);
    }

    fn measure(app: &mut App, path: &DiagnosticPath, values: &[f64]) {
        let mut store = app.world_mut().resource_mut::<DiagnosticsStore>();
        let diagnostic = store.get_mut(path).unwrap();
        let mut time = diagnostic
            .measurement()
            .map_or(Instant::now(), |last| last.time);
        for value in values {
            time += Duration::from_secs(1);
            let value = *value;
            diagnostic.add_measurement(DiagnosticMeasurement { time, value });
        }
    }

    fn set_enabled(app: &mut App, path: &DiagnosticPath, enabled: bool) {
        let mut store = app.world_mut().resource_mut::<DiagnosticsStore>();
        store.get_mut(path).unwrap().is_enabled = enabled;
    }

    fn sync(app: &mut App) {
        let mut sync = app.world_mut().resource_mut::<DiagnosticListSync>();
        sync.set_dirty();
        app.update();
    }

    fn row_entities(app: &App, list: Entity) -> Vec<Entity> {
        let world = app.world();
        let rows = world.get::<Children>(rows_container(world, list));
        rows.into_iter().flatten().copied().collect()
    }

    fn shown(app: &App, list: Entity) -> Vec<Shown> {
        let world = app.world();
        let text = |entity| world.get::<Text>(entity).unwrap().0.clone();
        let height = |bar| match world.get::<Node>(bar).unwrap().height {
            Val::Percent(height) => height as u8,
            _ => 0,
        };
        row_entities(app, list)
            .into_iter()
            .map(|row| world.get::<DiagnosticRow>(row).unwrap())
            .map(|row| Shown {
                path: row.path.as_str().to_string(),
                value: text(row.value),
                smoothed: text(row.smoothed),
                heights: row.bars.iter().copied().map(height).collect(),
                color: world.get::<ThemeTextColor>(row.value).map(|c| c.0.clone()),
            })
            .collect()
    }

    fn paths(app: &App, list: Entity) -> Vec<String> {
        shown(app, list).into_iter().map(|row| row.path).collect()
    }

    fn status<C: Component>(app: &App, list: Entity) -> Option<String> {
        let world = app.world();
        let body = world.get::<ChildOf>(list).unwrap().parent();
        let entity = find_with::<C>(world, body, Some(list)).unwrap();
        let node = world.get::<Node>(entity).unwrap();
        (node.display != Display::None).then(|| world.get::<Text>(entity).unwrap().0.clone())
    }

    fn count(app: &App, list: Entity) -> Option<String> {
        status::<DiagnosticListCount>(app, list)
    }

    fn note(app: &App, list: Entity) -> Option<String> {
        status::<DiagnosticListNote>(app, list)
    }

    fn graph(latest: &[u8]) -> Vec<u8> {
        let mut heights = alloc::vec![0; GRAPH_BARS - latest.len()];
        heights.extend_from_slice(latest);
        heights
    }

    fn written_ticks(app: &App, list: Entity) -> Vec<u32> {
        let world = app.world();
        let container = world.entity(rows_container(world, list));
        let mut ticks = Vec::from([container.get_ref::<Children>().unwrap().last_changed()]);
        for row in row_entities(app, list) {
            let row = world.get::<DiagnosticRow>(row).unwrap();
            for bar in &row.bars {
                ticks.push(world.entity(*bar).get_ref::<Node>().unwrap().last_changed());
            }
            for text in [row.name, row.value, row.smoothed] {
                let text = world.entity(text);
                ticks.push(text.get_ref::<Text>().unwrap().last_changed());
                ticks.push(text.get_ref::<ThemeTextColor>().unwrap().last_changed());
            }
        }
        ticks.into_iter().map(Tick::get).collect()
    }

    #[test]
    fn fps_and_frame_time_rows_show_their_values_and_graph_sorted_by_path() {
        let (mut app, list) = test_app();
        register(&mut app, FRAME_TIME, "ms", &[16.0, 17.5]);
        register(&mut app, FPS, "", &[60.0, 40.0]);
        sync(&mut app);

        let listed = |path: &str, value: &str, smoothed: &str, latest: &[u8]| Shown {
            path: path.to_string(),
            value: value.to_string(),
            smoothed: format!("smoothed {smoothed}"),
            heights: graph(latest),
            color: Some(tokens::LISTROW_TEXT),
        };
        assert_eq!(
            shown(&app, list),
            [
                listed("fps", "40", "50", &[100, 67]),
                listed("frame_time", "17.50 ms", "16.75 ms", &[91, 100]),
            ]
        );
        assert_eq!(count(&app, list).as_deref(), Some("2 diagnostics"));
        assert_eq!(note(&app, list), None);
    }

    #[test]
    fn a_refresh_without_new_measurements_writes_nothing() {
        let (mut app, list) = test_app();
        register(&mut app, FPS, "", &[60.0, 40.0]);
        register(
            &mut app,
            FRAME_TIME,
            "ms",
            &(0..100).map(f64::from).collect::<Vec<_>>(),
        );
        sync(&mut app);
        let written = written_ticks(&app, list);
        sync(&mut app);
        assert_eq!(written_ticks(&app, list), written);
    }

    #[test]
    fn rows_follow_diagnostics_being_added_disabled_and_enabled_again() {
        let (mut app, list) = test_app();
        register(&mut app, FPS, "", &[60.0]);
        sync(&mut app);
        let fps = row_entities(&app, list)[0];

        let late = DiagnosticPath::new("custom/late");
        register(&mut app, late.clone(), "%", &[f64::NAN]);
        sync(&mut app);
        assert_eq!(paths(&app, list), ["custom/late", "fps"]);
        assert_eq!(row_entities(&app, list)[1], fps);
        let [late_row, _] = shown(&app, list).try_into().unwrap();
        assert_eq!(
            (late_row.value, late_row.smoothed),
            ("-".into(), "smoothed -".into())
        );
        assert_eq!(late_row.heights, graph(&[]));

        measure(&mut app, &late, &[12.5]);
        set_enabled(&mut app, &FPS, false);
        sync(&mut app);
        let [late_row, fps_row] = shown(&app, list).try_into().unwrap();
        assert_eq!(late_row.value, "12.50%");
        assert_eq!(fps_row.value, "-");
        assert_eq!(fps_row.smoothed, "smoothed -");
        assert_eq!(fps_row.heights, graph(&[]));
        assert_eq!(fps_row.color, Some(tokens::LISTROW_TEXT_DISABLED));
        let line = count(&app, list);
        assert_eq!(line.as_deref(), Some("2 diagnostics, 1 disabled"));

        set_enabled(&mut app, &FPS, true);
        sync(&mut app);
        let [_, fps_row] = shown(&app, list).try_into().unwrap();
        assert_eq!(fps_row.value, "60");
        assert_eq!(fps_row.heights, graph(&[100]));
        assert_eq!(fps_row.color, Some(tokens::LISTROW_TEXT));

        let mut settings = app.world_mut().get_mut::<InspectorDiagnosticList>(list);
        settings.as_mut().unwrap().max_rows = 1;
        sync(&mut app);
        assert_eq!(paths(&app, list), ["custom/late"]);
        assert_eq!(count(&app, list).as_deref(), Some("1 diagnostic, 1 more"));
    }

    #[test]
    fn without_diagnostics_the_count_line_reads_zero() {
        let (mut app, list) = test_app();
        sync(&mut app);
        assert!(paths(&app, list).is_empty());
        assert_eq!(count(&app, list).as_deref(), Some("0 diagnostics"));
        assert_eq!(note(&app, list), None);
    }

    fn finished_app(plugins: impl FnOnce(&mut App)) -> App {
        let mut app = crate::inspector_test_app();
        app.add_plugins((bevy_time::TimePlugin, bevy_diagnostic::FrameCountPlugin));
        plugins(&mut app);
        app.finish();
        app.cleanup();
        app
    }

    #[test]
    fn frame_time_and_entity_count_are_added_by_default() {
        let mut app = finished_app(|app| {
            app.add_plugins(InspectorDiagnosticsPlugin::default());
        });
        assert!(app.is_plugin_added::<FrameTimeDiagnosticsPlugin>());
        assert!(app.is_plugin_added::<EntityCountDiagnosticsPlugin>());
        app.update();
        let store = app.world().resource::<DiagnosticsStore>();
        for path in [
            FrameTimeDiagnosticsPlugin::FRAME_COUNT,
            EntityCountDiagnosticsPlugin::ENTITY_COUNT,
        ] {
            assert!(store.get_measurement(&path).is_some());
        }
    }

    #[test]
    fn no_diagnostics_are_added_when_turned_off() {
        let app = finished_app(|app| {
            app.add_plugins(InspectorDiagnosticsPlugin {
                add_default_diagnostics: false,
            });
        });
        assert!(!app.is_plugin_added::<FrameTimeDiagnosticsPlugin>());
        assert!(!app.is_plugin_added::<EntityCountDiagnosticsPlugin>());
    }

    #[test]
    fn diagnostics_plugins_the_app_adds_before_or_after_are_kept() {
        let own = || FrameTimeDiagnosticsPlugin::new(7);
        let before = finished_app(|app| {
            app.add_plugins((own(), InspectorDiagnosticsPlugin::default()));
        });
        let after = finished_app(|app| {
            app.add_plugins((InspectorDiagnosticsPlugin::default(), own()));
        });
        for app in [before, after] {
            let added = app.get_added_plugins::<FrameTimeDiagnosticsPlugin>();
            assert_eq!(added.len(), 1);
            assert_eq!(added[0].max_history_length, 7);
            assert!(app.is_plugin_added::<EntityCountDiagnosticsPlugin>());
        }
    }

    #[test]
    fn a_hidden_list_is_refreshed_only_once_it_is_shown_again() {
        let (mut app, list) = test_app();
        register(&mut app, FPS, "", &[60.0]);
        sync(&mut app);
        let body = app.world().get::<ChildOf>(list).unwrap().parent();
        app.world_mut().entity_mut(body).insert(Visibility::Hidden);
        register(&mut app, FRAME_TIME, "ms", &[16.0]);
        measure(&mut app, &FPS, &[30.0]);
        sync(&mut app);
        assert_eq!(paths(&app, list), ["fps"]);
        assert_eq!(shown(&app, list)[0].value, "60");

        let mut body = app.world_mut().entity_mut(body);
        body.insert(Visibility::Inherited);
        app.update();
        assert_eq!(paths(&app, list), ["fps", "frame_time"]);
        assert_eq!(shown(&app, list)[0].value, "30");
    }

    #[cfg(feature = "remote")]
    #[test]
    fn a_remote_source_shows_the_local_only_note_and_no_rows() {
        let (mut app, list) = test_app();
        register(&mut app, FPS, "", &[60.0]);
        sync(&mut app);
        assert_eq!(paths(&app, list), ["fps"]);
        assert_eq!(note(&app, list), None);

        app.insert_resource(InspectorSources::remote_main("localhost", 1));
        sync(&mut app);
        assert!(paths(&app, list).is_empty());
        assert_eq!(count(&app, list), None);
        assert_eq!(note(&app, list).as_deref(), Some(LOCAL_ONLY_NOTE));
    }

    #[test]
    fn the_graph_averages_the_whole_history_into_its_bars() {
        let values = (0..48).map(f64::from);
        let expected: Vec<f64> = (0..24).map(|bar| f64::from(bar) * 2.0 + 0.5).collect();
        assert_eq!(bucket_means(values, 48), expected);

        let values = [f64::NAN, f64::INFINITY].into_iter().chain([1.0; 46]);
        let means = bucket_means(values, 48);
        assert!(means[0].is_nan());
        assert!(means[1..].iter().all(|mean| *mean == 1.0));
        assert_eq!(bucket_means([2.0, 4.0].into_iter(), 2), [2.0, 4.0]);
        assert!(bucket_means(core::iter::empty(), 0).is_empty());
    }

    #[test]
    fn bars_scale_from_zero_or_from_the_lowest_value_when_it_is_negative() {
        assert_eq!(graph_heights(&[5.0, 10.0]), [50, 100]);
        assert_eq!(graph_heights(&[-10.0, -5.0]), [0, 100]);
        assert_eq!(graph_heights(&[-5.0, 0.0, 5.0]), [0, 50, 100]);
        assert_eq!(graph_heights(&[-3.0, -3.0]), [100, 100]);
        assert_eq!(graph_heights(&[0.0, 0.0]), [0, 0]);
        assert_eq!(graph_heights(&[f64::MAX, -f64::MAX]), [100, 0]);
        let odd = [f64::NAN, f64::INFINITY, 5.0, f64::NEG_INFINITY, -5.0];
        assert_eq!(graph_heights(&odd), [0, 0, 100, 0, 0]);
        assert!(graph_heights(&[]).is_empty());
    }

    #[test]
    fn values_take_their_precision_from_the_rounded_number() {
        assert_eq!(format_value(None, "ms"), "-");
        assert_eq!(format_value(Some(f64::NAN), "ms"), "-");
        assert_eq!(format_value(Some(f64::INFINITY), "ms"), "inf ms");
        assert_eq!(format_value(Some(f64::NEG_INFINITY), ""), "-inf");
        assert_eq!(format_value(Some(-0.0), "%"), "0%");
        assert_eq!(format_value(Some(268435456.0), "bytes"), "268435456 bytes");
        assert_eq!(format_value(Some(1234.4), " GiB"), "1234 GiB");
        assert_eq!(format_value(Some(999.96), ""), "1000");
        assert_eq!(format_value(Some(-999.96), ""), "-1000");
        assert_eq!(format_value(Some(123.46), ""), "123.5");
        assert_eq!(format_value(Some(99.999), ""), "100.0");
        assert_eq!(format_value(Some(16.666), ""), "16.67");
        assert_eq!(format_value(Some(0.009999), ""), "0.01");
        assert_eq!(format_value(Some(0.001), ""), "1.00e-3");
        assert_eq!(format_value(Some(999999999.6), ""), "1.00e9");
        assert_eq!(format_value(Some(2.5e9), ""), "2.50e9");
    }
}
