use crate::{MenuFocusSystem, ValueChange};
use core::ops::Range;
use crate::diff::{DiffCount, DiffRange};
use accesskit::Role;
use bevy_a11y::AccessibilityNode;
use bevy_app::{App, Plugin, PostUpdate};
use bevy_ecs::{
    change_detection::DetectChanges,
    component::Component,
    entity::{Entity, EntityHashSet},
    event::EntityEvent,
    hierarchy::{ChildOf, Children},
    lifecycle::RemovedComponents,
    observer::On,
    query::{Added, Changed, Has, Or, With},
    reflect::{ReflectComponent, ReflectEvent},
    schedule::IntoScheduleConfigs,
    system::{Commands, ParamSet, Query, Res, ResMut},
    template::FromTemplate,
    world::World,
};
use bevy_input::{
    keyboard::{KeyCode, KeyboardInput},
    ButtonState,
};
use bevy_input_focus::{
    tab_navigation::TabIndex, FocusCause, FocusedInput, InputFocus, InputFocusSystems,
    InputFocusVisible,
};
use bevy_picking::{events::PointerClick, pointer::PointerButton};
use bevy_reflect::{prelude::ReflectDefault, Reflect};
use bevy_ui::{
    px, ComputedNode, Display, Expandable, Expanded, InteractionDisabled, Node, ScrollPosition,
    Selectable, Selected, UiSystems,
};

/// Determines how many rows of a [`TreeView`] may be selected at once.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Reflect)]
#[reflect(Default, Clone, PartialEq)]
pub enum TreeSelectionMode {
    /// Rows are never selected; the tree only emits activation and expansion events.
    None,
    /// At most one row is selected.
    #[default]
    Single,
}

/// Headless tree-view behavior and policy.
///
/// A tree nests as `TreeView -> TreeItem -> TreeItemChildren -> TreeItem`. A [`TreeItemChildren`]
/// placed directly in the tree, such as a scroll area, holds rows at the root level. Rows are
/// never spawned by the widget. Selection lives in [`SelectedTreeItem`] and expansion in the [`Expanded`]
/// marker; both only change when [`tree_view_self_update`] and [`tree_view_expand_self_update`]
/// are added.
#[derive(Component, Debug, Default, Clone, PartialEq, Reflect)]
#[require(AccessibilityNode(accesskit::Node::new(Role::Tree)), SelectedTreeItem)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct TreeView {
    /// How many rows may be selected at once.
    pub selection: TreeSelectionMode,
    /// Top-to-bottom order of this tree's visible rows, refreshed in `PostUpdate` when the tree changes.
    pub visible_rows: Vec<Entity>,
}

/// Headless flat tree-view behavior and policy.
///
/// Unlike [`TreeView`], rows live flat inside the tree (or a direct [`TreeItemChildren`]
/// container such as a scroll area) with explicit [`TreeItem::level`] values. The caller controls
/// which descendant rows are present when rows expand or collapse, enabling keyed diffing and
/// scroll virtualization while preserving tree selection, focus, and keyboard navigation.
#[derive(Component, Debug, Default, Clone, PartialEq, Reflect)]
#[require(AccessibilityNode(accesskit::Node::new(Role::Tree)), SelectedTreeItem)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct FlatTreeView {
    /// How many rows may be selected at once.
    pub selection: TreeSelectionMode,
    /// Top-to-bottom order of this tree's visible rows, refreshed in `PostUpdate` when the tree changes.
    pub visible_rows: Vec<Entity>,
}

/// Layout-based viewport windowing state for a [`FlatTreeView`].
///
/// Tracks the scroll container's visible height and vertical scroll offset (in logical pixels)
/// alongside a fixed `row_height` and `overscan` count. Implements [`DiffRange`] and [`DiffCount`]
/// so it can be plugged directly into [`crate::diff::count_into_component`] and
/// [`crate::diff::window`].
///
/// When `row_height <= 0.0` or `viewport_height <= 0.0` (e.g. before layout has run),
/// [`DiffRange::range`] falls back to `0..len`.
#[derive(Component, Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct FlatTreeViewport {
    /// Height of a single row (including vertical row gap) in logical pixels.
    pub row_height: f32,
    /// Extra rows kept mounted above and below the visible viewport to prevent blank flashes while scrolling.
    pub overscan: usize,
    /// Latest measured visible height of the scroll container in logical pixels (`0.0` until layout runs).
    pub viewport_height: f32,
    /// Latest vertical scroll offset of the scroll container in logical pixels.
    pub scroll_y: f32,
    /// Total number of logical rows before windowing (used to size top and bottom spacers).
    pub total_rows: usize,
}

impl Default for FlatTreeViewport {
    fn default() -> Self {
        Self {
            row_height: 0.0,
            overscan: 8,
            viewport_height: 0.0,
            scroll_y: 0.0,
            total_rows: 0,
        }
    }
}

impl FlatTreeViewport {
    /// Creates a new viewport windowing configuration with the given logical `row_height`.
    pub fn new(row_height: f32) -> Self {
        Self {
            row_height,
            ..Self::default()
        }
    }

    /// Sets the number of extra rows kept mounted above and below the visible viewport.
    pub fn with_overscan(mut self, overscan: usize) -> Self {
        self.overscan = overscan;
        self
    }

    /// Computes `(top_spacer_height, bottom_spacer_height)` in logical pixels for `total` logical rows.
    pub fn spacer_heights(&self, total: usize) -> (f32, f32) {
        if self.row_height <= 0.0 || self.viewport_height <= 0.0 || total == 0 {
            return (0.0, 0.0);
        }
        let range = self.range(total);
        let top = range.start as f32 * self.row_height;
        let bottom = total.saturating_sub(range.end) as f32 * self.row_height;
        (top, bottom)
    }

    /// Returns the vertical scroll offset in logical pixels for the logical row at `index`.
    pub fn row_offset_y(&self, index: usize) -> f32 {
        index as f32 * self.row_height
    }
}

impl DiffRange for FlatTreeViewport {
    fn range(&self, len: usize) -> Range<usize> {
        if self.row_height <= 0.0 || self.viewport_height <= 0.0 || len == 0 {
            return 0..len;
        }
        let first_visible = (self.scroll_y.max(0.0) / self.row_height).floor() as usize;
        let visible_count = (self.viewport_height / self.row_height).ceil() as usize + 1;
        let start = first_visible.saturating_sub(self.overscan).min(len);
        let end = (first_visible + visible_count + self.overscan).min(len);
        start..end
    }
}

impl DiffCount for FlatTreeViewport {
    fn count(&self) -> usize {
        self.total_rows
    }

    fn set_count(&mut self, count: usize) {
        self.total_rows = count;
    }
}

/// Marker for the top spacer node inside a virtualized [`FlatTreeView`] scroll container.
#[derive(Component, Debug, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct FlatTreeSpacerTop;

/// Marker for the bottom spacer node inside a virtualized [`FlatTreeView`] scroll container.
#[derive(Component, Debug, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct FlatTreeSpacerBottom;

