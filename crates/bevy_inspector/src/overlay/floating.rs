use alloc::{string::String, vec, vec::Vec};

use bevy_app::{App, PostUpdate, Update};
use bevy_camera::Camera;
use bevy_ecs::{
    change_detection::{DetectChanges, DetectChangesMut},
    component::Component,
    entity::Entity,
    error::Result,
    event::EntityEvent,
    hierarchy::{ChildOf, Children},
    observer::On,
    query::{Added, Has, With, Without},
    reflect::ReflectResource,
    resource::Resource,
    schedule::{common_conditions::resource_changed, IntoScheduleConfigs},
    system::{Commands, Local, Query, Res, ResMut, SystemParam},
};
use bevy_feathers::{
    constants::{fonts, size},
    controls::{FeathersMenu, FeathersMenuButton, FeathersMenuItemCheckbox, FeathersMenuPopup},
    display::caption,
    font_styles::InheritableFont,
    theme::{InheritableThemeTextColor, ThemeBackgroundColor, ThemeBorderColor},
    tokens,
};
use bevy_math::{Rect, Vec2};
use bevy_picking::{events::PointerDragEnd, Pickable};
use bevy_reflect::{prelude::ReflectDefault, Reflect};
use bevy_scene::prelude::*;
use bevy_text::{FontSourceTemplate, FontWeight};
use bevy_ui::{
    percent, px, widget::Text, AlignItems, BorderRadius, Checked, DefaultUiCamera, Display,
    FlexDirection, GlobalZIndex, Node, Overflow, PositionType, UiRect, UiScale, UiTransform, Val,
    Val2,
};
use bevy_ui_widgets::{
    ControlOrientation, Dialog, DialogDragHandle, DialogResize, DockNode, DockNodeId,
    DockPanelContent, DockSplitChild, DockSystems, DockTree, ValueChange,
};

use super::{
    build_overlay_panels, overlay_dock_tree, InspectorPanels, OverlayDock, OverlayToolbar,
};

/// How the inspector overlay presents its panels, switched from the View menu of the overlay's
/// toolbar. Panels keep their state when it changes.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq, Reflect)]
#[reflect(Resource, Debug, Default, Clone, PartialEq)]
pub enum InspectorPresentation {
    /// Tabs of a dock that fills the window, with the app showing through the middle group.
    #[default]
    Docked,
    /// A box for each panel over the app, moved by its title bar and resized from its edges.
    Floating,
}

pub(super) fn add_floating_presentation(app: &mut App) {
    app.init_resource::<InspectorPresentation>()
        .add_systems(Update, sync_presentation_menu)
        .add_systems(
            PostUpdate,
            (
                show_presentation,
                spawn_floating_panels,
                keep_floating_panels_in_view,
                keep_toolbar_above_floating_panels,
                sync_floating_titles.run_if(resource_changed::<InspectorPanels>),
                host_panel_bodies,
            )
                .chain()
                .after(build_overlay_panels)
                .in_set(DockSystems::Panels),
        )
        .add_observer(keep_released_panel_in_view);
}

const FLOATING_MIN_SIZE: Vec2 = Vec2::new(160.0, 96.0);
const MARGIN: f32 = 8.0;
const CASCADE: f32 = 24.0;
const TITLE_HEIGHT: f32 = 28.0;

#[derive(Component, Clone, Copy, Debug, Default)]
struct FloatingPanels;

#[derive(Component, Clone, Debug, Default)]
struct FloatingPanel(String);

#[derive(Component, Clone, Debug, Default)]
struct FloatingPanelBody(String);

#[derive(Component, Clone, Debug, Default)]
struct FloatingPanelTitle(String);

#[derive(Component, Clone, Copy, Debug, Default)]
struct PresentationMenuItem(InspectorPresentation);

pub(super) fn presentation_menu() -> impl Scene {
    bsn! {
        @FeathersMenu
        Children [
            @FeathersMenuButton {
                @caption: bsn! { @caption("View") },
            }
            --
            @FeathersMenuPopup
            Children [
                @FeathersMenuItemCheckbox {
                    @caption: bsn! { @caption("Docked") },
                }
                PresentationMenuItem(InspectorPresentation::Docked)
                on(choose_presentation)
                --
                @FeathersMenuItemCheckbox {
                    @caption: bsn! { @caption("Floating") },
                }
                PresentationMenuItem(InspectorPresentation::Floating)
                on(choose_presentation)
            ]
        ]
    }
}

fn choose_presentation(
    change: On<ValueChange<bool>>,
    items: Query<&PresentationMenuItem>,
    mut presentation: ResMut<InspectorPresentation>,
) {
    if let Ok(item) = items.get(change.source) {
        presentation.set_if_neq(item.0);
    }
}

fn sync_presentation_menu(
    presentation: Res<InspectorPresentation>,
    added: Query<(), Added<PresentationMenuItem>>,
    items: Query<(Entity, &PresentationMenuItem, Has<Checked>)>,
    mut commands: Commands,
) {
    if !presentation.is_changed() && added.is_empty() {
        return;
    }
    for (item, PresentationMenuItem(shows), checked) in &items {
        match (*shows == *presentation, checked) {
            (true, false) => {
                commands.entity(item).insert(Checked);
            }
            (false, true) => {
                commands.entity(item).remove::<Checked>();
            }
            _ => {}
        }
    }
}

pub(super) fn floating_panels_scene() -> impl Scene {
    bsn! {
        FloatingPanels
        Node {
            position_type: PositionType::Absolute,
            width: percent(100),
            height: percent(100),
            display: Display::None,
        }
        Pickable::IGNORE
    }
}

