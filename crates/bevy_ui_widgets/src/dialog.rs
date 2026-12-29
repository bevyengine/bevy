use accesskit::Role;
use bevy_a11y::AccessibilityNode;
use bevy_app::{App, Plugin, PostUpdate, Update};
use bevy_ecs::{
    change_detection::Mut,
    component::Component,
    entity::Entity,
    event::EntityEvent,
    hierarchy::{ChildOf, Children},
    lifecycle::{Add, Remove},
    observer::On,
    query::{Has, With, Without},
    reflect::{ReflectComponent, ReflectEvent},
    resource::Resource,
    schedule::{common_conditions::resource_changed, IntoScheduleConfigs},
    system::{Commands, Query, Res, ResMut, SystemParam},
};
use bevy_input_focus::tab_navigation::TabGroup;
use bevy_log::warn;
use bevy_math::{IVec2, Rect, Vec2};
use bevy_picking::{
    events::{PointerDrag, PointerDragEnd, PointerDragStart, PointerPress},
    pointer::PointerButton,
};
use bevy_reflect::Reflect;
use bevy_ui::{
    px, ComputedNode, ComputedUiRenderTargetInfo, FixedNode, GlobalZIndex, Node, NodeEdge,
    PositionType, UiGlobalTransform, UiScale, UiSystems, UiTransform, Val, Val2, ZIndex,
};
use bevy_window::{PrimaryWindow, Window};

use crate::ModalDialog;

/// A dialog box. When [`ModalDialog`] is also present it traps focus and is backed by a
/// [`crate::ModalDialogBarrier`]; when absent it is a movable, non-blocking floating window.
///
/// Add a [`DialogDragHandle`] to a descendant such as a title bar to move the dialog by dragging,
/// and [`DialogResize`] to the dialog to resize it from its edges and corners.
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
    start_rect: Option<Rect>,
}

/// Keeps a [`Dialog`] inside its parent node's padding box and the viewport, or the viewport
/// alone for a root or [`FixedNode`] dialog, inset by [`margin`](Self::margin).
///
/// Drags and resizes stop there. When the area shrinks the dialog moves back in and, with
/// [`DialogResize`], shrinks to its minimum size. A dialog placed by px `left` and `top` follows
/// the viewport in the same frame; other changes apply a frame later.
///
/// Shrinking writes the new size to `Node::width` and `Node::height` in pixels. A size set in
/// `Auto`, `Vw`, `Vh` or another unit is lost, and does not come back when the area grows.
#[derive(Component, Debug, Reflect, Clone, Copy, PartialEq, Default)]
#[reflect(Component)]
pub struct DialogKeepInView {
    /// The space kept between the dialog and the edges of the area, in logical pixels.
    pub margin: f32,
}

#[derive(SystemParam)]
struct DialogBounds<'w, 's> {
    q_geometry: Query<'w, 's, (&'static ComputedNode, &'static UiGlobalTransform)>,
    q_container: Query<
        'w,
        's,
        (
            &'static ComputedUiRenderTargetInfo,
            Option<&'static ChildOf>,
            Has<FixedNode>,
        ),
    >,
}

impl DialogBounds<'_, '_> {
    /// The border box of `dialog` in the viewport, or `None` before it has a size.
    fn rect(&self, dialog: Entity) -> Option<Rect> {
        self.box_rect(dialog, ComputedNode::border_box)
            .filter(|rect| rect.size().cmpgt(Vec2::ZERO).all())
    }

    /// The part of the viewport `dialog` has to stay in, with `margin` taken off each edge.
    fn bounds(&self, dialog: Entity, margin: f32) -> Option<Rect> {
        self.area(dialog, margin).map(|(_, area)| area)
    }

    /// The same as [`Self::bounds`], with the point that the `left` and `top` of `dialog` start from.
    fn area(&self, dialog: Entity, margin: f32) -> Option<(Vec2, Rect)> {
        let (target, parent, fixed) = self.q_container.get(dialog).ok()?;
        let viewport = Rect::from_corners(Vec2::ZERO, target.logical_size());
        let parent = parent.filter(|_| !fixed).map(ChildOf::parent);
        let (origin, area) = match parent.and_then(|parent| self.container(parent)) {
            Some((origin, area)) => (origin, area.intersect(viewport)),
            None => (Vec2::ZERO, viewport),
        };
        let size = area.size();
        if !(size.is_finite() && size.cmpgt(Vec2::ZERO).all()) {
            return None;
        }
        let margin = if margin.is_finite() { margin } else { 0. };
        let inset = Vec2::select(
            size.cmpgt(Vec2::splat(2. * margin)),
            Vec2::splat(margin),
            Vec2::ZERO,
        );
        Some((
            origin,
            Rect {
                min: area.min + inset,
                max: area.max - inset,
            },
        ))
    }