/// The selected [`TreeItem`] within a [`TreeView`]. The referenced entity must be an enabled row
/// of that tree; missing, stale, disabled, and unrelated entities count as no selection.
#[derive(Component, FromTemplate, Debug, Default, PartialEq, Eq, Reflect)]
#[reflect(Component, Default, PartialEq)]
pub struct SelectedTreeItem(#[template(built_in)] pub Option<Entity>);

/// A headless tree row. Rows are focusable through a roving [`TabIndex`], and derive [`Selected`]
/// from the containing tree's valid [`SelectedTreeItem`] value and [`Expandable`] from
/// `expandable`. A row is expanded while it holds the [`Expanded`] marker.
#[derive(Component, Debug, Default, Clone, Copy, PartialEq, Reflect)]
#[require(
    AccessibilityNode(accesskit::Node::new(Role::TreeItem)),
    Selectable,
    TabIndex(-1)
)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct TreeItem {
    /// Whether this row can be expanded. Child rows may be populated after the first expansion.
    pub expandable: bool,
    /// Nesting depth of this row, where top-level rows are zero. Derived in `PostUpdate`.
    pub level: u32,
}

/// Container for a [`TreeItem`]'s child rows. It must be a direct child of the row it belongs to,
/// and child rows must be its direct children. Another container placed directly inside it holds
/// rows at the same level.
#[derive(Component, Debug, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct TreeItemChildren;

/// Marker for a disclosure control inside a [`TreeItem`]. Clicking it requests expansion or
/// collapse of the enclosing row instead of selecting it. Double-clicking an expandable row does
/// the same.
#[derive(Component, Debug, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct TreeItemToggle;

/// Sent by a [`TreeView`] when the user commits a row with a click, Enter or Space, even if it is
/// already selected. On an expandable row, the second click of a double click toggles it instead.
#[derive(Copy, Clone, Debug, PartialEq, EntityEvent, Reflect)]
#[reflect(Event)]
pub struct TreeItemActivate {
    /// The tree that produced this event.
    #[event_target]
    pub tree: Entity,
    /// The activated row.
    pub item: Entity,
}

/// Notification sent by a [`TreeView`] when the user requests that a row be expanded or collapsed,
/// by clicking its [`TreeItemToggle`], double-clicking it, or pressing the arrow keys.
#[derive(Copy, Clone, Debug, PartialEq, EntityEvent, Reflect)]
#[reflect(Event)]
pub struct TreeItemExpandChange {
    /// The tree that produced this event.
    #[event_target]
    pub tree: Entity,
    /// The row whose expansion was requested.
    pub item: Entity,
    /// The requested expansion state.
    pub expanded: bool,
}

/// Plugin that registers tree-view observers and derived state.
pub struct TreePlugin;

impl Plugin for TreePlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<ValueChange<Option<Entity>>>()
            .add_observer(tree_view_on_click)
            .add_observer(tree_item_on_key_input)
            .add_systems(
                PostUpdate,
                (
                    update_tree_item_levels,
                    update_visible_rows,
                    update_tree_view_derived_state,
                )
                    .chain()
                    .after(MenuFocusSystem)
                    .before(InputFocusSystems::FocusChangeEvents)
                    .before(UiSystems::Content),
            );
    }
}

/// Observer that applies row selection requests to [`SelectedTreeItem`].
pub fn tree_view_self_update(
    change: On<ValueChange<Option<Entity>>>,
    trees: Query<(), Or<(With<TreeView>, With<FlatTreeView>)>>,
    mut commands: Commands,
) {
    if trees.contains(change.source) {
        commands
            .entity(change.source)
            .insert(SelectedTreeItem(change.value));
    }
}

/// Observer that applies expansion requests by adding or removing [`Expanded`].
pub fn tree_view_expand_self_update(
    change: On<TreeItemExpandChange>,
    items: Query<Has<Expanded>, With<TreeItem>>,
    mut commands: Commands,
) {
    let Ok(expanded) = items.get(change.item) else {
        return;
    };
    if expanded == change.expanded {
        return;
    }
    if change.expanded {
        commands.entity(change.item).insert(Expanded);
    } else {
        commands.entity(change.item).remove::<Expanded>();
    }
}

type RowQuery<'w, 's> = Query<'w, 's, (&'static TreeItem, Has<Expanded>, Has<InteractionDisabled>)>;
type ContainerQuery<'w, 's> = Query<'w, 's, (), With<TreeItemChildren>>;
type AnyTreeQuery<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static TreeView>,
        Option<&'static FlatTreeView>,
        &'static SelectedTreeItem,
        Has<InteractionDisabled>,
    ),
    Or<(With<TreeView>, With<FlatTreeView>)>,
>;

fn tree_meta<'a>(
    nested: Option<&'a TreeView>,
    flat: Option<&'a FlatTreeView>,
) -> Option<(TreeSelectionMode, &'a [Entity], bool)> {
    if let Some(flat) = flat {
        Some((flat.selection, &flat.visible_rows, true))
    } else {
        nested.map(|nested| (nested.selection, nested.visible_rows.as_slice(), false))
    }
}

fn flat_visible_rows(
    container: Entity,
    children: &Query<&Children>,
    rows: &RowQuery,
    containers: &ContainerQuery,
    out: &mut Vec<Entity>,
) {
    let Ok(container_children) = children.get(container) else {
        return;
    };
    for child in container_children.iter().copied() {
        let Ok((.., disabled)) = rows.get(child) else {
            if containers.contains(child) {
                flat_visible_rows(child, children, rows, containers, out);
            }
            continue;
        };
        if !disabled {
            out.push(child);
        }
    }
}

fn visible_rows(
    container: Entity,
    children: &Query<&Children>,
    rows: &RowQuery,
    containers: &ContainerQuery,
    out: &mut Vec<Entity>,
) {
    let Ok(container_children) = children.get(container) else {
        return;
    };
    for child in container_children.iter().copied() {
        let Ok((_, expanded, disabled)) = rows.get(child) else {
            if containers.contains(child) {
                visible_rows(child, children, rows, containers, out);
            }
            continue;
        };
        if disabled {
            continue;
        }
        out.push(child);
        if expanded {
            for row_child in child_containers(child, children, containers) {
                visible_rows(row_child, children, rows, containers, out);
            }
        }
    }
}

fn child_containers<'a>(
    row: Entity,
    children: &'a Query<&Children>,
    containers: &'a ContainerQuery,
) -> impl Iterator<Item = Entity> + 'a {
    children
        .get(row)
        .into_iter()
        .flat_map(|row_children| row_children.iter().copied())
        .filter(move |child| containers.contains(*child))
}

fn first_child_row(
    row: Entity,
    children: &Query<&Children>,
    rows: &RowQuery,
    containers: &ContainerQuery,
) -> Option<Entity> {
    child_containers(row, children, containers)
        .find_map(|container| first_row_in(container, children, rows, containers))
}

fn first_row_in(
    container: Entity,
    children: &Query<&Children>,
    rows: &RowQuery,
    containers: &ContainerQuery,
) -> Option<Entity> {
    children
        .get(container)
        .ok()?
        .iter()
        .copied()
        .find_map(|child| {
            if let Ok((.., disabled)) = rows.get(child) {
                (!disabled).then_some(child)
            } else if containers.contains(child) {
                first_row_in(child, children, rows, containers)
            } else {
                None
            }
        })
}

