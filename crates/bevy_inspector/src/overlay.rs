//! A hidden inspector that opens over any app when a key is pressed.
//!
//! [`InspectorOverlayPlugin`] is part of `DefaultPlugins` when the `inspector` cargo feature is
//! enabled, so the app needs no code of its own. Its panels are not spawned until they are first
//! shown, and they render through the app's default UI camera, so a camera with a viewport limits
//! them to that viewport.
//!
//! The panels are tabs of a dock that fills the window, with the entity tree and the resource list
//! on the left and the details on the right. The group between them has no tabs and shows the
//! app, and the pointer reaches the app or picks for the inspector there, depending on the
//! [`InspectorMode`]. Tabs can be dragged between groups or to the edge of one, and a draggable
//! toolbar switches the mode and holds the [`time_controls`].
//!
//! The overlay shows the panels in [`InspectorPanels`]. The inspector registers its own panels
//! there, and apps or other crates can add their own with
//! [`register_inspector_panel`](InspectorPanelAppExt::register_inspector_panel).

use bevy_app::{App, Plugin, PostUpdate, PreUpdate, Update};
use bevy_camera::visibility::Visibility;
use bevy_ecs::{
    change_detection::{DetectChanges, DetectChangesMut, Ref},
    component::Component,
    entity::Entity,
    event::EntityEvent,
    hierarchy::Children,
    name::Name,
    observer::On,
    query::{Changed, Has, With},
    resource::Resource,
    schedule::{common_conditions::resource_changed, IntoScheduleConfigs},
    system::{Commands, Query, Res, ResMut},
    template::template,
};
use bevy_feathers::{
    constants::icons,
    controls::{ButtonVariant, FeathersButton, FeathersDock},
    dark_theme::create_dark_theme,
    display::{caption, icon},
    rounded_corners::RoundedCorners,
    theme::{InheritableThemeTextColor, ThemeBackgroundColor, ThemeBorderColor, UiTheme},
    tokens, FeathersPlugins,
};
use bevy_input::{keyboard::KeyCode, ButtonInput, InputSystems};
use bevy_input_focus::tab_navigation::TabGroup;
use bevy_log::warn;
use bevy_picking::{cursor::EntityCursor, Pickable};
use bevy_scene::prelude::*;
use bevy_ui::{
    percent, px, AlignItems, BackgroundColor, BorderRadius, DefaultUiCamera, Display,
    FlexDirection, FlexWrap, GlobalZIndex, Node, PositionType, UiRect,
};
use bevy_ui_widgets::{
    dock_self_update, Activate, Dialog, DialogDragHandle, DockEdge, DockError, DockLeaf, DockNode,
    DockNodeBinding, DockNodeId, DockPanelContent, DockPanelTitle, DockSystems, DockTree,
    DragOverlayRoot, SplitPane, TabList,
};
use bevy_window::SystemCursorIcon;

use crate::{
    details_panel::{details_body, CollapseState, DetailsCollapsed},
    entity_tree::{entity_tree_body, InspectorUi},
    resource_list::resource_list_body,
    settings::{
        activate_panels, record_active_panels, record_settings, record_toolbar_offset,
        restore_toolbar_offset, InspectorSettings, RecordSettings,
    },
    time_controls::{time_control_keys, time_controls, TimeControlKeys},
    InspectorMode, InspectorPlugin,
};

/// Adds the inspector to an app as an overlay, hidden until [`toggle_key`](Self::toggle_key) is
/// pressed.
///
/// The inspector only walks the world while a view of it is showing. While it is shown, the pause
/// and step keys act as the Play, Pause and Step buttons of the [`time_controls`].
pub struct InspectorOverlayPlugin {
    /// The key that shows and hides the overlay.
    pub toggle_key: KeyCode,
    /// The key that pauses and resumes virtual time while the overlay is shown, or `None` for no
    /// key.
    pub pause_key: Option<KeyCode>,
    /// The key that runs one frame of paused virtual time while the overlay is shown, or `None`
    /// for no key.
    pub step_key: Option<KeyCode>,
}

impl Default for InspectorOverlayPlugin {
    fn default() -> Self {
        Self {
            toggle_key: KeyCode::F12,
            pause_key: Some(KeyCode::F9),
            step_key: Some(KeyCode::F10),
        }
    }
}

impl Plugin for InspectorOverlayPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((FeathersPlugins, InspectorPlugin))
            .insert_resource(InspectorOverlayKey(self.toggle_key))
            .insert_resource(TimeControlKeys {
                pause: self.pause_key,
                step: self.step_key,
            })
            .add_systems(
                PreUpdate,
                (toggle_inspector_overlay, time_control_keys)
                    .chain()
                    .after(InputSystems)
                    .before(bevy_picking::hover::generate_hovermap),
            )
            .add_systems(Update, sync_mode_toggles)
            .add_systems(
                PostUpdate,
                add_registered_panels
                    .run_if(resource_changed::<InspectorPanels>)
                    .before(DockSystems::Structure),
            )
            .add_systems(
                PostUpdate,
                (build_overlay_panels, see_through_empty_groups).in_set(DockSystems::Panels),
            )
            .add_systems(
                PostUpdate,
                (
                    restore_toolbar_offset,
                    (record_toolbar_offset, record_active_panels),
                )
                    .chain()
                    .in_set(RecordSettings)
                    .before(record_settings),
            );
        app.world_mut()
            .resource_mut::<DetailsCollapsed>()
            .by_default = CollapseState::Collapsed;
    }
}

#[derive(Resource)]
struct InspectorOverlayKey(KeyCode);

const OVERLAY_Z: i32 = 40;

/// Marker for the root entity of the inspector overlay.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct InspectorOverlay;

#[derive(Component, Clone, Copy, Debug, Default)]
pub(crate) struct OverlayDock;

#[derive(Component, Clone, Copy, Debug, Default)]
pub(crate) struct OverlayToolbar;

/// Where the overlay toolbar starts, as a percentage of the overlay width from its left edge.
pub(crate) const TOOLBAR_LEFT_PERCENT: f32 = 20.0;
/// Where the overlay toolbar starts, in logical pixels from the top of the overlay.
pub(crate) const TOOLBAR_TOP: f32 = 8.0;

/// Where a panel goes in the overlay dock, at an edge of the dock or relative to the panel
/// registered under another key.
///
/// The reference is looked up when the panel is placed, as the dock is built or after the panel
/// is registered while the overlay is open, so panels registered before then can refer to each
/// other in any order. In a cycle, the first panel registered is placed as if its reference were
/// missing. A panel whose reference has no tab in the dock at that time, or that is placed within
/// [`InspectorPanels::APP`], goes to the dock edge on that side instead, or to the bottom edge for
/// [`Within`](Self::Within), and stays there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectorPanelPlacement {
    /// In a group at this edge of the dock, which the panels placed at the same edge share. Left
    /// and right groups span the full height of the dock, and top and bottom groups span the
    /// column between them that holds the app view.
    Edge(DockEdge),
    /// As the last tab of the group that holds the panel with this key.
    Within(String),
    /// In a new group at this edge of the group that holds the panel with this key.
    Beside(String, DockEdge),
}

impl InspectorPanelPlacement {
    /// Places a panel at an edge of the dock.
    pub fn edge(edge: DockEdge) -> Self {
        Self::Edge(edge)
    }

    /// Places a panel in the group that holds the panel with `key`.
    pub fn within(key: impl Into<String>) -> Self {
        Self::Within(key.into())
    }

    /// Places a panel in a new group at an edge of the group that holds the panel with `key`.
    pub fn beside(key: impl Into<String>, edge: DockEdge) -> Self {
        Self::Beside(key.into(), edge)
    }

    fn reference(&self) -> Option<&str> {
        match self {
            Self::Edge(_) => None,
            Self::Within(key) | Self::Beside(key, _) => Some(key),
        }
    }

    fn side(&self) -> DockEdge {
        match self {
            Self::Edge(edge) | Self::Beside(_, edge) => *edge,
            Self::Within(_) => DockEdge::Bottom,
        }
    }
}

/// A panel the inspector overlay shows as a dock tab.
pub struct InspectorPanel {
    title: String,
    placement: InspectorPanelPlacement,
    scene: Box<dyn Fn() -> Box<dyn Scene> + Send + Sync>,
}

impl InspectorPanel {
    /// Creates a panel whose content is built by `scene` each time its tab is built.
    pub fn new<S: Scene>(
        title: impl Into<String>,
        placement: InspectorPanelPlacement,
        scene: impl Fn() -> S + Send + Sync + 'static,
    ) -> Self {
        Self {
            title: title.into(),
            placement,
            scene: Box::new(move || -> Box<dyn Scene> { Box::new(scene()) }),
        }
    }

    /// The title shown on the panel's tab.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Where the panel goes in the overlay dock.
    pub fn placement(&self) -> &InspectorPanelPlacement {
        &self.placement
    }

    /// Builds the panel's content, which is spawned as the only child of the tab's content.
    pub fn scene(&self) -> Box<dyn Scene> {
        (self.scene)()
    }
}

struct RegisteredPanel {
    key: String,
    panel: InspectorPanel,
    revision: u64,
}

/// The panels of the inspector overlay by dock panel key, in registration order.
///
/// The order of tabs in the group is controlled by their registration order, with
/// `bevy_inspector`'s panels typically registered first, and a panel placed within another
/// follows it.
#[derive(Resource)]
pub struct InspectorPanels {
    panels: Vec<RegisteredPanel>,
    next_revision: u64,
}

impl Default for InspectorPanels {
    fn default() -> Self {
        let mut panels = Self {
            panels: Vec::new(),
            next_revision: 0,
        };
        panels
            .register(
                Self::ENTITIES,
                InspectorPanel::new(
                    "Entities",
                    InspectorPanelPlacement::edge(DockEdge::Left),
                    entity_tree_body,
                ),
            )
            .register(
                Self::RESOURCES,
                InspectorPanel::new(
                    "Resources",
                    InspectorPanelPlacement::within(Self::ENTITIES),
                    resource_list_body,
                ),
            )
            .register(
                Self::DETAILS,
                InspectorPanel::new(
                    "Details",
                    InspectorPanelPlacement::edge(DockEdge::Right),
                    details_body,
                ),
            );
        panels
    }
}

impl InspectorPanels {
    /// The key of the entity tree panel.
    pub const ENTITIES: &'static str = "inspector.entities";
    /// The key of the resource list panel.
    pub const RESOURCES: &'static str = "inspector.resources";
    /// The key of the details panel.
    pub const DETAILS: &'static str = "inspector.details";
    /// The key of the observer list panel, which
    /// [`InspectorObserversPlugin`](crate::observer_list::InspectorObserversPlugin) registers.
    pub const OBSERVERS: &'static str = "inspector.observers";
    /// The key of the query list panel, which
    /// [`InspectorQueryPlugin`](crate::query_list::InspectorQueryPlugin) registers.
    pub const QUERY: &'static str = "inspector.query";
    /// The key of the diagnostic list panel, which
    /// [`InspectorDiagnosticsPlugin`](crate::diagnostic_list::InspectorDiagnosticsPlugin)
    /// registers.
    pub const DIAGNOSTICS: &'static str = "inspector.diagnostics";
    /// The key of the group in the middle that shows the app. It is not a panel, so it cannot be
    /// registered or closed.
    pub const APP: &'static str = "inspector.app";