fn floating_panel(key: &str, title: &str, rect: Rect) -> impl Scene {
    let marker = FloatingPanel(key.into());
    let title_marker = FloatingPanelTitle(key.into());
    let body = FloatingPanelBody(key.into());
    let title = String::from(title);
    let transform = UiTransform::from_translation(Val2::px(rect.min.x, rect.min.y));
    let size = rect.size();
    bsn! {
        marker
        Dialog
        DialogResize { min_size: FLOATING_MIN_SIZE }
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            width: {px(size.x)},
            height: {px(size.y)},
            flex_direction: FlexDirection::Column,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
        }
        transform
        ThemeBackgroundColor(tokens::PANE_BODY_BG)
        ThemeBorderColor(tokens::DIALOG_BORDER)
        InheritableThemeTextColor(tokens::TEXT_MAIN)
        Children [
            DialogDragHandle
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                flex_shrink: 0.0,
                height: px(TITLE_HEIGHT),
                padding: UiRect::horizontal(px(8)),
                border_radius: BorderRadius::top(px(3)),
                overflow: Overflow::clip_x(),
            }
            ThemeBackgroundColor(tokens::TAB_STRIP_BG)
            InheritableThemeTextColor(tokens::TAB_TEXT_SELECTED)
            InheritableFont {
                font: FontSourceTemplate::Families(fonts::SANS),
                font_size: size::MEDIUM_FONT,
                weight: FontWeight::NORMAL,
            }
            Children [
                @caption(title)
                title_marker
                Pickable::IGNORE
            ]
            --
            body
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                min_height: px(0),
                overflow: Overflow::clip(),
            }
        ]
    }
}

#[derive(SystemParam)]
struct OverlayView<'w, 's> {
    ui_camera: DefaultUiCamera<'w, 's>,
    cameras: Query<'w, 's, &'static Camera>,
    ui_scale: Option<Res<'w, UiScale>>,
}

impl OverlayView<'_, '_> {
    fn size(&self) -> Option<Vec2> {
        let camera = self.cameras.get(self.ui_camera.get()?).ok()?;
        let scale = self.ui_scale.as_ref().map_or(1.0, |scale| scale.0);
        let size = camera.logical_viewport_size()? / scale;
        (size.x > 0.0 && size.y > 0.0).then_some(size)
    }
}

fn show_presentation(
    presentation: Res<InspectorPresentation>,
    mut docks: Query<&mut Node, (With<OverlayDock>, Without<FloatingPanels>)>,
    mut layers: Query<&mut Node, (With<FloatingPanels>, Without<OverlayDock>)>,
) {
    let (dock, floating) = match *presentation {
        InspectorPresentation::Docked => (Display::Flex, Display::None),
        InspectorPresentation::Floating => (Display::None, Display::Flex),
    };
    for mut node in &mut docks {
        if node.display != dock {
            node.display = dock;
        }
    }
    for mut node in &mut layers {
        if node.display != floating {
            node.display = floating;
        }
    }
}

fn spawn_floating_panels(
    presentation: Res<InspectorPresentation>,
    layers: Query<(Entity, Option<&Children>), With<FloatingPanels>>,
    boxes: Query<&FloatingPanel>,
    panels: Res<InspectorPanels>,
    view: OverlayView,
    mut commands: Commands,
) -> Result {
    if *presentation != InspectorPresentation::Floating {
        return Ok(());
    }
    let Some(view) = view.size() else {
        return Ok(());
    };
    for (layer, children) in &layers {
        let spawned: Vec<&str> = children
            .into_iter()
            .flatten()
            .filter_map(|&child| boxes.get(child).ok())
            .map(|panel| panel.0.as_str())
            .collect();
        if panels.iter().all(|(key, _)| spawned.contains(&key)) {
            continue;
        }
        for (key, rect) in default_rects(&overlay_dock_tree(&panels)?.0, view) {
            if spawned.contains(&key.as_str()) {
                continue;
            }
            let title = panels.get(&key).map_or(key.as_str(), |panel| panel.title());
            commands
                .spawn_scene(floating_panel(&key, title, rect))
                .insert(ChildOf(layer));
        }
    }
    Ok(())
}

fn keep_floating_panels_in_view(
    view: OverlayView,
    mut seen: Local<Option<Vec2>>,
    mut boxes: Query<(&mut Node, &mut UiTransform), With<FloatingPanel>>,
) {
    let Some(view) = view.size() else {
        return;
    };
    if seen.replace(view) == Some(view) {
        return;
    }
    for (mut node, mut transform) in &mut boxes {
        let Some(rect) = box_rect(&node, &transform) else {
            continue;
        };
        let fitted = keep_in_view(rect, view);
        if fitted != rect {
            set_box_rect(&mut node, &mut transform, fitted);
        }
    }
}

fn keep_released_panel_in_view(
    drag_end: On<PointerDragEnd>,
    view: OverlayView,
    parents: Query<&ChildOf>,
    mut boxes: Query<(&mut Node, &mut UiTransform), With<FloatingPanel>>,
) {
    let target = drag_end.event_target();
    let Some(panel) = core::iter::once(target)
        .chain(parents.iter_ancestors(target))
        .find(|&entity| boxes.contains(entity))
    else {
        return;
    };
    let (Some(view), Ok((mut node, mut transform))) = (view.size(), boxes.get_mut(panel)) else {
        return;
    };
    let Some(rect) = box_rect(&node, &transform) else {
        return;
    };
    let fitted = keep_in_view(rect, view);
    if fitted != rect {
        set_box_rect(&mut node, &mut transform, fitted);
    }
}