fn parent_row(
    row: Entity,
    parents: &Query<&ChildOf>,
    rows: &RowQuery,
    containers: &ContainerQuery,
) -> Option<Entity> {
    let mut container = parents.get(row).ok()?.parent();
    if !containers.contains(container) {
        return None;
    }
    let mut parent = parents.get(container).ok()?.parent();
    while containers.contains(parent) {
        container = parent;
        parent = parents.get(container).ok()?.parent();
    }
    rows.get(parent)
        .ok()
        .and_then(|(.., disabled)| if disabled { None } else { Some(parent) })
}

fn owning_tree(row: Entity, parents: &Query<&ChildOf>, trees: &AnyTreeQuery) -> Option<Entity> {
    parents
        .iter_ancestors(row)
        .find(|ancestor| trees.contains(*ancestor))
}

/// Returns the set of [`TreeView`] or [`FlatTreeView`] entities where at least one child has changed.
fn owning_trees<F: bevy_ecs::query::QueryFilter>(
    changed_entities: impl Iterator<Item = Entity>,
    parents: &Query<&ChildOf>,
    trees: &Query<Entity, F>,
) -> EntityHashSet {
    changed_entities
        .filter_map(|entity| {
            if trees.contains(entity) {
                Some(entity)
            } else {
                parents
                    .iter_ancestors(entity)
                    .find(|ancestor| trees.contains(*ancestor))
            }
        })
        .collect()
}

fn request_selection(
    selection_mode: TreeSelectionMode,
    selection: &SelectedTreeItem,
    tree: Entity,
    item: Entity,
    commands: &mut Commands,
) {
    if selection_mode == TreeSelectionMode::Single && selection.0 != Some(item) {
        commands.trigger(ValueChange::<Option<Entity>> {
            source: tree,
            value: Some(item),
            is_final: true,
        });
    }
}

fn tree_view_on_click(
    mut click: On<PointerClick>,
    trees: AnyTreeQuery,
    rows: RowQuery,
    toggles: Query<(), With<TreeItemToggle>>,
    parents: Query<&ChildOf>,
    mut commands: Commands,
) {
    if click.button != PointerButton::Primary {
        return;
    }
    let Ok((nested, flat, selection, tree_disabled)) = trees.get(click.entity) else {
        return;
    };
    let Some((selection_mode, _, _)) = tree_meta(nested, flat) else {
        return;
    };

    let target = click.original_event_target();
    let mut toggle = toggles.contains(target);
    let row = if rows.contains(target) {
        Some(target)
    } else {
        parents
            .iter_ancestors(target)
            .take_while(|ancestor| *ancestor != click.entity)
            .inspect(|ancestor| toggle |= toggles.contains(*ancestor))
            .find(|ancestor| rows.contains(*ancestor))
    };
    let Some(row) = row else {
        return;
    };
    if owning_tree(row, &parents, &trees) != Some(click.entity) {
        return;
    }
    let Ok((item, expanded, row_disabled)) = rows.get(row) else {
        return;
    };
    if tree_disabled || row_disabled {
        return;
    }

    click.propagate(false);
    let double_click = click.count.is_multiple_of(2) && item.expandable;
    if toggle || double_click {
        if item.expandable {
            commands.trigger(TreeItemExpandChange {
                tree: click.entity,
                item: row,
                expanded: !expanded,
            });
        }
        return;
    }
    request_selection(selection_mode, selection, click.entity, row, &mut commands);
    commands.trigger(TreeItemActivate {
        tree: click.entity,
        item: row,
    });
}

fn tree_item_on_key_input(
    mut input: On<FocusedInput<KeyboardInput>>,
    trees: AnyTreeQuery,
    rows: RowQuery,
    containers: ContainerQuery,
    children: Query<&Children>,
    parents: Query<&ChildOf>,
    mut focus: ResMut<InputFocus>,
    mut focus_visible: ResMut<InputFocusVisible>,
    mut commands: Commands,
) {
    let row = input.focused_entity;
    let Ok((item, expanded, row_disabled)) = rows.get(row) else {
        return;
    };
    let Some(tree) = owning_tree(row, &parents, &trees) else {
        return;
    };
    let Ok((nested, flat, selection, tree_disabled)) = trees.get(tree) else {
        return;
    };
    let Some((selection_mode, visible, is_flat)) = tree_meta(nested, flat) else {
        return;
    };
    if tree_disabled || row_disabled {
        return;
    }
    let event = &input.input;
    if event.state != ButtonState::Pressed || event.repeat {
        return;
    }

    enum Navigation {
        Previous,
        Next,
        First,
        Last,
        In,
        Out,
        Activate,
    }

    let navigation = match event.key_code {
        KeyCode::ArrowUp => Navigation::Previous,
        KeyCode::ArrowDown => Navigation::Next,
        KeyCode::Home => Navigation::First,
        KeyCode::End => Navigation::Last,
        KeyCode::ArrowRight => Navigation::In,
        KeyCode::ArrowLeft => Navigation::Out,
        KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => Navigation::Activate,
        _ => return,
    };
    input.propagate(false);

    match navigation {
        Navigation::Activate => {
            request_selection(selection_mode, selection, tree, row, &mut commands);
            commands.trigger(TreeItemActivate { tree, item: row });
            return;
        }
        Navigation::In if item.expandable && !expanded => {
            commands.trigger(TreeItemExpandChange {
                tree,
                item: row,
                expanded: true,
            });
            return;
        }
        Navigation::Out if item.expandable && expanded => {
            commands.trigger(TreeItemExpandChange {
                tree,
                item: row,
                expanded: false,
            });
            return;
        }
        _ => {}
    }

    let current = visible.iter().position(|v| *v == row);
    let next = match navigation {
        Navigation::In if is_flat => current
            .and_then(|index| visible.get(index + 1).copied())
            .filter(|next| {
                rows.get(*next)
                    .is_ok_and(|(next_item, ..)| next_item.level > item.level)
            }),
        Navigation::In => first_child_row(row, &children, &rows, &containers),
        Navigation::Out if is_flat => current.and_then(|index| {
            visible[..index].iter().rev().copied().find(|candidate| {
                rows.get(*candidate)
                    .is_ok_and(|(cand_item, ..)| cand_item.level < item.level)
            })
        }),
        Navigation::Out => parent_row(row, &parents, &rows, &containers),
        Navigation::Previous => current
            .filter(|index| *index > 0)
            .map(|index| visible[index - 1]),
        Navigation::Next => current
            .filter(|index| *index + 1 < visible.len())
            .map(|index| visible[index + 1]),
        Navigation::First => visible.first().copied(),
        Navigation::Last => visible.last().copied(),
        Navigation::Activate => None,
    };

    let Some(next) = next else {
        return;
    };
    if focus.get() != Some(next) {
        focus.set(next, FocusCause::Navigated);
    }
    focus_visible.0 = true;
    request_selection(selection_mode, selection, tree, next, &mut commands);
}

/// Derives [`TreeItem::level`] from the nesting of rows and [`TreeItemChildren`] containers.
///
/// Runs in `PostUpdate`, early-returning unless the tree hierarchy changed.
fn update_tree_item_levels(
    trees: Query<Entity, With<TreeView>>,
    children: Query<&Children>,
    containers: Query<(), With<TreeItemChildren>>,
    parents: Query<&ChildOf>,
    mut queries: ParamSet<(
        Query<
            Entity,
            (
                Or<(Changed<Children>, Added<TreeItem>)>,
                Or<(With<TreeView>, With<TreeItem>, With<TreeItemChildren>)>,
            ),
        >,
        Query<&mut TreeItem>,
    )>,
) {
    let changed_trees = owning_trees(queries.p0().iter(), &parents, &trees);
    if changed_trees.is_empty() {
        return;
    }

    let mut levels = Vec::new();
    let mut items = queries.p1();
    for tree in changed_trees {
        collect_levels(tree, 0, &children, &containers, &items, &mut levels);
    }
    for (row, level) in levels {
        if let Ok(mut item) = items.get_mut(row)
            && item.level != level
        {
            item.level = level;
        }
    }
}

