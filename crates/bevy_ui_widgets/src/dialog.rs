use accesskit::Role;
use bevy_a11y::AccessibilityNode;
use bevy_app::{App, Plugin, Update};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    event::EntityEvent,
    hierarchy::{ChildOf, Children},
    lifecycle::{Add, Remove},
    observer::On,
    query::{With, Without},
    reflect::{ReflectComponent, ReflectEvent},
    resource::Resource,
    schedule::{common_conditions::resource_changed, IntoScheduleConfigs},
    system::{Commands, Query, Res, ResMut, Single},
};
use bevy_input_focus::tab_navigation::TabGroup;
use bevy_log::warn;
use bevy_math::Vec2;
use bevy_picking::{
    events::{PointerDrag, PointerDragEnd, PointerDragStart, PointerPress},
    pointer::PointerButton,
};
use bevy_reflect::Reflect;
use bevy_ui::{
    px, ComputedNode, GlobalZIndex, Node, PositionType, UiScale, UiTransform, Val, Val2, ZIndex,
};
use bevy_window::{PrimaryWindow, Window};

use crate::ModalDialog;

/// A dialog box. When [`ModalDialog`] is also present it traps focus and is backed by a
/// [`crate::ModalDialogBarrier`]; when absent it is a movable, non-blocking floating window.
#[derive(Component, Debug, Reflect, Clone, Default)]
#[require(AccessibilityNode(accesskit::Node::new(Role::Dialog)))]
#[require(TabGroup { order: 0, modal: false })]
#[reflect(Component)]
pub struct Dialog;

/// Event used to indicate that the dialog wants to be closed. This can happen because
/// the user clicked on the barrier, hit the escape key, or clicked the close box in the dialog
/// title. This event propagates so that the owner of the dialog can despawn it.
#[derive(EntityEvent, Clone, Debug)]
#[entity_event(propagate, auto_propagate)]
#[derive(Reflect)]
#[reflect(Event)]
pub struct RequestClose {
    /// The [`Dialog`] that triggered this event.
    #[event_target]
    pub source: Entity,
}

const FLOATING_Z_BASE: i32 = 50;
const FLOATING_Z_MAX: i32 = 89;
const SCREEN_EDGE_MARGIN: f32 = 16.;

/// Marks a region (e.g. a title bar) that drags its owning [`Dialog`].
#[derive(Component, Debug, Reflect, Clone, Default)]
#[require(DialogDragState)]
#[reflect(Component)]
pub struct DialogDragHandle;

/// Records the owning dialog's translation when a drag begins, so each drag event
/// can set an absolute position from the drag's cumulative distance.
#[derive(Component, Debug, Reflect, Clone, Default)]
#[reflect(Component)]
pub struct DialogDragState {
    /// The owning dialog's `UiTransform.translation`
    start_dialog_translation: Val2,
    /// The starting location of the drag (logical coordinates)
    start_pointer_location: Vec2,
}

/// Open floating dialogs, ordered bottom-to-top; the front-most is last.
#[derive(Resource, Default)]
pub struct DialogStack(Vec<Entity>);

impl DialogStack {
    /// Add (or move) a dialog to the front of the stack.
    fn push_top(&mut self, entity: Entity) {
        self.0.retain(|&e| e != entity);
        self.0.push(entity);
    }

    /// Remove a dialog from the stack.
    fn remove(&mut self, entity: Entity) {
        self.0.retain(|&e| e != entity);
    }
}

/// Track newly-spawned floating dialogs at the top of the stack.
fn register_dialog(
    add: On<Add<Dialog>>,
    q_dialog: Query<&Dialog, Without<ModalDialog>>,
    mut stack: ResMut<DialogStack>,
) {
    let entity = add.event_target();
    if q_dialog.contains(entity) {
        stack.push_top(entity);
    }
}

/// Drop dialogs from the stack when they despawn.
fn deregister_dialog(
    remove: On<Remove<Dialog>>,
    q_dialog: Query<&Dialog, Without<ModalDialog>>,
    mut stack: ResMut<DialogStack>,
) {
    let entity = remove.event_target();
    if q_dialog.contains(entity) {
        stack.remove(entity);
    }
}

/// Give each floating dialog a `GlobalZIndex` from its stack position, so order
/// drives both draw order and pointer-pick order.
fn sync_dialog_z(stack: Res<DialogStack>, mut commands: Commands) {
    for (index, &entity) in stack.0.iter().enumerate() {
        let z = (FLOATING_Z_BASE + index as i32).min(FLOATING_Z_MAX);
        commands.entity(entity).insert(GlobalZIndex(z));
    }
}