    /// The padding box of `parent` in the viewport, and its top left corner after scrolling.
    fn container(&self, parent: Entity) -> Option<(Vec2, Rect)> {
        let (node, _) = self.q_geometry.get(parent).ok()?;
        let area = self.box_rect(parent, ComputedNode::padding_box)?;
        let scroll = node.scroll_position * node.inverse_scale_factor();
        Some((area.min - scroll, area))
    }

    /// The box of `entity` that `area` returns, in the viewport.
    fn box_rect(&self, entity: Entity, area: fn(&ComputedNode) -> Rect) -> Option<Rect> {
        let (node, transform) = self.q_geometry.get(entity).ok()?;
        Some(node.logical_rect(transform, area(node)))
    }
}

/// Where a dialog with px `left` and `top` will be after layout, relative to its container.
///
/// `node` and `transform` are the values set for this frame. `computed` is from the last layout, and
/// gives the size on an axis that is `Auto`. Returns `None` for a dialog placed any other way.
fn placed_rect(node: &Node, transform: &UiTransform, computed: &ComputedNode) -> Option<Rect> {
    if node.position_type != PositionType::Absolute
        || node.right != Val::Auto
        || node.bottom != Val::Auto
    {
        return None;
    }
    let (Val::Px(left), Val::Px(top), Val::Px(margin_left), Val::Px(margin_top)) =
        (node.left, node.top, node.margin.left, node.margin.top)
    else {
        return None;
    };
    let (Val::Px(x), Val::Px(y)) = (transform.translation.x, transform.translation.y) else {
        return None;
    };
    let laid_out = computed.size() * computed.inverse_scale_factor();
    let length = |set: Val, laid_out: f32| match set {
        Val::Px(set) => Some(set),
        Val::Auto if laid_out > 0. => Some(laid_out),
        _ => None,
    };
    let size = Vec2::new(
        length(node.width, laid_out.x)?,
        length(node.height, laid_out.y)?,
    );
    let min = Vec2::new(left + margin_left + x, top + margin_top + y);
    Some(Rect {
        min,
        max: min + size,
    })
}

/// Moves `rect` into `bounds`, and shrinks it down to `min_size` if it is larger than `bounds`.
fn fit(rect: Rect, bounds: Rect, min_size: Vec2) -> Rect {
    let size = rect.size().min(bounds.size()).max(min_size);
    let min = rect.min.min(bounds.max - size).max(bounds.min);
    Rect {
        min,
        max: min + size,
    }
}

const FIT_TOLERANCE: f32 = 0.01;

/// Changes `node` and `transform` so that a dialog that is at `rect` ends up inside `area`.
///
/// Both rectangles are in logical pixels of the viewport. The size only changes with `resize`, which
/// has the minimum size. A changed size is written in pixels, whatever unit it was set in.
fn fit_dialog(
    rect: Rect,
    area: Rect,
    resize: Option<&DialogResize>,
    mut node: Mut<Node>,
    mut transform: Mut<UiTransform>,
) {
    let min_size = match resize {
        Some(resize) => Vec2::new(
            length_bounds(resize.min_size.x, node.min_width, node.max_width).0,
            length_bounds(resize.min_size.y, node.min_height, node.max_height).0,
        ),
        None => rect.size(),
    };
    let fitted = fit(rect, area, min_size);
    let shift = fitted.min - rect.min;
    if shift.abs().max_element() > FIT_TOLERANCE
        && let Ok(translation) = transform.translation.try_add(Val2::px(shift.x, shift.y))
    {
        transform.translation = translation;
    }
    let shrinks = |set: Val, fitted: f32, current: f32| {
        fitted < current - FIT_TOLERANCE
            && !matches!(set, Val::Px(set) if set <= fitted + FIT_TOLERANCE)
    };
    if shrinks(node.width, fitted.width(), rect.width()) {
        node.width = px(fitted.width());
    }
    if shrinks(node.height, fitted.height(), rect.height()) {
        node.height = px(fitted.height());
    }
}