fn collect_levels(
    container: Entity,
    level: u32,
    children: &Query<&Children>,
    containers: &Query<(), With<TreeItemChildren>>,
    items: &Query<&mut TreeItem>,
    out: &mut Vec<(Entity, u32)>,
) {
    let Ok(container_children) = children.get(container) else {
        return;
    };
    for child in container_children.iter().copied() {
        if !items.contains(child) {
            if containers.contains(child) {
                collect_levels(child, level, children, containers, items, out);
            }
            continue;
        }
        out.push((child, level));
        let Ok(row_children) = children.get(child) else {
            continue;
        };
        for nested in row_children.iter().copied() {
            if containers.contains(nested) {
                collect_levels(nested, level + 1, children, containers, items, out);
            }
        }
    }
}

fn update_visible_rows(
    trees: Query<Entity, Or<(With<TreeView>, With<FlatTreeView>)>>,
    children: Query<&Children>,
    rows: RowQuery,
    containers: ContainerQuery,
    parents: Query<&ChildOf>,
    mut views: Query<(Option<&mut TreeView>, Option<&mut FlatTreeView>)>,
    changed: Query<
        Entity,
        (
            Or<(
                Changed<Children>,
                Changed<TreeItem>,
                Added<Expanded>,
                Added<InteractionDisabled>,
            )>,
            Or<(
                With<TreeView>,
                With<FlatTreeView>,
                With<TreeItem>,
                With<TreeItemChildren>,
            )>,
        ),
    >,
    mut removed_expanded: RemovedComponents<Expanded>,
    mut removed_disabled: RemovedComponents<InteractionDisabled>,
) {
    let changed_trees = owning_trees(
        changed
            .iter()
            .chain(removed_expanded.read())
            .chain(removed_disabled.read()),
        &parents,
        &trees,
    );

    for tree in changed_trees {
        let Ok((nested, flat)) = views.get_mut(tree) else {
            continue;
        };
        let mut visible_rows_buffer = Vec::new();
        if let Some(mut flat) = flat {
            flat_visible_rows(
                tree,
                &children,
                &rows,
                &containers,
                &mut visible_rows_buffer,
            );
            flat.visible_rows = visible_rows_buffer;
        } else if let Some(mut nested) = nested {
            visible_rows(
                tree,
                &children,
                &rows,
                &containers,
                &mut visible_rows_buffer,
            );
            nested.visible_rows = visible_rows_buffer;
        }
    }
}

/// Copies each [`FlatTreeView`]'s scroll container [`ComputedNode`] height and [`ScrollPosition`]
/// into its [`FlatTreeViewport`] component, marking it changed only when values differ.
pub fn sync_flat_tree_viewport(
    mut trees: Query<(Entity, &mut FlatTreeViewport, Option<&Children>), With<FlatTreeView>>,
    containers: Query<
        (&ComputedNode, Option<&ScrollPosition>),
        Or<(With<TreeItemChildren>, With<FlatTreeView>)>,
    >,
) {
    for (tree, mut viewport, children) in &mut trees {
        let container = children
            .and_then(|c| c.iter().copied().find(|&child| containers.contains(child)))
            .unwrap_or(tree);
        let Ok((computed, scroll)) = containers.get(container) else {
            continue;
        };
        let visible_height = computed.size().y * computed.inverse_scale_factor;
        let scroll_y = scroll.map(|s| s.0.y).unwrap_or(0.0);
        if viewport.viewport_height != visible_height || viewport.scroll_y != scroll_y {
            viewport.viewport_height = visible_height;
            viewport.scroll_y = scroll_y;
        }
    }
}

/// Updates the [`FlatTreeSpacerTop`] and [`FlatTreeSpacerBottom`] heights inside each
/// [`FlatTreeView`] scroll container to match its [`FlatTreeViewport`].
pub fn sync_flat_tree_spacers(
    trees: Query<
        (Entity, &FlatTreeViewport, Option<&Children>),
        (With<FlatTreeView>, Changed<FlatTreeViewport>),
    >,
    children_query: Query<&Children>,
    mut top_spacers: Query<
        &mut Node,
        (
            With<FlatTreeSpacerTop>,
            bevy_ecs::query::Without<FlatTreeSpacerBottom>,
        ),
    >,
    mut bottom_spacers: Query<
        &mut Node,
        (
            With<FlatTreeSpacerBottom>,
            bevy_ecs::query::Without<FlatTreeSpacerTop>,
        ),
    >,
) {
    for (tree, viewport, tree_children) in &trees {
        let (top_h, bottom_h) = viewport.spacer_heights(viewport.total_rows);
        let container = tree_children
            .and_then(|c| {
                c.iter().copied().find(|&child| {
                    children_query.get(child).is_ok_and(|grand| {
                        grand
                            .iter()
                            .copied()
                            .any(|g| top_spacers.contains(g) || bottom_spacers.contains(g))
                    })
                })
            })
            .unwrap_or(tree);
        let Ok(container_children) = children_query.get(container) else {
            continue;
        };
        for &child in container_children.iter() {
            if let Ok(mut node) = top_spacers.get_mut(child) {
                let target_height = px(top_h);
                let target_display = if top_h > 0.0 {
                    Display::Flex
                } else {
                    Display::None
                };
                if node.height != target_height {
                    node.height = target_height;
                }
                if node.display != target_display {
                    node.display = target_display;
                }
            } else if let Ok(mut node) = bottom_spacers.get_mut(child) {
                let target_height = px(bottom_h);
                let target_display = if bottom_h > 0.0 {
                    Display::Flex
                } else {
                    Display::None
                };
                if node.height != target_height {
                    node.height = target_height;
                }
                if node.display != target_display {
                    node.display = target_display;
                }
            }
        }
    }
}