    /// Registers a panel under `key`. A panel registered again replaces its title and content in
    /// open tabs, which stay where they are when the placement changes. A panel under
    /// [`APP`](Self::APP) is not registered.
    pub fn register(&mut self, key: impl Into<String>, panel: InspectorPanel) -> &mut Self {
        let key = key.into();
        if key == Self::APP {
            warn!("No inspector panel can be registered under {}.", Self::APP);
            return self;
        }
        let revision = self.next_revision;
        self.next_revision += 1;
        match self
            .panels
            .iter_mut()
            .find(|registered| registered.key == key)
        {
            Some(registered) => {
                registered.panel = panel;
                registered.revision = revision;
            }
            None => self.panels.push(RegisteredPanel {
                key,
                panel,
                revision,
            }),
        }
        self
    }

    /// Returns the panel registered under `key`.
    pub fn get(&self, key: &str) -> Option<&InspectorPanel> {
        self.registered(key).map(|registered| &registered.panel)
    }

    /// Every registered panel with its key, in registration order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &InspectorPanel)> {
        self.panels
            .iter()
            .map(|registered| (registered.key.as_str(), &registered.panel))
    }

    fn registered(&self, key: &str) -> Option<&RegisteredPanel> {
        self.panels.iter().find(|registered| registered.key == key)
    }
}

/// Registers panels for the inspector overlay on an [`App`].
pub trait InspectorPanelAppExt {
    /// Registers a panel in [`InspectorPanels`], whether or not [`InspectorPlugin`] has been added.
    ///
    /// A panel registered while the overlay exists is added to its dock at the panel's placement.
    /// A panel registered again has its open tab rebuilt with the new title and content, and the
    /// tab stays where it is.
    ///
    /// ```
    /// # use bevy_app::App;
    /// # use bevy_inspector::overlay::{
    /// #     InspectorPanel, InspectorPanelAppExt, InspectorPanelPlacement, InspectorPanels,
    /// # };
    /// # use bevy_scene::{bsn, Scene};
    /// # use bevy_ui::Node;
    /// # fn stats() -> impl Scene { bsn! { Node } }
    /// App::new().register_inspector_panel(
    ///     "app.stats",
    ///     InspectorPanel::new(
    ///         "Stats",
    ///         InspectorPanelPlacement::within(InspectorPanels::DETAILS),
    ///         stats,
    ///     ),
    /// );
    /// ```
    fn register_inspector_panel(
        &mut self,
        key: impl Into<String>,
        panel: InspectorPanel,
    ) -> &mut Self;
}

impl InspectorPanelAppExt for App {
    fn register_inspector_panel(
        &mut self,
        key: impl Into<String>,
        panel: InspectorPanel,
    ) -> &mut Self {
        self.world_mut()
            .get_resource_or_init::<InspectorPanels>()
            .register(key, panel);
        self
    }
}

#[derive(Component, Clone)]
struct SeeThroughGroup {
    background: Option<ThemeBackgroundColor>,
    strip_display: Display,
}

#[derive(Component, Clone, Copy, Debug, Default)]
struct ModeToggle(InspectorMode);

fn toggle_inspector_overlay(
    key: Res<InspectorOverlayKey>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut overlays: Query<&mut Visibility, With<InspectorOverlay>>,
    mut theme: ResMut<UiTheme>,
    ui_camera: DefaultUiCamera,
    mut commands: Commands,
) {
    if !keys.is_some_and(|keys| keys.just_pressed(key.0)) {
        return;
    }
    if let Ok(mut visibility) = overlays.single_mut() {
        *visibility = match *visibility {
            Visibility::Hidden => Visibility::Inherited,
            _ => Visibility::Hidden,
        };
        return;
    }
    if theme.0.token_assignments.is_empty() {
        theme.0 = create_dark_theme();
    }
    if ui_camera.get().is_none() {
        warn!("The inspector overlay renders through the default UI camera, but there is none.");
    }
    commands.spawn_scene(overlay_scene());
}

fn on_mode_toggle(
    activate: On<Activate>,
    toggles: Query<&ModeToggle>,
    mut mode: ResMut<InspectorMode>,
) {
    if let Ok(toggle) = toggles.get(activate.event_target()) {
        mode.set_if_neq(toggle.0);
    }
}

fn sync_mode_toggles(
    mode: Res<InspectorMode>,
    mut toggles: Query<(&ModeToggle, &mut ButtonVariant)>,
) {
    for (toggle, mut variant) in &mut toggles {
        variant.set_if_neq(ButtonVariant::selected(toggle.0 == *mode));
    }
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
struct BuiltPanel(Option<u64>);

fn build_overlay_panels(
    contents: Query<(Entity, Ref<DockPanelContent>, Option<&BuiltPanel>)>,
    docks: Query<(), With<OverlayDock>>,
    panels: Res<InspectorPanels>,
    mut commands: Commands,
) {
    for (content, panel, built) in &contents {
        if !(panel.is_added() || panels.is_changed()) || !docks.contains(panel.dock) {
            continue;
        }
        let key = panel.panel.as_str();
        let registered = panels.registered(key);
        let revision = BuiltPanel(registered.map(|registered| registered.revision));
        if built == Some(&revision) {
            continue;
        }
        let mut content = commands.entity(content);
        if built.is_some() {
            content.despawn_related::<Children>();
        }
        content.insert(revision);
        let Some(registered) = registered else {
            content.insert(DockPanelTitle::new(key));
            continue;
        };
        let body = registered.panel.scene();
        content
            .insert(DockPanelTitle::new(registered.panel.title()))
            .apply_scene(bsn! {
                Children [
                    @{body}
                    Node { flex_grow: 1.0, min_width: px(0) }
                ]
            });
    }
}

fn add_registered_panels(
    panels: Res<InspectorPanels>,
    mut docks: Query<(&mut DockTree, &mut EdgeGroupPanels), With<OverlayDock>>,
) -> bevy_ecs::error::Result {
    for (mut tree, mut edge_panels) in &mut docks {
        let Some((center, _)) = tree.leaves().find(|(_, leaf)| leaf.is_persistent()) else {
            continue;
        };
        add_missing_panels(&mut tree, &mut edge_panels, &panels, center)?;
    }
    Ok(())
}

fn see_through_empty_groups(
    docks: Query<(Entity, &DockTree), (With<OverlayDock>, Changed<DockTree>)>,
    groups: Query<(
        Entity,
        &DockNodeBinding,
        Has<SplitPane>,
        Option<&Children>,
        Option<&ThemeBackgroundColor>,
        Option<&SeeThroughGroup>,
    )>,
    tab_lists: Query<(), With<TabList>>,
    pickables: Query<&Pickable>,
    mut nodes: Query<&mut Node>,
    mut commands: Commands,
) {
    for (dock, tree) in &docks {
        for (group, binding, is_split, children, background, saved) in &groups {
            if binding.dock != dock {
                continue;
            }
            if is_split {
                if pickables.get(group) != Ok(&Pickable::IGNORE) {
                    commands.entity(group).insert(Pickable::IGNORE);
                }
                continue;
            }
            let empty = tree
                .leaf(binding.node)
                .is_some_and(|leaf| leaf.tabs().is_empty());
            if empty == saved.is_some() {
                continue;
            }
            let mut strip_display = Display::None;
            for &child in children.iter().flat_map(|children| children.iter()) {
                if !tab_lists.contains(child) {
                    pass_pointer(&mut commands, child, empty);
                } else if let Ok(mut node) = nodes.get_mut(child) {
                    let display = saved.map_or(Display::None, |saved| saved.strip_display);
                    strip_display = core::mem::replace(&mut node.display, display);
                }
            }
            pass_pointer(&mut commands, group, empty);
            let mut group = commands.entity(group);
            match saved {
                None => {
                    group
                        .remove::<(ThemeBackgroundColor, BackgroundColor)>()
                        .insert(SeeThroughGroup {
                            background: background.cloned(),
                            strip_display,
                        });
                }
                Some(saved) => {
                    group.remove::<SeeThroughGroup>();
                    if let Some(background) = saved.background.clone() {
                        group.insert(background);
                    }
                }
            }
        }
    }
}

fn pass_pointer(commands: &mut Commands, entity: Entity, pass: bool) {
    if pass {
        commands.entity(entity).insert(Pickable::IGNORE);
    } else {
        commands.entity(entity).remove::<Pickable>();
    }
}

#[derive(Component, Default)]
struct EdgeGroupPanels(Vec<(String, DockEdge)>);

impl EdgeGroupPanels {
    fn placed_at(&self, key: &str, edge: DockEdge) -> bool {
        self.0
            .iter()
            .any(|(placed, at)| *at == edge && placed == key)
    }

    fn group(&self, tree: &DockTree, edge: DockEdge) -> Option<DockNodeId> {
        tree.tabs()
            .find(|(_, tab)| self.placed_at(tab.panel.as_str(), edge))
            .map(|(group, _)| group)
    }

    fn is_side_group(&self, leaf: &DockLeaf) -> bool {
        leaf.tabs().iter().any(|tab| {
            self.placed_at(tab.panel.as_str(), DockEdge::Left)
                || self.placed_at(tab.panel.as_str(), DockEdge::Right)
        })
    }
}

fn overlay_dock_tree(panels: &InspectorPanels) -> Result<(DockTree, EdgeGroupPanels), DockError> {
    let mut tree = DockTree::new();
    let mut edge_panels = EdgeGroupPanels::default();
    let center = tree.root();
    tree.set_persistent(center, true)?;
    add_missing_panels(&mut tree, &mut edge_panels, panels, center)?;
    Ok((tree, edge_panels))
}

fn add_missing_panels(
    tree: &mut DockTree,
    edge_panels: &mut EdgeGroupPanels,
    panels: &InspectorPanels,
    center: DockNodeId,
) -> Result<(), DockError> {
    let mut pending: Vec<(&str, &InspectorPanel)> = panels
        .iter()
        .filter(|(key, _)| tree.find_panel(key).is_none())
        .collect();
    while !pending.is_empty() {
        let waits = |panel: &InspectorPanel| {
            panel
                .placement()
                .reference()
                .is_some_and(|reference| pending.iter().any(|(key, _)| *key == reference))
        };
        let next = pending
            .iter()
            .position(|(_, panel)| !waits(panel))
            .unwrap_or(0);
        let (key, panel) = pending.remove(next);
        add_panel(tree, edge_panels, center, key, panel.placement())?;
    }
    Ok(())
}

fn add_panel(
    tree: &mut DockTree,
    edge_panels: &mut EdgeGroupPanels,
    center: DockNodeId,
    key: &str,
    placement: &InspectorPanelPlacement,
) -> Result<(), DockError> {
    let reference = match placement {
        InspectorPanelPlacement::Beside(reference, _) if reference == InspectorPanels::APP => {
            Some(center)
        }
        InspectorPanelPlacement::Within(reference) if reference == InspectorPanels::APP => None,
        _ => placement
            .reference()
            .and_then(|reference| tree.find_panel(reference))
            .map(|(group, _)| group),
    };
    match (placement, reference) {
        (InspectorPanelPlacement::Within(_), Some(group)) => add_inactive_tab(tree, group, key),
        (InspectorPanelPlacement::Beside(reference, edge), Some(group)) => {
            let (new_group, _) = tree.split(group, *edge, key)?;
            if reference == InspectorPanels::APP {
                set_share_of_center(tree, new_group, center, *edge, true);
            }
            Ok(())
        }
        _ => {
            let edge = placement.side();
            edge_panels.0.push((key.into(), edge));
            if let Some(group) = edge_panels.group(tree, edge) {
                return add_inactive_tab(tree, group, key);
            }
            let target = match edge {
                DockEdge::Left | DockEdge::Right => tree.root(),
                DockEdge::Top | DockEdge::Bottom => middle_column(tree, edge_panels, center),
            };
            let (group, _) = tree.split(target, edge, key)?;
            set_share_of_center(tree, group, center, edge, false);
            Ok(())
        }
    }
}

fn add_inactive_tab(tree: &mut DockTree, group: DockNodeId, key: &str) -> Result<(), DockError> {
    let active = tree.leaf(group).and_then(DockLeaf::active);
    tree.add_tab(group, key)?;
    if let Some(active) = active {
        tree.set_active(group, active)?;
    }
    Ok(())
}

fn middle_column(tree: &DockTree, edge_panels: &EdgeGroupPanels, center: DockNodeId) -> DockNodeId {
    let side_groups: Vec<DockNodeId> = tree
        .leaves()
        .filter(|(_, leaf)| edge_panels.is_side_group(leaf))
        .map(|(group, _)| group)
        .collect();
    let holds_side_group = |node: DockNodeId| {
        side_groups.iter().any(|&group| {
            core::iter::successors(Some(group), |&n| tree.parent_of(n)).any(|n| n == node)
        })
    };
    let mut column = center;
    while let Some(parent) = tree.parent_of(column) {
        if holds_side_group(parent) {
            break;
        }
        column = parent;
    }
    column
}

fn set_share_of_center(
    tree: &mut DockTree,
    group: DockNodeId,
    center: DockNodeId,
    edge: DockEdge,
    split_center: bool,
) {
    if let Some((split, sizes)) = new_group_sizes(tree, group, center, edge, split_center) {
        tree.set_sizes(split, &sizes).ok();
    }
}

fn new_group_sizes(
    tree: &DockTree,
    group: DockNodeId,
    center: DockNodeId,
    edge: DockEdge,
    split_center: bool,
) -> Option<(DockNodeId, Vec<f32>)> {
    let split = tree.parent_of(group)?;
    let children = tree.node(split).and_then(DockNode::as_split)?.children();
    let holds_center =
        |node| core::iter::successors(Some(center), |&n| tree.parent_of(n)).any(|n| n == node);
    let mut center_size = children.iter().find(|child| holds_center(child.node))?.size;
    if split_center {
        center_size += children.iter().find(|child| child.node == group)?.size;
    }
    let share_of_center = match edge {
        DockEdge::Right => 1.3 / 3.0,
        DockEdge::Left | DockEdge::Top | DockEdge::Bottom => 1.0 / 3.0,
    };
    let sizes = children
        .iter()
        .map(|child| {
            if child.node == group {
                center_size * share_of_center
            } else if split_center && child.node == center {
                center_size
            } else {
                child.size
            }
        })
        .collect();
    Some((split, sizes))
}

fn overlay_scene() -> impl Scene {
    bsn! {
        InspectorOverlay
        InspectorUi
        Name::new("Inspector")
        TabGroup
        GlobalZIndex(OVERLAY_Z)
        Node {
            position_type: PositionType::Absolute,
            width: percent(100),
            height: percent(100),
        }
        DragOverlayRoot
        Pickable::IGNORE
        Children [
            OverlayDock
            FeathersDock
            template(|context| {
                let world = context.entity.world();
                let (mut tree, edge_panels) =
                    overlay_dock_tree(world.resource::<InspectorPanels>())?;
                activate_panels(&mut tree, &world.resource::<InspectorSettings>().active_panels);
                context.entity.insert(edge_panels);
                Ok(tree)
            })
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                min_height: px(0),
            }
            InheritableThemeTextColor(tokens::TEXT_MAIN)
            Pickable::IGNORE
            on(dock_self_update)
            --
            @toolbar()
        ]
    }
}

