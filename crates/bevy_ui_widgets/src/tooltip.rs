//! Tooltips that show when the mouse pointer rests on an entity or input focus moves to it.
//!
//! [`Tooltip`] decides when a tooltip shows and hides. [`TooltipPopup`] places the popup next to
//! the entity and links it to the entity's [`AccessibilityNode`] as its description.

use core::{cmp::Reverse, time::Duration};

use accesskit::{NodeId, Role};
use bevy_a11y::AccessibilityNode;
use bevy_app::{App, Plugin, PostUpdate, PreUpdate};
use bevy_camera::{Camera, NormalizedRenderTarget, RenderTarget};
use bevy_ecs::{
    component::Component,
    entity::{ContainsEntity, Entities, Entity, EntityHashMap},
    event::EntityEvent,
    hierarchy::{ChildOf, Children},
    lifecycle::{Discard, Remove},
    message::MessageReader,
    observer::On,
    query::{Added, Changed, Has, Or, With},
    reflect::{ReflectComponent, ReflectEvent, ReflectResource},
    relationship::RelationshipTarget,
    resource::Resource,
    schedule::{common_conditions::any_with_component, IntoScheduleConfigs, SystemCondition},
    system::{Commands, Local, Query, Res, ResMut, SystemParam},
};
use bevy_input::{
    keyboard::{KeyCode, KeyboardInput},
    ButtonState,
};
use bevy_input_focus::{InputFocus, InputFocusSystems, InputFocusVisible};
use bevy_math::{FloatOrd, Vec2};
use bevy_picking::{
    backend::{HitData, PointerHits},
    hover::HoverMap,
    pointer::{
        Location, PointerAction, PointerId, PointerInput, PointerLocation, PointerPressState,
    },
    Pickable, PickingSystems,
};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_time::{Real, Time};
use bevy_ui::{
    ComputedNode, ComputedUiTargetCamera, DefaultUiCamera, GlobalZIndex, InteractionDisabled,
    OverrideClip, UiScale,
};
use bevy_window::{PrimaryWindow, Window};

use crate::{
    popover::{
        position_popover, Popover, PopoverAlign, PopoverAnchor, PopoverPlacement, PopoverSide,
    },
    ImeSystems,
};

/// Adds a tooltip to an entity. The tooltip shows when the player rests the mouse pointer on the
/// entity, or moves input focus to it with a keyboard or gamepad.
///
/// This component decides when the tooltip shows and hides, but does not draw anything.
/// [`TooltipPlugin`] triggers [`ShowTooltip`] on the entity when the tooltip should appear and
/// [`HideTooltip`] when it should go away. A widget library, or your own observers of those
/// events, spawn and despawn the popup, and [`TooltipPopup`] places it next to the entity.
/// [`TooltipDelays`] sets how long the player waits before a tooltip shows.
///
/// ```
/// use bevy_ecs::system::Commands;
/// use bevy_ui_widgets::{Button, Tooltip};
///
/// fn spawn_save_button(mut commands: Commands) {
///     commands.spawn((Button, Tooltip::new("Save the scene")));
/// }
/// ```
///
/// Hovering a child of the entity shows the entity's tooltip, unless the child has a tooltip of
/// its own. Only one tooltip shows at a time, and the mouse pointer wins over input focus.
/// Holding a mouse button keeps tooltips hidden, so dragging a slider across other controls shows
/// nothing. A click, a scroll or Escape hides the tooltip until the pointer or focus moves to
/// another entity. The tooltip also hides when the pointer or focus moves away, when the window
/// loses the pointer or focus, and when the entity is despawned.
///
/// Entities with [`InteractionDisabled`] still show their tooltips, which is a good place to say
/// why they are disabled. A tooltip that is already shown hides when its entity becomes disabled.
///
/// Input focus only shows tooltips of UI nodes, and only while [`InputFocusVisible`] is `true`.
/// Many games keep tooltips hidden in gamepad menus until the player presses a button to show
/// them. [`ShowTooltip`] explains how to build that.
#[derive(Component, Clone, Debug, PartialEq, Reflect)]
#[reflect(Component, Default, Clone, Debug, PartialEq)]
pub struct Tooltip {
    /// The text of the tooltip. When this is `None`, the styling layer shows the entity's
    /// accessible label instead.
    pub text: Option<String>,
    /// The side of the entity where the tooltip is shown when there is room for it.
    pub side: PopoverSide,
    /// Overrides both [`TooltipDelays::hover_warmup`] and [`TooltipDelays::focus_warmup`] for
    /// this tooltip.
    pub warmup: Option<Duration>,
    /// Whether the tooltip also shows when the entity has input focus, which is how keyboard and
    /// gamepad players reach it. The mouse pointer shows the tooltip either way.
    ///
    /// This is `true` by default, so menus navigated with a gamepad show tooltips without extra
    /// setup. With a mouse and keyboard, tooltips that pop up while the player tabs through a form
    /// tend to get in the way, so you will likely want this `false` while the player uses a mouse
    /// and keyboard, and `true` while they use a gamepad.
    pub show_on_focus: bool,
}

impl Default for Tooltip {
    /// A tooltip showing the entity's accessible label above the entity.
    fn default() -> Self {
        Self {
            text: None,
            side: PopoverSide::Top,
            warmup: None,
            show_on_focus: true,
        }
    }
}

impl Tooltip {
    /// A tooltip showing `text` above the entity. It shows on hover and on input focus, after
    /// the warmups in [`TooltipDelays`].
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            ..Self::default()
        }
    }
}

/// How long tooltips wait before they show.
///
/// [`TooltipPlugin`] adds this resource with the default delays. Change it to tune every tooltip
/// in the app, or set [`Tooltip::warmup`] to change one tooltip.
#[derive(Resource, Clone, Debug, PartialEq, Reflect)]
#[reflect(Resource, Default, Clone, Debug, PartialEq)]
pub struct TooltipDelays {
    /// How long the mouse pointer has to rest on an entity before its tooltip shows.
    pub hover_warmup: Duration,
    /// How long an entity has to keep input focus before its tooltip shows.
    pub focus_warmup: Duration,
    /// For this long after a tooltip hides, the next one shows right away instead of waiting for
    /// its warmup, so the player can sweep across a row of buttons and read each tooltip.
    pub cooldown: Duration,
}

impl Default for TooltipDelays {
    fn default() -> Self {
        Self {
            hover_warmup: Duration::from_millis(500),
            focus_warmup: Duration::from_millis(500),
            cooldown: Duration::from_millis(300),
        }
    }
}

/// Triggered on an entity with a [`Tooltip`] when its tooltip should show. Observe it to spawn the
/// popup, and observe [`HideTooltip`] to despawn it. Changing the [`Tooltip`] while it is shown
/// does not trigger this again, so the popup has to follow those changes itself.
///
/// You can also trigger this event yourself. Many games keep tooltips hidden in gamepad menus
/// until the player presses a button to show the tooltip of the focused control. To do that, set
/// [`Tooltip::show_on_focus`] to `false`, trigger [`ShowTooltip`] on the focused entity when the
/// button is pressed, and trigger [`HideTooltip`] when it is pressed again or focus moves on.
/// [`TooltipPlugin`] does not keep track of tooltips shown this way, so it will not hide them for
/// you.
///
/// ```
/// use bevy_ecs::prelude::*;
/// use bevy_input::gamepad::{Gamepad, GamepadButton};
/// use bevy_input_focus::InputFocus;
/// use bevy_ui::ComputedUiTargetCamera;
/// use bevy_ui_widgets::{popover::PopoverAnchor, HideTooltip, ShowTooltip};
///
/// fn toggle_focused_tooltip(
///     gamepads: Query<&Gamepad>,
///     focus: Res<InputFocus>,
///     target_cameras: Query<&ComputedUiTargetCamera>,
///     mut shown: Local<Option<Entity>>,
///     mut commands: Commands,
/// ) {
///     if !gamepads
///         .iter()
///         .any(|gamepad| gamepad.just_pressed(GamepadButton::North))
///     {
///         return;
///     }
///     if let Some(entity) = shown.take() {
///         commands.trigger(HideTooltip { entity });
///     } else if let Some(entity) = focus.get() {
///         commands.trigger(ShowTooltip {
///             entity,
///             anchor: PopoverAnchor::Entity(entity),
///             camera: target_cameras
///                 .get(entity)
///                 .ok()
///                 .and_then(ComputedUiTargetCamera::get),
///         });
///         *shown = Some(entity);
///     }
/// }
/// ```
#[derive(EntityEvent, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Event)]
pub struct ShowTooltip {
    /// The entity with the [`Tooltip`].
    pub entity: Entity,
    /// Where to place the tooltip. This is the entity itself when it is a UI node, and otherwise
    /// the pointer position in the UI space of [`camera`](Self::camera).
    pub anchor: PopoverAnchor,
    /// The camera whose UI the tooltip belongs to. This is the entity's target camera when it is
    /// a UI node, and otherwise the camera under the pointer.
    pub camera: Option<Entity>,
}