/// Derives [`Selected`], [`Expandable`] and the roving [`TabIndex`] from each tree's validated
/// [`SelectedTreeItem`], row `expandable` and the current focus, in `PostUpdate`, only when
/// relevant state changed.
fn update_tree_view_derived_state(
    trees: Query<
        (
            Entity,
            Option<&TreeView>,
            Option<&FlatTreeView>,
            &SelectedTreeItem,
            Has<InteractionDisabled>,
        ),
        Or<(With<TreeView>, With<FlatTreeView>)>,
    >,
    children: Query<&Children>,
    rows: RowQuery,
    row_state: Query<(&TreeItem, Has<Selected>, Has<Expandable>, &TabIndex)>,
    focus: Option<Res<InputFocus>>,
    changed_trees: Query<
        (),
        (
            Or<(With<TreeView>, With<FlatTreeView>)>,
            Or<(Changed<SelectedTreeItem>, Changed<Children>)>,
        ),
    >,
    changed_rows: Query<
        (),
        (
            With<TreeItem>,
            Or<(
                Changed<TreeItem>,
                Changed<Children>,
                Added<Expanded>,
                Added<InteractionDisabled>,
            )>,
        ),
    >,
    changed_containers: Query<(), (With<TreeItemChildren>, Changed<Children>)>,
    mut removed_expanded: RemovedComponents<Expanded>,
    mut removed_disabled: RemovedComponents<InteractionDisabled>,
    mut commands: Commands,
) {
    let focus_changed = focus.as_ref().is_some_and(DetectChanges::is_changed);
    let expanded_removed = !removed_expanded.is_empty();
    let disabled_removed = !removed_disabled.is_empty();
    removed_expanded.clear();
    removed_disabled.clear();
    if !focus_changed
        && !expanded_removed
        && !disabled_removed
        && changed_trees.is_empty()
        && changed_rows.is_empty()
        && changed_containers.is_empty()
    {
        return;
    }

    for (tree, nested, flat, selection, tree_disabled) in trees.iter() {
        let Some((_, visible, _)) = tree_meta(nested, flat) else {
            continue;
        };
        let tree_rows = children
            .iter_descendants(tree)
            .filter(|descendant| rows.contains(*descendant))
            .collect::<EntityHashSet>();
        let enabled = |entity: &Entity| {
            tree_rows.contains(entity) && rows.get(*entity).is_ok_and(|(.., disabled)| !disabled)
        };
        let visible_set = visible.iter().copied().collect::<EntityHashSet>();

        let current_focus = focus.as_deref().and_then(InputFocus::get);
        let selected = selection.0.filter(enabled);
        let focused =
            current_focus.filter(|entity| enabled(entity) && visible_set.contains(entity));
        let roving = focused
            .or_else(|| selected.filter(|entity| visible_set.contains(entity)))
            .or_else(|| visible.first().copied());

        if let Some(focused_entity) = current_focus
            && !tree_disabled
            && tree_rows.contains(&focused_entity)
            && Some(focused_entity) != roving
            && let Some(roving) = roving
        {
            commands.queue(move |world: &mut World| {
                world
                    .resource_mut::<InputFocus>()
                    .set(roving, FocusCause::Navigated);
            });
        }

        for row in tree_rows.iter().copied() {
            let Ok((item, is_selected, is_expandable, tab_index)) = row_state.get(row) else {
                continue;
            };
            if item.expandable && !is_expandable {
                commands.entity(row).insert(Expandable);
            } else if !item.expandable && is_expandable {
                commands
                    .entity(row)
                    .remove::<Expanded>()
                    .remove::<Expandable>();
            }

            let should_select = selected == Some(row);
            if should_select && !is_selected {
                commands.entity(row).insert(Selected);
            } else if !should_select && is_selected {
                commands.entity(row).remove::<Selected>();
            }

            let desired_index = if roving == Some(row) { 0 } else { -1 };
            if tab_index.0 != desired_index {
                commands.entity(row).insert(TabIndex(desired_index));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::{resource::Resource, system::ResMut};
    use bevy_input::{keyboard::Key, InputPlugin};
    use bevy_input_focus::{InputDispatchPlugin, InputFocusPlugin};
    use bevy_math::Vec2;
    use bevy_picking::{
        backend::HitData,
        events::Pointer,
        pointer::{Location, PointerId},
    };
    use bevy_window::{PrimaryWindow, Window, WindowRef};

    #[derive(Resource, Default)]
    struct SelectionRequests(Vec<(Entity, Option<Entity>)>);

    #[derive(Resource, Default)]
    struct ExpandRequests(Vec<(Entity, Entity, bool)>);

    #[derive(Resource, Default)]
    struct Activations(Vec<(Entity, Entity)>);

    fn tree_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((
            InputPlugin,
            InputFocusPlugin,
            InputDispatchPlugin,
            TreePlugin,
        ))
        .init_resource::<SelectionRequests>()
        .init_resource::<ExpandRequests>()
        .init_resource::<Activations>()
        .add_observer(
            |change: On<ValueChange<Option<Entity>>>, mut requests: ResMut<SelectionRequests>| {
                requests.0.push((change.source, change.value));
            },
        )
        .add_observer(
            |change: On<TreeItemExpandChange>, mut requests: ResMut<ExpandRequests>| {
                requests.0.push((change.tree, change.item, change.expanded));
            },
        )
        .add_observer(
            |activate: On<TreeItemActivate>, mut activations: ResMut<Activations>| {
                activations.0.push((activate.tree, activate.item));
            },
        );
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        app.update();
        (app, window)
    }

    fn press_key(app: &mut App, key_code: KeyCode, window: Entity) {
        let logical_key = match key_code {
            KeyCode::ArrowLeft => Key::ArrowLeft,
            KeyCode::ArrowRight => Key::ArrowRight,
            KeyCode::ArrowUp => Key::ArrowUp,
            KeyCode::ArrowDown => Key::ArrowDown,
            KeyCode::Home => Key::Home,
            KeyCode::End => Key::End,
            KeyCode::Enter | KeyCode::NumpadEnter => Key::Enter,
            KeyCode::Space => Key::Space,
            _ => Key::Unidentified(bevy_input::keyboard::NativeKey::Unidentified),
        };
        app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window,
        });
        app.update();
    }

    fn click(app: &mut App, target: Entity, window: Entity) {
        click_with_button(app, target, window, PointerButton::Primary, 1);
    }

    fn click_with_button(
        app: &mut App,
        target: Entity,
        window: Entity,
        button: PointerButton,
        count: u8,
    ) {
        let location = Location {
            target: bevy_camera::NormalizedRenderTarget::Window(
                WindowRef::Entity(window).normalize(Some(window)).unwrap(),
            ),
            position: Vec2::ZERO,
        };
        app.world_mut().trigger(PointerClick {
            entity: target,
            pointer: Pointer::new(PointerId::Mouse, location),
            button,
            hit: HitData::new(window, 0.0, None, None),
            duration: core::time::Duration::from_millis(10),
            count,
        });
        app.update();
    }

    struct Fixture {
        tree: Entity,
        first: Entity,
        parent: Entity,
        child_a: Entity,
        child_b: Entity,
        last: Entity,
    }

    /// Builds `first`, `parent` (expanded, with `child_a` and `child_b`), and `last`.
    fn spawn_tree(app: &mut App, window: Entity, expanded: bool) -> Fixture {
        let tree = app
            .world_mut()
            .spawn((TreeView::default(), ChildOf(window)))
            .id();
        let first = app
            .world_mut()
            .spawn((TreeItem::default(), ChildOf(tree)))
            .id();
        let mut parent_entity = app.world_mut().spawn((
            TreeItem {
                expandable: true,
                level: 0,
            },
            ChildOf(tree),
        ));
        if expanded {
            parent_entity.insert(Expanded);
        }
        let parent = parent_entity.id();
        let container = app
            .world_mut()
            .spawn((TreeItemChildren, ChildOf(parent)))
            .id();
        let child_a = app
            .world_mut()
            .spawn((TreeItem::default(), ChildOf(container)))
            .id();
        let child_b = app
            .world_mut()
            .spawn((TreeItem::default(), ChildOf(container)))
            .id();
        let last = app
            .world_mut()
            .spawn((TreeItem::default(), ChildOf(tree)))
            .id();
        app.update();
        Fixture {
            tree,
            first,
            parent,
            child_a,
            child_b,
            last,
        }
    }

    fn focus(app: &mut App, row: Entity) {
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(row, FocusCause::Navigated);
        app.update();
    }

    #[test]
    fn tree_view_and_item_install_accessibility_semantics() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);

        let tree_node = app
            .world()
            .entity(fixture.tree)
            .get::<AccessibilityNode>()
            .unwrap();
        let row_node = app
            .world()
            .entity(fixture.first)
            .get::<AccessibilityNode>()
            .unwrap();
        assert_eq!(tree_node.role(), Role::Tree);
        assert_eq!(row_node.role(), Role::TreeItem);
        assert!(app.world().entity(fixture.first).contains::<Selectable>());
    }

    #[test]
    fn clicking_row_requests_selection_without_mutating_controlled_state() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        app.world_mut()
            .entity_mut(fixture.tree)
            .insert(SelectedTreeItem(Some(fixture.first)));
        app.update();

        click(&mut app, fixture.last, window);

        assert_eq!(
            app.world().resource::<SelectionRequests>().0,
            [(fixture.tree, Some(fixture.last))]
        );
        assert_eq!(
            app.world().resource::<Activations>().0,
            [(fixture.tree, fixture.last)]
        );
        assert_eq!(
            app.world().entity(fixture.tree).get::<SelectedTreeItem>(),
            Some(&SelectedTreeItem(Some(fixture.first)))
        );
    }

    #[test]
    fn self_update_observer_applies_selection_request() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        app.world_mut()
            .entity_mut(fixture.tree)
            .observe(tree_view_self_update);
        app.update();

        click(&mut app, fixture.child_b, window);

        assert_eq!(
            app.world().entity(fixture.tree).get::<SelectedTreeItem>(),
            Some(&SelectedTreeItem(Some(fixture.child_b)))
        );
    }

    #[test]
    fn expand_self_update_observer_applies_expansion_request() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, false);
        app.world_mut()
            .entity_mut(fixture.tree)
            .observe(tree_view_expand_self_update);
        focus(&mut app, fixture.parent);

        press_key(&mut app, KeyCode::ArrowRight, window);

        assert!(app.world().entity(fixture.parent).contains::<Expanded>());
    }

    #[test]
    fn clicking_toggle_requests_expansion_instead_of_selection() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, false);
        let toggle = app
            .world_mut()
            .spawn((TreeItemToggle, ChildOf(fixture.parent)))
            .id();
        app.update();

        click(&mut app, toggle, window);

        assert_eq!(
            app.world().resource::<ExpandRequests>().0,
            [(fixture.tree, fixture.parent, true)]
        );
        assert!(app.world().resource::<SelectionRequests>().0.is_empty());
    }

    #[test]
    fn double_clicking_an_expandable_row_requests_expansion() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, false);

        click(&mut app, fixture.parent, window);
        click_with_button(&mut app, fixture.parent, window, PointerButton::Primary, 2);

        assert_eq!(
            app.world().resource::<ExpandRequests>().0,
            [(fixture.tree, fixture.parent, true)]
        );
        assert_eq!(
            app.world().resource::<SelectionRequests>().0,
            [(fixture.tree, Some(fixture.parent))]
        );
    }

    #[test]
    fn double_clicking_a_leaf_row_activates_it_again() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, false);

        click(&mut app, fixture.first, window);
        click_with_button(&mut app, fixture.first, window, PointerButton::Primary, 2);

        assert!(app.world().resource::<ExpandRequests>().0.is_empty());
        assert_eq!(
            app.world().resource::<Activations>().0,
            [(fixture.tree, fixture.first), (fixture.tree, fixture.first)]
        );
    }

    #[test]
    fn arrow_keys_move_through_visible_rows_only() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, false);
        focus(&mut app, fixture.first);

        press_key(&mut app, KeyCode::ArrowDown, window);
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.parent)
        );

        press_key(&mut app, KeyCode::ArrowDown, window);
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.last)
        );

        press_key(&mut app, KeyCode::ArrowUp, window);
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.parent)
        );
    }

    #[test]
    fn arrow_keys_enter_expanded_subtrees() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        focus(&mut app, fixture.parent);

        press_key(&mut app, KeyCode::ArrowDown, window);
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.child_a)
        );

        press_key(&mut app, KeyCode::ArrowDown, window);
        press_key(&mut app, KeyCode::ArrowDown, window);
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.last)
        );
    }

    #[test]
    fn navigation_requests_selection_for_the_newly_focused_row() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, false);
        focus(&mut app, fixture.first);

        press_key(&mut app, KeyCode::ArrowDown, window);

        assert_eq!(
            app.world().resource::<SelectionRequests>().0,
            [(fixture.tree, Some(fixture.parent))]
        );
    }

    #[test]
    fn right_arrow_expands_then_moves_to_first_child() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, false);
        focus(&mut app, fixture.parent);

        press_key(&mut app, KeyCode::ArrowRight, window);
        assert_eq!(
            app.world().resource::<ExpandRequests>().0,
            [(fixture.tree, fixture.parent, true)]
        );
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.parent)
        );

        app.world_mut().entity_mut(fixture.parent).insert(Expanded);
        app.update();

        press_key(&mut app, KeyCode::ArrowRight, window);
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.child_a)
        );
    }

    #[test]
    fn left_arrow_collapses_then_moves_to_parent() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        focus(&mut app, fixture.parent);

        press_key(&mut app, KeyCode::ArrowLeft, window);
        assert_eq!(
            app.world().resource::<ExpandRequests>().0,
            [(fixture.tree, fixture.parent, false)]
        );

        focus(&mut app, fixture.child_b);
        press_key(&mut app, KeyCode::ArrowLeft, window);
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.parent)
        );
    }

    #[test]
    fn home_and_end_move_to_first_and_last_visible_rows() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        focus(&mut app, fixture.parent);

        press_key(&mut app, KeyCode::End, window);
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.last)
        );

        press_key(&mut app, KeyCode::Home, window);
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.first)
        );
    }

    #[test]
    fn rows_request_selection_on_enter_and_space() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        focus(&mut app, fixture.first);

        press_key(&mut app, KeyCode::Enter, window);
        press_key(&mut app, KeyCode::NumpadEnter, window);
        press_key(&mut app, KeyCode::Space, window);

        assert_eq!(
            app.world().resource::<SelectionRequests>().0,
            [
                (fixture.tree, Some(fixture.first)),
                (fixture.tree, Some(fixture.first)),
                (fixture.tree, Some(fixture.first))
            ]
        );
        assert_eq!(
            app.world().resource::<Activations>().0,
            [
                (fixture.tree, fixture.first),
                (fixture.tree, fixture.first),
                (fixture.tree, fixture.first)
            ]
        );
    }

    #[test]
    fn disabled_rows_are_skipped_by_navigation() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        app.world_mut()
            .entity_mut(fixture.child_a)
            .insert(InteractionDisabled);
        focus(&mut app, fixture.parent);

        press_key(&mut app, KeyCode::ArrowDown, window);

        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.child_b)
        );
    }

    #[test]
    fn disabled_row_click_does_not_request_selection() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        app.world_mut()
            .entity_mut(fixture.first)
            .insert(InteractionDisabled);
        app.update();

        click(&mut app, fixture.first, window);

        assert!(app.world().resource::<SelectionRequests>().0.is_empty());
    }

    #[test]
    fn disabled_tree_ignores_clicks_and_keys() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        app.world_mut()
            .entity_mut(fixture.tree)
            .insert(InteractionDisabled);
        focus(&mut app, fixture.first);

        click(&mut app, fixture.last, window);
        press_key(&mut app, KeyCode::ArrowDown, window);
        press_key(&mut app, KeyCode::Enter, window);

        assert!(app.world().resource::<SelectionRequests>().0.is_empty());
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.first)
        );
    }

    #[test]
    fn secondary_click_does_not_change_selection() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);

        click_with_button(&mut app, fixture.first, window, PointerButton::Secondary, 1);
        click_with_button(&mut app, fixture.first, window, PointerButton::Middle, 1);

        assert!(app.world().resource::<SelectionRequests>().0.is_empty());
    }

    #[test]
    fn valid_selection_derives_selected_state_and_roving_entry() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        app.world_mut()
            .entity_mut(fixture.tree)
            .insert(SelectedTreeItem(Some(fixture.child_b)));
        app.update();

        assert!(app.world().entity(fixture.child_b).contains::<Selected>());
        assert!(!app.world().entity(fixture.first).contains::<Selected>());
        assert_eq!(
            app.world().entity(fixture.child_b).get::<TabIndex>(),
            Some(&TabIndex(0))
        );
        assert_eq!(
            app.world().entity(fixture.first).get::<TabIndex>(),
            Some(&TabIndex(-1))
        );

        app.world_mut()
            .entity_mut(fixture.tree)
            .insert(SelectedTreeItem(Some(fixture.first)));
        app.update();

        assert!(!app.world().entity(fixture.child_b).contains::<Selected>());
        assert!(app.world().entity(fixture.first).contains::<Selected>());
    }

    #[test]
    fn invalid_selection_clears_selected_state_and_uses_first_visible_roving_entry() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        let stale = app.world_mut().spawn_empty().id();
        app.world_mut()
            .entity_mut(fixture.tree)
            .insert(SelectedTreeItem(Some(stale)));
        app.update();

        assert!(!app.world().entity(fixture.first).contains::<Selected>());
        assert_eq!(
            app.world().entity(fixture.first).get::<TabIndex>(),
            Some(&TabIndex(0))
        );
    }

    #[test]
    fn levels_are_derived_from_nesting() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);

        assert_eq!(
            app.world()
                .entity(fixture.parent)
                .get::<TreeItem>()
                .unwrap()
                .level,
            0
        );
        assert_eq!(
            app.world()
                .entity(fixture.child_a)
                .get::<TreeItem>()
                .unwrap()
                .level,
            1
        );
    }

    #[test]
    fn rows_in_a_container_inside_the_tree_are_root_rows() {
        let (mut app, window) = tree_app();
        let tree = app
            .world_mut()
            .spawn((TreeView::default(), ChildOf(window)))
            .id();
        let scroll = app
            .world_mut()
            .spawn((TreeItemChildren, ChildOf(tree)))
            .id();
        let parent = app
            .world_mut()
            .spawn((
                TreeItem {
                    expandable: true,
                    level: 0,
                },
                Expanded,
                ChildOf(scroll),
            ))
            .id();
        let container = app
            .world_mut()
            .spawn((TreeItemChildren, ChildOf(parent)))
            .id();
        let child = app
            .world_mut()
            .spawn((TreeItem::default(), ChildOf(container)))
            .id();
        app.update();

        let level = |entity| app.world().get::<TreeItem>(entity).unwrap().level;
        assert_eq!((level(parent), level(child)), (0, 1));
        assert_eq!(
            app.world().get::<TreeView>(tree).unwrap().visible_rows,
            [parent, child]
        );

        focus(&mut app, child);
        press_key(&mut app, KeyCode::ArrowLeft, window);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(parent));
    }

    #[test]
    fn hiding_the_focused_row_updates_tab_index_and_focus() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        focus(&mut app, fixture.child_a);
        assert_eq!(
            app.world().entity(fixture.child_a).get::<TabIndex>(),
            Some(&TabIndex(0))
        );

        app.world_mut()
            .entity_mut(fixture.parent)
            .remove::<Expanded>();
        app.update();

        assert_eq!(
            app.world().entity(fixture.child_a).get::<TabIndex>(),
            Some(&TabIndex(-1))
        );
        press_key(&mut app, KeyCode::ArrowDown, window);
        assert_ne!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.child_a)
        );
    }

    #[test]
    fn disabled_tree_does_not_steal_focus_when_a_row_becomes_hidden() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        app.world_mut()
            .entity_mut(fixture.tree)
            .insert(InteractionDisabled);
        focus(&mut app, fixture.child_a);

        app.world_mut()
            .entity_mut(fixture.parent)
            .remove::<Expanded>();
        app.update();

        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.child_a)
        );
    }

    #[test]
    fn disabled_parent_hides_its_children_from_navigation() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);
        app.world_mut()
            .entity_mut(fixture.parent)
            .insert(InteractionDisabled);
        focus(&mut app, fixture.first);

        press_key(&mut app, KeyCode::ArrowDown, window);

        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(fixture.last)
        );
    }

    #[test]
    fn inserting_tree_item_without_a_children_change_updates_level() {
        let (mut app, window) = tree_app();
        let tree = app
            .world_mut()
            .spawn((TreeView::default(), ChildOf(window)))
            .id();
        let parent = app
            .world_mut()
            .spawn((
                TreeItem {
                    expandable: true,
                    level: 0,
                },
                Expanded,
                ChildOf(tree),
            ))
            .id();
        let container = app
            .world_mut()
            .spawn((TreeItemChildren, ChildOf(parent)))
            .id();
        app.update();

        let late_row = app.world_mut().spawn(ChildOf(container)).id();
        app.update();

        app.world_mut()
            .entity_mut(late_row)
            .insert(TreeItem::default());
        app.update();

        assert_eq!(
            app.world()
                .entity(late_row)
                .get::<TreeItem>()
                .unwrap()
                .level,
            1
        );
    }

    #[test]
    fn reparenting_a_row_into_a_collapsed_branch_updates_its_tab_index() {
        let (mut app, window) = tree_app();
        let tree = app
            .world_mut()
            .spawn((TreeView::default(), ChildOf(window)))
            .id();
        let parent_a = app
            .world_mut()
            .spawn((
                TreeItem {
                    expandable: true,
                    level: 0,
                },
                Expanded,
                ChildOf(tree),
            ))
            .id();
        let container_a = app
            .world_mut()
            .spawn((TreeItemChildren, ChildOf(parent_a)))
            .id();
        let moved_row = app
            .world_mut()
            .spawn((
                TreeItem {
                    level: 1,
                    ..Default::default()
                },
                ChildOf(container_a),
            ))
            .id();
        let parent_b = app
            .world_mut()
            .spawn((
                TreeItem {
                    expandable: true,
                    level: 0,
                },
                ChildOf(tree),
            ))
            .id();
        let container_b = app
            .world_mut()
            .spawn((TreeItemChildren, ChildOf(parent_b)))
            .id();
        app.update();
        focus(&mut app, moved_row);
        assert_eq!(
            app.world().entity(moved_row).get::<TabIndex>(),
            Some(&TabIndex(0))
        );

        app.world_mut()
            .entity_mut(moved_row)
            .insert(ChildOf(container_b));
        app.update();

        assert_eq!(
            app.world().entity(moved_row).get::<TabIndex>(),
            Some(&TabIndex(-1))
        );
    }

    #[test]
    fn expandable_is_derived_from_field() {
        let (mut app, window) = tree_app();
        let fixture = spawn_tree(&mut app, window, true);

        assert!(app.world().entity(fixture.parent).contains::<Expandable>());
        assert!(!app.world().entity(fixture.first).contains::<Expandable>());

        app.world_mut().entity_mut(fixture.parent).insert(TreeItem {
            expandable: false,
            level: 0,
        });
        app.update();
        app.update();

        assert!(!app.world().entity(fixture.parent).contains::<Expandable>());
        assert!(!app.world().entity(fixture.parent).contains::<Expanded>());
    }

    #[test]
    fn adding_a_row_to_an_existing_container_updates_visible_rows() {
        let (mut app, window) = tree_app();
        let tree = app
            .world_mut()
            .spawn((TreeView::default(), ChildOf(window)))
            .id();
        let parent = app
            .world_mut()
            .spawn((
                TreeItem {
                    expandable: true,
                    level: 0,
                },
                Expanded,
                ChildOf(tree),
            ))
            .id();
        let container = app
            .world_mut()
            .spawn((TreeItemChildren, ChildOf(parent)))
            .id();
        let child_a = app
            .world_mut()
            .spawn((TreeItem::default(), ChildOf(container)))
            .id();
        app.update();
        focus(&mut app, child_a);

        let child_b = app
            .world_mut()
            .spawn((TreeItem::default(), ChildOf(container)))
            .id();
        app.update();

        press_key(&mut app, KeyCode::ArrowDown, window);

        assert_eq!(app.world().resource::<InputFocus>().get(), Some(child_b));
    }

    #[test]
    fn flat_tree_preserves_levels_and_navigates_by_level() {
        let (mut app, window) = tree_app();
        let tree = app
            .world_mut()
            .spawn((FlatTreeView::default(), ChildOf(window)))
            .observe(tree_view_self_update)
            .id();
        let scroll = app
            .world_mut()
            .spawn((TreeItemChildren, ChildOf(tree)))
            .id();

        let root_a = app
            .world_mut()
            .spawn((
                TreeItem {
                    expandable: true,
                    level: 0,
                },
                Expanded,
                ChildOf(scroll),
            ))
            .id();
        let child_1 = app
            .world_mut()
            .spawn((
                TreeItem {
                    expandable: true,
                    level: 1,
                },
                Expanded,
                ChildOf(scroll),
            ))
            .id();
        let grand_1 = app
            .world_mut()
            .spawn((
                TreeItem {
                    expandable: false,
                    level: 2,
                },
                ChildOf(scroll),
            ))
            .id();
        let root_b = app
            .world_mut()
            .spawn((
                TreeItem {
                    expandable: false,
                    level: 0,
                },
                ChildOf(scroll),
            ))
            .id();
        app.update();

        // Explicit levels are preserved (not overwritten to 0)
        assert_eq!(app.world().get::<TreeItem>(root_a).unwrap().level, 0);
        assert_eq!(app.world().get::<TreeItem>(child_1).unwrap().level, 1);
        assert_eq!(app.world().get::<TreeItem>(grand_1).unwrap().level, 2);
        assert_eq!(
            app.world().get::<FlatTreeView>(tree).unwrap().visible_rows,
            vec![root_a, child_1, grand_1, root_b]
        );

        // ArrowRight from expanded parent moves into its first child (higher level)
        focus(&mut app, root_a);
        press_key(&mut app, KeyCode::ArrowRight, window);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(child_1));

        press_key(&mut app, KeyCode::ArrowRight, window);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(grand_1));

        // ArrowLeft from leaf moves to nearest preceding ancestor (lower level)
        press_key(&mut app, KeyCode::ArrowLeft, window);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(child_1));

        // ArrowLeft on expanded parent requests collapse instead of moving up
        press_key(&mut app, KeyCode::ArrowLeft, window);
        assert_eq!(
            app.world().resource::<ExpandRequests>().0.last(),
            Some(&(tree, child_1, false))
        );

        // Click selects row via tree_view_self_update
        click(&mut app, root_b, window);
        assert_eq!(
            app.world().get::<SelectedTreeItem>(tree).unwrap().0,
            Some(root_b)
        );
        assert!(app.world().entity(root_b).contains::<Selected>());
    }

    #[test]
    fn flat_tree_viewport_range_and_spacers() {
        let mut vp = FlatTreeViewport::new(20.0).with_overscan(2);
        // Unlaid-out viewport falls back to full range and zero spacers
        assert_eq!(vp.range(100), 0..100);
        assert_eq!(vp.spacer_heights(100), (0.0, 0.0));

        // 100px tall viewport at top -> first_visible=0, visible_count=6, overscan=2 -> 0..8
        vp.viewport_height = 100.0;
        assert_eq!(vp.range(100), 0..8);
        assert_eq!(vp.spacer_heights(100), (0.0, 92.0 * 20.0));

        // Scrolled to 500px -> first_visible=25, range=23..33
        vp.scroll_y = 500.0;
        assert_eq!(vp.range(100), 23..33);
        assert_eq!(vp.spacer_heights(100), (23.0 * 20.0, 67.0 * 20.0));

        // Scrolled past end clamps cleanly
        vp.scroll_y = 1950.0;
        assert_eq!(vp.range(100), 95..100);
        assert_eq!(vp.spacer_heights(100), (95.0 * 20.0, 0.0));
    }

    #[test]
    fn sync_flat_tree_viewport_and_spacers_update_nodes() {
        let mut app = App::new();
        app.add_systems(
            PostUpdate,
            (sync_flat_tree_viewport, sync_flat_tree_spacers).chain(),
        );

        let tree = app
            .world_mut()
            .spawn((
                FlatTreeView::default(),
                FlatTreeViewport {
                    row_height: 20.0,
                    overscan: 2,
                    total_rows: 100,
                    ..Default::default()
                },
            ))
            .id();
        let scroll = app
            .world_mut()
            .spawn((
                TreeItemChildren,
                ComputedNode {
                    size: Vec2::new(200.0, 100.0),
                    ..Default::default()
                },
                ScrollPosition(Vec2::new(0.0, 400.0)),
                ChildOf(tree),
            ))
            .id();
        let top = app
            .world_mut()
            .spawn((FlatTreeSpacerTop, Node::default(), ChildOf(scroll)))
            .id();
        let bottom = app
            .world_mut()
            .spawn((FlatTreeSpacerBottom, Node::default(), ChildOf(scroll)))
            .id();

        app.update();

        let vp = app.world().get::<FlatTreeViewport>(tree).unwrap();
        assert_eq!(vp.viewport_height, 100.0);
        assert_eq!(vp.scroll_y, 400.0);
        // first_visible=20, visible_count=6, overscan=2 -> 18..28
        let top_node = app.world().get::<Node>(top).unwrap();
        let bottom_node = app.world().get::<Node>(bottom).unwrap();
        assert_eq!(top_node.display, Display::Flex);
        assert_eq!(top_node.height, px(18.0 * 20.0));
        assert_eq!(bottom_node.display, Display::Flex);
        assert_eq!(bottom_node.height, px(72.0 * 20.0));
    }
}