fn toolbar() -> impl Scene {
    bsn! {
        OverlayToolbar
        Dialog
        Node {
            position_type: PositionType::Absolute,
            left: percent(TOOLBAR_LEFT_PERCENT),
            top: px(TOOLBAR_TOP),
            max_width: percent(78),
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            align_items: AlignItems::Center,
            column_gap: px(6),
            row_gap: px(3),
            padding: UiRect::all(px(3)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
        }
        ThemeBackgroundColor(tokens::DIALOG_BG)
        ThemeBorderColor(tokens::DIALOG_BORDER)
        InheritableThemeTextColor(tokens::DIALOG_TEXT)
        Children [
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(1),
            }
            Children [
                @FeathersButton {
                    @caption: bsn! { @caption("Edit") },
                    @corners: RoundedCorners::Left,
                }
                ModeToggle(InspectorMode::Edit)
                on(on_mode_toggle)
                --
                @FeathersButton {
                    @caption: bsn! { @caption("Preview") },
                    @corners: RoundedCorners::Right,
                }
                ModeToggle(InspectorMode::Preview)
                on(on_mode_toggle)
            ]
            --
            @time_controls()
            --
            DialogDragHandle
            EntityCursor::System(SystemCursorIcon::Grab)
            Node {
                align_items: AlignItems::Center,
            }
            Children [
                @icon(icons::GRIP_VERTICAL)
            ]
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        details_panel_visible,
        entity_tree::{EntityTreeSync, InspectorEntityRow, InspectorHeaderRow, InspectorTreeView},
        entity_tree_visible,
        resource_list::{InspectorResourceList, InspectorResourceRow, ResourceListSync},
        resource_list_visible, InspectableEntity, InspectorSelection, InspectorSource,
    };
    use bevy_ecs::{
        entity::Entity, hierarchy::ChildOf, name::Name, prelude::*, system::RunSystemOnce,
    };
    use bevy_feathers::{
        controls::{FeathersDockPlugin, FeathersTabsPlugin, SplitPanePlugin},
        theme::UiTheme,
        FeathersSystems,
    };
    use bevy_math::Vec2;
    use bevy_time::{Real, Time};
    use bevy_ui::{UiSystems, UiTransform, Val2};
    use bevy_ui_widgets::{
        DockChange, DockEdit, DockNodeId, DockPlugin, SelectedTreeItem, TabPlugin, ValueChange,
    };
    use bevy_window::{PrimaryWindow, Window};

    const ENTITIES: &str = InspectorPanels::ENTITIES;
    const RESOURCES: &str = InspectorPanels::RESOURCES;
    const DETAILS: &str = InspectorPanels::DETAILS;

    fn test_app() -> App {
        test_app_with(|_| {})
    }

    fn test_app_with(before_plugins: impl FnOnce(&mut App)) -> App {
        let mut app = crate::inspector_test_app();
        before_plugins(&mut app);
        app.add_plugins((
            bevy_time::TimePlugin,
            TabPlugin,
            DockPlugin,
            FeathersTabsPlugin,
            SplitPanePlugin,
            FeathersDockPlugin,
            InspectorPlugin,
        ));
        app.init_resource::<ButtonInput<KeyCode>>();
        app.init_resource::<Time<Real>>();
        app.insert_resource(InspectorOverlayKey(KeyCode::F12));
        app.add_systems(
            Update,
            (toggle_inspector_overlay, sync_mode_toggles).chain(),
        );
        app.add_systems(
            PostUpdate,
            add_registered_panels
                .run_if(resource_changed::<InspectorPanels>)
                .before(DockSystems::Structure),
        );
        app.add_systems(
            PostUpdate,
            (build_overlay_panels, see_through_empty_groups).in_set(DockSystems::Panels),
        );
        app.add_systems(
            PostUpdate,
            (
                restore_toolbar_offset,
                (record_toolbar_offset, record_active_panels),
            )
                .chain()
                .in_set(RecordSettings)
                .before(record_settings),
        );
        app.configure_sets(PostUpdate, (UiSystems::Prepare, UiSystems::Content).chain());
        app.configure_sets(PostUpdate, FeathersSystems.in_set(UiSystems::Content));
        app
    }

    fn press(app: &mut App) {
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.press(KeyCode::F12);
        app.update();
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.release(KeyCode::F12);
        keys.clear();
    }

    fn overlays(app: &mut App) -> Vec<Entity> {
        let world = app.world_mut();
        world
            .query_filtered::<Entity, With<InspectorOverlay>>()
            .iter(world)
            .collect()
    }

    fn row_count(app: &mut App, source: Entity) -> usize {
        let world = app.world_mut();
        world
            .query::<&InspectorEntityRow>()
            .iter(world)
            .filter(|row| row.inspected == source)
            .count()
    }

    fn shows(app: &mut App, panel: &str) -> bool {
        let world = app.world_mut();
        match panel {
            ENTITIES => world.run_system_once(entity_tree_visible),
            RESOURCES => world.run_system_once(resource_list_visible),
            DETAILS => world.run_system_once(details_panel_visible),
            _ => unreachable!(),
        }
        .unwrap()
    }

    fn dock_tree(app: &mut App) -> DockTree {
        let dock = single::<With<OverlayDock>>(app);
        app.world().get::<DockTree>(dock).unwrap().clone()
    }

    fn edit_dock(app: &mut App, edit: DockEdit) {
        let dock = single::<With<OverlayDock>>(app);
        app.world_mut().trigger(DockChange {
            dock,
            edit,
            is_final: true,
        });
        app.update();
    }

    fn activate(app: &mut App, panel: &str) {
        let (leaf, tab) = dock_tree(app).find_panel(panel).unwrap();
        edit_dock(app, DockEdit::Activate { leaf, tab });
    }

    fn group(app: &mut App, node: DockNodeId) -> Entity {
        let world = app.world_mut();
        world
            .query::<(Entity, &DockNodeBinding)>()
            .iter(world)
            .find(|(_, binding)| binding.node == node)
            .unwrap()
            .0
    }

    fn see_through(app: &mut App, group: Entity) -> bool {
        let world = app.world();
        let ignores = |entity: Entity| world.get::<Pickable>(entity) == Some(&Pickable::IGNORE);
        let children = world.get::<Children>(group).unwrap();
        ignores(group)
            && world.get::<BackgroundColor>(group).is_none()
            && children.iter().all(|child| {
                if world.get::<TabList>(child).is_some() {
                    world.get::<Node>(child).unwrap().display == Display::None
                } else {
                    ignores(child)
                }
            })
    }

    #[test]
    fn nothing_is_spawned_until_the_key_is_pressed() {
        let mut app = test_app();
        app.update();
        app.update();
        assert!(overlays(&mut app).is_empty());
        assert!(!shows(&mut app, ENTITIES));
        assert!(app
            .world()
            .resource::<UiTheme>()
            .0
            .token_assignments
            .is_empty());
    }

    #[test]
    fn the_key_shows_and_hides_the_overlay() {
        let mut app = test_app();
        press(&mut app);
        let overlay = overlays(&mut app)[0];
        assert!(!app
            .world()
            .resource::<UiTheme>()
            .0
            .token_assignments
            .is_empty());
        assert!(shows(&mut app, ENTITIES));

        press(&mut app);
        assert_eq!(overlays(&mut app), [overlay]);
        assert_eq!(
            app.world().get::<Visibility>(overlay),
            Some(&Visibility::Hidden)
        );
        assert!(!shows(&mut app, ENTITIES));

        press(&mut app);
        assert_eq!(overlays(&mut app), [overlay]);
        assert_eq!(
            app.world().get::<Visibility>(overlay),
            Some(&Visibility::Inherited)
        );
    }

    #[test]
    fn the_dock_opens_with_the_world_views_left_an_empty_center_and_the_details_right() {
        let mut app = test_app();
        press(&mut app);
        let tree = dock_tree(&mut app);
        let root = tree.node(tree.root()).unwrap().as_split().unwrap();
        let groups: Vec<(Vec<&str>, Option<&str>)> = root
            .children()
            .iter()
            .map(|child| {
                let leaf = tree.leaf(child.node).unwrap();
                (
                    leaf.tabs().iter().map(|tab| tab.panel.as_str()).collect(),
                    leaf.active_tab().map(|tab| tab.panel.as_str()),
                )
            })
            .collect();
        let entities = ENTITIES;
        let details = DETAILS;
        assert_eq!(
            groups,
            [
                (vec![entities, RESOURCES], Some(entities)),
                (vec![], None),
                (vec![details], Some(details)),
            ]
        );
        assert!(tree.leaf(root.children()[1].node).unwrap().is_persistent());
        assert_eq!(tree.leaves().count(), 3);
        let sizes: Vec<f32> = root.children().iter().map(|child| child.size).collect();
        let ratios = [sizes[1] / sizes[0], sizes[2] / sizes[0]];
        assert!((ratios[0] - 3.0).abs() < 1e-4 && (ratios[1] - 1.3).abs() < 1e-4);

        let world = app.world_mut();
        let titles: Vec<(String, String)> = world
            .query::<(&DockPanelContent, &DockPanelTitle)>()
            .iter(world)
            .map(|(content, title)| (content.panel.as_str().into(), title.0.clone()))
            .collect();
        assert_eq!(titles.len(), 3);
        for (key, title) in titles {
            let panels = app.world().resource::<InspectorPanels>();
            assert_eq!(panels.get(&key).unwrap().title(), title);
        }
        assert!(shows(&mut app, ENTITIES));
        assert!(!shows(&mut app, RESOURCES));
        assert!(shows(&mut app, DETAILS));
    }

    #[test]
    fn rows_are_current_on_the_frame_the_overlay_opens() {
        let mut app = test_app();
        let subject = app.world_mut().spawn(Name::new("Subject")).id();
        app.update();
        assert_eq!(row_count(&mut app, subject), 0);
        press(&mut app);
        assert_eq!(row_count(&mut app, subject), 1);
    }

    #[test]
    fn the_tree_keeps_syncing_while_virtual_time_is_paused() {
        use bevy_time::{Time, TimeUpdateStrategy, Virtual};

        let mut app = test_app();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(
            core::time::Duration::from_millis(100),
        ));
        press(&mut app);
        app.world_mut().resource_mut::<Time<Virtual>>().pause();
        app.update();
        let late = app.world_mut().spawn(Name::new("Late")).id();
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(row_count(&mut app, late), 1);
    }

    #[test]
    fn hidden_overlay_does_not_sync_and_catches_up_when_shown() {
        let mut app = test_app();
        press(&mut app);
        press(&mut app);
        let subject = app.world_mut().spawn(Name::new("Late")).id();
        app.world_mut().resource_mut::<EntityTreeSync>().set_dirty();
        app.update();
        assert_eq!(row_count(&mut app, subject), 0);
        press(&mut app);
        assert_eq!(row_count(&mut app, subject), 1);
    }

    fn click(app: &mut App, button: Entity) {
        app.world_mut().trigger(Activate { entity: button });
        app.update();
    }

    #[test]
    fn dock_tabs_switch_between_the_entity_tree_and_the_resource_list() {
        let mut app = test_app();
        press(&mut app);
        assert!(shows(&mut app, ENTITIES));
        assert!(!shows(&mut app, RESOURCES));

        activate(&mut app, RESOURCES);
        assert!(!shows(&mut app, ENTITIES));
        assert!(shows(&mut app, RESOURCES));
        let world = app.world_mut();
        assert!(world
            .query::<&InspectorResourceRow>()
            .iter(world)
            .next()
            .is_some());

        activate(&mut app, ENTITIES);
        assert!(shows(&mut app, ENTITIES));
        assert!(!shows(&mut app, RESOURCES));
    }

    #[test]
    fn an_inactive_entities_tab_does_not_sync_and_catches_up_when_shown() {
        let mut app = test_app();
        press(&mut app);
        activate(&mut app, RESOURCES);
        let subject = app.world_mut().spawn(Name::new("Late")).id();
        app.world_mut().resource_mut::<EntityTreeSync>().set_dirty();
        app.update();
        assert_eq!(row_count(&mut app, subject), 0);

        activate(&mut app, ENTITIES);
        assert_eq!(row_count(&mut app, subject), 1);
    }

    #[test]
    fn a_tab_moved_to_another_group_keeps_its_content_working() {
        let mut app = test_app();
        press(&mut app);
        let list = single::<With<InspectorResourceList>>(&mut app);
        let tree = dock_tree(&mut app);
        let (right, _) = tree.find_panel(DETAILS).unwrap();
        let (_, resources) = tree.find_panel(RESOURCES).unwrap();
        edit_dock(
            &mut app,
            DockEdit::MoveTab {
                tab: resources,
                to_leaf: right,
                index: None,
            },
        );
        assert_eq!(single::<With<InspectorResourceList>>(&mut app), list);
        assert!(shows(&mut app, ENTITIES));
        assert!(shows(&mut app, RESOURCES));
        assert!(!shows(&mut app, DETAILS));

        app.insert_resource(Marker);
        sync_resources(&mut app);
        let row = resource_row(&mut app).unwrap();
        select_row(&mut app, list, row);
        assert_eq!(
            app.world().get::<SelectedTreeItem>(list).unwrap().0,
            Some(row)
        );
    }

    fn move_tab(app: &mut App, panel: &str, to_leaf: DockNodeId) {
        let (_, tab) = dock_tree(app).find_panel(panel).unwrap();
        edit_dock(
            app,
            DockEdit::MoveTab {
                tab,
                to_leaf,
                index: None,
            },
        );
    }

    fn move_to_edge(app: &mut App, panel: &str, to_node: DockNodeId, edge: DockEdge) {
        let (_, tab) = dock_tree(app).find_panel(panel).unwrap();
        edit_dock(app, DockEdit::MoveToEdge { tab, to_node, edge });
    }

    #[test]
    fn the_center_group_stays_and_shows_the_app_while_it_has_no_tabs() {
        let mut app = test_app();
        press(&mut app);
        let tree = dock_tree(&mut app);
        let center = tree
            .leaves()
            .find(|(_, leaf)| leaf.tabs().is_empty())
            .unwrap()
            .0;
        let (left, _) = tree.find_panel(ENTITIES).unwrap();
        let center_group = group(&mut app, center);
        let left_group = group(&mut app, left);
        let split = group(&mut app, tree.root());
        let pane_background = app
            .world()
            .get::<ThemeBackgroundColor>(left_group)
            .unwrap()
            .0
            .clone();
        assert_eq!(app.world().get::<Pickable>(split), Some(&Pickable::IGNORE));
        assert!(see_through(&mut app, center_group));
        assert!(!see_through(&mut app, left_group));

        move_tab(&mut app, DETAILS, center);
        assert!(!see_through(&mut app, center_group));
        assert_eq!(
            app.world()
                .get::<ThemeBackgroundColor>(center_group)
                .map(|background| &background.0),
            Some(&pane_background)
        );
        assert!(shows(&mut app, DETAILS));

        move_to_edge(&mut app, DETAILS, center, DockEdge::Bottom);
        let tree = dock_tree(&mut app);
        assert!(tree.leaf(center).is_some_and(|leaf| leaf.tabs().is_empty()));
        let column = tree.parent_of(center).unwrap();
        assert_ne!(column, tree.root());
        let column = group(&mut app, column);
        assert_eq!(app.world().get::<Pickable>(column), Some(&Pickable::IGNORE));
        assert_eq!(group(&mut app, center), center_group);
        assert!(see_through(&mut app, center_group));
        assert!(shows(&mut app, DETAILS));

        for panel in [ENTITIES, RESOURCES, DETAILS] {
            move_tab(&mut app, panel, center);
        }
        assert_eq!(dock_tree(&mut app).root(), center);
        assert_eq!(group(&mut app, center), center_group);
        let dock = single::<With<OverlayDock>>(&mut app);
        assert_eq!(
            app.world()
                .get::<ChildOf>(center_group)
                .map(ChildOf::parent),
            Some(dock)
        );
        assert!(!see_through(&mut app, center_group));
        assert!(shows(&mut app, DETAILS));

        move_to_edge(&mut app, DETAILS, center, DockEdge::Right);
        move_to_edge(&mut app, ENTITIES, center, DockEdge::Left);
        let (left, _) = dock_tree(&mut app).find_panel(ENTITIES).unwrap();
        move_tab(&mut app, RESOURCES, left);
        let tree = dock_tree(&mut app);
        assert_ne!(tree.root(), center);
        assert!(tree.leaf(center).is_some_and(|leaf| leaf.tabs().is_empty()));
        assert_eq!(group(&mut app, center), center_group);
        assert!(see_through(&mut app, center_group));
        assert!(!shows(&mut app, ENTITIES));
        assert!(shows(&mut app, RESOURCES));
        assert!(shows(&mut app, DETAILS));
    }

    #[test]
    fn inspector_keys_in_another_dock_are_left_alone() {
        let mut app = test_app();
        let mut tree = DockTree::new();
        let root = tree.root();
        tree.add_tab(root, ENTITIES).unwrap();
        app.world_mut().spawn((tree, Node::default()));
        press(&mut app);
        let world = app.world_mut();
        let contents: Vec<Entity> = world
            .query::<(Entity, &DockPanelContent)>()
            .iter(world)
            .filter(|(_, content)| world.get::<OverlayDock>(content.dock).is_none())
            .map(|(entity, _)| entity)
            .collect();
        assert_eq!(contents.len(), 1);
        assert!(world.get::<DockPanelTitle>(contents[0]).is_none());
        assert!(world.get::<Children>(contents[0]).is_none());
        single::<With<InspectorTreeView>>(&mut app);
    }

    #[test]
    fn selecting_a_resource_clears_the_entity_tree_highlight() {
        let mut app = test_app();
        let subject = app.world_mut().spawn(Name::new("Subject")).id();
        app.insert_resource(Marker);
        press(&mut app);
        app.world_mut().resource_mut::<InspectorSelection>().0 =
            Some(InspectableEntity::new(subject, InspectorSource::Local));
        app.update();
        let tree = single::<With<InspectorTreeView>>(&mut app);
        assert!(app
            .world()
            .get::<SelectedTreeItem>(tree)
            .unwrap()
            .0
            .is_some());

        activate(&mut app, RESOURCES);
        let list = single::<With<InspectorResourceList>>(&mut app);
        let row = resource_row(&mut app).unwrap();
        select_row(&mut app, list, row);
        assert_eq!(app.world().get::<SelectedTreeItem>(tree).unwrap().0, None);
        assert_eq!(
            app.world().get::<SelectedTreeItem>(list).unwrap().0,
            Some(row)
        );
    }

    #[derive(Resource)]
    struct Marker;

    fn single<F: bevy_ecs::query::QueryFilter>(app: &mut App) -> Entity {
        let world = app.world_mut();
        world.query_filtered::<Entity, F>().single(world).unwrap()
    }

    fn resource_row(app: &mut App) -> Option<Entity> {
        let world = app.world_mut();
        let id = world.component_id::<Marker>()?;
        let inspected = world.resource_entities().get(id)?;
        world
            .query::<(Entity, &InspectorResourceRow)>()
            .iter(world)
            .find_map(|(row, shown)| (shown.inspected == inspected).then_some(row))
    }

    fn sync_resources(app: &mut App) {
        app.world_mut()
            .resource_mut::<ResourceListSync>()
            .set_dirty();
        app.update();
    }

    fn select_row(app: &mut App, list: Entity, row: Entity) {
        app.world_mut().trigger(ValueChange {
            source: list,
            value: Some(row),
            is_final: true,
        });
        app.update();
    }

    #[test]
    fn a_selected_header_stays_highlighted_until_a_resource_is_selected() {
        let mut app = test_app();
        app.insert_resource(Marker);
        press(&mut app);
        let tree = single::<With<InspectorTreeView>>(&mut app);
        let header = single::<With<InspectorHeaderRow>>(&mut app);
        select_row(&mut app, tree, header);
        assert_eq!(app.world().resource::<InspectorSelection>().0, None);
        assert_eq!(
            app.world().get::<SelectedTreeItem>(tree).unwrap().0,
            Some(header)
        );
        app.world_mut().resource_mut::<EntityTreeSync>().set_dirty();
        app.update();
        assert_eq!(
            app.world().get::<SelectedTreeItem>(tree).unwrap().0,
            Some(header)
        );

        activate(&mut app, RESOURCES);
        let list = single::<With<InspectorResourceList>>(&mut app);
        let row = resource_row(&mut app).unwrap();
        select_row(&mut app, list, row);
        assert_eq!(app.world().get::<SelectedTreeItem>(tree).unwrap().0, None);
    }

    #[test]
    fn a_reinserted_resource_keeps_its_highlight() {
        let mut app = test_app();
        app.insert_resource(Marker);
        press(&mut app);
        activate(&mut app, RESOURCES);
        let list = single::<With<InspectorResourceList>>(&mut app);
        let row = resource_row(&mut app).unwrap();
        select_row(&mut app, list, row);

        app.world_mut().remove_resource::<Marker>();
        sync_resources(&mut app);
        assert!(resource_row(&mut app).is_none());

        app.insert_resource(Marker);
        sync_resources(&mut app);
        let respawned = resource_row(&mut app).unwrap();
        assert_ne!(respawned, row);
        assert_eq!(
            app.world().get::<SelectedTreeItem>(list).unwrap().0,
            Some(respawned)
        );
    }

    #[test]
    fn a_hidden_resource_tab_does_not_sync_and_catches_up_when_shown() {
        let mut app = test_app();
        press(&mut app);
        activate(&mut app, RESOURCES);
        activate(&mut app, ENTITIES);
        app.insert_resource(Marker);
        sync_resources(&mut app);
        assert!(resource_row(&mut app).is_none());

        activate(&mut app, RESOURCES);
        assert!(resource_row(&mut app).is_some());
    }

    #[test]
    fn keeps_the_apps_theme() {
        let mut app = test_app();
        let mut theme = create_dark_theme();
        theme.semantic_base.clear();
        app.insert_resource(UiTheme(theme));
        press(&mut app);
        assert!(app.world().resource::<UiTheme>().0.semantic_base.is_empty());
    }

    #[test]
    fn plugin_can_be_added_more_than_once() {
        let mut app = test_app();
        app.add_plugins(InspectorPlugin);
        app.update();
    }

    #[test]
    fn a_hidden_ancestor_hides_a_panel() {
        let mut world = World::new();
        let root = world.spawn(Visibility::Hidden).id();
        let panel = world.spawn((InspectorTreeView, ChildOf(root))).id();
        assert!(!world.run_system_once(entity_tree_visible).unwrap());

        world.entity_mut(root).insert(Visibility::Inherited);
        assert!(world.run_system_once(entity_tree_visible).unwrap());

        world.entity_mut(panel).insert(Visibility::Hidden);
        assert!(!world.run_system_once(entity_tree_visible).unwrap());
    }

    fn mode_button(app: &mut App, mode: InspectorMode) -> Entity {
        let world = app.world_mut();
        world
            .query::<(Entity, &ModeToggle)>()
            .iter(world)
            .find(|(_, toggle)| toggle.0 == mode)
            .unwrap()
            .0
    }

    #[test]
    fn the_toolbar_switches_and_shows_the_mode() {
        let mut app = test_app();
        press(&mut app);
        let edit = mode_button(&mut app, InspectorMode::Edit);
        let preview = mode_button(&mut app, InspectorMode::Preview);
        assert_eq!(
            app.world().get::<ButtonVariant>(edit),
            Some(&ButtonVariant::Primary)
        );
        assert_eq!(
            app.world().get::<ButtonVariant>(preview),
            Some(&ButtonVariant::Normal)
        );

        click(&mut app, preview);
        assert_eq!(
            *app.world().resource::<InspectorMode>(),
            InspectorMode::Preview
        );
        assert_eq!(
            app.world().get::<ButtonVariant>(preview),
            Some(&ButtonVariant::Primary)
        );

        *app.world_mut().resource_mut::<InspectorMode>() = InspectorMode::Edit;
        app.update();
        assert_eq!(
            app.world().get::<ButtonVariant>(edit),
            Some(&ButtonVariant::Primary)
        );
        assert_eq!(
            app.world().get::<ButtonVariant>(preview),
            Some(&ButtonVariant::Normal)
        );
    }

    #[derive(Component)]
    struct Extra;

    fn detail_sections(app: &mut App) -> usize {
        let world = app.world_mut();
        world
            .query::<&crate::details_panel::InspectorDetailsComponent>()
            .iter(world)
            .count()
    }

    #[test]
    fn the_tree_and_details_keep_syncing_while_time_is_paused() {
        use crate::time_controls::TimeControl;
        use bevy_time::{Time, TimeUpdateStrategy, Virtual};

        let mut app = test_app();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(
            core::time::Duration::from_millis(100),
        ));
        let subject = app.world_mut().spawn(Name::new("Subject")).id();
        press(&mut app);
        let world = app.world_mut();
        let pause = world
            .query::<(Entity, &TimeControl)>()
            .iter(world)
            .find(|(_, control)| **control == TimeControl::Pause)
            .unwrap()
            .0;
        click(&mut app, pause);
        assert!(app.world().resource::<Time<Virtual>>().is_paused());
        app.world_mut().resource_mut::<InspectorSelection>().0 =
            Some(InspectableEntity::new(subject, InspectorSource::Local));
        app.update();
        let sections = detail_sections(&mut app);

        let late = app.world_mut().spawn(Name::new("Late")).id();
        app.world_mut().entity_mut(subject).insert(Extra);
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(row_count(&mut app, late), 1);
        assert_eq!(detail_sections(&mut app), sections + 1);
    }

    #[test]
    fn picking_from_the_resources_tab_selects_and_shows_the_entity_tree() {
        use bevy_picking::{
            backend::{HitData, PointerHits},
            pointer::{Location, PointerAction, PointerButton, PointerId, PointerInput},
        };

        let mut app = test_app();
        press(&mut app);
        activate(&mut app, RESOURCES);
        assert!(!shows(&mut app, ENTITIES));
        let root = app.world_mut().spawn(Name::new("Root")).id();
        let subject = app
            .world_mut()
            .spawn((Name::new("Subject"), ChildOf(root)))
            .id();
        let camera = app.world_mut().spawn_empty().id();
        let timestamp = app.world().resource::<Time<Real>>().elapsed();
        for action in [
            PointerAction::Press(PointerButton::Primary),
            PointerAction::Release(PointerButton::Primary),
        ] {
            app.world_mut().write_message(PointerHits::new(
                PointerId::Mouse,
                alloc::vec![(subject, HitData::new(camera, 1.0, None, None))],
                0.0,
            ));
            app.world_mut().write_message(PointerInput::new(
                PointerId::Mouse,
                Location {
                    target: bevy_camera::NormalizedRenderTarget::None {
                        width: 1,
                        height: 1,
                    },
                    position: Vec2::ZERO,
                },
                action,
                timestamp,
            ));
            app.update();
        }
        assert_eq!(
            app.world().resource::<InspectorSelection>().0,
            Some(InspectableEntity::new(subject, InspectorSource::Local))
        );
        assert!(shows(&mut app, ENTITIES));
        assert!(!shows(&mut app, RESOURCES));
        app.update();
        let tree = single::<With<InspectorTreeView>>(&mut app);
        let row = app
            .world()
            .resource::<crate::entity_tree::TreeRowIndex>()
            .row(subject, InspectorSource::Local);
        assert!(row.is_some());
        assert_eq!(app.world().get::<SelectedTreeItem>(tree).unwrap().0, row);
    }

    #[derive(Component, Default, Clone)]
    struct AppPanel;

    fn app_panel() -> impl Scene {
        bsn! { AppPanel }
    }

    #[derive(Component, Default, Clone)]
    struct OtherPanel;

    fn register(app: &mut App, key: &str, title: &str, placement: InspectorPanelPlacement) {
        app.register_inspector_panel(key, InspectorPanel::new(title, placement, app_panel));
    }

    fn group_tabs(app: &mut App, panel: &str) -> (Vec<String>, Option<String>) {
        let tree = dock_tree(app);
        let (leaf, _) = tree.find_panel(panel).unwrap();
        let leaf = tree.leaf(leaf).unwrap();
        (
            leaf.tabs()
                .iter()
                .map(|tab| tab.panel.as_str().into())
                .collect(),
            leaf.active_tab().map(|tab| tab.panel.as_str().into()),
        )
    }

    fn panel_content(app: &mut App, panel: &str) -> Entity {
        let world = app.world_mut();
        world
            .query::<(Entity, &DockPanelContent)>()
            .iter(world)
            .find(|(_, content)| content.panel.as_str() == panel)
            .unwrap()
            .0
    }

    fn title(app: &mut App, panel: &str) -> String {
        let content = panel_content(app, panel);
        app.world()
            .get::<DockPanelTitle>(content)
            .unwrap()
            .0
            .clone()
    }

    fn center(tree: &DockTree) -> DockNodeId {
        tree.leaves()
            .find(|(_, leaf)| leaf.is_persistent())
            .unwrap()
            .0
    }

    #[test]
    fn a_registered_panel_is_a_tab_in_its_group_with_its_title_and_content() {
        let mut app = test_app();
        register(
            &mut app,
            "app.stats",
            "Stats",
            InspectorPanelPlacement::edge(DockEdge::Right),
        );
        press(&mut app);
        let (tabs, active) = group_tabs(&mut app, DETAILS);
        assert_eq!(tabs, [DETAILS, "app.stats"]);
        assert_eq!(active.as_deref(), Some(DETAILS));
        assert_eq!(title(&mut app, "app.stats"), "Stats");

        let content = panel_content(&mut app, "app.stats");
        let body = single::<With<AppPanel>>(&mut app);
        assert_eq!(
            app.world().get::<ChildOf>(body).map(ChildOf::parent),
            Some(content)
        );
        assert_eq!(app.world().get::<Node>(body).unwrap().flex_grow, 1.0);
        let overlay = overlays(&mut app)[0];
        let under_overlay = app
            .world_mut()
            .run_system_once(move |parents: Query<&ChildOf>| {
                parents.iter_ancestors(body).any(|entity| entity == overlay)
            })
            .unwrap();
        assert!(under_overlay);
    }

    fn assert_sides_and_middle(tree: &DockTree, left: &str, right: &str, middle: &[Option<&str>]) {
        let center = center(tree);
        let group = |key: Option<&str>| key.map_or(center, |key| tree.find_panel(key).unwrap().0);
        let column = tree.parent_of(center).unwrap();
        let root = tree.node(tree.root()).unwrap().as_split().unwrap();
        assert_eq!(root.orientation(), DockEdge::Left.orientation());
        let nodes: Vec<DockNodeId> = root.children().iter().map(|child| child.node).collect();
        assert_eq!(nodes, [group(Some(left)), column, group(Some(right))]);
        let column = tree.node(column).unwrap().as_split().unwrap();
        assert_eq!(column.orientation(), DockEdge::Bottom.orientation());
        let nodes: Vec<DockNodeId> = column.children().iter().map(|child| child.node).collect();
        let wanted: Vec<DockNodeId> = middle.iter().map(|key| group(*key)).collect();
        assert_eq!(nodes, wanted);
    }

    fn middle_sizes(tree: &DockTree) -> Vec<f32> {
        let column = tree.node(tree.parent_of(center(tree)).unwrap()).unwrap();
        let children = column.as_split().unwrap().children();
        children.iter().map(|child| child.size).collect()
    }

    #[test]
    fn panels_at_the_bottom_edge_share_one_group_below_the_app_between_the_sides() {
        let mut app = test_app();
        for (key, title) in [("app.log", "Log"), ("app.console", "Console")] {
            register(
                &mut app,
                key,
                title,
                InspectorPanelPlacement::edge(DockEdge::Bottom),
            );
        }
        press(&mut app);
        let (tabs, active) = group_tabs(&mut app, "app.log");
        assert_eq!(tabs, ["app.log", "app.console"]);
        assert_eq!(active.as_deref(), Some("app.log"));

        let tree = dock_tree(&mut app);
        assert_sides_and_middle(&tree, ENTITIES, DETAILS, &[None, Some("app.log")]);
        let sizes = middle_sizes(&tree);
        assert!((sizes[0] / sizes[1] - 3.0).abs() < 1e-4);
        assert_eq!(tree.leaves().count(), 4);
        assert_eq!(title(&mut app, "app.console"), "Console");
    }

    #[test]
    fn a_panel_within_another_is_the_last_tab_of_its_group_and_not_active() {
        let mut app = test_app();
        register(
            &mut app,
            "app.stats",
            "Stats",
            InspectorPanelPlacement::within(DETAILS),
        );
        register(
            &mut app,
            "app.systems",
            "Systems",
            InspectorPanelPlacement::within(ENTITIES),
        );
        press(&mut app);
        let (tabs, active) = group_tabs(&mut app, DETAILS);
        assert_eq!(tabs, [DETAILS, "app.stats"]);
        assert_eq!(active.as_deref(), Some(DETAILS));
        let (tabs, active) = group_tabs(&mut app, ENTITIES);
        assert_eq!(tabs, [ENTITIES, RESOURCES, "app.systems"]);
        assert_eq!(active.as_deref(), Some(ENTITIES));
        assert_eq!(dock_tree(&mut app).leaves().count(), 3);
    }

    fn center_share(tree: &DockTree) -> f32 {
        let center = center(tree);
        let split = tree.node(tree.parent_of(center).unwrap()).unwrap();
        let children = split.as_split().unwrap().children();
        let total: f32 = children.iter().map(|child| child.size).sum();
        children
            .iter()
            .find(|child| child.node == center)
            .unwrap()
            .size
            / total
    }

    #[test]
    fn a_panel_beside_another_splits_its_group_and_leaves_the_app_its_share() {
        let mut app = test_app();
        press(&mut app);
        let default_share = center_share(&dock_tree(&mut app));

        let mut app = test_app();
        register(
            &mut app,
            "app.log",
            "Log",
            InspectorPanelPlacement::beside(DETAILS, DockEdge::Bottom),
        );
        register(
            &mut app,
            "app.outline",
            "Outline",
            InspectorPanelPlacement::beside(ENTITIES, DockEdge::Left),
        );
        press(&mut app);
        let tree = dock_tree(&mut app);
        assert!((center_share(&tree) - default_share).abs() < 1e-4);

        let (details, _) = tree.find_panel(DETAILS).unwrap();
        let (log, _) = tree.find_panel("app.log").unwrap();
        let column = tree.parent_of(details).unwrap();
        assert_eq!(tree.parent_of(log), Some(column));
        assert_eq!(tree.parent_of(column), Some(tree.root()));
        let column = tree.node(column).unwrap().as_split().unwrap();
        assert_eq!(column.orientation(), DockEdge::Bottom.orientation());
        let nodes: Vec<DockNodeId> = column.children().iter().map(|child| child.node).collect();
        assert_eq!(nodes, [details, log]);

        let (entities, _) = tree.find_panel(ENTITIES).unwrap();
        let (outline, _) = tree.find_panel("app.outline").unwrap();
        let root = tree.node(tree.root()).unwrap().as_split().unwrap();
        let nodes: Vec<DockNodeId> = root.children().iter().map(|child| child.node).collect();
        assert_eq!(nodes[..3], [outline, entities, center(&tree)]);
        assert_eq!(
            group_tabs(&mut app, "app.log").1.as_deref(),
            Some("app.log")
        );
    }

    #[test]
    fn a_panel_placed_relative_to_a_key_not_in_the_dock_goes_to_the_dock_edge() {
        let mut app = test_app();
        register(
            &mut app,
            "app.stats",
            "Stats",
            InspectorPanelPlacement::beside("app.missing", DockEdge::Right),
        );
        register(
            &mut app,
            "app.log",
            "Log",
            InspectorPanelPlacement::within("app.missing"),
        );
        register(
            &mut app,
            "app.console",
            "Console",
            InspectorPanelPlacement::edge(DockEdge::Bottom),
        );
        press(&mut app);
        let (tabs, _) = group_tabs(&mut app, DETAILS);
        assert_eq!(tabs, [DETAILS, "app.stats"]);
        let (tabs, active) = group_tabs(&mut app, "app.log");
        assert_eq!(tabs, ["app.log", "app.console"]);
        assert_eq!(active.as_deref(), Some("app.log"));
        let tree = dock_tree(&mut app);
        assert!(bottom_strip(&tree, "app.log"));
    }

    fn bottom_strip(tree: &DockTree, panel: &str) -> bool {
        let (group, _) = tree.find_panel(panel).unwrap();
        let column = tree.parent_of(center(tree)).unwrap();
        let split = tree.node(column).unwrap().as_split().unwrap();
        tree.parent_of(group) == Some(column)
            && split.orientation() == DockEdge::Bottom.orientation()
            && split.children().last().map(|child| child.node) == Some(group)
            && tree.parent_of(column) == Some(tree.root())
    }

    #[test]
    fn panels_registered_before_the_dock_is_built_can_refer_to_later_ones() {
        let mut app = test_app();
        register(
            &mut app,
            "app.stats",
            "Stats",
            InspectorPanelPlacement::within("app.trace"),
        );
        register(
            &mut app,
            "app.trace",
            "Trace",
            InspectorPanelPlacement::beside("app.log", DockEdge::Right),
        );
        register(
            &mut app,
            "app.log",
            "Log",
            InspectorPanelPlacement::edge(DockEdge::Bottom),
        );
        press(&mut app);
        let (tabs, active) = group_tabs(&mut app, "app.trace");
        assert_eq!(tabs, ["app.trace", "app.stats"]);
        assert_eq!(active.as_deref(), Some("app.trace"));
        let tree = dock_tree(&mut app);
        let (log, _) = tree.find_panel("app.log").unwrap();
        let (trace, _) = tree.find_panel("app.trace").unwrap();
        let strip = tree.parent_of(log).unwrap();
        assert_eq!(tree.parent_of(trace), Some(strip));
        assert_eq!(tree.parent_of(strip), tree.parent_of(center(&tree)));
    }

    #[test]
    fn a_panel_placed_relative_to_itself_goes_to_the_dock_edge() {
        let mut app = test_app();
        register(
            &mut app,
            "app.loop",
            "Loop",
            InspectorPanelPlacement::within("app.loop"),
        );
        press(&mut app);
        assert_eq!(group_tabs(&mut app, "app.loop").0, ["app.loop"]);
        assert!(bottom_strip(&dock_tree(&mut app), "app.loop"));
    }

    #[test]
    fn in_a_cycle_the_first_panel_registered_falls_back_and_the_others_follow_it() {
        let mut app = test_app();
        register(
            &mut app,
            "app.a",
            "A",
            InspectorPanelPlacement::within("app.b"),
        );
        register(
            &mut app,
            "app.b",
            "B",
            InspectorPanelPlacement::within("app.a"),
        );
        press(&mut app);
        let (tabs, active) = group_tabs(&mut app, "app.a");
        assert_eq!(tabs, ["app.a", "app.b"]);
        assert_eq!(active.as_deref(), Some("app.a"));
        assert!(bottom_strip(&dock_tree(&mut app), "app.a"));
    }

    #[test]
    fn a_panel_at_the_top_edge_gets_a_group_above_the_app_between_the_sides() {
        let mut app = test_app();
        register(
            &mut app,
            "app.toolbar",
            "Toolbar",
            InspectorPanelPlacement::edge(DockEdge::Top),
        );
        press(&mut app);
        let tree = dock_tree(&mut app);
        assert_sides_and_middle(&tree, ENTITIES, DETAILS, &[Some("app.toolbar"), None]);
        let sizes = middle_sizes(&tree);
        assert!((sizes[1] / sizes[0] - 3.0).abs() < 1e-4);
    }

    #[test]
    fn a_panel_whose_reference_is_registered_in_a_later_frame_stays_at_the_dock_edge() {
        let mut app = test_app();
        press(&mut app);
        register(
            &mut app,
            "app.stats",
            "Stats",
            InspectorPanelPlacement::within("app.log"),
        );
        app.update();
        register(
            &mut app,
            "app.log",
            "Log",
            InspectorPanelPlacement::edge(DockEdge::Left),
        );
        app.update();
        assert_eq!(group_tabs(&mut app, "app.stats").0, ["app.stats"]);
        assert!(bottom_strip(&dock_tree(&mut app), "app.stats"));
        let (tabs, _) = group_tabs(&mut app, ENTITIES);
        assert_eq!(tabs, [ENTITIES, RESOURCES, "app.log"]);
    }

    #[test]
    fn a_panel_that_fell_back_to_an_edge_keeps_that_edge_group_after_its_reference_appears() {
        let mut app = test_app();
        register(
            &mut app,
            "app.stats",
            "Stats",
            InspectorPanelPlacement::within("app.log"),
        );
        press(&mut app);
        register(
            &mut app,
            "app.log",
            "Log",
            InspectorPanelPlacement::edge(DockEdge::Right),
        );
        app.update();
        register(
            &mut app,
            "app.console",
            "Console",
            InspectorPanelPlacement::edge(DockEdge::Bottom),
        );
        app.update();
        assert_eq!(group_tabs(&mut app, DETAILS).0, [DETAILS, "app.log"]);
        assert_eq!(
            group_tabs(&mut app, "app.stats").0,
            ["app.stats", "app.console"]
        );
        assert_eq!(dock_tree(&mut app).leaves().count(), 4);
    }

    #[test]
    fn a_panel_beside_the_app_splits_the_app_view_with_the_share_of_an_edge_group() {
        let mut app = test_app();
        register(
            &mut app,
            "app.log",
            "Log",
            InspectorPanelPlacement::beside(InspectorPanels::APP, DockEdge::Bottom),
        );
        press(&mut app);
        let tree = dock_tree(&mut app);
        let center = center(&tree);
        let (log, _) = tree.find_panel("app.log").unwrap();
        let column = tree.parent_of(center).unwrap();
        assert_eq!(tree.parent_of(column), Some(tree.root()));
        let column = tree.node(column).unwrap().as_split().unwrap();
        assert_eq!(column.orientation(), DockEdge::Bottom.orientation());
        let nodes: Vec<DockNodeId> = column.children().iter().map(|child| child.node).collect();
        assert_eq!(nodes, [center, log]);
        let ratio = column.children()[0].size / column.children()[1].size;
        assert!((ratio - 3.0).abs() < 1e-4);
        let root = tree.node(tree.root()).unwrap().as_split().unwrap();
        assert_eq!(root.children().len(), 3);
        assert!(tree.leaf(center).unwrap().tabs().is_empty());
    }

    #[test]
    fn a_bottom_panel_registered_before_the_side_panels_stays_between_them() {
        let mut app = test_app_with(|app| {
            register(
                app,
                "app.log",
                "Log",
                InspectorPanelPlacement::edge(DockEdge::Bottom),
            );
        });
        press(&mut app);
        let tree = dock_tree(&mut app);
        assert_sides_and_middle(&tree, ENTITIES, DETAILS, &[None, Some("app.log")]);
        let sizes = middle_sizes(&tree);
        assert!((sizes[0] / sizes[1] - 3.0).abs() < 1e-4);
    }

    #[test]
    fn a_right_group_added_while_a_bottom_group_exists_spans_the_full_height() {
        let mut app = test_app();
        register(
            &mut app,
            "app.log",
            "Log",
            InspectorPanelPlacement::edge(DockEdge::Bottom),
        );
        press(&mut app);
        let dock = single::<With<OverlayDock>>(&mut app);
        let mut tree = app.world_mut().get_mut::<DockTree>(dock).unwrap();
        let (_, details) = tree.find_panel(DETAILS).unwrap();
        tree.remove_tab(details).unwrap();
        register(
            &mut app,
            "app.side",
            "Side",
            InspectorPanelPlacement::edge(DockEdge::Right),
        );
        app.update();
        assert_eq!(group_tabs(&mut app, DETAILS).0, [DETAILS, "app.side"]);
        assert_sides_and_middle(
            &dock_tree(&mut app),
            ENTITIES,
            DETAILS,
            &[None, Some("app.log")],
        );
    }

    #[test]
    fn with_no_side_groups_a_bottom_group_spans_the_dock_until_a_side_group_wraps_it() {
        let mut panels = InspectorPanels {
            panels: Vec::new(),
            next_revision: 0,
        };
        panels.register(
            "app.log",
            InspectorPanel::new(
                "Log",
                InspectorPanelPlacement::edge(DockEdge::Bottom),
                app_panel,
            ),
        );
        let (mut tree, mut edge_panels) = overlay_dock_tree(&panels).unwrap();
        let center = center(&tree);
        let (log, _) = tree.find_panel("app.log").unwrap();
        let root = tree.node(tree.root()).unwrap().as_split().unwrap();
        assert_eq!(root.orientation(), DockEdge::Bottom.orientation());
        let nodes: Vec<DockNodeId> = root.children().iter().map(|child| child.node).collect();
        assert_eq!(nodes, [center, log]);

        panels.register(
            "app.side",
            InspectorPanel::new(
                "Side",
                InspectorPanelPlacement::edge(DockEdge::Left),
                app_panel,
            ),
        );
        add_missing_panels(&mut tree, &mut edge_panels, &panels, center).unwrap();
        let (side, _) = tree.find_panel("app.side").unwrap();
        let column = tree.parent_of(center).unwrap();
        assert_eq!(tree.parent_of(log), Some(column));
        let root = tree.node(tree.root()).unwrap().as_split().unwrap();
        assert_eq!(root.orientation(), DockEdge::Left.orientation());
        let nodes: Vec<DockNodeId> = root.children().iter().map(|child| child.node).collect();
        assert_eq!(nodes, [side, column]);
    }

    #[test]
    fn a_panel_beside_the_app_sits_between_the_app_and_the_bottom_group() {
        let mut app = test_app();
        register(
            &mut app,
            "app.log",
            "Log",
            InspectorPanelPlacement::edge(DockEdge::Bottom),
        );
        register(
            &mut app,
            "app.spin",
            "Spin",
            InspectorPanelPlacement::beside(InspectorPanels::APP, DockEdge::Bottom),
        );
        press(&mut app);
        let tree = dock_tree(&mut app);
        assert_sides_and_middle(
            &tree,
            ENTITIES,
            DETAILS,
            &[None, Some("app.spin"), Some("app.log")],
        );
        let sizes = middle_sizes(&tree);
        assert!((sizes[0] / sizes[1] - 3.0).abs() < 1e-4);
        assert!((sizes[0] / sizes[2] - 3.0).abs() < 1e-4);
    }

    #[test]
    fn a_panel_within_the_app_goes_to_the_bottom_edge() {
        let mut app = test_app();
        register(
            &mut app,
            "app.log",
            "Log",
            InspectorPanelPlacement::within(InspectorPanels::APP),
        );
        press(&mut app);
        let tree = dock_tree(&mut app);
        assert!(tree.leaf(center(&tree)).unwrap().tabs().is_empty());
        assert!(bottom_strip(&tree, "app.log"));
    }

    #[test]
    fn the_app_key_cannot_be_registered() {
        let mut app = test_app();
        register(
            &mut app,
            InspectorPanels::APP,
            "App",
            InspectorPanelPlacement::edge(DockEdge::Left),
        );
        assert!(app
            .world()
            .resource::<InspectorPanels>()
            .get(InspectorPanels::APP)
            .is_none());
        press(&mut app);
        let tree = dock_tree(&mut app);
        assert!(tree.find_panel(InspectorPanels::APP).is_none());
        assert!(tree.leaf(center(&tree)).unwrap().tabs().is_empty());
    }

    #[test]
    fn a_key_with_no_registration_gets_an_empty_panel_titled_with_the_key() {
        let mut app = test_app();
        press(&mut app);
        let dock = single::<With<OverlayDock>>(&mut app);
        let mut tree = app.world_mut().get_mut::<DockTree>(dock).unwrap();
        let center = center(&tree);
        tree.add_tab(center, "other.build.panel").unwrap();
        app.update();
        assert_eq!(title(&mut app, "other.build.panel"), "other.build.panel");
        let content = panel_content(&mut app, "other.build.panel");
        assert!(app.world().get::<Children>(content).is_none());
    }

    #[test]
    fn panels_registered_before_and_after_the_plugin_follow_the_inspectors_own() {
        let mut app = test_app_with(|app| {
            register(
                app,
                "app.early",
                "Early",
                InspectorPanelPlacement::edge(DockEdge::Left),
            );
        });
        register(
            &mut app,
            "app.late",
            "Late",
            InspectorPanelPlacement::edge(DockEdge::Left),
        );
        press(&mut app);
        let (tabs, active) = group_tabs(&mut app, ENTITIES);
        assert_eq!(tabs, [ENTITIES, RESOURCES, "app.early", "app.late"]);
        assert_eq!(active.as_deref(), Some(ENTITIES));
        assert_eq!(title(&mut app, "app.early"), "Early");
        assert_eq!(title(&mut app, "app.late"), "Late");
    }

    #[test]
    fn panels_registered_while_the_overlay_is_open_are_placed_together() {
        let mut app = test_app();
        press(&mut app);
        register(
            &mut app,
            "app.stats",
            "Stats",
            InspectorPanelPlacement::edge(DockEdge::Right),
        );
        register(
            &mut app,
            "app.trace",
            "Trace",
            InspectorPanelPlacement::beside("app.log", DockEdge::Right),
        );
        register(
            &mut app,
            "app.log",
            "Log",
            InspectorPanelPlacement::edge(DockEdge::Bottom),
        );
        app.update();
        let (tabs, active) = group_tabs(&mut app, DETAILS);
        assert_eq!(tabs, [DETAILS, "app.stats"]);
        assert_eq!(active.as_deref(), Some(DETAILS));
        assert!(shows(&mut app, DETAILS));
        assert_eq!(title(&mut app, "app.stats"), "Stats");

        let tree = dock_tree(&mut app);
        let (log, _) = tree.find_panel("app.log").unwrap();
        let (trace, _) = tree.find_panel("app.trace").unwrap();
        let strip = tree.parent_of(log).unwrap();
        assert_eq!(tree.parent_of(trace), Some(strip));
        assert_eq!(tree.parent_of(strip), tree.parent_of(center(&tree)));
        assert_eq!(title(&mut app, "app.trace"), "Trace");
    }

    #[test]
    fn a_key_registered_after_its_tab_was_built_gets_its_title_and_content() {
        let mut app = test_app();
        press(&mut app);
        let dock = single::<With<OverlayDock>>(&mut app);
        let mut tree = app.world_mut().get_mut::<DockTree>(dock).unwrap();
        let center = center(&tree);
        tree.add_tab(center, "app.stats").unwrap();
        app.update();
        assert_eq!(title(&mut app, "app.stats"), "app.stats");

        register(
            &mut app,
            "app.stats",
            "Stats",
            InspectorPanelPlacement::edge(DockEdge::Right),
        );
        app.update();
        assert_eq!(title(&mut app, "app.stats"), "Stats");
        let content = panel_content(&mut app, "app.stats");
        let body = single::<With<AppPanel>>(&mut app);
        assert_eq!(
            app.world().get::<ChildOf>(body).map(ChildOf::parent),
            Some(content)
        );
        let (tabs, _) = group_tabs(&mut app, "app.stats");
        assert_eq!(tabs, ["app.stats"]);
    }

    #[test]
    fn registering_a_key_again_rebuilds_only_its_open_tab() {
        let mut app = test_app();
        register(
            &mut app,
            "app.stats",
            "Stats",
            InspectorPanelPlacement::edge(DockEdge::Right),
        );
        press(&mut app);
        let tree_view = single::<With<InspectorTreeView>>(&mut app);
        let content = panel_content(&mut app, "app.stats");

        app.register_inspector_panel(
            "app.stats",
            InspectorPanel::new(
                "Totals",
                InspectorPanelPlacement::edge(DockEdge::Left),
                || {
                    bsn! { OtherPanel }
                },
            ),
        );
        app.update();
        assert_eq!(title(&mut app, "app.stats"), "Totals");
        let world = app.world_mut();
        assert_eq!(world.query::<&AppPanel>().iter(world).count(), 0);
        let body = single::<With<OtherPanel>>(&mut app);
        assert_eq!(
            app.world().get::<ChildOf>(body).map(ChildOf::parent),
            Some(content)
        );
        assert_eq!(single::<With<InspectorTreeView>>(&mut app), tree_view);
        let (tabs, _) = group_tabs(&mut app, DETAILS);
        assert_eq!(tabs, [DETAILS, "app.stats"]);
    }

    #[test]
    fn the_observers_tab_follows_the_resources_and_lists_when_activated() {
        use crate::observer_list::{InspectorObserverRow, InspectorObserversPlugin};
        use bevy_ecs::observer::Observer;

        let mut app = test_app();
        app.add_plugins(InspectorObserversPlugin);
        let observer = Observer::with_dynamic_runner(|_, _, _, _, _| {});
        let observer = app.world_mut().spawn(observer).id();
        press(&mut app);
        let (tabs, active) = group_tabs(&mut app, ENTITIES);
        assert_eq!(tabs, [ENTITIES, RESOURCES, InspectorPanels::OBSERVERS]);
        assert_eq!(active.as_deref(), Some(ENTITIES));
        assert_eq!(title(&mut app, InspectorPanels::OBSERVERS), "Observers");

        activate(&mut app, InspectorPanels::OBSERVERS);
        assert!(!shows(&mut app, ENTITIES));
        let row = single::<With<InspectorObserverRow>>(&mut app);
        let shown = app.world().get::<InspectorObserverRow>(row).unwrap();
        assert_eq!(shown.observer, observer);
    }

    fn toolbar_offset(app: &mut App) -> Val2 {
        let toolbar = single::<With<OverlayToolbar>>(app);
        app.world().get::<UiTransform>(toolbar).unwrap().translation
    }

    #[test]
    fn the_toolbar_opens_at_its_saved_offset_and_records_where_it_is_dragged() {
        let mut app = test_app();
        app.world_mut()
            .resource_mut::<InspectorSettings>()
            .toolbar_offset = Vec2::new(30.0, 40.0);
        press(&mut app);
        assert_eq!(toolbar_offset(&mut app), Val2::px(30.0, 40.0));

        let toolbar = single::<With<OverlayToolbar>>(&mut app);
        app.world_mut()
            .get_mut::<UiTransform>(toolbar)
            .unwrap()
            .translation = Val2::px(-5.0, 6.0);
        app.update();
        assert_eq!(
            app.world().resource::<InspectorSettings>().toolbar_offset,
            Vec2::new(-5.0, 6.0)
        );
    }

    #[test]
    fn the_query_tab_follows_the_observers_and_lists_what_is_typed() {
        use crate::observer_list::InspectorObserversPlugin;
        use crate::query_list::{
            InspectorQueryList, InspectorQueryPlugin, InspectorQueryRow, QueryListText,
        };

        let mut app = test_app();
        app.add_plugins((InspectorObserversPlugin, InspectorQueryPlugin));
        let probe = app.world_mut().spawn((Name::new("Probe"), Extra)).id();
        press(&mut app);
        let (tabs, _) = group_tabs(&mut app, ENTITIES);
        let observers = InspectorPanels::OBSERVERS;
        assert_eq!(
            tabs,
            [ENTITIES, RESOURCES, observers, InspectorPanels::QUERY]
        );
        assert_eq!(title(&mut app, InspectorPanels::QUERY), "Query");

        activate(&mut app, InspectorPanels::QUERY);
        let list = single::<With<InspectorQueryList>>(&mut app);
        app.world_mut().get_mut::<QueryListText>(list).unwrap().0 = "Extra".into();
        app.update();
        let row = single::<With<InspectorQueryRow>>(&mut app);
        assert_eq!(
            app.world().get::<InspectorQueryRow>(row).unwrap().entity,
            probe
        );
    }

    #[test]
    fn a_saved_toolbar_offset_outside_the_window_is_pulled_back_in() {
        let mut app = test_app();
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        app.world_mut()
            .resource_mut::<InspectorSettings>()
            .toolbar_offset = Vec2::new(5000.0, -5000.0);
        press(&mut app);

        let size = Window::default().size();
        let left = size.x * TOOLBAR_LEFT_PERCENT / 100.0;
        assert_eq!(
            toolbar_offset(&mut app),
            Val2::px(size.x - left - 24.0, -TOOLBAR_TOP)
        );
    }

    #[test]
    fn pulling_the_toolbar_into_a_smaller_window_keeps_the_saved_offset() {
        let mut app = test_app();
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        app.world_mut()
            .resource_mut::<InspectorSettings>()
            .toolbar_offset = Vec2::new(5000.0, -5000.0);
        press(&mut app);
        app.update();

        assert_ne!(toolbar_offset(&mut app), Val2::px(5000.0, -5000.0));
        assert_eq!(
            app.world().resource::<InspectorSettings>().toolbar_offset,
            Vec2::new(5000.0, -5000.0)
        );
    }

    #[test]
    fn a_saved_toolbar_offset_that_is_not_finite_is_ignored() {
        for saved in [Vec2::new(f32::NAN, 10.0), Vec2::new(10.0, f32::INFINITY)] {
            let mut app = test_app();
            app.world_mut()
                .resource_mut::<InspectorSettings>()
                .toolbar_offset = saved;
            press(&mut app);

            assert_eq!(toolbar_offset(&mut app), Val2::px(0.0, 0.0));
        }
    }

    #[test]
    fn the_dock_opens_with_the_saved_active_tabs_and_records_tab_changes() {
        let mut app = test_app();
        app.world_mut()
            .resource_mut::<InspectorSettings>()
            .active_panels = alloc::vec![RESOURCES.into(), "gone.panel".into()];
        press(&mut app);
        assert!(shows(&mut app, RESOURCES));
        assert!(!shows(&mut app, ENTITIES));

        activate(&mut app, ENTITIES);
        let active = &app.world().resource::<InspectorSettings>().active_panels;
        assert!(active.iter().any(|key| key == ENTITIES));
        assert!(active.iter().any(|key| key == DETAILS));
        assert!(!active.iter().any(|key| key == RESOURCES));
    }

    #[test]
    fn the_diagnostics_tab_follows_the_details_and_lists_when_activated() {
        use crate::diagnostic_list::{DiagnosticRow, InspectorDiagnosticsPlugin};
        use bevy_diagnostic::{Diagnostic, FrameTimeDiagnosticsPlugin, RegisterDiagnostic};

        let mut app = test_app();
        app.add_plugins(InspectorDiagnosticsPlugin::default());
        app.register_diagnostic(Diagnostic::new(FrameTimeDiagnosticsPlugin::FPS));
        press(&mut app);
        let (tabs, active) = group_tabs(&mut app, DETAILS);
        assert_eq!(tabs, [DETAILS, InspectorPanels::DIAGNOSTICS]);
        assert_eq!(active.as_deref(), Some(DETAILS));
        assert_eq!(title(&mut app, InspectorPanels::DIAGNOSTICS), "Diagnostics");

        activate(&mut app, InspectorPanels::DIAGNOSTICS);
        assert!(!shows(&mut app, DETAILS));
        let world = app.world_mut();
        let mut rows = world.query::<&DiagnosticRow>();
        let fps = FrameTimeDiagnosticsPlugin::FPS;
        assert!(rows.iter(world).any(|row| row.path == fps));
    }
}