fn keep_toolbar_above_floating_panels(
    boxes: Query<&GlobalZIndex, (With<FloatingPanel>, Without<OverlayToolbar>)>,
    mut toolbars: Query<&mut GlobalZIndex, With<OverlayToolbar>>,
) {
    let Some(top) = boxes.iter().map(|z| z.0).max() else {
        return;
    };
    for mut z in &mut toolbars {
        if z.0 <= top {
            z.0 = top + 1;
        }
    }
}

fn sync_floating_titles(
    panels: Res<InspectorPanels>,
    mut titles: Query<(&FloatingPanelTitle, &mut Text)>,
) {
    for (FloatingPanelTitle(key), mut text) in &mut titles {
        let title = panels.get(key).map_or(key.as_str(), |panel| panel.title());
        if text.0 != title {
            text.0 = title.into();
        }
    }
}

fn host_panel_bodies(
    presentation: Res<InspectorPresentation>,
    contents: Query<(Entity, &DockPanelContent, Option<&Children>)>,
    docks: Query<(), With<OverlayDock>>,
    bodies: Query<(Entity, &FloatingPanelBody, Option<&Children>)>,
    mut commands: Commands,
) {
    let floating = *presentation == InspectorPresentation::Floating;
    for (body, FloatingPanelBody(key), body_children) in &bodies {
        let Some((content, _, content_children)) = contents
            .iter()
            .find(|(_, content, _)| docks.contains(content.dock) && content.panel.as_str() == key)
        else {
            continue;
        };
        let content_children = content_children.filter(|children| !children.is_empty());
        let body_children = body_children.filter(|children| !children.is_empty());
        if let Some(fresh) = content_children {
            if let Some(stale) = body_children {
                for &child in stale {
                    commands.entity(child).despawn();
                }
            }
            if floating {
                commands.entity(body).add_children(fresh);
            }
        } else if !floating && let Some(moved) = body_children {
            commands.entity(content).add_children(moved);
        }
    }
}

/// Where the panels of `tree` start: each group takes the area it has in the dock, and its tabs
/// share that area along the side where more of them fit.
fn default_rects(tree: &DockTree, view: Vec2) -> Vec<(String, Rect)> {
    let mut rects = Vec::new();
    let area = Rect::from_corners(Vec2::splat(MARGIN), view - MARGIN);
    add_group_rects(tree, tree.root(), area, view, &mut rects);
    rects
}

fn add_group_rects(
    tree: &DockTree,
    node: DockNodeId,
    area: Rect,
    view: Vec2,
    rects: &mut Vec<(String, Rect)>,
) {
    match tree.node(node) {
        Some(DockNode::Split(split)) => {
            let along = axis(split.orientation());
            let children = split.children();
            let gaps = MARGIN * (children.len() as f32 - 1.0);
            let lengths = split_lengths(tree, children, along, area.size().dot(along) - gaps);
            let mut start = area.min;
            for (child, length) in children.iter().zip(lengths) {
                let extent = along * length;
                let end = start + extent + (area.max - start) * (Vec2::ONE - along);
                add_group_rects(
                    tree,
                    child.node,
                    Rect {
                        min: start,
                        max: end,
                    },
                    view,
                    rects,
                );
                start += extent + along * MARGIN;
            }
        }
        Some(DockNode::Leaf(leaf)) => {
            let size = area.size();
            let fits = size / FLOATING_MIN_SIZE;
            let along = if fits.x > fits.y { Vec2::X } else { Vec2::Y };
            let across = Vec2::ONE - along;
            let spare = (size - FLOATING_MIN_SIZE).dot(across).max(0.0);
            for (index, tab) in leaf.tabs().iter().enumerate() {
                let (start, length, cascade) = tile(
                    area.min.dot(along),
                    size.dot(along),
                    index,
                    leaf.tabs().len(),
                    FLOATING_MIN_SIZE.dot(along),
                );
                let min = along * start + across * (area.min + cascade.min(spare));
                let max = along * (start + length) + across * area.max;
                let rect = Rect {
                    min: min.round(),
                    max: max.round(),
                };
                rects.push((tab.panel.as_str().into(), keep_in_view(rect, view)));
            }
        }
        None => {}
    }
}

/// Shares `length` by the sizes of `children`, with at least the space their boxes need.
fn split_lengths(
    tree: &DockTree,
    children: &[DockSplitChild],
    along: Vec2,
    length: f32,
) -> Vec<f32> {
    let needed: Vec<f32> = children
        .iter()
        .map(|child| needed_size(tree, child.node).dot(along))
        .collect();
    let mut lengths: Vec<Option<f32>> = vec![None; children.len()];
    loop {
        let taken: f32 = lengths.iter().flatten().sum();
        let weights: f32 = children
            .iter()
            .zip(&lengths)
            .filter(|(_, length)| length.is_none())
            .map(|(child, _)| child.size)
            .sum();
        let share = |child: &DockSplitChild| (length - taken).max(0.0) * child.size / weights;
        let short = (0..children.len())
            .find(|&index| lengths[index].is_none() && share(&children[index]) < needed[index]);
        match short {
            Some(index) => lengths[index] = Some(needed[index]),
            None => {
                return children
                    .iter()
                    .zip(&lengths)
                    .map(|(child, length)| length.unwrap_or_else(|| share(child)))
                    .collect();
            }
        }
    }
}