fn keep_placed_dialogs_in_view(
    mut q_dialog: Query<
        (
            Entity,
            &DialogKeepInView,
            Option<&DialogResize>,
            &ComputedNode,
            &mut Node,
            &mut UiTransform,
        ),
        With<Dialog>,
    >,
    bounds: DialogBounds,
) {
    for (dialog, keep, resize, computed, node, transform) in &mut q_dialog {
        let Some((origin, area)) = bounds.area(dialog, keep.margin) else {
            continue;
        };
        let Some(placed) = placed_rect(&node, &transform, computed) else {
            continue;
        };
        let rect = Rect {
            min: origin + placed.min,
            max: origin + placed.max,
        };
        fit_dialog(rect, area, resize, node, transform);
    }
}

fn keep_dialogs_in_view(
    mut q_dialog: Query<
        (
            Entity,
            &DialogKeepInView,
            Option<&DialogResize>,
            &mut Node,
            &mut UiTransform,
        ),
        With<Dialog>,
    >,
    bounds: DialogBounds,
) {
    for (dialog, keep, resize, node, transform) in &mut q_dialog {
        let (Some(area), Some(rect)) = (bounds.bounds(dialog, keep.margin), bounds.rect(dialog))
        else {
            continue;
        };
        fit_dialog(rect, area, resize, node, transform);
    }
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
    bounds: DialogBounds,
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
    state.start_rect = bounds.rect(dialog);
}