/// Raise a floating dialog to the front of the stack when it is pressed.
fn bring_to_front(
    press: On<PointerPress>,
    q_dialog: Query<&Dialog, Without<ModalDialog>>,
    q_parent: Query<&ChildOf>,
    mut stack: ResMut<DialogStack>,
) {
    let target = press.event_target();
    let Some(dialog) = core::iter::once(target)
        .chain(q_parent.iter_ancestors(target))
        .find(|&e| q_dialog.contains(e))
    else {
        return;
    };
    // Already on top.
    if stack.0.last() == Some(&dialog) {
        return;
    }
    stack.push_top(dialog);
}

/// Record the dialog's translation when a drag begins on its [`DialogDragHandle`].
fn dialog_drag_start(
    drag_start: On<PointerDragStart>,
    q_dialog: Query<(), With<Dialog>>,
    q_parent: Query<&ChildOf>,
    q_transform: Query<&UiTransform>,
    mut q_state: Query<&mut DialogDragState>,
    ui_scale: Res<UiScale>,
) {
    if drag_start.button != PointerButton::Primary {
        return;
    }
    // Only the handle entity itself drives the move.
    let handle = drag_start.event_target();
    let Ok(mut state) = q_state.get_mut(handle) else {
        return;
    };
    let Some(dialog) = q_parent
        .iter_ancestors(handle)
        .find(|&e| q_dialog.contains(e))
    else {
        return;
    };

    if let Ok(translation) = q_transform.get(dialog).map(|t| t.translation) {
        state.start_dialog_translation = translation;
    } else {
        warn!("Cannot get translation from dialog for dragging");
        state.start_dialog_translation = Val2::ZERO;
    }
    state.start_pointer_location = drag_start.pointer.position / ui_scale.0;
}

/// Move a dialog by dragging its [`DialogDragHandle`], positioning it at the
/// drag-start translation plus the drag's cumulative distance.
fn dialog_drag(
    drag: On<PointerDrag>,
    q_handle: Query<&DialogDragState, With<DialogDragHandle>>,
    q_dialog: Query<(), With<Dialog>>,
    q_parent: Query<&ChildOf>,
    mut q_transform: Query<&mut UiTransform>,
    ui_scale: Res<UiScale>,
    // TODO: multiple windows? dragging between them, etc
    primary_window: Single<&Window, With<PrimaryWindow>>,
) {
    if drag.button != PointerButton::Primary {
        return;
    }
    let handle = drag.event_target();
    let Ok(state) = q_handle.get(handle) else {
        return;
    };
    let Some(dialog) = q_parent
        .iter_ancestors(handle)
        .find(|&e| q_dialog.contains(e))
    else {
        return;
    };

    // `distance` is in logical pixels; a `Val::Px` translation is scaled by
    // `UiScale`, so divide that out.
    let clamped_offset = clamped_pointer_offset(
        state.start_pointer_location,
        drag.distance / ui_scale.0,
        primary_window.size() / ui_scale.0,
    );
    if let Ok(mut transform) = q_transform.get_mut(dialog)
        && let Ok(translation) = state
            .start_dialog_translation
            .try_add(Val2::px(clamped_offset.x, clamped_offset.y))
    {
        transform.translation = translation;
    }
}

fn clamped_pointer_offset(start: Vec2, distance: Vec2, bounds: Vec2) -> Vec2 {
    let margin = Vec2::splat(SCREEN_EDGE_MARGIN);
    let low = margin.min(start);
    let high = (bounds - margin).max(start);
    (start + distance).clamp(low, high) - start
}

/// Makes a [`Dialog`] resizable from handles on its edges and corners, down to
/// [`min_size`](Self::min_size).
///
/// The dialog is expected to be placed by `left` and `top` with a px `UiTransform` translation,
/// which the left and top handles shift; they do nothing when the translation is not px.
#[derive(Component, Debug, Reflect, Clone, Copy, PartialEq)]
#[reflect(Component)]
pub struct DialogResize {
    /// The smallest size the handles resize the dialog to, in logical pixels.
    pub min_size: Vec2,
}

impl Default for DialogResize {
    fn default() -> Self {
        Self {
            min_size: Vec2::new(120., 60.),
        }
    }
}

/// An edge or corner of a [`Dialog`].
#[derive(Debug, Reflect, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DialogEdge {
    /// The top edge.
    Top,
    /// The bottom edge.
    Bottom,
    /// The left edge.
    Left,
    /// The right edge.
    Right,
    /// The top left corner.
    TopLeft,
    /// The top right corner.
    TopRight,
    /// The bottom left corner.
    BottomLeft,
    /// The bottom right corner.
    BottomRight,
}

impl DialogEdge {
    /// Every edge and corner.
    pub const ALL: [DialogEdge; 8] = [
        DialogEdge::Top,
        DialogEdge::Bottom,
        DialogEdge::Left,
        DialogEdge::Right,
        DialogEdge::TopLeft,
        DialogEdge::TopRight,
        DialogEdge::BottomLeft,
        DialogEdge::BottomRight,
    ];