fn needed_size(tree: &DockTree, node: DockNodeId) -> Vec2 {
    match tree.node(node) {
        Some(DockNode::Split(split)) => {
            let along = axis(split.orientation());
            let children = split.children();
            let sizes = children.iter().map(|child| needed_size(tree, child.node));
            let (sum, max) = sizes.fold((Vec2::ZERO, Vec2::ZERO), |(sum, max), size| {
                (sum + size, max.max(size))
            });
            let gaps = MARGIN * (children.len() as f32 - 1.0);
            along * (sum + gaps) + (Vec2::ONE - along) * max
        }
        Some(DockNode::Leaf(leaf)) if !leaf.tabs().is_empty() => FLOATING_MIN_SIZE,
        _ => Vec2::ZERO,
    }
}

fn axis(orientation: ControlOrientation) -> Vec2 {
    match orientation {
        ControlOrientation::Horizontal => Vec2::X,
        ControlOrientation::Vertical => Vec2::Y,
    }
}

fn tile(start: f32, length: f32, index: usize, count: usize, min: f32) -> (f32, f32, f32) {
    let count = count.max(1) as f32;
    let index = index as f32;
    let each = (length - MARGIN * (count - 1.0)) / count;
    if each >= min {
        return (start + index * (each + MARGIN), each, 0.0);
    }
    let step = match count > 1.0 {
        true => ((length - min) / (count - 1.0)).max(0.0),
        false => 0.0,
    };
    (start + index * step, min, index * CASCADE)
}

fn keep_in_view(rect: Rect, view: Vec2) -> Rect {
    let size = rect
        .size()
        .max(FLOATING_MIN_SIZE)
        .min(view.max(FLOATING_MIN_SIZE));
    let min = rect.min.min(view - size).max(Vec2::ZERO);
    Rect::from_corners(min, min + size)
}

fn box_rect(node: &Node, transform: &UiTransform) -> Option<Rect> {
    let (Val::Px(x), Val::Px(y), Val::Px(width), Val::Px(height)) = (
        transform.translation.x,
        transform.translation.y,
        node.width,
        node.height,
    ) else {
        return None;
    };
    Some(Rect::new(x, y, x + width, y + height))
}