/// Move a dialog by dragging its [`DialogDragHandle`], positioning it at the
/// drag-start translation plus the drag's cumulative distance.
fn dialog_drag(
    drag: On<PointerDrag>,
    q_handle: Query<&DialogDragState, With<DialogDragHandle>>,
    q_dialog: Query<(), With<Dialog>>,
    q_parent: Query<&ChildOf>,
    mut q_transform: Query<&mut UiTransform>,
    q_keep: Query<&DialogKeepInView>,
    bounds: DialogBounds,
    ui_scale: Res<UiScale>,
    // TODO: multiple windows? dragging between them, etc
    primary_window: Query<&Window, With<PrimaryWindow>>,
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
    let offset = drag.distance / ui_scale.0;
    let area = q_keep
        .get(dialog)
        .ok()
        .and_then(|keep| Some((state.start_rect?, bounds.bounds(dialog, keep.margin)?)));
    let clamped_offset = match area {
        Some((start, area)) => offset.min(area.max - start.max).max(area.min - start.min),
        None => {
            let Ok(window) = primary_window.single() else {
                return;
            };
            clamped_pointer_offset(
                state.start_pointer_location,
                offset,
                window.size() / ui_scale.0,
            )
        }
    };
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

fn handle_nodes(edge: NodeEdge) -> Vec<Node> {
    let IVec2 { x, y } = edge.direction();
    if edge.is_corner() {
        alloc::vec![corner_arm(x, y, true), corner_arm(x, y, false)]
    } else {
        alloc::vec![strip(x, y, RESIZE_CORNER_SIZE - RESIZE_HANDLE_THICKNESS)]
    }
}

fn set_side(node: &mut Node, side: i32, horizontal: bool, offset: Val) {
    match (side, horizontal) {
        (-1, true) => node.left = offset,
        (1, true) => node.right = offset,
        (-1, false) => node.top = offset,
        (_, false) => node.bottom = offset,
        _ => {}
    }
}

fn strip(x: i32, y: i32, inset: f32) -> Node {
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

fn corner_arm(x: i32, y: i32, horizontal: bool) -> Node {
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
pub struct DialogResizeHandle(pub NodeEdge);

/// The owning dialog's size and translation when a resize begins.
#[derive(Component, Debug, Reflect, Clone, Default)]
#[reflect(Component)]
pub struct DialogResizeState {
    start_translation: Val2,
    start_size: Vec2,
    start_pointer_location: Vec2,
    start_rect: Option<Rect>,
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
    for edge in NodeEdge::ALL {
        for node in handle_nodes(edge) {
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
    bounds: DialogBounds,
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
    state.start_rect = bounds.rect(parent.parent());
    state.active = true;
}

fn dialog_resize(
    mut drag: On<PointerDrag>,
    q_handle: Query<(&DialogResizeHandle, &ChildOf, &DialogResizeState)>,
    mut q_dialog: Query<
        (
            &DialogResize,
            &mut Node,
            &mut UiTransform,
            Option<&DialogKeepInView>,
        ),
        With<Dialog>,
    >,
    bounds: DialogBounds,
    ui_scale: Res<UiScale>,
    primary_window: Query<&Window, With<PrimaryWindow>>,
) {
    let handle = drag.event_target();
    let Ok((DialogResizeHandle(edge), parent, state)) = q_handle.get(handle) else {
        return;
    };
    drag.propagate(false);
    if drag.button != PointerButton::Primary || !state.active {
        return;
    }
    let dialog = parent.parent();
    let Ok((resize, mut node, mut transform, keep)) = q_dialog.get_mut(dialog) else {
        return;
    };
    let area = keep.and_then(|keep| Some((state.start_rect?, bounds.bounds(dialog, keep.margin)?)));
    let delta = match area {
        Some(_) => drag.distance / ui_scale.0,
        None => {
            let Ok(window) = primary_window.single() else {
                return;
            };
            clamped_pointer_offset(
                state.start_pointer_location,
                drag.distance / ui_scale.0,
                window.size() / ui_scale.0,
            )
        }
    };
    let IVec2 { x: sx, y: sy } = edge.direction();
    let (min_x, mut max_x) = length_bounds(resize.min_size.x, node.min_width, node.max_width);
    let (min_y, mut max_y) = length_bounds(resize.min_size.y, node.min_height, node.max_height);
    if let Some((start, area)) = area {
        max_x = max_x
            .min(room(sx, start.min.x, start.max.x, area.min.x, area.max.x))
            .max(min_x);
        max_y = max_y
            .min(room(sy, start.min.y, start.max.y, area.min.y, area.max.y))
            .max(min_y);
    }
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

fn room(side: i32, start_min: f32, start_max: f32, area_min: f32, area_max: f32) -> f32 {
    match side {
        1 => area_max - start_min,
        -1 => start_max - area_min,
        _ => f32::INFINITY,
    }
}

fn resized(side: i32, start: f32, delta: f32, min: f32, max: f32) -> (f32, f32) {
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
            )
            .add_systems(
                PostUpdate,
                (
                    keep_placed_dialogs_in_view
                        .after(UiSystems::Propagate)
                        .before(UiSystems::Layout),
                    keep_dialogs_in_view.in_set(UiSystems::PostLayout),
                ),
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
    use bevy_ecs::change_detection::DetectChangesMut;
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
        camera: Entity,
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
            camera,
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

    fn handles(f: &mut Fixture, owner: Entity) -> Vec<(Entity, NodeEdge)> {
        let world = f.app.world_mut();
        world
            .query::<(Entity, &DialogResizeHandle, &ChildOf)>()
            .iter(world)
            .filter(|(.., parent)| parent.parent() == owner)
            .map(|(entity, handle, _)| (entity, handle.0))
            .collect()
    }

    fn handle(f: &mut Fixture, edge: NodeEdge) -> Entity {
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

    fn resize(f: &mut Fixture, edge: NodeEdge, distance: Vec2) -> Rect {
        let handle = handle(f, edge);
        let before = rect(f);
        let start = before.center() + before.half_size() * edge.direction().as_vec2();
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
        let mut edges: Vec<NodeEdge> = handles(&mut f, dialog)
            .into_iter()
            .map(|(_, edge)| edge)
            .collect();
        edges.sort_by_key(|edge| NodeEdge::ALL.iter().position(|e| e == edge));
        edges.dedup();
        assert_eq!(edges, NodeEdge::ALL);
        assert_rect(rect(&f), START, DIALOG);
    }

    #[test]
    fn each_edge_moves_only_its_own_side() {
        let cases = [
            (
                NodeEdge::Right,
                Vec2::new(30., 5.),
                START,
                DIALOG + Vec2::new(30., 0.),
            ),
            (
                NodeEdge::Bottom,
                Vec2::new(5., 15.),
                START,
                DIALOG + Vec2::new(0., 15.),
            ),
            (
                NodeEdge::Left,
                Vec2::new(-20., 5.),
                START - Vec2::new(20., 0.),
                DIALOG + Vec2::new(20., 0.),
            ),
            (
                NodeEdge::Top,
                Vec2::new(5., -10.),
                START - Vec2::new(0., 10.),
                DIALOG + Vec2::new(0., 10.),
            ),
            (
                NodeEdge::BottomRight,
                Vec2::new(10., 12.),
                START,
                DIALOG + Vec2::new(10., 12.),
            ),
            (
                NodeEdge::TopLeft,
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
        let handle = handle(&mut f, NodeEdge::Left);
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
        let resized = resize(&mut f, NodeEdge::Left, Vec2::new(200., 0.));
        assert_rect(
            resized,
            Vec2::new(START.x + DIALOG.x - MIN.x, START.y),
            Vec2::new(MIN.x, DIALOG.y),
        );
        let mut f = fixture();
        let resized = resize(&mut f, NodeEdge::Top, Vec2::new(0., 150.));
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
        let resized = resize(&mut f, NodeEdge::Left, Vec2::new(-80., 0.));
        assert_rect(
            resized,
            Vec2::new(START.x + DIALOG.x - 150., START.y),
            Vec2::new(150., DIALOG.y),
        );
        let mut f = fixture_with(1., limits.clone());
        let resized = resize(&mut f, NodeEdge::Left, Vec2::new(60., 0.));
        assert_rect(
            resized,
            Vec2::new(START.x + DIALOG.x - 100., START.y),
            Vec2::new(100., DIALOG.y),
        );
        let mut f = fixture_with(1., limits);
        let resized = resize(&mut f, NodeEdge::Top, Vec2::new(0., -60.));
        assert_rect(
            resized,
            Vec2::new(START.x, START.y + DIALOG.y - 110.),
            Vec2::new(DIALOG.x, 110.),
        );
    }

    #[test]
    fn resizing_under_a_ui_scale_moves_the_edge_with_the_pointer() {
        let mut f = fixture_with(2., Node::default());
        let resized = resize(&mut f, NodeEdge::Left, Vec2::new(-20., 0.));
        assert_rect(
            resized,
            START - Vec2::new(20., 0.),
            DIALOG + Vec2::new(20., 0.),
        );
        let resized = resize(&mut f, NodeEdge::TopLeft, Vec2::new(-10., -15.));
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
            (NodeEdge::Top, Vec2::new(0., -far)),
            (NodeEdge::TopLeft, Vec2::new(-far, -far)),
            (NodeEdge::Right, Vec2::new(far, 0.)),
            (NodeEdge::Left, Vec2::new(-far, 0.)),
            (NodeEdge::Bottom, Vec2::new(0., far)),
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
            (NodeEdge::Left, Vec2::new(near, START.y), Vec2::new(-1., 0.)),
            (
                NodeEdge::Right,
                Vec2::new(window.x - near - DIALOG.x, START.y),
                Vec2::new(1., 0.),
            ),
            (NodeEdge::Top, Vec2::new(START.x, near), Vec2::new(0., -1.)),
            (
                NodeEdge::Bottom,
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
            NodeEdge::Left,
            NodeEdge::Top,
            NodeEdge::TopLeft,
            NodeEdge::TopRight,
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
        let after = resize(&mut f, NodeEdge::Right, Vec2::new(30., 0.));
        assert_rect(after, before.min, before.size() + Vec2::new(30., 0.));
    }

    const MARGIN: f32 = 4.;

    fn keep_in_view(f: &mut Fixture) {
        let dialog = f.dialog;
        f.app
            .world_mut()
            .entity_mut(dialog)
            .insert(DialogKeepInView { margin: MARGIN });
        f.app.update();
    }

    fn resize_root(f: &mut Fixture, size: Vec2) {
        let mut node = f.app.world_mut().get_mut::<Node>(f.root).unwrap();
        node.width = px(size.x);
        node.height = px(size.y);
        f.app.update();
        f.app.update();
    }

    #[test]
    fn dragging_past_each_edge_stops_at_the_margin() {
        let far = 1000.;
        let window = SIZE.as_vec2();
        for (distance, min) in [
            (Vec2::new(-far, 0.), Vec2::new(MARGIN, START.y)),
            (
                Vec2::new(far, 0.),
                Vec2::new(window.x - MARGIN - DIALOG.x, START.y),
            ),
            (Vec2::new(0., -far), Vec2::new(START.x, MARGIN)),
            (
                Vec2::new(0., far),
                Vec2::new(START.x, window.y - MARGIN - DIALOG.y),
            ),
        ] {
            let mut f = fixture();
            keep_in_view(&mut f);
            let title = f.title;
            drag_steps(&mut f, title, START + Vec2::new(10., 5.), &[distance]);
            assert_rect(rect(&f), min, DIALOG);
        }
    }

    #[test]
    fn dragging_back_from_past_an_edge_follows_the_pointer() {
        let mut f = fixture();
        keep_in_view(&mut f);
        let title = f.title;
        drag_steps(
            &mut f,
            title,
            START + Vec2::new(10., 5.),
            &[Vec2::new(-1000., 0.), Vec2::new(-50., 0.)],
        );
        assert_rect(rect(&f), START - Vec2::new(50., 0.), DIALOG);
    }

    #[test]
    fn resizing_past_an_edge_stops_at_the_margin_and_never_below_the_minimum() {
        let far = 1000.;
        let window = SIZE.as_vec2();
        let cases = [
            (
                NodeEdge::Right,
                Vec2::new(far, 0.),
                START,
                Vec2::new(window.x - MARGIN - START.x, DIALOG.y),
            ),
            (
                NodeEdge::Left,
                Vec2::new(-far, 0.),
                Vec2::new(MARGIN, START.y),
                Vec2::new(START.x + DIALOG.x - MARGIN, DIALOG.y),
            ),
            (
                NodeEdge::Top,
                Vec2::new(0., -far),
                Vec2::new(START.x, MARGIN),
                Vec2::new(DIALOG.x, START.y + DIALOG.y - MARGIN),
            ),
            (
                NodeEdge::BottomRight,
                Vec2::new(far, far),
                START,
                window - Vec2::splat(MARGIN) - START,
            ),
            (
                NodeEdge::Right,
                Vec2::new(-far, 0.),
                START,
                Vec2::new(MIN.x, DIALOG.y),
            ),
            (
                NodeEdge::TopLeft,
                Vec2::new(far, far),
                START + DIALOG - MIN,
                MIN,
            ),
        ];
        for (edge, distance, min, size) in cases {
            let mut f = fixture();
            keep_in_view(&mut f);
            assert_rect(resize(&mut f, edge, distance), min, size);
        }
    }

    #[test]
    fn shrinking_the_container_moves_the_dialog_in_then_shrinks_it_to_the_minimum() {
        let mut f = fixture();
        keep_in_view(&mut f);
        let container = Vec2::new(200., 150.);
        resize_root(&mut f, container);
        assert_rect(rect(&f), container - Vec2::splat(MARGIN) - DIALOG, DIALOG);
        let container = Vec2::new(100., 70.);
        resize_root(&mut f, container);
        assert_rect(
            rect(&f),
            Vec2::splat(MARGIN),
            container - Vec2::splat(2. * MARGIN),
        );
        resize_root(&mut f, Vec2::new(40., 30.));
        assert_rect(rect(&f), Vec2::splat(MARGIN), MIN);
    }

    fn placed(left: Val, top: Val) -> Node {
        Node {
            position_type: PositionType::Absolute,
            left,
            top,
            width: px(DIALOG.x),
            height: px(DIALOG.y),
            ..Default::default()
        }
    }

    fn spawn_kept(f: &mut Fixture, node: Node, parent: Option<Entity>) -> Entity {
        let camera = f.camera;
        let mut dialog = f.app.world_mut().spawn((
            Dialog,
            DialogKeepInView { margin: MARGIN },
            UiTargetCamera(camera),
            node,
        ));
        if let Some(parent) = parent {
            dialog.insert(ChildOf(parent));
        }
        let dialog = dialog.id();
        f.app.update();
        f.app.update();
        dialog
    }

    fn set_viewport(f: &mut Fixture, size: UVec2) {
        let camera = f.camera;
        f.app
            .world_mut()
            .get_mut::<Camera>(camera)
            .unwrap()
            .computed
            .target_info = Some(RenderTargetInfo {
            physical_size: size,
            scale_factor: 1.0,
        });
        f.app.update();
    }

    fn drag_far(f: &mut Fixture, dialog: Entity, distance: Vec2) {
        let title = f
            .app
            .world_mut()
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
        f.app.update();
        let from = rect_of(f, dialog).min + Vec2::new(10., 5.);
        drag_steps(f, title, from * f.scale, &[distance]);
    }

    #[test]
    fn shrinking_the_viewport_moves_a_root_dialog_in_the_same_frame() {
        let mut f = fixture();
        let dialog = spawn_kept(&mut f, placed(px(START.x), px(START.y)), None);
        assert_rect(rect_of(&f, dialog), START, DIALOG);
        let small = UVec2::new(200, 150);
        set_viewport(&mut f, small);
        assert_rect(
            rect_of(&f, dialog),
            small.as_vec2() - Vec2::splat(MARGIN) - DIALOG,
            DIALOG,
        );
    }

    #[test]
    fn shrinking_the_viewport_moves_a_dialog_in_a_full_size_parent_in_the_same_frame() {
        let mut f = fixture();
        let camera = f.camera;
        let parent = f
            .app
            .world_mut()
            .spawn((
                UiTargetCamera(camera),
                Node {
                    width: bevy_ui::percent(100),
                    height: bevy_ui::percent(100),
                    ..Default::default()
                },
            ))
            .id();
        let dialog = spawn_kept(&mut f, placed(px(START.x), px(START.y)), Some(parent));
        let small = UVec2::new(200, 150);
        set_viewport(&mut f, small);
        assert_rect(
            rect_of(&f, dialog),
            small.as_vec2() - Vec2::splat(MARGIN) - DIALOG,
            DIALOG,
        );
    }

    #[test]
    fn a_dialog_anchored_by_right_or_a_percentage_follows_its_anchor_when_the_viewport_shrinks() {
        let anchored_right = Node {
            position_type: PositionType::Absolute,
            right: px(20),
            top: px(START.y),
            width: px(DIALOG.x),
            height: px(DIALOG.y),
            ..Default::default()
        };
        let small = UVec2::new(300, 300);
        for (node, left) in [
            (anchored_right, small.x as f32 - 20. - DIALOG.x),
            (
                placed(bevy_ui::percent(50), px(START.y)),
                small.x as f32 / 2.,
            ),
        ] {
            let mut f = fixture();
            let dialog = spawn_kept(&mut f, node, None);
            set_viewport(&mut f, small);
            assert_rect(rect_of(&f, dialog), Vec2::new(left, START.y), DIALOG);
            f.app.update();
            assert_rect(rect_of(&f, dialog), Vec2::new(left, START.y), DIALOG);
        }
    }

    #[test]
    fn an_empty_viewport_or_parent_leaves_the_dialog_alone() {
        let mut f = fixture();
        let dialog = spawn_kept(&mut f, placed(px(START.x), px(START.y)), None);
        set_viewport(&mut f, UVec2::ZERO);
        f.app.update();
        set_viewport(&mut f, SIZE);
        f.app.update();
        assert_rect(rect_of(&f, dialog), START, DIALOG);

        let mut f = fixture();
        keep_in_view(&mut f);
        resize_root(&mut f, Vec2::ZERO);
        assert_rect(rect(&f), START, DIALOG);
    }

    #[test]
    fn a_dialog_that_layout_cannot_shrink_is_not_rewritten_every_frame() {
        let mut f = fixture_with(
            1.,
            Node {
                min_width: Val::Vw(50.),
                ..Default::default()
            },
        );
        keep_in_view(&mut f);
        resize_root(&mut f, Vec2::new(150., 150.));
        f.app.update();
        let ticks = |f: &Fixture| {
            let entity = f.app.world().entity(f.dialog);
            (
                entity.get_change_ticks::<Node>().unwrap().changed,
                entity.get_change_ticks::<UiTransform>().unwrap().changed,
            )
        };
        let settled = ticks(&f);
        f.app.update();
        f.app.update();
        assert_eq!(ticks(&f), settled);
    }

    #[test]
    fn a_dialog_whose_node_is_written_every_frame_is_still_kept_in_view() {
        let mut f = fixture();
        f.app
            .add_systems(Update, |mut q_node: Query<&mut Node, With<Dialog>>| {
                for mut node in &mut q_node {
                    node.set_changed();
                }
            });
        keep_in_view(&mut f);
        let container = Vec2::new(200., 150.);
        resize_root(&mut f, container);
        assert_rect(rect(&f), container - Vec2::splat(MARGIN) - DIALOG, DIALOG);
    }

    #[test]
    fn a_non_finite_or_oversized_margin_falls_back_to_the_unpadded_area() {
        for margin in [f32::NAN, f32::INFINITY, 300.] {
            let mut f = fixture();
            let dialog = f.dialog;
            f.app
                .world_mut()
                .entity_mut(dialog)
                .insert(DialogKeepInView { margin });
            f.app.update();
            let title = f.title;
            drag_steps(
                &mut f,
                title,
                START + Vec2::new(10., 5.),
                &[Vec2::new(-1000., -1000.)],
            );
            assert_rect(rect(&f), Vec2::ZERO, DIALOG);
        }
    }

    #[test]
    fn a_fixed_dialog_is_kept_in_the_viewport_not_its_parent() {
        let mut f = fixture();
        let root = f.root;
        let dialog = spawn_kept(&mut f, placed(px(START.x), px(START.y)), Some(root));
        f.app.world_mut().entity_mut(dialog).insert(FixedNode);
        resize_root(&mut f, Vec2::new(50., 50.));
        assert_rect(rect_of(&f, dialog), START, DIALOG);
        drag_far(&mut f, dialog, Vec2::new(1000., 0.));
        assert_rect(
            rect_of(&f, dialog),
            Vec2::new(SIZE.x as f32 - MARGIN - DIALOG.x, START.y),
            DIALOG,
        );
    }

    #[test]
    fn a_parent_border_bounds_the_dialog_and_its_padding_does_not() {
        let mut f = fixture();
        let camera = f.camera;
        let border = 10.;
        let parent = f
            .app
            .world_mut()
            .spawn((
                UiTargetCamera(camera),
                Node {
                    width: px(300),
                    height: px(250),
                    border: bevy_ui::UiRect::all(px(border)),
                    padding: bevy_ui::UiRect::all(px(5)),
                    ..Default::default()
                },
            ))
            .id();
        let dialog = spawn_kept(&mut f, placed(px(START.x), px(START.y)), Some(parent));
        assert_rect(rect_of(&f, dialog), START + Vec2::splat(border), DIALOG);
        drag_far(&mut f, dialog, Vec2::new(-1000., -1000.));
        assert_rect(rect_of(&f, dialog), Vec2::splat(border + MARGIN), DIALOG);
        drag_far(&mut f, dialog, Vec2::new(1000., 1000.));
        assert_rect(
            rect_of(&f, dialog),
            Vec2::new(300., 250.) - Vec2::splat(border + MARGIN) - DIALOG,
            DIALOG,
        );
    }

    #[test]
    fn dragging_and_resizing_under_a_ui_scale_stop_at_the_margin() {
        let mut f = fixture_with(2., Node::default());
        keep_in_view(&mut f);
        let view = window_rect(&f).max;
        let (title, scale) = (f.title, f.scale);
        drag_steps(
            &mut f,
            title,
            (START + Vec2::new(10., 5.)) * scale,
            &[Vec2::splat(1000.)],
        );
        assert_rect(rect(&f), view - Vec2::splat(MARGIN) - DIALOG, DIALOG);
        let resized = resize(&mut f, NodeEdge::TopLeft, Vec2::splat(-1000.));
        assert_rect(
            resized,
            Vec2::splat(MARGIN),
            view - Vec2::splat(2. * MARGIN),
        );
    }

    #[test]
    fn a_dialog_without_resize_that_is_too_big_keeps_its_size_at_the_top_left() {
        let mut f = fixture();
        let dialog = f.dialog;
        f.app
            .world_mut()
            .entity_mut(dialog)
            .remove::<DialogResize>();
        keep_in_view(&mut f);
        resize_root(&mut f, Vec2::new(100., 70.));
        assert_rect(rect(&f), Vec2::splat(MARGIN), DIALOG);
    }

    #[test]
    fn a_dialog_without_keep_in_view_stays_put_when_the_container_shrinks() {
        let mut f = fixture();
        resize_root(&mut f, Vec2::new(100., 70.));
        assert_rect(rect(&f), START, DIALOG);
    }
}