    /// The horizontal and vertical side the edge moves: -1 for left or top, 1 for right or
    /// bottom, and 0 for none.
    pub fn sides(self) -> (i8, i8) {
        match self {
            DialogEdge::Top => (0, -1),
            DialogEdge::Bottom => (0, 1),
            DialogEdge::Left => (-1, 0),
            DialogEdge::Right => (1, 0),
            DialogEdge::TopLeft => (-1, -1),
            DialogEdge::TopRight => (1, -1),
            DialogEdge::BottomLeft => (-1, 1),
            DialogEdge::BottomRight => (1, 1),
        }
    }

    fn nodes(self) -> Vec<Node> {
        let (x, y) = self.sides();
        match (x, y) {
            (0, _) | (_, 0) => {
                alloc::vec![strip(x, y, RESIZE_CORNER_SIZE - RESIZE_HANDLE_THICKNESS)]
            }
            _ => alloc::vec![corner_arm(x, y, true), corner_arm(x, y, false)],
        }
    }
}

fn set_side(node: &mut Node, side: i8, horizontal: bool, offset: Val) {
    match (side, horizontal) {
        (-1, true) => node.left = offset,
        (1, true) => node.right = offset,
        (-1, false) => node.top = offset,
        (_, false) => node.bottom = offset,
        _ => {}
    }
}

fn strip(x: i8, y: i8, inset: f32) -> Node {
    let mut node = Node {
        position_type: PositionType::Absolute,
        ..Default::default()
    };
    let outside = px(-RESIZE_HANDLE_THICKNESS);
    if x != 0 {
        set_side(&mut node, x, true, outside);
        node.width = px(RESIZE_HANDLE_THICKNESS);
        node.top = px(inset);
        node.bottom = px(inset);
    } else {
        set_side(&mut node, y, false, outside);
        node.height = px(RESIZE_HANDLE_THICKNESS);
        node.left = px(inset);
        node.right = px(inset);
    }
    node
}

fn corner_arm(x: i8, y: i8, horizontal: bool) -> Node {
    let mut node = Node {
        position_type: PositionType::Absolute,
        ..Default::default()
    };
    let outside = px(-RESIZE_HANDLE_THICKNESS);
    set_side(&mut node, x, true, outside);
    set_side(&mut node, y, false, outside);
    let (width, height) = match horizontal {
        true => (RESIZE_CORNER_SIZE, RESIZE_HANDLE_THICKNESS),
        false => (RESIZE_HANDLE_THICKNESS, RESIZE_CORNER_SIZE),
    };
    node.width = px(width);
    node.height = px(height);
    node
}

const RESIZE_HANDLE_THICKNESS: f32 = 6.;
const RESIZE_CORNER_SIZE: f32 = 14.;
const RESIZE_HANDLE_Z: i32 = 10;

/// A handle that resizes its parent [`Dialog`] from one edge or corner, spawned by
/// [`DialogResize`].
#[derive(Component, Debug, Reflect, Clone, Copy, PartialEq, Eq)]
#[require(DialogResizeState)]
#[reflect(Component)]
pub struct DialogResizeHandle(pub DialogEdge);

/// The owning dialog's size and translation when a resize begins.
#[derive(Component, Debug, Reflect, Clone, Default)]
#[reflect(Component)]
pub struct DialogResizeState {
    start_translation: Val2,
    start_size: Vec2,
    start_pointer_location: Vec2,
    active: bool,
}

fn spawn_resize_handles(
    add: On<Add<DialogResize>>,
    q_dialog: Query<(), With<Dialog>>,
    mut commands: Commands,
) {
    let dialog = add.event_target();
    if !q_dialog.contains(dialog) {
        return;
    }
    for edge in DialogEdge::ALL {
        for node in edge.nodes() {
            commands.spawn((
                DialogResizeHandle(edge),
                node,
                ZIndex(RESIZE_HANDLE_Z),
                ChildOf(dialog),
            ));
        }
    }
}

fn despawn_resize_handles(
    remove: On<Remove<DialogResize>>,
    q_children: Query<&Children>,
    q_handles: Query<(), With<DialogResizeHandle>>,
    mut commands: Commands,
) {
    let Ok(children) = q_children.get(remove.event_target()) else {
        return;
    };
    for &child in children {
        if q_handles.contains(child) {
            commands.entity(child).try_despawn();
        }
    }
}