/// Triggered on an entity with a [`Tooltip`] when its tooltip should hide. Observe it to despawn
/// the popup. The entity may already have been despawned.
#[derive(EntityEvent, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Event)]
pub struct HideTooltip {
    /// The entity with the [`Tooltip`].
    pub entity: Entity,
}

#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Clone, Debug, PartialEq)]
struct ShownTooltip {
    owner: Entity,
    /// Whether the owner was [`InteractionDisabled`] when its tooltip showed.
    disabled: bool,
}

/// Tracks which tooltip is shown and which one is waiting for its warmup.
///
/// [`TooltipPlugin`] adds this resource and updates it every frame in [`PreUpdate`], after
/// picking and input focus. Read [`TooltipState::shown`] to find the shown tooltip. To react when
/// one shows or hides, observe [`ShowTooltip`] and [`HideTooltip`] instead.
#[derive(Resource, Default, Debug, Reflect)]
#[reflect(Resource, Default, Debug)]
pub struct TooltipState {
    /// The tooltip that is shown, if any.
    shown: Option<ShownTooltip>,
    /// The entity whose tooltip would show next: the hovered tooltip owner, or the focused one
    /// when nothing is hovered.
    candidate: Option<Entity>,
    /// When `candidate` was last set or its warmup last restarted, in [`Real`] time.
    candidate_since: Duration,
    /// Set by a press, scroll or Escape. Keeps the candidate's tooltip hidden until the candidate
    /// changes.
    dismissed: bool,
    /// When a tooltip last hid because the pointer or focus moved away or its entity was
    /// despawned, in [`Real`] time. The cooldown in [`TooltipDelays`] counts from here.
    last_hidden: Option<Duration>,
    /// Whether a mouse button was held during the last update.
    pressed: bool,
}

impl TooltipState {
    /// The entity whose tooltip is shown, if any.
    pub fn shown(&self) -> Option<Entity> {
        self.shown.map(|shown| shown.owner)
    }

    fn hide(&mut self, commands: &mut Commands, now: Option<Duration>) {
        if let Some(shown) = self.shown.take() {
            commands.trigger(HideTooltip {
                entity: shown.owner,
            });
            if now.is_some() {
                self.last_hidden = now;
            }
        }
    }
}

#[derive(SystemParam)]
struct TooltipInputs<'w, 's> {
    pointer: Option<MessageReader<'w, 's, PointerInput>>,
    keys: Option<MessageReader<'w, 's, KeyboardInput>>,
    hits: Option<MessageReader<'w, 's, PointerHits>>,
}

#[derive(Default)]
struct FrameInput {
    /// The mouse moved.
    moved: bool,
    /// A mouse press, a scroll or Escape asked to hide the tooltip.
    dismiss: bool,
}

impl TooltipInputs<'_, '_> {
    /// Reads this frame's input, and fills `hit_layers` with the pick layer of each entity under
    /// the mouse.
    fn read(&mut self, hit_layers: &mut EntityHashMap<f32>) -> FrameInput {
        let mut input = FrameInput::default();
        if let Some(pointer) = self.pointer.as_mut() {
            for event in pointer
                .read()
                .filter(|event| event.pointer_id == PointerId::Mouse)
            {
                match event.action {
                    PointerAction::Move { .. } => input.moved = true,
                    PointerAction::Press(_) | PointerAction::Scroll { .. } => input.dismiss = true,
                    _ => {}
                }
            }
        }
        if let Some(keys) = self.keys.as_mut() {
            for key in keys.read() {
                if key.key_code == KeyCode::Escape && key.state == ButtonState::Pressed {
                    input.dismiss = true;
                }
            }
        }
        hit_layers.clear();
        if let Some(hits) = self.hits.as_mut() {
            for hits in hits.read().filter(|hits| hits.pointer == PointerId::Mouse) {
                for (entity, _) in &hits.picks {
                    hit_layers.insert(*entity, hits.order);
                }
            }
        }
        input
    }
}

#[derive(SystemParam)]
struct PointerSpace<'w, 's> {
    pointers: Query<
        'w,
        's,
        (
            &'static PointerId,
            &'static PointerLocation,
            Option<&'static PointerPressState>,
        ),
    >,
    windows: Query<'w, 's, &'static Window>,
    primary_window: Query<'w, 's, Entity, With<PrimaryWindow>>,
    default_camera: DefaultUiCamera<'w, 's>,
    cameras: Query<'w, 's, (Entity, &'static Camera, &'static RenderTarget)>,
    ui_scale: Option<Res<'w, UiScale>>,
}

impl PointerSpace<'_, '_> {
    fn mouse(&self) -> Option<(&PointerLocation, Option<&PointerPressState>)> {
        self.pointers
            .iter()
            .find(|(id, _, _)| **id == PointerId::Mouse)
            .map(|(_, location, press)| (location, press))
    }

    fn mouse_location(&self) -> Option<&Location> {
        self.mouse()?.0.location()
    }

    fn mouse_pressed(&self) -> bool {
        self.mouse()
            .and_then(|(_, press)| press)
            .is_some_and(PointerPressState::is_any_pressed)
    }

    fn pointer_in_window(&self) -> bool {
        let Some(location) = self.mouse_location() else {
            return true;
        };
        match &location.target {
            NormalizedRenderTarget::Window(window) => self
                .windows
                .get(window.entity())
                .is_ok_and(|window| window.focused && window.physical_cursor_position().is_some()),
            _ => true,
        }
    }

    fn app_focused(&self) -> bool {
        self.windows.is_empty() || self.windows.iter().any(|window| window.focused)
    }

    fn mouse_in_ui_space(&self) -> Option<(Entity, Vec2)> {
        let location = self.mouse_location()?;
        let primary_window = self.primary_window.single().ok();
        let default_camera = self.default_camera.get();
        let (camera, viewport) = self
            .cameras
            .iter()
            .filter(|(_, _, target)| {
                target.normalize(primary_window).as_ref() == Some(&location.target)
            })
            .filter_map(|(entity, camera, _)| {
                if !camera.is_active {
                    return None;
                }
                let viewport = camera.logical_viewport_rect()?;
                viewport
                    .contains(location.position)
                    .then_some((entity, camera.order, viewport))
            })
            .max_by_key(|(entity, order, _)| (Some(*entity) == default_camera, *order, *entity))
            .map(|(entity, _, viewport)| (entity, viewport))?;
        let ui_scale = self.ui_scale.as_ref().map_or(1.0, |scale| scale.0);
        Some((camera, (location.position - viewport.min) / ui_scale))
    }
}

#[derive(SystemParam)]
struct TooltipOwners<'w, 's> {
    tooltips: Query<'w, 's, (&'static Tooltip, Has<InteractionDisabled>)>,
    parents: Query<'w, 's, &'static ChildOf>,
    ui_nodes: Query<'w, 's, Option<&'static ComputedUiTargetCamera>, With<ComputedNode>>,
}

impl TooltipOwners<'_, '_> {
    /// The entity itself if it has a [`Tooltip`], otherwise its nearest ancestor with one.
    fn nearest(&self, entity: Entity) -> Option<Entity> {
        core::iter::once(entity)
            .chain(self.parents.iter_ancestors(entity))
            .find(|ancestor| self.tooltips.contains(*ancestor))
    }

    /// The tooltip owner of the frontmost hovered entity that has one. Higher pick layers come
    /// first, then smaller depths.
    fn frontmost_hovered(
        &self,
        hits: &EntityHashMap<HitData>,
        layers: &EntityHashMap<f32>,
    ) -> Option<Entity> {
        hits.iter()
            .filter_map(|(entity, hit)| {
                let owner = self.nearest(*entity)?;
                let layer = layers.get(entity).copied().unwrap_or(f32::NEG_INFINITY);
                let front_to_back = (Reverse(FloatOrd(layer)), FloatOrd(hit.depth), *entity);
                Some((front_to_back, owner))
            })
            .min_by_key(|(front_to_back, _)| *front_to_back)
            .map(|(_, owner)| owner)
    }