fn set_box_rect(node: &mut Node, transform: &mut UiTransform, rect: Rect) {
    let size = rect.size();
    node.width = px(size.x);
    node.height = px(size.y);
    transform.translation = Val2::px(rect.min.x, rect.min.y);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        details_panel::InspectorDetailsBody,
        entity_tree::InspectorTreeView,
        overlay::{
            tests::{press, shows, single, test_app, DETAILS, ENTITIES, RESOURCES},
            InspectorPanel, InspectorPanelAppExt, InspectorPanelPlacement,
        },
        resource_list::InspectorResourceList,
    };
    use bevy_camera::{
        ComputedCameraValues, NormalizedRenderTarget, RenderTarget, RenderTargetInfo,
    };
    use bevy_ecs::{query::QueryFilter, world::World};
    use bevy_math::UVec2;
    use bevy_picking::{
        backend::HitData,
        events::{Pointer, PointerDrag, PointerDragEnd, PointerDragStart, PointerPress},
        pointer::{Location, PointerButton, PointerId},
    };
    use bevy_ui::{IsDefaultUiCamera, NodeEdge};
    use bevy_ui_widgets::{DialogPlugin, DialogResizeHandle, DockEdge};
    use bevy_window::{PrimaryWindow, Window, WindowRef, WindowResolution};

    const VIEW: Vec2 = Vec2::new(1280.0, 720.0);
    const STATS: &str = "app.stats";

    #[derive(Component, Default, Clone)]
    struct Stats;

    fn stats() -> impl Scene {
        bsn! { Stats Node }
    }

    fn camera(size: Vec2) -> Camera {
        Camera {
            computed: ComputedCameraValues {
                target_info: Some(RenderTargetInfo {
                    physical_size: UVec2::new(size.x as u32, size.y as u32),
                    scale_factor: 1.0,
                }),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn overlay_app() -> App {
        let mut app = test_app();
        app.add_plugins(DialogPlugin)
            .init_resource::<UiScale>()
            .init_resource::<bevy_picking::hover::PointerCaptureMap>();
        app.register_inspector_panel(
            STATS,
            InspectorPanel::new(
                "Stats",
                InspectorPanelPlacement::edge(DockEdge::Bottom),
                stats,
            ),
        );
        let world = app.world_mut();
        world.spawn((
            Window {
                resolution: WindowResolution::new(VIEW.x as u32, VIEW.y as u32),
                ..Default::default()
            },
            PrimaryWindow,
        ));
        world.spawn((
            camera(VIEW),
            RenderTarget::Window(WindowRef::Primary),
            IsDefaultUiCamera,
        ));
        press(&mut app);
        app
    }

    fn floating_app() -> App {
        let mut app = overlay_app();
        set_presentation(&mut app, InspectorPresentation::Floating);
        app
    }

    fn set_presentation(app: &mut App, presentation: InspectorPresentation) {
        choose(app, presentation);
        app.update();
    }

    fn menu_item(app: &mut App, presentation: InspectorPresentation) -> Entity {
        let world = app.world_mut();
        world
            .query::<(Entity, &PresentationMenuItem)>()
            .iter(world)
            .find(|(_, item)| item.0 == presentation)
            .unwrap()
            .0
    }

    fn choose(app: &mut App, presentation: InspectorPresentation) {
        let item = menu_item(app, presentation);
        let world = app.world_mut();
        let checked = world.get::<Checked>(item).is_some();
        world.trigger(ValueChange {
            source: item,
            value: !checked,
            is_final: true,
        });
        app.update();
    }

    fn checked(app: &mut App) -> Vec<InspectorPresentation> {
        let world = app.world_mut();
        world
            .query_filtered::<&PresentationMenuItem, With<Checked>>()
            .iter(world)
            .map(|item| item.0)
            .collect()
    }

    fn box_entity(app: &mut App, key: &str) -> Entity {
        let world = app.world_mut();
        world
            .query::<(Entity, &FloatingPanel)>()
            .iter(world)
            .find(|(_, panel)| panel.0 == key)
            .unwrap()
            .0
    }

    fn keys(app: &mut App) -> Vec<String> {
        let world = app.world_mut();
        let mut keys: Vec<String> = world
            .query::<&FloatingPanel>()
            .iter(world)
            .map(|panel| panel.0.clone())
            .collect();
        keys.sort();
        keys
    }

    fn sorted(keys: &[&str]) -> Vec<String> {
        let mut keys: Vec<String> = keys.iter().map(|&key| key.into()).collect();
        keys.sort();
        keys
    }

    fn rect_of(app: &mut App, key: &str) -> Rect {
        let entity = box_entity(app, key);
        let world = app.world();
        box_rect(
            world.get::<Node>(entity).unwrap(),
            world.get::<UiTransform>(entity).unwrap(),
        )
        .unwrap()
    }

    fn rects(app: &mut App) -> Vec<Rect> {
        keys(app).iter().map(|key| rect_of(app, key)).collect()
    }

    fn is_under(world: &World, entity: Entity, ancestor: Entity) -> bool {
        core::iter::successors(Some(entity), |&entity| {
            world.get::<ChildOf>(entity).map(ChildOf::parent)
        })
        .any(|entity| entity == ancestor)
    }

    fn hosted<F: QueryFilter>(app: &mut App) -> (Entity, bool, bool) {
        let content = single::<F>(app);
        let world = app.world_mut();
        let tabs: Vec<Entity> = world
            .query_filtered::<Entity, With<DockPanelContent>>()
            .iter(world)
            .collect();
        let boxes: Vec<Entity> = world
            .query_filtered::<Entity, With<FloatingPanel>>()
            .iter(world)
            .collect();
        let world = app.world();
        (
            content,
            tabs.iter().any(|&tab| is_under(world, content, tab)),
            boxes.iter().any(|&panel| is_under(world, content, panel)),
        )
    }

    fn in_box<F: QueryFilter>(app: &mut App, key: &str) -> Entity {
        let panel = box_entity(app, key);
        let world = app.world_mut();
        let matching: Vec<Entity> = world.query_filtered::<Entity, F>().iter(world).collect();
        let world = app.world();
        matching
            .into_iter()
            .find(|&entity| is_under(world, entity, panel))
            .unwrap()
    }

    fn pointer(position: Vec2) -> Pointer {
        Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: VIEW.x as u32,
                    height: VIEW.y as u32,
                },
                position,
            },
        )
    }

    fn hit(app: &mut App) -> HitData {
        HitData::new(single::<With<PrimaryWindow>>(app), 0.0, None, None)
    }

    fn drag(app: &mut App, entity: Entity, from: Vec2, distance: Vec2) {
        drag_steps(app, entity, from, &[distance]);
    }

    fn drag_steps(app: &mut App, entity: Entity, from: Vec2, steps: &[Vec2]) {
        let hit = hit(app);
        let world = app.world_mut();
        world.trigger(PointerDragStart {
            entity,
            pointer: pointer(from),
            button: PointerButton::Primary,
            hit,
        });
        let mut last = Vec2::ZERO;
        for &distance in steps {
            world.trigger(PointerDrag {
                entity,
                pointer: pointer(from + distance),
                button: PointerButton::Primary,
                distance,
                delta: distance - last,
            });
            last = distance;
        }
        world.trigger(PointerDragEnd {
            entity,
            pointer: pointer(from + last),
            button: PointerButton::Primary,
            distance: last,
        });
        app.update();
    }

    fn resize(app: &mut App, key: &str, edge: NodeEdge, distance: Vec2) {
        resize_steps(app, key, edge, &[distance]);
    }

    fn resize_steps(app: &mut App, key: &str, edge: NodeEdge, steps: &[Vec2]) {
        let panel = box_entity(app, key);
        let world = app.world_mut();
        let handle = world
            .query::<(Entity, &DialogResizeHandle, &ChildOf)>()
            .iter(world)
            .find(|(_, handle, parent)| handle.0 == edge && parent.parent() == panel)
            .unwrap()
            .0;
        let rect = rect_of(app, key);
        let from = rect.center() + rect.half_size() * edge.direction().as_vec2();
        drag_steps(app, handle, from, steps);
    }

    fn z_index(app: &mut App, key: &str) -> i32 {
        let entity = box_entity(app, key);
        app.world().get::<GlobalZIndex>(entity).unwrap().0
    }

    fn display<F: QueryFilter>(app: &mut App) -> Display {
        let entity = single::<F>(app);
        app.world().get::<Node>(entity).unwrap().display
    }

    fn inside(rect: Rect, view: Vec2) -> bool {
        rect.min.x >= 0.0 && rect.min.y >= 0.0 && rect.max.x <= view.x && rect.max.y <= view.y
    }

    #[test]
    fn switching_presentation_shows_every_registered_panel_in_both() {
        let mut app = overlay_app();
        assert_eq!(display::<With<OverlayDock>>(&mut app), Display::Flex);
        assert_eq!(display::<With<FloatingPanels>>(&mut app), Display::None);
        assert!(keys(&mut app).is_empty());
        let tree = hosted::<With<InspectorTreeView>>(&mut app);
        let resources = hosted::<With<InspectorResourceList>>(&mut app);
        let details = hosted::<With<InspectorDetailsBody>>(&mut app);
        let stats = hosted::<With<Stats>>(&mut app);
        for (_, in_tab, in_box) in [tree, resources, details, stats] {
            assert!(in_tab && !in_box);
        }

        set_presentation(&mut app, InspectorPresentation::Floating);
        assert_eq!(display::<With<OverlayDock>>(&mut app), Display::None);
        assert_eq!(display::<With<FloatingPanels>>(&mut app), Display::Flex);
        assert_eq!(
            keys(&mut app),
            sorted(&[ENTITIES, RESOURCES, DETAILS, STATS])
        );
        assert_eq!(
            in_box::<With<InspectorTreeView>>(&mut app, ENTITIES),
            tree.0
        );
        assert_eq!(
            in_box::<With<InspectorResourceList>>(&mut app, RESOURCES),
            resources.0
        );
        assert_eq!(
            in_box::<With<InspectorDetailsBody>>(&mut app, DETAILS),
            details.0
        );
        assert_eq!(in_box::<With<Stats>>(&mut app, STATS), stats.0);
        assert!(shows(&mut app, ENTITIES));
        assert!(shows(&mut app, RESOURCES));
        assert!(shows(&mut app, DETAILS));

        set_presentation(&mut app, InspectorPresentation::Docked);
        assert_eq!(display::<With<OverlayDock>>(&mut app), Display::Flex);
        assert_eq!(display::<With<FloatingPanels>>(&mut app), Display::None);
        for before in [tree, resources, details, stats] {
            assert_eq!(hosted_entity(&mut app, before.0), (true, false));
        }
        assert!(shows(&mut app, ENTITIES));
        assert!(!shows(&mut app, RESOURCES));
        assert!(shows(&mut app, DETAILS));
    }

    fn hosted_entity(app: &mut App, content: Entity) -> (bool, bool) {
        let world = app.world_mut();
        let tabs: Vec<Entity> = world
            .query_filtered::<Entity, With<DockPanelContent>>()
            .iter(world)
            .collect();
        let boxes: Vec<Entity> = world
            .query_filtered::<Entity, With<FloatingPanel>>()
            .iter(world)
            .collect();
        let world = app.world();
        (
            tabs.iter().any(|&tab| is_under(world, content, tab)),
            boxes.iter().any(|&panel| is_under(world, content, panel)),
        )
    }

    #[test]
    fn choosing_a_presentation_from_the_view_menu_switches_to_it() {
        let mut app = overlay_app();
        choose(&mut app, InspectorPresentation::Floating);
        assert_eq!(
            *app.world().resource::<InspectorPresentation>(),
            InspectorPresentation::Floating
        );
        choose(&mut app, InspectorPresentation::Docked);
        assert_eq!(
            *app.world().resource::<InspectorPresentation>(),
            InspectorPresentation::Docked
        );
    }

    #[test]
    fn the_view_menu_checks_the_current_presentation() {
        let mut app = overlay_app();
        app.update();
        assert_eq!(checked(&mut app), [InspectorPresentation::Docked]);
        choose(&mut app, InspectorPresentation::Floating);
        assert_eq!(checked(&mut app), [InspectorPresentation::Floating]);
        *app.world_mut().resource_mut::<InspectorPresentation>() = InspectorPresentation::Docked;
        app.update();
        assert_eq!(checked(&mut app), [InspectorPresentation::Docked]);
    }

    #[test]
    fn choosing_the_current_presentation_keeps_it_checked() {
        let mut app = overlay_app();
        app.update();
        choose(&mut app, InspectorPresentation::Docked);
        app.update();
        assert_eq!(
            *app.world().resource::<InspectorPresentation>(),
            InspectorPresentation::Docked
        );
        assert_eq!(checked(&mut app), [InspectorPresentation::Docked]);
    }

    #[test]
    fn the_view_menu_opens_above_the_boxes() {
        let mut app = floating_app();
        app.update();
        let popup = single::<With<FeathersMenuPopup>>(&mut app);
        let toolbar = single::<With<OverlayToolbar>>(&mut app);
        assert!(is_under(app.world(), popup, toolbar));
        app.world_mut()
            .entity_mut(popup)
            .insert(bevy_camera::visibility::Visibility::Visible);
        let body = in_box::<With<FloatingPanelBody>>(&mut app, ENTITIES);
        let position = rect_of(&mut app, ENTITIES).center();
        let hit = hit(&mut app);
        app.world_mut().trigger(PointerPress {
            entity: body,
            pointer: pointer(position),
            button: PointerButton::Primary,
            hit,
            count: 1,
        });
        app.update();
        let popup_z = app.world().get::<GlobalZIndex>(popup).unwrap().0;
        assert!(popup_z > toolbar_z(&mut app));
        for key in [ENTITIES, RESOURCES, DETAILS, STATS] {
            assert!(popup_z > z_index(&mut app, key));
        }
    }

    #[test]
    fn an_app_can_choose_the_floating_presentation_before_the_overlay_opens() {
        let mut app = test_app();
        app.add_plugins(DialogPlugin)
            .init_resource::<UiScale>()
            .insert_resource(InspectorPresentation::Floating);
        app.world_mut().spawn((
            camera(VIEW),
            RenderTarget::Window(WindowRef::Primary),
            IsDefaultUiCamera,
        ));
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        press(&mut app);
        app.update();
        assert_eq!(keys(&mut app), sorted(&[ENTITIES, RESOURCES, DETAILS]));
        assert!(shows(&mut app, ENTITIES));
        assert!(shows(&mut app, RESOURCES));
    }

    #[test]
    fn boxes_start_at_the_edges_their_panels_are_placed_at() {
        let mut app = floating_app();
        let entities = rect_of(&mut app, ENTITIES);
        let resources = rect_of(&mut app, RESOURCES);
        let details = rect_of(&mut app, DETAILS);
        let stats = rect_of(&mut app, STATS);
        assert_eq!(entities.min.x, MARGIN);
        assert_eq!(resources.min.x, MARGIN);
        assert!(entities.max.y < resources.min.y);
        assert_eq!(details.max.x, VIEW.x - MARGIN);
        assert_eq!(stats.max.y, VIEW.y - MARGIN);
        assert!(stats.min.x > entities.max.x && stats.max.x < details.min.x);
        for rect in rects(&mut app) {
            assert!(inside(rect, VIEW));
        }
    }

    #[test]
    fn a_box_starts_over_the_group_its_panel_has_in_the_dock() {
        let mut tree = DockTree::new();
        let app_view = tree.root();
        tree.set_persistent(app_view, true).unwrap();
        let (left, _) = tree.split(app_view, DockEdge::Left, "left").unwrap();
        let split = tree.parent_of(left).unwrap();
        tree.set_sizes(split, &[1.0, 3.0]).unwrap();
        tree.split(app_view, DockEdge::Bottom, "first").unwrap();
        let (bottom, _) = tree.find_panel("first").unwrap();
        tree.add_tab(bottom, "second").unwrap();

        let view = Vec2::new(424.0, 224.0) + 2.0 * MARGIN;
        let rects = default_rects(&tree, view);
        let rect = |key: &str| rects.iter().find(|(panel, _)| panel == key).unwrap().1;
        assert_eq!(rects.len(), 3);
        assert_eq!(rect("left").height(), 224.0);
        assert!(rect("left").max.x < view.x / 2.0);
        for key in ["first", "second"] {
            assert!(rect(key).min.y > view.y / 2.0);
            assert_eq!(rect(key).max.y, view.y - MARGIN);
        }
        assert_eq!(rect("second").max.x, view.x - MARGIN);
    }

    #[test]
    fn boxes_start_apart_in_small_views() {
        let mut app = floating_app();
        let world = app.world_mut();
        let (tree, _) = overlay_dock_tree(world.resource::<InspectorPanels>()).unwrap();
        for view in [Vec2::new(640.0, 480.0), Vec2::new(1280.0, 240.0)] {
            let rects = default_rects(&tree, view);
            for (index, (key, rect)) in rects.iter().enumerate() {
                assert!(inside(*rect, view), "{key} {rect:?}");
                for (other, other_rect) in &rects[index + 1..] {
                    assert!(
                        rect.intersect(*other_rect).is_empty(),
                        "{key} {rect:?} {other} {other_rect:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn dragging_the_title_bar_moves_a_box() {
        let mut app = floating_app();
        let before = rect_of(&mut app, STATS);
        let title = in_box::<With<DialogDragHandle>>(&mut app, STATS);
        drag(
            &mut app,
            title,
            before.min + Vec2::new(40.0, 10.0),
            Vec2::new(-200.0, -50.0),
        );
        let after = rect_of(&mut app, STATS);
        assert_eq!(after.min, before.min + Vec2::new(-200.0, -50.0));
        assert_eq!(after.size(), before.size());
    }

    #[test]
    fn resizing_holds_the_opposite_edge_and_stops_at_the_minimum() {
        let mut app = floating_app();
        let before = rect_of(&mut app, DETAILS);
        resize(&mut app, DETAILS, NodeEdge::Left, Vec2::new(-40.0, 0.0));
        let grown = rect_of(&mut app, DETAILS);
        assert_eq!(grown.min.x, before.min.x - 40.0);
        assert_eq!(grown.max, before.max);

        resize(
            &mut app,
            DETAILS,
            NodeEdge::TopLeft,
            Vec2::new(2000.0, 2000.0),
        );
        let shrunk = rect_of(&mut app, DETAILS);
        assert_eq!(shrunk.size(), FLOATING_MIN_SIZE);
        assert_eq!(shrunk.max, before.max);

        resize(&mut app, DETAILS, NodeEdge::Bottom, Vec2::new(0.0, -30.0));
        assert_eq!(rect_of(&mut app, DETAILS), shrunk);
    }

    #[test]
    fn pressing_a_box_brings_it_to_the_front() {
        let mut app = floating_app();
        app.update();
        let body = in_box::<With<FloatingPanelBody>>(&mut app, ENTITIES);
        assert!(z_index(&mut app, ENTITIES) < z_index(&mut app, STATS));
        let position = rect_of(&mut app, ENTITIES).center();
        let hit = hit(&mut app);
        app.world_mut().trigger(PointerPress {
            entity: body,
            pointer: pointer(position),
            button: PointerButton::Primary,
            hit,
            count: 1,
        });
        app.update();
        let front = z_index(&mut app, ENTITIES);
        for key in [RESOURCES, DETAILS, STATS] {
            assert!(z_index(&mut app, key) < front);
        }
    }

    #[test]
    fn shrinking_the_window_pulls_boxes_into_view() {
        let mut app = floating_app();
        let title = in_box::<With<DialogDragHandle>>(&mut app, DETAILS);
        let from = rect_of(&mut app, DETAILS).min + Vec2::new(40.0, 10.0);
        drag(&mut app, title, from, Vec2::new(0.0, 300.0));
        let small = Vec2::new(800.0, 400.0);
        let ui_camera = single::<With<IsDefaultUiCamera>>(&mut app);
        app.world_mut().entity_mut(ui_camera).insert(camera(small));
        app.update();
        for rect in rects(&mut app) {
            assert!(inside(rect, small), "{rect:?} is outside {small}");
        }
        assert_eq!(rect_of(&mut app, DETAILS).max.x, small.x);
        assert_eq!(rect_of(&mut app, DETAILS).max.y, small.y);
    }

    #[test]
    fn boxes_keep_their_place_when_switching_back_and_forth() {
        let mut app = floating_app();
        resize(&mut app, ENTITIES, NodeEdge::Right, Vec2::new(60.0, 0.0));
        let before = rects(&mut app);
        set_presentation(&mut app, InspectorPresentation::Docked);
        set_presentation(&mut app, InspectorPresentation::Floating);
        assert_eq!(rects(&mut app), before);
    }

    #[test]
    fn a_panel_registered_while_floating_gets_a_box() {
        let mut app = floating_app();
        app.register_inspector_panel(
            "app.more",
            InspectorPanel::new("More", InspectorPanelPlacement::within(STATS), stats),
        );
        app.update();
        assert_eq!(
            keys(&mut app),
            sorted(&[ENTITIES, RESOURCES, DETAILS, STATS, "app.more"])
        );
        let more = box_entity(&mut app, "app.more");
        let world = app.world_mut();
        let contents: Vec<Entity> = world
            .query_filtered::<Entity, With<Stats>>()
            .iter(world)
            .collect();
        assert!(contents
            .iter()
            .any(|&content| is_under(app.world(), content, more)));
        assert!(inside(rect_of(&mut app, "app.more"), VIEW));
    }

    #[test]
    fn a_panel_registered_again_while_floating_shows_its_new_title_and_content() {
        let mut app = floating_app();
        let old = in_box::<With<Stats>>(&mut app, STATS);
        app.register_inspector_panel(
            STATS,
            InspectorPanel::new(
                "Numbers",
                InspectorPanelPlacement::edge(DockEdge::Bottom),
                stats,
            ),
        );
        app.update();
        let new = in_box::<With<Stats>>(&mut app, STATS);
        assert_ne!(new, old);
        assert!(app.world().get_entity(old).is_err());
        let title = in_box::<With<FloatingPanelTitle>>(&mut app, STATS);
        assert_eq!(app.world().get::<Text>(title).unwrap().0, "Numbers");
    }

    fn toolbar_z(app: &mut App) -> i32 {
        let toolbar = single::<With<OverlayToolbar>>(app);
        app.world().get::<GlobalZIndex>(toolbar).unwrap().0
    }

    #[test]
    fn the_toolbar_stays_above_the_boxes_when_one_is_pressed() {
        let mut app = floating_app();
        app.update();
        for key in [ENTITIES, RESOURCES, DETAILS, STATS] {
            assert!(toolbar_z(&mut app) > z_index(&mut app, key));
        }
        let body = in_box::<With<FloatingPanelBody>>(&mut app, ENTITIES);
        let position = rect_of(&mut app, ENTITIES).center();
        let hit = hit(&mut app);
        app.world_mut().trigger(PointerPress {
            entity: body,
            pointer: pointer(position),
            button: PointerButton::Primary,
            hit,
            count: 1,
        });
        app.update();
        for key in [ENTITIES, RESOURCES, DETAILS, STATS] {
            assert!(toolbar_z(&mut app) > z_index(&mut app, key));
        }
    }

    #[test]
    fn a_box_let_go_outside_the_visible_area_is_pulled_back_into_view() {
        let mut app = floating_app();
        let small = Vec2::new(800.0, 400.0);
        let ui_camera = single::<With<IsDefaultUiCamera>>(&mut app);
        app.world_mut().entity_mut(ui_camera).insert(camera(small));
        app.update();
        let title = in_box::<With<DialogDragHandle>>(&mut app, DETAILS);
        let from = rect_of(&mut app, DETAILS).min + Vec2::new(40.0, 10.0);
        drag(&mut app, title, from, Vec2::new(400.0, 280.0));
        let moved = rect_of(&mut app, DETAILS);
        assert!(inside(moved, small), "{moved:?} is outside {small}");

        resize(&mut app, STATS, NodeEdge::Right, Vec2::new(1000.0, 0.0));
        let resized = rect_of(&mut app, STATS);
        assert!(inside(resized, small), "{resized:?} is outside {small}");
    }

    #[test]
    fn a_box_at_the_view_margin_can_be_resized_out_to_the_margin_and_back() {
        let mut app = floating_app();
        let edge = VIEW.x - MARGIN;
        assert_eq!(rect_of(&mut app, DETAILS).max.x, edge);
        resize(&mut app, DETAILS, NodeEdge::Right, Vec2::ZERO);
        assert_eq!(rect_of(&mut app, DETAILS).max.x, edge);
        resize(&mut app, DETAILS, NodeEdge::Right, Vec2::new(2.0, 0.0));
        assert_eq!(rect_of(&mut app, DETAILS).max.x, edge);
        resize_steps(
            &mut app,
            DETAILS,
            NodeEdge::Right,
            &[Vec2::new(-40.0, 0.0), Vec2::ZERO],
        );
        assert_eq!(rect_of(&mut app, DETAILS).max.x, edge);
    }
}