fn dialog_resize_start(
    mut drag_start: On<PointerDragStart>,
    mut q_handle: Query<(&ChildOf, &mut DialogResizeState), With<DialogResizeHandle>>,
    q_dialog: Query<(&UiTransform, &Node, &ComputedNode), (With<Dialog>, With<DialogResize>)>,
    ui_scale: Res<UiScale>,
) {
    let handle = drag_start.event_target();
    let Ok((parent, mut state)) = q_handle.get_mut(handle) else {
        return;
    };
    drag_start.propagate(false);
    state.active = false;
    if drag_start.button != PointerButton::Primary {
        return;
    }
    let Ok((transform, node, computed)) = q_dialog.get(parent.parent()) else {
        return;
    };
    let laid_out = computed.size() * computed.inverse_scale_factor();
    let size = |set: Val, laid_out: f32| match (laid_out > 0., set) {
        (true, _) => laid_out,
        (false, Val::Px(set)) => set,
        (false, _) => 0.,
    };
    state.start_translation = transform.translation;
    state.start_size = Vec2::new(size(node.width, laid_out.x), size(node.height, laid_out.y));
    state.start_pointer_location = drag_start.pointer.position / ui_scale.0;
    state.active = true;
}

fn dialog_resize(
    mut drag: On<PointerDrag>,
    q_handle: Query<(&DialogResizeHandle, &ChildOf, &DialogResizeState)>,
    mut q_dialog: Query<(&DialogResize, &mut Node, &mut UiTransform), With<Dialog>>,
    ui_scale: Res<UiScale>,
    primary_window: Single<&Window, With<PrimaryWindow>>,
) {
    let handle = drag.event_target();
    let Ok((DialogResizeHandle(edge), parent, state)) = q_handle.get(handle) else {
        return;
    };
    drag.propagate(false);
    if drag.button != PointerButton::Primary || !state.active {
        return;
    }
    let Ok((resize, mut node, mut transform)) = q_dialog.get_mut(parent.parent()) else {
        return;
    };
    let delta = clamped_pointer_offset(
        state.start_pointer_location,
        drag.distance / ui_scale.0,
        primary_window.size() / ui_scale.0,
    );
    let (sx, sy) = edge.sides();
    let (min_x, max_x) = length_bounds(resize.min_size.x, node.min_width, node.max_width);
    let (min_y, max_y) = length_bounds(resize.min_size.y, node.min_height, node.max_height);
    let (width, shift_x) = resized(sx, state.start_size.x, delta.x, min_x, max_x);
    let (height, shift_y) = resized(sy, state.start_size.y, delta.y, min_y, max_y);
    if sx < 0 || sy < 0 {
        let Ok(translation) = state.start_translation.try_add(Val2::px(shift_x, shift_y)) else {
            return;
        };
        if transform.translation != translation {
            transform.translation = translation;
        }
    }
    if sx != 0 && node.width != px(width) {
        node.width = px(width);
    }
    if sy != 0 && node.height != px(height) {
        node.height = px(height);
    }
}

fn length_bounds(min_size: f32, min: Val, max: Val) -> (f32, f32) {
    let lower = match min {
        Val::Px(min) => min_size.max(min),
        _ => min_size,
    };
    let upper = match max {
        Val::Px(max) => max.max(lower),
        _ => f32::INFINITY,
    };
    (lower, upper)
}

fn resized(side: i8, start: f32, delta: f32, min: f32, max: f32) -> (f32, f32) {
    match side {
        1 => ((start + delta).clamp(min, max), 0.),
        -1 => {
            let length = (start - delta).clamp(min, max);
            (length, start - length)
        }
        _ => (start, 0.),
    }
}

fn dialog_resize_end(
    mut drag_end: On<PointerDragEnd>,
    mut q_state: Query<&mut DialogResizeState, With<DialogResizeHandle>>,
) {
    if let Ok(mut state) = q_state.get_mut(drag_end.event_target()) {
        drag_end.propagate(false);
        state.active = false;
    }
}

/// Plugin that adds the observers and systems for the [`Dialog`] widget.
pub struct DialogPlugin;