    /// The tooltip owner of the focused entity, when that owner is a UI node and its tooltip
    /// shows on focus.
    fn focused(&self, focused: Entity) -> Option<Entity> {
        let owner = self.nearest(focused)?;
        let shows_on_focus = self
            .tooltips
            .get(owner)
            .is_ok_and(|(tooltip, _)| tooltip.show_on_focus);
        (shows_on_focus && self.ui_nodes.contains(owner)).then_some(owner)
    }
}

fn update_tooltips(
    time: Option<Res<Time<Real>>>,
    delays: Res<TooltipDelays>,
    mut state: ResMut<TooltipState>,
    hover_map: Option<Res<HoverMap>>,
    focus: Option<Res<InputFocus>>,
    focus_visible: Option<Res<InputFocusVisible>>,
    mut inputs: TooltipInputs,
    pointer_space: PointerSpace,
    owners: TooltipOwners,
    mut commands: Commands,
    mut hit_layers: Local<EntityHashMap<f32>>,
) {
    let Some(time) = time else {
        return;
    };
    let now = time.elapsed();
    let FrameInput { moved, dismiss } = inputs.read(&mut hit_layers);

    let hovered = hover_map
        .as_ref()
        .and_then(|hover_map| hover_map.get(&PointerId::Mouse))
        .filter(|_| pointer_space.pointer_in_window());
    let hover_owner = hovered.and_then(|hits| owners.frontmost_hovered(hits, &hit_layers));

    let focus_is_visible =
        focus_visible.is_some_and(|visible| visible.0) && pointer_space.app_focused();
    let focused = focus
        .and_then(|focus| focus.get())
        .filter(|_| focus_is_visible);
    let focus_owner = focused.and_then(|entity| owners.focused(entity));

    let from_hover = hover_owner.is_some();
    let candidate = hover_owner.or(focus_owner);

    if let Some(shown) = state.shown {
        match owners.tooltips.get(shown.owner) {
            Err(_) => state.hide(&mut commands, Some(now)),
            Ok((_, disabled)) if disabled && !shown.disabled => {
                state.hide(&mut commands, None);
                state.dismissed = true;
            }
            Ok(_) => {}
        }
    }

    if candidate != state.candidate {
        state.hide(&mut commands, Some(now));
        state.candidate = candidate;
        state.candidate_since = now;
        state.dismissed = false;
    } else if moved && from_hover && state.shown.is_none() {
        state.candidate_since = now;
    }

    if dismiss && candidate.is_some() {
        state.hide(&mut commands, None);
        state.dismissed = true;
    }

    if pointer_space.mouse_pressed() {
        state.hide(&mut commands, None);
        state.pressed = true;
        state.last_hidden = None;
        return;
    }
    if state.pressed {
        state.pressed = false;
        state.candidate_since = now;
    }

    if state.shown.is_some() || state.dismissed {
        return;
    }
    let Some(owner) = candidate else {
        return;
    };
    let Ok((tooltip, disabled)) = owners.tooltips.get(owner) else {
        return;
    };
    let default_warmup = if from_hover {
        delays.hover_warmup
    } else {
        delays.focus_warmup
    };
    let warmup = tooltip.warmup.unwrap_or(default_warmup);
    let warm = state
        .last_hidden
        .is_some_and(|hidden| now.saturating_sub(hidden) <= delays.cooldown);
    if !warm && now.saturating_sub(state.candidate_since) < warmup {
        return;
    }

    let (anchor, camera) = match owners.ui_nodes.get(owner) {
        Ok(target_camera) => (
            PopoverAnchor::Entity(owner),
            target_camera.and_then(ComputedUiTargetCamera::get),
        ),
        Err(_) => {
            let Some((camera, point)) = pointer_space.mouse_in_ui_space() else {
                return;
            };
            (PopoverAnchor::Point(point), Some(camera))
        }
    };
    state.shown = Some(ShownTooltip { owner, disabled });
    commands.trigger(ShowTooltip {
        entity: owner,
        anchor,
        camera,
    });
}

fn tooltip_shown(state: Res<TooltipState>) -> bool {
    state.shown.is_some()
}

/// The [`GlobalZIndex`] of tooltip popups. It is above dialogs, menus and drag proxies, which
/// use 200 and below.
pub const TOOLTIP_Z_INDEX: i32 = 300;

const TOOLTIP_WINDOW_MARGIN: f32 = 4.0;

/// A popup placed next to its [`PopoverAnchor`], drawn above other popups and outside clipping
/// containers, that describes the anchor's [`AccessibilityNode`]. Content without its own
/// [`Pickable`] ignores the pointer. A popup spawned as a root is on [`UiLayer`](bevy_ui::UiLayer) `0`
/// unless it is given one.
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component, Default, Clone, Debug, PartialEq)]
#[require(
    Popover,
    PopoverAnchor,
    Pickable::IGNORE,
    GlobalZIndex(TOOLTIP_Z_INDEX),
    OverrideClip,
    AccessibilityNode(accesskit::Node::new(Role::Tooltip))
)]
pub struct TooltipPopup {
    /// The side of the anchor where the tooltip is shown when there is room for it.
    pub side: PopoverSide,
    /// The distance between the anchor and the tooltip, in logical pixels.
    pub gap: f32,
}

impl Default for TooltipPopup {
    fn default() -> Self {
        Self {
            side: PopoverSide::Top,
            gap: 4.0,
        }
    }
}

impl TooltipPopup {
    /// The [`Popover`] placements for this tooltip. The tooltip is centered on the preferred side
    /// when it fits, then aligned with either end of the anchor, then the same on the opposite side.
    pub fn popover(&self) -> Popover {
        let mut positions = Vec::with_capacity(6);
        for side in [self.side, self.side.mirror()] {
            for align in [PopoverAlign::Center, PopoverAlign::Start, PopoverAlign::End] {
                positions.push(PopoverPlacement {
                    side,
                    align,
                    gap: self.gap,
                });
            }
        }
        Popover {
            positions,
            window_margin: TOOLTIP_WINDOW_MARGIN,
        }
    }
}

/// Relates a [`TooltipPopup`] to the entity it describes, which is the entity its
/// [`PopoverAnchor`] points to. [`TooltipPlugin`] keeps it in step with the anchor.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Reflect)]
#[reflect(Component, Clone, Debug, PartialEq)]
#[relationship(relationship_target = TooltipPopups)]
pub struct TooltipPopupOf(Entity);

impl TooltipPopupOf {
    /// The entity this tooltip describes.
    pub fn anchor(&self) -> Entity {
        self.0
    }
}

/// The [`TooltipPopup`]s that describe this entity. Each one is listed in the `described_by` of
/// the entity's [`AccessibilityNode`].
#[derive(Component, Default, Debug, PartialEq, Eq, Reflect)]
#[reflect(Component, Default, Debug, PartialEq)]
#[relationship_target(relationship = TooltipPopupOf)]
pub struct TooltipPopups(Vec<Entity>);

fn sync_tooltip_popover(
    mut q_tooltips: Query<(&TooltipPopup, &mut Popover), Changed<TooltipPopup>>,
) {
    for (tooltip, mut popover) in q_tooltips.iter_mut() {
        let updated = tooltip.popover();
        if *popover != updated {
            *popover = updated;
        }
    }
}

fn make_tooltip_content_unpickable(
    q_new_tooltips: Query<Entity, Added<TooltipPopup>>,
    q_moved: Query<Entity, Changed<ChildOf>>,
    q_tooltips: Query<(), With<TooltipPopup>>,
    q_parent: Query<&ChildOf>,
    q_children: Query<&Children>,
    q_pickable: Query<(), With<Pickable>>,
    mut commands: Commands,
) {
    let mut ignore = |entity: Entity| {
        if !q_pickable.contains(entity) {
            commands.entity(entity).try_insert(Pickable::IGNORE);
        }
    };
    for tooltip in q_new_tooltips.iter() {
        q_children.iter_descendants(tooltip).for_each(&mut ignore);
    }
    for entity in q_moved.iter() {
        if q_tooltips.contains(entity)
            || !q_parent
                .iter_ancestors(entity)
                .any(|ancestor| q_tooltips.contains(ancestor))
        {
            continue;
        }
        ignore(entity);
        q_children.iter_descendants(entity).for_each(&mut ignore);
    }
}

fn relate_tooltips_to_anchors(
    q_tooltips: Query<
        (
            Entity,
            &PopoverAnchor,
            Option<&ChildOf>,
            Option<&TooltipPopupOf>,
        ),
        With<TooltipPopup>,
    >,
    entities: &Entities,
    mut commands: Commands,
) {
    for (tooltip, anchor, parent, popup_of) in q_tooltips.iter() {
        let target = match *anchor {
            PopoverAnchor::Parent => parent.map(ChildOf::parent),
            PopoverAnchor::Entity(anchor) => Some(anchor),
            PopoverAnchor::Point(_) => None,
        }
        .filter(|target| *target != tooltip && entities.contains_spawned(*target));
        if target == popup_of.map(TooltipPopupOf::anchor) {
            continue;
        }
        match target {
            Some(target) => commands.entity(tooltip).try_insert(TooltipPopupOf(target)),
            None => commands.entity(tooltip).try_remove::<TooltipPopupOf>(),
        };
    }
}

fn describe_tooltip_anchors(
    mut q_anchors: Query<
        (&TooltipPopups, &mut AccessibilityNode),
        Or<(Changed<TooltipPopups>, Changed<AccessibilityNode>)>,
    >,
) {
    for (popups, mut node) in q_anchors.iter_mut() {
        for tooltip in popups.iter() {
            let id = NodeId(tooltip.to_bits());
            if !node.described_by().contains(&id) {
                node.push_described_by(id);
            }
        }
    }
}

fn remove_tooltip_description(
    discard: On<Discard<TooltipPopupOf>>,
    q_popup_of: Query<&TooltipPopupOf>,
    mut q_nodes: Query<&mut AccessibilityNode>,
) {
    let tooltip = discard.entity;
    let Ok(popup_of) = q_popup_of.get(tooltip) else {
        return;
    };
    let id = NodeId(tooltip.to_bits());
    if let Ok(mut node) = q_nodes.get_mut(popup_of.anchor())
        && node.described_by().contains(&id)
    {
        let remaining: Vec<NodeId> = node
            .described_by()
            .iter()
            .copied()
            .filter(|other| *other != id)
            .collect();
        node.set_described_by(remaining);
    }
}

fn unrelate_removed_tooltip(remove: On<Remove<TooltipPopup>>, mut commands: Commands) {
    commands
        .entity(remove.entity)
        .try_remove::<TooltipPopupOf>();
}

/// Plugin that shows and hides [`Tooltip`]s, and places [`TooltipPopup`]s next to the entities
/// they describe.
pub struct TooltipPlugin;