impl Plugin for DialogPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<DialogStack>()
            .add_observer(register_dialog)
            .add_observer(deregister_dialog)
            .add_observer(dialog_drag_start)
            .add_observer(dialog_drag)
            .add_observer(bring_to_front)
            .add_observer(spawn_resize_handles)
            .add_observer(despawn_resize_handles)
            .add_observer(dialog_resize_start)
            .add_observer(dialog_resize)
            .add_observer(dialog_resize_end)
            .add_systems(
                Update,
                sync_dialog_z.run_if(resource_changed::<DialogStack>),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::TaskPoolPlugin;
    use bevy_asset::{AssetApp, AssetPlugin};
    use bevy_camera::{
        Camera, ComputedCameraValues, NormalizedRenderTarget, RenderTarget, RenderTargetInfo,
    };
    use bevy_math::{Rect, UVec2};
    use bevy_picking::{
        backend::HitData,
        events::Pointer,
        pointer::{Location, PointerId},
    };
    use bevy_ui::{UiGlobalTransform, UiPlugin, UiTargetCamera};
    use bevy_window::WindowResolution;

    const SIZE: UVec2 = UVec2::new(400, 300);
    const START: Vec2 = Vec2::new(100., 100.);
    const DIALOG: Vec2 = Vec2::new(120., 80.);
    const MIN: Vec2 = Vec2::new(60., 40.);
    const TITLE_HEIGHT: f32 = 20.;

    struct Fixture {
        app: App,
        window: Entity,
        root: Entity,
        dialog: Entity,
        title: Entity,
        corner: Entity,
        scale: f32,
    }

    fn fixture() -> Fixture {
        fixture_with(1., Node::default())
    }

    fn fixture_with(scale: f32, extra: Node) -> Fixture {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            bevy_transform::TransformPlugin,
            bevy_text::TextPlugin,
            UiPlugin,
            DialogPlugin,
        ))
        .init_asset::<bevy_image::Image>()
        .init_asset::<bevy_image::TextureAtlasLayout>()
        .init_resource::<bevy_picking::hover::HoverMap>()
        .init_resource::<bevy_picking::events::PointerState>()
        .add_message::<bevy_picking::pointer::PointerInput>()
        .add_message::<bevy_picking::backend::PointerHits>()
        .init_resource::<bevy_time::Time<bevy_time::Real>>()
        .insert_resource(UiScale(scale));
        let world = app.world_mut();
        let window = world
            .spawn((
                Window {
                    resolution: WindowResolution::new(SIZE.x, SIZE.y),
                    ..Default::default()
                },
                PrimaryWindow,
            ))
            .id();
        let camera = world
            .spawn((
                Camera {
                    computed: ComputedCameraValues {
                        target_info: Some(RenderTargetInfo {
                            physical_size: SIZE,
                            scale_factor: 1.0,
                        }),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                RenderTarget::None { size: SIZE },
            ))
            .id();
        let root = world
            .spawn((
                UiTargetCamera(camera),
                Node {
                    width: px(SIZE.x as f32 / scale),
                    height: px(SIZE.y as f32 / scale),
                    ..Default::default()
                },
            ))
            .id();
        let dialog = world
            .spawn((
                Dialog,
                DialogResize { min_size: MIN },
                Node {
                    position_type: PositionType::Absolute,
                    left: px(START.x),
                    top: px(START.y),
                    width: px(DIALOG.x),
                    height: px(DIALOG.y),
                    border: bevy_ui::UiRect::all(px(1)),
                    ..extra
                },
                ChildOf(root),
            ))
            .id();
        let title = world
            .spawn((
                DialogDragHandle,
                Node {
                    width: bevy_ui::percent(100),
                    height: px(TITLE_HEIGHT),
                    ..Default::default()
                },
                ChildOf(dialog),
            ))
            .id();
        let corner = world
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    right: px(0),
                    top: px(0),
                    width: px(16),
                    height: px(16),
                    ..Default::default()
                },
                ChildOf(dialog),
            ))
            .id();
        app.update();
        app.update();
        Fixture {
            app,
            window,
            root,
            dialog,
            title,
            corner,
            scale,
        }
    }

    fn pointer(position: Vec2) -> Pointer {
        Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: SIZE.x,
                    height: SIZE.y,
                },
                position,
            },
        )
    }

    fn drag_steps(f: &mut Fixture, target: Entity, from: Vec2, steps: &[Vec2]) {
        let hit = HitData::new(f.window, 0.0, None, None);
        f.app.world_mut().trigger(PointerDragStart {
            entity: target,
            pointer: pointer(from),
            button: PointerButton::Primary,
            hit,
        });
        f.app.update();
        let mut last = Vec2::ZERO;
        for &distance in steps {
            f.app.world_mut().trigger(PointerDrag {
                entity: target,
                pointer: pointer(from + distance),
                button: PointerButton::Primary,
                distance,
                delta: distance - last,
            });
            last = distance;
            f.app.update();
        }
        f.app.world_mut().trigger(PointerDragEnd {
            entity: target,
            pointer: pointer(from + last),
            button: PointerButton::Primary,
            distance: last,
        });
        f.app.update();
    }

    fn handles(f: &mut Fixture, owner: Entity) -> Vec<(Entity, DialogEdge)> {
        let world = f.app.world_mut();
        world
            .query::<(Entity, &DialogResizeHandle, &ChildOf)>()
            .iter(world)
            .filter(|(.., parent)| parent.parent() == owner)
            .map(|(entity, handle, _)| (entity, handle.0))
            .collect()
    }

    fn handle(f: &mut Fixture, edge: DialogEdge) -> Entity {
        let dialog = f.dialog;
        handles(f, dialog)
            .into_iter()
            .find(|(_, found)| *found == edge)
            .unwrap()
            .0
    }

    fn rect_of(f: &Fixture, entity: Entity) -> Rect {
        let world = f.app.world();
        let node = world.get::<ComputedNode>(entity).unwrap();
        let transform = world.get::<UiGlobalTransform>(entity).unwrap();
        let scale = node.inverse_scale_factor();
        Rect::from_center_size(transform.translation * scale, node.size() * scale)
    }

    fn rect(f: &Fixture) -> Rect {
        rect_of(f, f.dialog)
    }

    fn resize(f: &mut Fixture, edge: DialogEdge, distance: Vec2) -> Rect {
        let handle = handle(f, edge);
        let before = rect(f);
        let (x, y) = edge.sides();
        let start = before.center() + before.half_size() * Vec2::new(x.into(), y.into());
        let scale = f.scale;
        drag_steps(f, handle, start * scale, &[distance * scale]);
        rect(f)
    }

    fn assert_rect(actual: Rect, min: Vec2, size: Vec2) {
        assert!(
            (actual.min - min).abs().max_element() < 0.01
                && (actual.size() - size).abs().max_element() < 0.01,
            "{actual:?} is not at {min} with size {size}"
        );
    }

    fn window_rect(f: &Fixture) -> Rect {
        Rect::from_corners(Vec2::ZERO, SIZE.as_vec2() / f.scale)
    }

    fn place(f: &mut Fixture, left: f32, top: f32) {
        let mut node = f.app.world_mut().get_mut::<Node>(f.dialog).unwrap();
        node.left = px(left);
        node.top = px(top);
        f.app.update();
    }

    #[test]
    fn a_resizable_dialog_has_handles_for_each_edge_and_corner() {
        let mut f = fixture();
        let dialog = f.dialog;
        let mut edges: Vec<DialogEdge> = handles(&mut f, dialog)
            .into_iter()
            .map(|(_, edge)| edge)
            .collect();
        edges.sort_by_key(|edge| DialogEdge::ALL.iter().position(|e| e == edge));
        edges.dedup();
        assert_eq!(edges, DialogEdge::ALL);
        assert_rect(rect(&f), START, DIALOG);
    }

    #[test]
    fn each_edge_moves_only_its_own_side() {
        let cases = [
            (
                DialogEdge::Right,
                Vec2::new(30., 5.),
                START,
                DIALOG + Vec2::new(30., 0.),
            ),
            (
                DialogEdge::Bottom,
                Vec2::new(5., 15.),
                START,
                DIALOG + Vec2::new(0., 15.),
            ),
            (
                DialogEdge::Left,
                Vec2::new(-20., 5.),
                START - Vec2::new(20., 0.),
                DIALOG + Vec2::new(20., 0.),
            ),
            (
                DialogEdge::Top,
                Vec2::new(5., -10.),
                START - Vec2::new(0., 10.),
                DIALOG + Vec2::new(0., 10.),
            ),
            (
                DialogEdge::BottomRight,
                Vec2::new(10., 12.),
                START,
                DIALOG + Vec2::new(10., 12.),
            ),
            (
                DialogEdge::TopLeft,
                Vec2::new(-8., -6.),
                START - Vec2::new(8., 6.),
                DIALOG + Vec2::new(8., 6.),
            ),
        ];
        for (edge, distance, min, size) in cases {
            let mut f = fixture();
            assert_rect(resize(&mut f, edge, distance), min, size);
        }
    }

    #[test]
    fn resizing_follows_every_step_of_a_drag() {
        let mut f = fixture();
        let handle = handle(&mut f, DialogEdge::Left);
        let from = Vec2::new(START.x, START.y + 40.);
        let steps = [Vec2::new(-5., 0.), Vec2::new(-12., 0.), Vec2::new(-30., 0.)];
        let hit = HitData::new(f.window, 0.0, None, None);
        f.app.world_mut().trigger(PointerDragStart {
            entity: handle,
            pointer: pointer(from),
            button: PointerButton::Primary,
            hit,
        });
        f.app.update();
        for distance in steps {
            f.app.world_mut().trigger(PointerDrag {
                entity: handle,
                pointer: pointer(from + distance),
                button: PointerButton::Primary,
                distance,
                delta: distance,
            });
            f.app.update();
            assert_rect(
                rect(&f),
                START + Vec2::new(distance.x, 0.),
                DIALOG - Vec2::new(distance.x, 0.),
            );
        }
    }

    #[test]
    fn left_and_top_resizes_stop_at_the_minimum_with_the_far_edge_fixed() {
        let mut f = fixture();
        let resized = resize(&mut f, DialogEdge::Left, Vec2::new(200., 0.));
        assert_rect(
            resized,
            Vec2::new(START.x + DIALOG.x - MIN.x, START.y),
            Vec2::new(MIN.x, DIALOG.y),
        );
        let mut f = fixture();
        let resized = resize(&mut f, DialogEdge::Top, Vec2::new(0., 150.));
        assert_rect(
            resized,
            Vec2::new(START.x, START.y + DIALOG.y - MIN.y),
            Vec2::new(DIALOG.x, MIN.y),
        );
    }

    #[test]
    fn left_and_top_resizes_stop_at_the_nodes_own_limits_with_the_far_edge_fixed() {
        let limits = Node {
            max_width: px(150),
            min_width: px(100),
            max_height: px(110),
            ..Default::default()
        };
        let mut f = fixture_with(1., limits.clone());
        let resized = resize(&mut f, DialogEdge::Left, Vec2::new(-80., 0.));
        assert_rect(
            resized,
            Vec2::new(START.x + DIALOG.x - 150., START.y),
            Vec2::new(150., DIALOG.y),
        );
        let mut f = fixture_with(1., limits.clone());
        let resized = resize(&mut f, DialogEdge::Left, Vec2::new(60., 0.));
        assert_rect(
            resized,
            Vec2::new(START.x + DIALOG.x - 100., START.y),
            Vec2::new(100., DIALOG.y),
        );
        let mut f = fixture_with(1., limits);
        let resized = resize(&mut f, DialogEdge::Top, Vec2::new(0., -60.));
        assert_rect(
            resized,
            Vec2::new(START.x, START.y + DIALOG.y - 110.),
            Vec2::new(DIALOG.x, 110.),
        );
    }

    #[test]
    fn resizing_under_a_ui_scale_moves_the_edge_with_the_pointer() {
        let mut f = fixture_with(2., Node::default());
        let resized = resize(&mut f, DialogEdge::Left, Vec2::new(-20., 0.));
        assert_rect(
            resized,
            START - Vec2::new(20., 0.),
            DIALOG + Vec2::new(20., 0.),
        );
        let resized = resize(&mut f, DialogEdge::TopLeft, Vec2::new(-10., -15.));
        assert_rect(
            resized,
            START - Vec2::new(30., 15.),
            DIALOG + Vec2::new(30., 15.),
        );
    }

    #[test]
    fn a_dialog_without_resize_has_no_handles_and_keeps_its_size() {
        let mut f = fixture();
        let dialog = f.dialog;
        f.app
            .world_mut()
            .entity_mut(dialog)
            .remove::<DialogResize>();
        f.app.update();
        assert!(handles(&mut f, dialog).is_empty());
        let title = f.title;
        drag_steps(
            &mut f,
            title,
            START + Vec2::new(10., 5.),
            &[Vec2::new(30., 20.)],
        );
        assert_rect(rect(&f), START + Vec2::new(30., 20.), DIALOG);
        let node = f.app.world().get::<Node>(f.dialog).unwrap();
        assert_eq!((node.width, node.height), (px(DIALOG.x), px(DIALOG.y)));
    }

    #[test]
    fn resize_on_an_entity_that_is_not_a_dialog_spawns_no_handles() {
        let mut f = fixture();
        let root = f.root;
        let plain = f
            .app
            .world_mut()
            .spawn((DialogResize::default(), Node::default(), ChildOf(root)))
            .id();
        f.app.update();
        assert!(handles(&mut f, plain).is_empty());
    }

    #[test]
    fn removing_resize_keeps_the_handles_of_a_nested_dialog() {
        let mut f = fixture();
        let dialog = f.dialog;
        let nested = f
            .app
            .world_mut()
            .spawn((
                Dialog,
                DialogResize::default(),
                Node::default(),
                ChildOf(dialog),
            ))
            .id();
        f.app.update();
        let nested_handles = handles(&mut f, nested).len();
        assert!(nested_handles > 0);
        f.app
            .world_mut()
            .entity_mut(dialog)
            .remove::<DialogResize>();
        f.app.update();
        assert!(handles(&mut f, dialog).is_empty());
        assert_eq!(handles(&mut f, nested).len(), nested_handles);
    }

    #[test]
    fn the_handles_lie_on_the_border_and_outside_so_a_corner_control_is_not_covered() {
        let mut f = fixture();
        let dialog = f.dialog;
        let content = rect(&f).inflate(-1.);
        let corner = rect_of(&f, f.corner);
        for (handle, edge) in handles(&mut f, dialog) {
            let area = rect_of(&f, handle);
            let inside = area.intersect(content);
            assert!(
                inside.is_empty() || inside.width() < 0.01 || inside.height() < 0.01,
                "{edge:?} reaches into the content: {area:?}"
            );
            let over = area.intersect(corner);
            assert!(
                over.is_empty() || over.width() < 0.01 || over.height() < 0.01,
                "{edge:?} covers the corner control"
            );
            assert!(
                !area.intersect(rect(&f)).is_empty(),
                "{edge:?} is off the border"
            );
        }
    }

    fn assert_title_reachable(f: &Fixture) {
        let title = rect_of(f, f.title);
        let window = window_rect(f);
        let visible = title.intersect(window);
        assert!(
            title.min.y >= 0.
                && title.min.y <= window.max.y
                && visible.width() >= SCREEN_EDGE_MARGIN
                && visible.height() >= TITLE_HEIGHT.min(SCREEN_EDGE_MARGIN),
            "title bar {title:?} cannot be reached"
        );
    }

    #[test]
    fn dragging_and_resizing_keep_the_title_bar_in_the_window() {
        let far = 1000.;
        for distance in [
            Vec2::new(-far, -far),
            Vec2::new(far, far),
            Vec2::new(far, -far),
            Vec2::new(-far, far),
        ] {
            let mut f = fixture();
            let title = f.title;
            drag_steps(&mut f, title, START + Vec2::new(10., 5.), &[distance]);
            assert_title_reachable(&f);
        }
        for (edge, distance) in [
            (DialogEdge::Top, Vec2::new(0., -far)),
            (DialogEdge::TopLeft, Vec2::new(-far, -far)),
            (DialogEdge::Right, Vec2::new(far, 0.)),
            (DialogEdge::Left, Vec2::new(-far, 0.)),
            (DialogEdge::Bottom, Vec2::new(0., far)),
        ] {
            let mut f = fixture();
            resize(&mut f, edge, distance);
            assert_title_reachable(&f);
            let title = rect_of(&f, f.title);
            assert!(
                title.intersect(window_rect(&f)) == title,
                "{edge:?} left the title bar {title:?} partly outside the window"
            );
        }
    }

    #[test]
    fn dragging_under_a_ui_scale_keeps_the_title_bar_in_the_window() {
        let far = 1000.;
        for distance in [Vec2::new(far, far), Vec2::new(-far, -far)] {
            let mut f = fixture_with(2., Node::default());
            let title = f.title;
            let from = (START + Vec2::new(10., 5.)) * f.scale;
            drag_steps(&mut f, title, from, &[distance]);
            assert_title_reachable(&f);
        }
    }

    #[test]
    fn grabbing_a_handle_near_the_window_edge_does_not_move_that_edge() {
        let window = SIZE.as_vec2();
        let near = 5.;
        let cases = [
            (
                DialogEdge::Left,
                Vec2::new(near, START.y),
                Vec2::new(-1., 0.),
            ),
            (
                DialogEdge::Right,
                Vec2::new(window.x - near - DIALOG.x, START.y),
                Vec2::new(1., 0.),
            ),
            (
                DialogEdge::Top,
                Vec2::new(START.x, near),
                Vec2::new(0., -1.),
            ),
            (
                DialogEdge::Bottom,
                Vec2::new(START.x, window.y - near - DIALOG.y),
                Vec2::new(0., 1.),
            ),
        ];
        for (edge, min, distance) in cases {
            for distance in [Vec2::ZERO, distance] {
                let mut f = fixture();
                place(&mut f, min.x, min.y);
                assert_rect(rect(&f), min, DIALOG);
                assert_rect(resize(&mut f, edge, distance), min, DIALOG);
            }
        }
    }

    #[test]
    fn dragging_a_title_bar_near_the_window_edge_moves_with_the_pointer() {
        let mut f = fixture();
        let top = 2.;
        place(&mut f, START.x, top);
        let title = f.title;
        drag_steps(
            &mut f,
            title,
            Vec2::new(START.x + 10., top + 6.),
            &[Vec2::new(5., 0.), Vec2::new(5., -1.)],
        );
        assert_rect(rect(&f), Vec2::new(START.x + 5., top), DIALOG);
    }

    #[test]
    fn left_and_top_handles_do_nothing_when_the_translation_is_not_px() {
        for edge in [
            DialogEdge::Left,
            DialogEdge::Top,
            DialogEdge::TopLeft,
            DialogEdge::TopRight,
        ] {
            let mut f = fixture();
            let dialog = f.dialog;
            f.app
                .world_mut()
                .entity_mut(dialog)
                .insert(UiTransform::from_translation(Val2::new(
                    Val::Vw(2.),
                    Val::Vw(2.),
                )));
            f.app.update();
            let before = rect(&f);
            let after = resize(&mut f, edge, Vec2::new(-20., -20.));
            assert_rect(after, before.min, before.size());
        }
        let mut f = fixture();
        let dialog = f.dialog;
        f.app
            .world_mut()
            .entity_mut(dialog)
            .insert(UiTransform::from_translation(Val2::new(
                Val::Vw(2.),
                Val::Vw(2.),
            )));
        f.app.update();
        let before = rect(&f);
        let after = resize(&mut f, DialogEdge::Right, Vec2::new(30., 0.));
        assert_rect(after, before.min, before.size() + Vec2::new(30., 0.));
    }
}