impl Plugin for TooltipPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TooltipDelays>()
            .init_resource::<TooltipState>()
            .add_systems(
                PreUpdate,
                update_tooltips
                    .run_if(any_with_component::<Tooltip>.or_else(tooltip_shown))
                    .after(PickingSystems::Hover)
                    .after(InputFocusSystems::Dispatch)
                    .ambiguous_with(ImeSystems::ToggleWindowIMEInput),
            )
            .add_systems(
                PostUpdate,
                (
                    sync_tooltip_popover.before(position_popover),
                    make_tooltip_content_unpickable,
                    (relate_tooltips_to_anchors, describe_tooltip_anchors).chain(),
                ),
            )
            .add_observer(remove_tooltip_description)
            .add_observer(unrelate_removed_tooltip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::{HierarchyPropagatePlugin, PropagateSet};
    use bevy_camera::{ComputedCameraValues, RenderTargetInfo, Viewport};
    use bevy_ecs::{change_detection::DetectChanges, world::Ref};
    use bevy_input::keyboard::Key;
    use bevy_input_focus::FocusCause;
    use bevy_math::UVec2;
    use bevy_picking::{
        backend::HitData,
        pointer::{PointerButton, PointerMap},
    };
    use bevy_time::{TimePlugin, TimeUpdateStrategy};
    use bevy_ui::{update::propagate_ui_target_cameras, IsDefaultUiCamera, Node, UiTargetCamera};
    use bevy_window::WindowRef;

    const FRAME: Duration = Duration::from_millis(100);

    type Entry = (&'static str, Entity, PopoverAnchor, Option<Entity>);

    #[derive(Resource, Default)]
    struct Log(Vec<Entry>);

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((TimePlugin, TooltipPlugin))
            .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
            .init_resource::<HoverMap>()
            .init_resource::<InputFocus>()
            .init_resource::<InputFocusVisible>()
            .init_resource::<PointerMap>()
            .init_resource::<Log>()
            .init_resource::<Time<Real>>()
            .add_message::<PointerInput>()
            .add_message::<PointerHits>()
            .add_message::<KeyboardInput>()
            .add_systems(PreUpdate, PointerInput::receive.before(update_tooltips))
            .add_observer(|show: On<ShowTooltip>, mut log: ResMut<Log>| {
                log.0.push(("show", show.entity, show.anchor, show.camera));
            })
            .add_observer(|hide: On<HideTooltip>, mut log: ResMut<Log>| {
                log.0
                    .push(("hide", hide.entity, PopoverAnchor::Parent, None));
            });
        app
    }

    fn owner(text: &str) -> (Tooltip, ComputedNode) {
        (Tooltip::new(text), ComputedNode::default())
    }

    fn spawn_owner(app: &mut App, text: &str) -> Entity {
        app.world_mut().spawn(owner(text)).id()
    }

    fn hover(app: &mut App, entity: Option<Entity>) {
        let mut hits = EntityHashMap::default();
        if let Some(entity) = entity {
            hits.insert(entity, HitData::new(Entity::PLACEHOLDER, 0.0, None, None));
        }
        app.world_mut()
            .resource_mut::<HoverMap>()
            .insert(PointerId::Mouse, hits);
    }

    fn hover_hits(app: &mut App, hits: &[(Entity, f32, f32)]) {
        let mut hover = EntityHashMap::default();
        for &(entity, layer, depth) in hits {
            let hit = HitData::new(Entity::PLACEHOLDER, depth, None, None);
            hover.insert(entity, hit.clone());
            app.world_mut().write_message(PointerHits::new(
                PointerId::Mouse,
                vec![(entity, hit)],
                layer,
            ));
        }
        app.world_mut()
            .resource_mut::<HoverMap>()
            .insert(PointerId::Mouse, hover);
    }

    fn shown_while_hovering(app: &mut App, hits: &[(Entity, f32, f32)]) -> Option<Entity> {
        for _ in 0..past_the_warmup() {
            hover_hits(app, hits);
            app.update();
        }
        shown(app)
    }

    #[test]
    fn hovering_an_owner_through_a_non_blocking_overlay_shows_its_tooltip() {
        let mut app = app();
        let owner = spawn_owner(&mut app, "Save");
        let overlay = app.world_mut().spawn(ComputedNode::default()).id();
        let shown = shown_while_hovering(&mut app, &[(overlay, 0.5, 0.0), (owner, 0.5, 0.00001)]);
        assert_eq!(shown, Some(owner));
    }

    #[test]
    fn the_frontmost_of_two_hovered_owners_wins() {
        let mut app = app();
        let back = spawn_owner(&mut app, "Panel");
        let front = spawn_owner(&mut app, "Button");
        let shown = shown_while_hovering(&mut app, &[(back, 0.5, 0.00001), (front, 0.5, 0.0)]);
        assert_eq!(shown, Some(front));
    }

    #[test]
    fn an_owner_in_a_higher_pick_layer_wins_over_a_nearer_one_below() {
        let mut app = app();
        let lower = spawn_owner(&mut app, "Scene");
        let upper = spawn_owner(&mut app, "Overlay");
        let shown = shown_while_hovering(&mut app, &[(lower, 0.5, 0.0), (upper, 1.0, 4.0)]);
        assert_eq!(shown, Some(upper));
    }

    #[test]
    fn owners_at_equal_depths_resolve_to_the_same_owner_in_any_order() {
        let shown = [false, true].map(|reversed| {
            let mut app = app();
            let first = spawn_owner(&mut app, "First");
            let second = spawn_owner(&mut app, "Second");
            let mut hits = [(first, 0.5, 0.0), (second, 0.5, 0.0)];
            if reversed {
                hits.reverse();
            }
            shown_while_hovering(&mut app, &hits)
        });
        assert!(shown[0].is_some());
        assert_eq!(shown[0], shown[1]);
    }

    fn location(target: NormalizedRenderTarget, position: Vec2) -> Location {
        Location { target, position }
    }

    fn no_target() -> NormalizedRenderTarget {
        NormalizedRenderTarget::None {
            width: 800,
            height: 600,
        }
    }

    fn window_target(window: Entity) -> NormalizedRenderTarget {
        NormalizedRenderTarget::Window(WindowRef::Entity(window).normalize(None).unwrap())
    }

    fn spawn_mouse(app: &mut App, location: Location) -> Entity {
        app.world_mut()
            .spawn((PointerId::Mouse, PointerLocation::new(location)))
            .id()
    }

    fn pointer(app: &mut App, action: PointerAction) {
        let timestamp = app.world().resource::<Time<Real>>().elapsed();
        let location = location(no_target(), Vec2::new(40.0, 30.0));
        app.world_mut().write_message(PointerInput::new(
            PointerId::Mouse,
            location,
            action,
            timestamp,
        ));
    }

    fn press(app: &mut App) {
        pointer(app, PointerAction::Press(PointerButton::Primary));
    }

    fn scroll(app: &mut App) {
        pointer(
            app,
            PointerAction::Scroll {
                unit: bevy_input::mouse::MouseScrollUnit::Line,
                x: 0.0,
                y: 1.0,
                phase: bevy_input::touch::TouchPhase::Moved,
            },
        );
    }

    fn escape(app: &mut App) {
        app.world_mut().write_message(KeyboardInput {
            key_code: KeyCode::Escape,
            logical_key: Key::Escape,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
            timestamp: Duration::default(),
        });
    }

    fn release(app: &mut App) {
        pointer(app, PointerAction::Release(PointerButton::Primary));
    }

    fn focus(app: &mut App, entity: Option<Entity>) {
        let mut focus = app.world_mut().resource_mut::<InputFocus>();
        match entity {
            Some(entity) => focus.set(entity, FocusCause::Navigated),
            None => focus.clear(),
        }
        app.world_mut().resource_mut::<InputFocusVisible>().0 = true;
    }

    fn update(app: &mut App, frames: usize) {
        for _ in 0..frames {
            app.update();
        }
    }

    fn shown(app: &App) -> Option<Entity> {
        app.world().resource::<TooltipState>().shown()
    }

    fn log(app: &App) -> Vec<(&'static str, Entity)> {
        app.world()
            .resource::<Log>()
            .0
            .iter()
            .map(|(kind, entity, _, _)| (*kind, *entity))
            .collect()
    }

    fn last_show(app: &App) -> (PopoverAnchor, Option<Entity>) {
        let (_, _, anchor, camera) = *app.world().resource::<Log>().0.last().unwrap();
        (anchor, camera)
    }

    fn frames_until_shown(app: &mut App) -> usize {
        for frame in 1..=50 {
            app.update();
            if shown(app).is_some() {
                return frame;
            }
        }
        panic!("tooltip never shown");
    }

    fn frames_covering(duration: Duration) -> usize {
        duration.as_nanos().div_ceil(FRAME.as_nanos()) as usize
    }

    /// Frames from the first one with the entity hovered or focused until its tooltip shows.
    fn frames_to_show(warmup: Duration) -> usize {
        frames_covering(warmup) + 1
    }

    fn hover_frames() -> usize {
        frames_to_show(TooltipDelays::default().hover_warmup)
    }

    fn focus_frames() -> usize {
        frames_to_show(TooltipDelays::default().focus_warmup)
    }

    fn past_the_warmup() -> usize {
        2 * hover_frames().max(focus_frames())
    }

    #[test]
    fn runs_without_input_or_picking_plugins() {
        let mut app = App::new();
        app.add_plugins(TooltipPlugin);
        app.world_mut().spawn(owner("Save"));
        update(&mut app, 3);
    }

    #[test]
    fn a_tooltip_added_after_idle_frames_still_shows() {
        let mut app = app();
        let plain = app.world_mut().spawn(ComputedNode::default()).id();
        hover(&mut app, Some(plain));
        press(&mut app);
        update(&mut app, past_the_warmup());
        app.world_mut()
            .entity_mut(plain)
            .insert(Tooltip::new("Save"));
        assert_eq!(frames_until_shown(&mut app), hover_frames());
    }

    #[test]
    fn shows_after_the_pointer_rests_for_the_warmup() {
        let mut app = app();
        let owner = spawn_owner(&mut app, "Save");
        hover(&mut app, Some(owner));
        update(&mut app, hover_frames() - 1);
        assert_eq!(shown(&app), None);
        update(&mut app, 1);
        assert_eq!(shown(&app), Some(owner));
        assert_eq!(log(&app), vec![("show", owner)]);
    }

    #[test]
    fn pointer_movement_restarts_the_warmup() {
        let mut app = app();
        let owner = spawn_owner(&mut app, "Save");
        hover(&mut app, Some(owner));
        update(&mut app, hover_frames() - 2);
        pointer(
            &mut app,
            PointerAction::Move {
                delta: Vec2::new(1.0, 0.0),
            },
        );
        assert_eq!(frames_until_shown(&mut app), hover_frames());
    }

    #[test]
    fn per_tooltip_warmup_overrides_the_default() {
        let mut app = app();
        let warmup = TooltipDelays::default().hover_warmup / 2;
        let owner = app
            .world_mut()
            .spawn((
                Tooltip {
                    warmup: Some(warmup),
                    ..Tooltip::new("Save")
                },
                ComputedNode::default(),
            ))
            .id();
        hover(&mut app, Some(owner));
        assert_eq!(frames_until_shown(&mut app), frames_to_show(warmup));
    }

    fn uneven_delays() -> TooltipDelays {
        TooltipDelays {
            hover_warmup: FRAME * 2,
            focus_warmup: FRAME * 8,
            ..Default::default()
        }
    }

    #[test]
    fn hover_waits_for_the_hover_warmup() {
        let mut app = app();
        app.insert_resource(uneven_delays());
        let owner = spawn_owner(&mut app, "Save");
        hover(&mut app, Some(owner));
        assert_eq!(
            frames_until_shown(&mut app),
            frames_to_show(uneven_delays().hover_warmup)
        );
    }

    #[test]
    fn focus_waits_for_the_focus_warmup() {
        let mut app = app();
        app.insert_resource(uneven_delays());
        let owner = spawn_owner(&mut app, "Save");
        focus(&mut app, Some(owner));
        assert_eq!(
            frames_until_shown(&mut app),
            frames_to_show(uneven_delays().focus_warmup)
        );
    }

    #[test]
    fn nearest_ancestor_with_a_tooltip_wins() {
        let mut app = app();
        let outer = spawn_owner(&mut app, "Panel");
        let inner = app
            .world_mut()
            .spawn((owner("Button"), ChildOf(outer)))
            .id();
        let label = app.world_mut().spawn(ChildOf(inner)).id();
        hover(&mut app, Some(label));
        frames_until_shown(&mut app);
        assert_eq!(shown(&app), Some(inner));
    }

    #[test]
    fn moving_to_another_owner_hides_the_first_before_showing_the_second() {
        let mut app = app();
        let first = spawn_owner(&mut app, "Cut");
        let second = spawn_owner(&mut app, "Copy");
        hover(&mut app, Some(first));
        frames_until_shown(&mut app);
        hover(&mut app, Some(second));
        update(&mut app, 1);
        assert_eq!(
            log(&app),
            vec![("show", first), ("hide", first), ("show", second)]
        );
        assert_eq!(shown(&app), Some(second));
    }

    #[test]
    fn cooldown_skips_the_warmup_only_shortly_after_a_hide() {
        let mut app = app();
        let cooldown = TooltipDelays::default().cooldown;
        let first = spawn_owner(&mut app, "Cut");
        let second = spawn_owner(&mut app, "Copy");
        hover(&mut app, Some(first));
        frames_until_shown(&mut app);

        hover(&mut app, None);
        update(&mut app, frames_covering(cooldown));
        hover(&mut app, Some(second));
        update(&mut app, 1);
        assert_eq!(shown(&app), Some(second));

        hover(&mut app, None);
        update(&mut app, frames_covering(cooldown) + 1);
        hover(&mut app, Some(first));
        update(&mut app, 1);
        assert_eq!(shown(&app), None);
        assert_eq!(frames_until_shown(&mut app), hover_frames() - 1);
    }

    #[test]
    fn hover_takes_priority_over_focus() {
        let mut app = app();
        let hovered = spawn_owner(&mut app, "Cut");
        let focused = spawn_owner(&mut app, "Copy");
        hover(&mut app, Some(hovered));
        focus(&mut app, Some(focused));
        update(&mut app, past_the_warmup());
        assert_eq!(log(&app), vec![("show", hovered)]);
    }

    #[test]
    fn hides_when_the_pointer_leaves() {
        let mut app = app();
        let owner = spawn_owner(&mut app, "Save");
        hover(&mut app, Some(owner));
        frames_until_shown(&mut app);
        hover(&mut app, None);
        update(&mut app, 1);
        assert_eq!(shown(&app), None);
        assert_eq!(log(&app), vec![("show", owner), ("hide", owner)]);
    }

    fn spawn_window(app: &mut App, focused: bool) -> Entity {
        let mut window = Window {
            focused,
            ..Default::default()
        };
        window.set_cursor_position(Some(Vec2::new(40.0, 30.0)));
        app.world_mut().spawn(window).id()
    }

    fn window_app() -> (App, Entity, Entity) {
        let mut app = app();
        let window = spawn_window(&mut app, true);
        spawn_mouse(
            &mut app,
            location(window_target(window), Vec2::new(40.0, 30.0)),
        );
        let owner = spawn_owner(&mut app, "Save");
        hover(&mut app, Some(owner));
        (app, window, owner)
    }

    fn window_mut(app: &mut App, window: Entity) -> bevy_ecs::world::Mut<'_, Window> {
        app.world_mut().get_mut::<Window>(window).unwrap()
    }

    #[test]
    fn pointer_leaving_the_window_cancels_the_warmup_and_hides() {
        let (mut app, window, owner) = window_app();
        update(&mut app, hover_frames() / 2);
        window_mut(&mut app, window).set_cursor_position(None);
        update(&mut app, past_the_warmup());
        assert_eq!(shown(&app), None);

        window_mut(&mut app, window).set_cursor_position(Some(Vec2::new(40.0, 30.0)));
        frames_until_shown(&mut app);
        window_mut(&mut app, window).set_cursor_position(None);
        update(&mut app, 1);
        assert_eq!(shown(&app), None);
        assert_eq!(log(&app), vec![("show", owner), ("hide", owner)]);
    }

    #[test]
    fn window_losing_focus_cancels_the_warmup_and_hides() {
        let (mut app, window, owner) = window_app();
        update(&mut app, hover_frames() / 2);
        window_mut(&mut app, window).focused = false;
        update(&mut app, past_the_warmup());
        assert_eq!(shown(&app), None);

        window_mut(&mut app, window).focused = true;
        frames_until_shown(&mut app);
        window_mut(&mut app, window).focused = false;
        update(&mut app, 1);
        assert_eq!(shown(&app), None);
        assert_eq!(log(&app), vec![("show", owner), ("hide", owner)]);
    }

    #[test]
    fn window_losing_focus_hides_a_keyboard_focus_tooltip() {
        let mut app = app();
        let window = spawn_window(&mut app, true);
        let owner = spawn_owner(&mut app, "Save");
        focus(&mut app, Some(owner));
        frames_until_shown(&mut app);
        window_mut(&mut app, window).focused = false;
        update(&mut app, 1);
        assert_eq!(shown(&app), None);
    }

    #[test]
    fn closing_the_only_focused_window_hides_a_keyboard_focus_tooltip() {
        let mut app = app();
        let focused = spawn_window(&mut app, true);
        spawn_window(&mut app, false);
        let owner = spawn_owner(&mut app, "Save");
        focus(&mut app, Some(owner));
        frames_until_shown(&mut app);
        app.world_mut().entity_mut(focused).despawn();
        update(&mut app, past_the_warmup());
        assert_eq!(shown(&app), None);
    }

    #[test]
    fn press_scroll_or_escape_hides_until_the_pointer_leaves_and_returns() {
        for dismiss in [press as fn(&mut App), scroll, escape] {
            let mut app = app();
            let owner = spawn_owner(&mut app, "Save");
            hover(&mut app, Some(owner));
            frames_until_shown(&mut app);
            dismiss(&mut app);
            update(&mut app, 1);
            assert_eq!(shown(&app), None);
            update(&mut app, past_the_warmup());
            assert_eq!(shown(&app), None);

            hover(&mut app, None);
            update(&mut app, 1);
            hover(&mut app, Some(owner));
            frames_until_shown(&mut app);
        }
    }

    #[test]
    fn press_scroll_or_escape_during_the_warmup_dismisses_until_the_pointer_leaves() {
        for dismiss in [press as fn(&mut App), scroll, escape] {
            let mut app = app();
            let owner = spawn_owner(&mut app, "Save");
            hover(&mut app, Some(owner));
            update(&mut app, hover_frames() / 2);
            dismiss(&mut app);
            update(&mut app, past_the_warmup());
            assert_eq!(shown(&app), None);

            hover(&mut app, None);
            update(&mut app, 1);
            hover(&mut app, Some(owner));
            assert_eq!(frames_until_shown(&mut app), hover_frames());
            assert_eq!(log(&app), vec![("show", owner)]);
        }
    }

    #[test]
    fn clicking_an_owner_and_resting_on_it_shows_nothing_even_within_the_cooldown() {
        let mut app = app();
        spawn_mouse(&mut app, location(no_target(), Vec2::new(40.0, 30.0)));
        let first = spawn_owner(&mut app, "Cut");
        let second = spawn_owner(&mut app, "Copy");
        hover(&mut app, Some(first));
        frames_until_shown(&mut app);
        hover(&mut app, Some(second));
        update(&mut app, 1);
        assert_eq!(shown(&app), Some(second));

        press(&mut app);
        update(&mut app, 1);
        release(&mut app);
        update(&mut app, past_the_warmup());
        assert_eq!(shown(&app), None);
    }

    #[test]
    fn dragging_across_owners_with_a_button_held_shows_nothing() {
        let mut app = app();
        spawn_mouse(&mut app, location(no_target(), Vec2::new(40.0, 30.0)));
        let first = spawn_owner(&mut app, "Cut");
        let second = spawn_owner(&mut app, "Copy");
        let third = spawn_owner(&mut app, "Paste");
        hover(&mut app, Some(first));
        frames_until_shown(&mut app);

        press(&mut app);
        update(&mut app, 1);
        assert_eq!(shown(&app), None);
        hover(&mut app, Some(second));
        update(&mut app, past_the_warmup());
        hover(&mut app, Some(third));
        update(&mut app, past_the_warmup());
        assert_eq!(shown(&app), None);
        assert_eq!(log(&app), vec![("show", first), ("hide", first)]);

        release(&mut app);
        update(&mut app, 1);
        assert_eq!(shown(&app), None);
        assert_eq!(frames_until_shown(&mut app), hover_frames() - 1);
        assert_eq!(shown(&app), Some(third));
    }

    #[test]
    fn a_held_button_blocks_keyboard_focus_tooltips() {
        let mut app = app();
        spawn_mouse(&mut app, location(no_target(), Vec2::new(40.0, 30.0)));
        let owner = spawn_owner(&mut app, "Save");
        press(&mut app);
        update(&mut app, 1);
        focus(&mut app, Some(owner));
        update(&mut app, past_the_warmup());
        assert_eq!(shown(&app), None);
        release(&mut app);
        assert_eq!(frames_until_shown(&mut app), focus_frames());
    }

    #[test]
    fn hides_when_the_owner_is_despawned() {
        let mut app = app();
        let owner = spawn_owner(&mut app, "Save");
        hover(&mut app, Some(owner));
        frames_until_shown(&mut app);
        app.world_mut().entity_mut(owner).despawn();
        update(&mut app, 1);
        assert_eq!(shown(&app), None);
        assert_eq!(log(&app), vec![("show", owner), ("hide", owner)]);
    }

    #[test]
    fn removing_the_last_tooltip_while_it_is_shown_hides_it() {
        let mut app = app();
        let owner = spawn_owner(&mut app, "Save");
        hover(&mut app, Some(owner));
        frames_until_shown(&mut app);
        app.world_mut().entity_mut(owner).remove::<Tooltip>();
        update(&mut app, 1);
        assert_eq!(shown(&app), None);
        assert_eq!(log(&app), vec![("show", owner), ("hide", owner)]);
    }

    #[test]
    fn hides_when_the_owner_becomes_disabled() {
        let mut app = app();
        let owner = spawn_owner(&mut app, "Save");
        hover(&mut app, Some(owner));
        frames_until_shown(&mut app);
        app.world_mut()
            .entity_mut(owner)
            .insert(InteractionDisabled);
        update(&mut app, 1);
        assert_eq!(shown(&app), None);
        update(&mut app, past_the_warmup());
        assert_eq!(shown(&app), None);
    }

    #[test]
    fn disabled_controls_show_their_tooltips() {
        let mut app = app();
        let owner = app
            .world_mut()
            .spawn((owner("Needs a selection"), InteractionDisabled))
            .id();
        hover(&mut app, Some(owner));
        assert_eq!(frames_until_shown(&mut app), hover_frames());
        assert_eq!(shown(&app), Some(owner));
    }

    #[test]
    fn a_tooltip_without_text_still_shows() {
        let mut app = app();
        let owner = app
            .world_mut()
            .spawn((Tooltip::default(), ComputedNode::default()))
            .id();
        hover(&mut app, Some(owner));
        assert_eq!(frames_until_shown(&mut app), hover_frames());
    }

    #[test]
    fn changing_the_tooltip_while_shown_sends_nothing_more() {
        let mut app = app();
        let owner = spawn_owner(&mut app, "Save");
        hover(&mut app, Some(owner));
        frames_until_shown(&mut app);
        app.world_mut().get_mut::<Tooltip>(owner).unwrap().text = Some("Saved".into());
        update(&mut app, 3);
        assert_eq!(log(&app), vec![("show", owner)]);
        assert_eq!(shown(&app), Some(owner));
    }

    #[test]
    fn keyboard_focus_does_not_show_a_hover_only_tooltip() {
        let mut app = app();
        let owner = app
            .world_mut()
            .spawn((
                Tooltip {
                    show_on_focus: false,
                    ..Tooltip::new("Save")
                },
                ComputedNode::default(),
            ))
            .id();
        focus(&mut app, Some(owner));
        update(&mut app, past_the_warmup());
        assert_eq!(shown(&app), None);

        hover(&mut app, Some(owner));
        frames_until_shown(&mut app);
        assert_eq!(shown(&app), Some(owner));
    }

    #[test]
    fn keyboard_focus_shows_and_blur_hides() {
        let mut app = app();
        let owner = spawn_owner(&mut app, "Save");
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(owner, FocusCause::Navigated);
        update(&mut app, past_the_warmup());
        assert_eq!(shown(&app), None);

        focus(&mut app, Some(owner));
        assert_eq!(frames_until_shown(&mut app), focus_frames());

        focus(&mut app, None);
        update(&mut app, 1);
        assert_eq!(shown(&app), None);

        focus(&mut app, Some(owner));
        frames_until_shown(&mut app);
        escape(&mut app);
        update(&mut app, 1);
        assert_eq!(shown(&app), None);
    }

    #[test]
    fn keyboard_focus_on_an_entity_that_is_not_a_ui_node_shows_nothing() {
        let mut app = app();
        let owner = app.world_mut().spawn(Tooltip::new("Mesh")).id();
        focus(&mut app, Some(owner));
        update(&mut app, past_the_warmup());
        assert_eq!(shown(&app), None);
    }

    #[test]
    fn ui_node_anchors_to_itself_with_its_target_camera() {
        let mut app = app();
        app.init_resource::<UiScale>()
            .add_plugins(HierarchyPropagatePlugin::<ComputedUiTargetCamera>::new(
                PostUpdate,
            ))
            .add_systems(
                PostUpdate,
                propagate_ui_target_cameras
                    .before(PropagateSet::<ComputedUiTargetCamera>::default()),
            );
        let camera = spawn_camera(&mut app, no_render_target(), 1.0, None);
        let owner = app
            .world_mut()
            .spawn((
                Tooltip::new("Node"),
                Node::default(),
                UiTargetCamera(camera),
            ))
            .id();
        hover(&mut app, Some(owner));
        frames_until_shown(&mut app);
        assert_eq!(
            last_show(&app),
            (PopoverAnchor::Entity(owner), Some(camera))
        );
    }

    fn spawn_camera(
        app: &mut App,
        target: RenderTarget,
        scale_factor: f32,
        viewport: Option<Viewport>,
    ) -> Entity {
        app.world_mut()
            .spawn((
                Camera {
                    computed: ComputedCameraValues {
                        target_info: Some(RenderTargetInfo {
                            physical_size: UVec2::new(1600, 1200),
                            scale_factor,
                        }),
                        ..Default::default()
                    },
                    viewport,
                    ..Default::default()
                },
                target,
            ))
            .id()
    }

    fn no_render_target() -> RenderTarget {
        RenderTarget::None {
            size: UVec2::new(800, 600),
        }
    }

    #[test]
    fn hovering_an_entity_that_is_not_a_ui_node_without_a_camera_shows_nothing() {
        let mut app = app();
        spawn_mouse(&mut app, location(no_target(), Vec2::new(40.0, 30.0)));
        let owner = app.world_mut().spawn(Tooltip::new("Mesh")).id();
        hover(&mut app, Some(owner));
        update(&mut app, past_the_warmup());
        assert_eq!(shown(&app), None);
    }

    fn point_anchor(scale_factor: f32, ui_scale: f32) -> (PopoverAnchor, Option<Entity>, Entity) {
        let mut app = app();
        app.insert_resource(UiScale(ui_scale));
        let camera = spawn_camera(
            &mut app,
            no_render_target(),
            scale_factor,
            Some(Viewport {
                physical_position: UVec2::new(100, 50),
                physical_size: UVec2::new(800, 600),
                ..Default::default()
            }),
        );
        app.world_mut().entity_mut(camera).insert(IsDefaultUiCamera);
        spawn_mouse(&mut app, location(no_target(), Vec2::new(140.0, 80.0)));
        let owner = app.world_mut().spawn(Tooltip::new("Mesh")).id();
        hover(&mut app, Some(owner));
        frames_until_shown(&mut app);
        let (anchor, shown_camera) = last_show(&app);
        (anchor, shown_camera, camera)
    }

    #[test]
    fn pointer_anchor_is_in_the_ui_space_of_the_camera_viewport() {
        let (anchor, shown_camera, camera) = point_anchor(1.0, 1.0);
        assert_eq!(anchor, PopoverAnchor::Point(Vec2::new(40.0, 30.0)));
        assert_eq!(shown_camera, Some(camera));
        let (anchor, _, _) = point_anchor(2.0, 1.0);
        assert_eq!(anchor, PopoverAnchor::Point(Vec2::new(90.0, 55.0)));
    }

    #[test]
    fn pointer_anchor_accounts_for_ui_scale() {
        let (anchor, _, _) = point_anchor(1.0, 2.0);
        assert_eq!(anchor, PopoverAnchor::Point(Vec2::new(20.0, 15.0)));
    }

    #[test]
    fn pointer_anchor_skips_inactive_cameras() {
        let mut app = app();
        let inactive = spawn_camera(&mut app, no_render_target(), 1.0, None);
        app.world_mut()
            .entity_mut(inactive)
            .insert(IsDefaultUiCamera)
            .get_mut::<Camera>()
            .unwrap()
            .is_active = false;
        spawn_mouse(&mut app, location(no_target(), Vec2::new(40.0, 30.0)));
        let owner = app.world_mut().spawn(Tooltip::new("Mesh")).id();
        hover(&mut app, Some(owner));
        update(&mut app, past_the_warmup());
        assert_eq!(shown(&app), None);

        let active = spawn_camera(&mut app, no_render_target(), 1.0, None);
        frames_until_shown(&mut app);
        assert_eq!(
            last_show(&app),
            (PopoverAnchor::Point(Vec2::new(40.0, 30.0)), Some(active))
        );
    }

    #[test]
    fn pointer_anchor_uses_the_camera_of_the_window_under_the_pointer() {
        let mut app = app();
        let first_window = spawn_window(&mut app, true);
        let second_window = spawn_window(&mut app, true);
        let first_camera = spawn_camera(
            &mut app,
            RenderTarget::Window(WindowRef::Entity(first_window)),
            1.0,
            None,
        );
        app.world_mut()
            .entity_mut(first_camera)
            .insert(IsDefaultUiCamera);
        let second_camera = spawn_camera(
            &mut app,
            RenderTarget::Window(WindowRef::Entity(second_window)),
            1.0,
            Some(Viewport {
                physical_position: UVec2::new(20, 10),
                physical_size: UVec2::new(400, 300),
                ..Default::default()
            }),
        );
        spawn_mouse(
            &mut app,
            location(window_target(second_window), Vec2::new(40.0, 30.0)),
        );
        let owner = app.world_mut().spawn(Tooltip::new("Mesh")).id();
        hover(&mut app, Some(owner));
        frames_until_shown(&mut app);
        assert_eq!(
            last_show(&app),
            (
                PopoverAnchor::Point(Vec2::new(20.0, 20.0)),
                Some(second_camera)
            )
        );
    }

    fn popup_app() -> App {
        let mut app = App::new();
        app.add_plugins(TooltipPlugin);
        app
    }

    fn described_by(app: &App, entity: Entity) -> Vec<NodeId> {
        app.world()
            .get::<AccessibilityNode>(entity)
            .unwrap()
            .described_by()
            .to_vec()
    }

    fn popups(app: &App, entity: Entity) -> Vec<Entity> {
        app.world()
            .get::<TooltipPopups>(entity)
            .map(|popups| popups.iter().collect())
            .unwrap_or_default()
    }

    fn button(app: &mut App) -> Entity {
        app.world_mut()
            .spawn(AccessibilityNode(accesskit::Node::new(Role::Button)))
            .id()
    }

    fn popup_for(app: &mut App, anchor: Entity) -> Entity {
        app.world_mut()
            .spawn((TooltipPopup::default(), PopoverAnchor::Entity(anchor)))
            .id()
    }

    #[test]
    fn tooltip_has_the_tooltip_role() {
        let mut app = popup_app();
        let tooltip = app.world_mut().spawn(TooltipPopup::default()).id();
        app.update();
        let node = app.world().get::<AccessibilityNode>(tooltip).unwrap();
        assert_eq!(node.role(), Role::Tooltip);
    }

    #[test]
    fn tooltip_content_ignores_the_pointer_unless_it_sets_its_own_pickable() {
        let mut app = popup_app();
        let tooltip = app.world_mut().spawn(TooltipPopup::default()).id();
        let child = app.world_mut().spawn(ChildOf(tooltip)).id();
        let grandchild = app.world_mut().spawn(ChildOf(child)).id();
        let own = app
            .world_mut()
            .spawn((Pickable::default(), ChildOf(tooltip)))
            .id();
        app.update();
        for entity in [tooltip, child, grandchild] {
            assert_eq!(app.world().get::<Pickable>(entity), Some(&Pickable::IGNORE));
        }
        assert_eq!(app.world().get::<Pickable>(own), Some(&Pickable::default()));

        let late = app.world_mut().spawn(ChildOf(grandchild)).id();
        app.update();
        assert_eq!(app.world().get::<Pickable>(late), Some(&Pickable::IGNORE));
    }

    #[test]
    fn an_idle_frame_changes_nothing() {
        let mut app = popup_app();
        let anchor = button(&mut app);
        let tooltip = popup_for(&mut app, anchor);
        app.world_mut().spawn(ChildOf(tooltip));
        app.update();
        app.update();
        assert_eq!(popups(&app, anchor), vec![tooltip]);

        let before = app.world_mut().change_tick();
        let entities = app.world().entities().count_spawned();
        app.update();
        let world = app.world_mut();
        let this_run = world.read_change_tick();
        let changed = |tick: bevy_ecs::change_detection::Tick| tick.is_newer_than(before, this_run);
        let mut q_pickable = world.query::<Ref<Pickable>>();
        assert!(q_pickable
            .iter(world)
            .all(|pickable| !changed(pickable.last_changed())));
        let mut q_node = world.query::<Ref<AccessibilityNode>>();
        assert!(q_node.iter(world).all(|node| !changed(node.last_changed())));
        let mut q_popup_of = world.query::<Ref<TooltipPopupOf>>();
        assert!(q_popup_of
            .iter(world)
            .all(|popup_of| !changed(popup_of.last_changed())));
        let mut q_popups = world.query::<Ref<TooltipPopups>>();
        assert!(q_popups
            .iter(world)
            .all(|popups| !changed(popups.last_changed())));
        assert_eq!(world.entities().count_spawned(), entities);
    }

    #[test]
    fn placements_try_the_preferred_side_then_the_opposite_side() {
        let mut app = popup_app();
        let tooltip = app
            .world_mut()
            .spawn(TooltipPopup {
                side: PopoverSide::Left,
                gap: 6.0,
            })
            .id();
        app.update();
        let popover = app.world().get::<Popover>(tooltip).unwrap();
        let placements: Vec<_> = popover
            .positions
            .iter()
            .map(|p| (p.side, p.align))
            .collect();
        assert_eq!(
            placements,
            vec![
                (PopoverSide::Left, PopoverAlign::Center),
                (PopoverSide::Left, PopoverAlign::Start),
                (PopoverSide::Left, PopoverAlign::End),
                (PopoverSide::Right, PopoverAlign::Center),
                (PopoverSide::Right, PopoverAlign::Start),
                (PopoverSide::Right, PopoverAlign::End),
            ]
        );
        assert!(popover.positions.iter().all(|p| p.gap == 6.0));
    }

    #[test]
    fn two_tooltips_describe_one_anchor() {
        let mut app = popup_app();
        let anchor = button(&mut app);
        let tooltip = popup_for(&mut app, anchor);
        let child_tooltip = app
            .world_mut()
            .spawn((TooltipPopup::default(), ChildOf(anchor)))
            .id();
        app.update();
        assert_eq!(popups(&app, anchor), vec![tooltip, child_tooltip]);
        assert_eq!(
            app.world().get::<TooltipPopupOf>(child_tooltip),
            Some(&TooltipPopupOf(anchor))
        );
        assert_eq!(
            described_by(&app, anchor),
            vec![NodeId(tooltip.to_bits()), NodeId(child_tooltip.to_bits())]
        );
    }

    #[test]
    fn despawning_a_tooltip_removes_only_its_description() {
        let mut app = popup_app();
        let other = NodeId(u64::MAX);
        let mut node = accesskit::Node::new(Role::Button);
        node.push_described_by(other);
        let anchor = app.world_mut().spawn(AccessibilityNode(node)).id();
        let first = popup_for(&mut app, anchor);
        let second = popup_for(&mut app, anchor);
        app.update();
        assert_eq!(
            described_by(&app, anchor),
            vec![other, NodeId(first.to_bits()), NodeId(second.to_bits())]
        );

        app.world_mut().entity_mut(first).despawn();
        app.update();
        assert_eq!(
            described_by(&app, anchor),
            vec![other, NodeId(second.to_bits())]
        );
        assert_eq!(popups(&app, anchor), vec![second]);

        app.world_mut().entity_mut(second).remove::<TooltipPopup>();
        app.update();
        assert_eq!(described_by(&app, anchor), vec![other]);
        assert!(app.world().get::<TooltipPopupOf>(second).is_none());
        assert!(popups(&app, anchor).is_empty());
    }

    #[test]
    fn description_waits_for_the_anchor_accessibility_node() {
        let mut app = popup_app();
        let anchor = app.world_mut().spawn_empty().id();
        let tooltip = popup_for(&mut app, anchor);
        app.update();
        app.update();
        app.world_mut()
            .entity_mut(anchor)
            .insert(AccessibilityNode(accesskit::Node::new(Role::Button)));
        app.update();
        assert_eq!(described_by(&app, anchor), vec![NodeId(tooltip.to_bits())]);
    }

    #[test]
    fn description_follows_anchor_changes_and_parent_loss() {
        let mut app = popup_app();
        let first = button(&mut app);
        let second = button(&mut app);
        let tooltip = app
            .world_mut()
            .spawn((TooltipPopup::default(), ChildOf(first)))
            .id();
        let id = NodeId(tooltip.to_bits());
        app.update();
        assert_eq!(described_by(&app, first), vec![id]);

        app.world_mut()
            .entity_mut(tooltip)
            .insert(PopoverAnchor::Entity(second));
        app.update();
        assert!(described_by(&app, first).is_empty());
        assert_eq!(described_by(&app, second), vec![id]);

        app.world_mut()
            .entity_mut(tooltip)
            .insert(PopoverAnchor::Parent);
        app.update();
        assert!(described_by(&app, second).is_empty());
        assert_eq!(described_by(&app, first), vec![id]);

        app.world_mut().entity_mut(tooltip).remove::<ChildOf>();
        app.update();
        assert!(described_by(&app, first).is_empty());
        assert!(app.world().get::<TooltipPopupOf>(tooltip).is_none());

        app.world_mut()
            .entity_mut(tooltip)
            .insert(PopoverAnchor::Entity(second));
        app.update();
        app.world_mut().entity_mut(tooltip).despawn();
        app.update();
        assert!(described_by(&app, second).is_empty());
    }

    #[test]
    fn despawning_the_anchor_keeps_the_tooltip() {
        let mut app = popup_app();
        let anchor = button(&mut app);
        let tooltip = popup_for(&mut app, anchor);
        app.update();
        app.world_mut().entity_mut(anchor).despawn();
        app.update();
        app.update();
        assert!(app.world().get_entity(tooltip).is_ok());
        assert!(app.world().get::<TooltipPopupOf>(tooltip).is_none());
    }

    #[test]
    fn an_anchor_that_does_not_exist_relates_to_nothing() {
        let mut app = popup_app();
        let anchor = app.world_mut().spawn_empty().id();
        app.world_mut().entity_mut(anchor).despawn();
        let tooltip = popup_for(&mut app, anchor);
        app.update();
        app.update();
        assert!(app.world().get::<TooltipPopupOf>(tooltip).is_none());
    }

    #[test]
    fn tooltip_popup_requires_override_clip() {
        let mut app = popup_app();
        let tooltip = app.world_mut().spawn(TooltipPopup::default()).id();
        assert!(app.world().entity(tooltip).contains::<OverrideClip>());
    }
}
