//! This module defines a stateful set of interaction events driven by the `PointerInput` stream
//! and the hover state of each Pointer.
//!
//! # Usage
//!
//! To receive events from this module, you must use an [`Observer`] or [`MessageReader`] with [`PointerEvent`]s.
//! The simplest example, registering a callback when an entity is hovered over by a pointer, looks like this:
//!
//! ```rust
//! # use bevy_ecs::prelude::*;
//! # use bevy_picking::prelude::*;
//! # let mut world = World::default();
//! world.spawn_empty()
//!     .observe(|event: On<PointerOver>| {
//!         println!("I am being hovered over");
//!     });
//! ```
//!
//! Observers give us three important properties:
//! 1. They allow for attaching event handlers to specific entities,
//! 2. they allow events to bubble up the entity hierarchy,
//! 3. and they allow events of different types to be called in a specific order.
//!
//! The order in which interaction events are received is extremely important, and you can read more
//! about it on the docs for the dispatcher system: [`pointer_events`]. This system runs in
//! [`PreUpdate`](bevy_app::PreUpdate) in [`PickingSystems::Hover`](crate::PickingSystems::Hover). All pointer-event
//! observers resolve during the sync point between [`pointer_events`] and
//! [`update_interactions`](crate::hover::update_interactions).
//!
//! # Events Types
//!
//! The events this module defines fall into a few broad categories:
//! + Hovering and movement: [`PointerOver`], [`PointerEnter`], [`PointerMove`], [`PointerLeave`], and [`PointerOut`].
//! + Clicking and pressing: [`PointerPress`], [`PointerRelease`], and [`PointerClick`].
//! + Dragging and dropping: [`PointerDragStart`], [`PointerDrag`], [`PointerDragEnd`], [`PointerDragEnter`], [`PointerDragOver`], [`PointerDragDrop`], [`PointerDragLeave`].
//!
//! These events each have a [`Pointer`] field, which contains information about the pointer.

use core::{fmt::Debug, time::Duration};
use std::collections::HashSet;

use bevy_camera::NormalizedRenderTarget;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{
    entity::{EntityHashMap, EntityHashSet},
    prelude::*,
    query::QueryData,
    system::SystemParam,
    traversal::Traversal,
};
use bevy_input::{
    mouse::{MouseScrollPixelsPerLine, MouseScrollUnit},
    touch::TouchPhase,
};
use bevy_math::{FloatOrd, Vec2};
use bevy_platform::collections::HashMap;
use bevy_platform::time::Instant;
use bevy_reflect::prelude::*;
use bevy_window::Window;
use tracing::debug;

use crate::{
    backend::{prelude::PointerLocation, HitData},
    hover::{
        get_hovered_entities, is_directly_hovered, HoverMap, PreviousHoverMap,
        PreviousPointerCaptureMap,
    },
    pointer::{Location, PointerAction, PointerButton, PointerId, PointerInput, PointerMap},
    PickingSettings,
};
///
/// Stores the common data needed for all pointer events.
///
/// The documentation for the [`pointer_events`] explains the events this module exposes and
/// the order in which they fire.
#[derive(Clone, PartialEq, Debug, Reflect)]
pub struct Pointer {
    /// The pointer that triggered this event
    pub id: PointerId,
    /// The [`NormalizedRenderTarget`] associated with the pointer, usually a window.
    pub target: NormalizedRenderTarget,
    /// The position of the pointer in the `target`.
    pub position: Vec2,
    /// Whether to propagate the event via `PointerTraversal`
    /// For [`PointerEnter`] and [`PointerLeave`] events, this is set to false.
    pub(crate) propagate: bool,
}

impl Pointer {
    /// Creates a new [`Pointer`].
    pub fn new(id: PointerId, location: Location) -> Self {
        Self {
            id,
            target: location.target,
            position: location.position,
            propagate: true,
        }
    }

    pub(crate) fn without_propagate(&self) -> Self {
        Self {
            id: self.id,
            target: self.target.clone(),
            position: self.position,
            propagate: false,
        }
    }

    /// Returns the [`Location`] of this pointer.
    pub fn location(&self) -> Location {
        Location {
            position: self.position,
            target: self.target.clone(),
        }
    }
}

/// A traversal query (i.e. it implements [`Traversal`]) intended for use with [`Pointer`] events.
///
/// Unless shortcircuited out by the [`Pointer`] event itself, this will always traverse to the
/// parent if the entity being visited has one. Otherwise, it propagates to the pointer's
/// window and stops there.
#[derive(QueryData)]
pub struct PointerTraversal {
    child_of: Option<&'static ChildOf>,
    window: Option<&'static Window>,
}

/// An [`EntityEvent`] that contains a [`Pointer`].
pub trait PointerEvent: EntityEvent {
    /// Returns the [`Pointer`] stored on this [`EntityEvent`].
    fn pointer(&self) -> &Pointer;
}

impl<E> Traversal<E> for PointerTraversal
where
    E: PointerEvent,
{
    fn traverse(item: Self::Item<'_, '_>, event: &E) -> Option<Entity> {
        if !event.pointer().propagate {
            return None;
        }

        let PointerTraversalItem { child_of, window } = item;

        // Send event to parent, if it has one.
        if let Some(child_of) = child_of {
            return Some(child_of.parent());
        };

        // Otherwise, send it to the window entity (unless this is a window entity).
        if window.is_none()
            && let NormalizedRenderTarget::Window(window_ref) = event.pointer().target
        {
            return Some(window_ref.entity());
        }

        None
    }
}

macro_rules! impl_pointer_event {
    ($event:ident) => {
        impl PointerEvent for $event {
            fn pointer(&self) -> &Pointer {
                &self.pointer
            }
        }
    };
}

/// Fires when a pointer is canceled, and its current interaction state is dropped.
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerCancel {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Information about the picking intersection.
    pub hit: HitData,
}

impl_pointer_event!(PointerCancel);

/// Fires when a pointer crosses into the bounds of a [target entity](EntityEvent::event_target).
/// Unlike [`PointerEnter`], this event bubbles up to all of the
/// [target entity's](EntityEvent::event_target) ancestors (traversed via the [`ChildOf`] relationship)
/// without restriction. Refer to [`pointer_events`] for more information on how these events are triggered.
/// Refer to [`PointerTraversal`] for how [`Pointer`] events are propagated.
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerOver {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Information about the picking intersection.
    pub hit: HitData,
}

impl_pointer_event!(PointerOver);

/// Fires when a pointer crosses into the bounds of a [target entity](EntityEvent::event_target).
/// Unlike [`PointerOver`], this event bubbles up through a subset of the
/// [target entity's](EntityEvent::event_target) ancestors
/// (traversed via the [`ChildOf`] relationship).
///
/// ### Event Propagation
/// An ancestor of a [target entity](EntityEvent::event_target) will receive an [`PointerEnter`] event
/// when the ancestor does not have a direct relation to any entity hovered by the
/// pointer in the previous frame. For example, for a given pointer:
///
/// If the previously hovered entity C has the following entity ancestry: A -> B -> C
///
/// And the currently hovered entity E has the following entity ancestry: A -> D -> E
///
/// [`PointerEnter`] events would be sent for both E and its direct ancestor D.
/// An [`PointerEnter`] event would not be sent for A because it is a shared ancestor of both C and E.
///
/// Note: An [`PointerEnter`] event may be fired for an ancestor even if the pointer does not enter
/// within the ancestor's bounds. More concretely, if a child's bounds extend beyond the parent's
/// and the pointer enters the child's bounds without crossing into the parent's,
/// two [`PointerEnter`] events are still emitted for both the child and the parent.
/// This matches the triggering behavior of `mouseenter` events on the web.
/// To find out whether a pointer is within the target entity's bounds
/// immediately upon entering, check the value of [`is_in_bounds`](PointerEnter::is_in_bounds).
///
/// Refer to [`pointer_events`] for more information on how these events are triggered.
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerEnter {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Information about the picking intersection.
    pub hit: HitData,
    /// Whether this pointer directly entered into the target entity's bounds at the
    /// time of the event.
    /// This may be false if this entity's child's bounds extended beyond the entity and
    /// the pointer entered within the child's bounds only.
    pub is_in_bounds: bool,
}

impl_pointer_event!(PointerEnter);

/// Fires when a pointer crosses out of the bounds of a [target entity](EntityEvent::event_target).
/// Unlike [`PointerLeave`], this event bubbles up to all of the
/// [target entity's](EntityEvent::event_target) ancestors (traversed via the [`ChildOf`] relationship)
/// without restriction. Refer to [`pointer_events`] for more information on how these events are triggered.
/// Refer to [`PointerTraversal`] for how [`Pointer`] events are propagated.
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerOut {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Information about the latest prior picking intersection.
    pub hit: HitData,
}

impl_pointer_event!(PointerOut);

/// Fires when a pointer crosses out of the bounds of a [target entity](EntityEvent::event_target).
/// Unlike [`PointerOut`], this event bubbles up through a subset of the
/// [target entity's](EntityEvent::event_target) ancestors
/// (traversed via the [`ChildOf`] relationship).
///
/// ### Event Propagation
/// An ancestor of a [target entity](EntityEvent::event_target) will receive a [`PointerLeave`] event
/// when the ancestor does not have a direct relation to any entity hovered by the
/// pointer in the current frame. For example, for a given pointer:
///
/// If the previously hovered entity C has the following entity ancestry: A -> B -> C
///
/// And the currently hovered entity E has the following entity ancestry: A -> D -> E
///
/// [`PointerLeave`] events would be sent for both C and its direct ancestor B.
/// A [`PointerLeave`] event would not be sent for A because it is a shared ancestor of both C and E.
///
/// Note: A [`PointerLeave`] event may be fired for an ancestor even if the pointer does not leave
/// the ancestor's bounds. More concretely, if a child's bounds extend beyond the parent's
/// and the pointer leaves from within those extended bounds,
/// two [`PointerLeave`] events are still emitted for both the child and the parent.
/// This matches the triggering behavior of `mouseleave` events on the web.
/// To find out whether the pointer was within the target entity's bounds
/// right before leaving, check the value of [`was_in_bounds`](PointerLeave::was_in_bounds).
///
/// Refer to [`pointer_events`] for more information on how these events are triggered.
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerLeave {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Information about the latest prior picking intersection.
    pub hit: HitData,
    /// Whether this pointer directly exited out of the target entity's bounds
    /// at the time of the event.
    /// This may be false if this entity's child's bounds extended beyond the entity and
    /// the pointer exited out of the child's bounds only.
    pub was_in_bounds: bool,
}

impl_pointer_event!(PointerLeave);

/// Fires when a pointer button is pressed over the [target entity](EntityEvent::event_target).
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerPress {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Pointer button pressed to trigger this event.
    pub button: PointerButton,
    /// Information about the picking intersection.
    pub hit: HitData,
    /// Number of consecutive presses, starting at `1`.
    pub count: u8,
}

impl_pointer_event!(PointerPress);

/// Fires when a pointer button is released over the [target entity](EntityEvent::event_target).
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerRelease {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Pointer button lifted to trigger this event.
    pub button: PointerButton,
    /// Information about the picking intersection.
    pub hit: HitData,
}

impl_pointer_event!(PointerRelease);

/// Fires when a pointer sends a pointer pressed event followed by a pointer released event over the
/// same entity or over two entities that share a common ancestor in the [`ChildOf`] hierarchy.
///
/// Target selection follows the [W3C Pointer Events specification](https://www.w3.org/TR/pointerevents/#event-dispatch)
/// for `click` targeting:
/// - If the pointer was captured via [`PointerCaptureMap`](crate::hover::PointerCaptureMap) when released, this event targets the
///   capturing entity.
/// - When the pressed and released entities are the same, this event targets that
///   entity.
/// - If the pressed and released entities share a lowest common ancestor, this event targets that ancestor.
/// - If they share no common ancestor, no [`PointerClick`] event is emitted.
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerClick {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Pointer button pressed and lifted to trigger this event.
    pub button: PointerButton,
    /// Information about the picking intersection.
    ///
    /// When the click targets a lowest common ancestor rather than an exact match, this describes
    /// the ancestor's own hit if it was hovered on release, or otherwise the released entity's hit.
    pub hit: HitData,
    /// Duration between the pointer pressed and lifted for this click
    pub duration: Duration,
    /// Number of consecutive clicks, starting at `1`.
    pub count: u8,
}

impl_pointer_event!(PointerClick);

/// Fires while a pointer is moving over the [target entity](EntityEvent::event_target).
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerMove {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Information about the picking intersection.
    pub hit: HitData,
    /// The change in position since the last move event.
    ///
    /// This is stored in screen pixels, not world coordinates. Screen pixels go from top-left to
    /// bottom-right, whereas (in 2D) world coordinates go from bottom-left to top-right. Consider
    /// using methods on [`Camera`](bevy_camera::Camera) to convert from screen-space to
    /// world-space.
    pub delta: Vec2,
}

impl_pointer_event!(PointerMove);

/// Fires when the [target entity](EntityEvent::event_target) receives a pointer pressed event followed by a pointer move event.
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerDragStart {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Pointer button pressed and moved to trigger this event.
    pub button: PointerButton,
    /// Information about the picking intersection.
    pub hit: HitData,
}

impl_pointer_event!(PointerDragStart);

/// Fires while the [target entity](EntityEvent::event_target) is being dragged.
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerDrag {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Pointer button pressed and moved to trigger this event.
    pub button: PointerButton,
    /// The total distance vector of a drag, measured from drag start to the current position.
    ///
    /// This is stored in screen pixels, not world coordinates. Screen pixels go from top-left to
    /// bottom-right, whereas (in 2D) world coordinates go from bottom-left to top-right. Consider
    /// using methods on [`Camera`](bevy_camera::Camera) to convert from screen-space to
    /// world-space.
    pub distance: Vec2,
    /// The change in position since the last drag event.
    ///
    /// This is stored in screen pixels, not world coordinates. Screen pixels go from top-left to
    /// bottom-right, whereas (in 2D) world coordinates go from bottom-left to top-right. Consider
    /// using methods on [`Camera`](bevy_camera::Camera) to convert from screen-space to
    /// world-space.
    pub delta: Vec2,
}

impl_pointer_event!(PointerDrag);

/// Fires when a pointer is dragging the [target entity](EntityEvent::event_target) and a pointer released event is received.
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerDragEnd {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Pointer button pressed, moved, and released to trigger this event.
    pub button: PointerButton,
    /// The vector of drag movement measured from start to final pointer position.
    ///
    /// This is stored in screen pixels, not world coordinates. Screen pixels go from top-left to
    /// bottom-right, whereas (in 2D) world coordinates go from bottom-left to top-right. Consider
    /// using methods on [`Camera`](bevy_camera::Camera) to convert from screen-space to
    /// world-space.
    pub distance: Vec2,
}

impl_pointer_event!(PointerDragEnd);

/// Fires when a pointer dragging the `dragged` entity enters the [target entity](EntityEvent::event_target)
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerDragEnter {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Pointer button pressed to enter drag.
    pub button: PointerButton,
    /// The entity that was being dragged when the pointer entered the [target entity](EntityEvent::event_target).
    pub dragged: Entity,
    /// Information about the picking intersection.
    pub hit: HitData,
}

impl_pointer_event!(PointerDragEnter);

/// Fires while the `dragged` entity is being dragged over the [target entity](EntityEvent::event_target).
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerDragOver {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Pointer button pressed while dragging over.
    pub button: PointerButton,
    /// The entity that was being dragged when the pointer was over the [target entity](EntityEvent::event_target).
    pub dragged: Entity,
    /// Information about the picking intersection.
    pub hit: HitData,
}

impl_pointer_event!(PointerDragOver);

/// Fires when a pointer dragging the `dragged` entity leaves the [target entity](EntityEvent::event_target).
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerDragLeave {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Pointer button pressed while leaving drag.
    pub button: PointerButton,
    /// The entity that was being dragged when the pointer left the [target entity](EntityEvent::event_target).
    pub dragged: Entity,
    /// Information about the latest prior picking intersection.
    pub hit: HitData,
}

impl_pointer_event!(PointerDragLeave);

/// Fires when a pointer drops the `dropped` entity onto the [target entity](EntityEvent::event_target).
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerDragDrop {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// Pointer button released to drop.
    pub button: PointerButton,
    /// The entity that was dropped onto the [target entity](EntityEvent::event_target).
    pub dropped: Entity,
    /// Information about the picking intersection.
    pub hit: HitData,
}

impl_pointer_event!(PointerDragDrop);

/// Fires while a pointer is scrolling over the [target entity](EntityEvent::event_target).
#[derive(EntityEvent, Message, Clone, PartialEq, Debug, Reflect)]
#[entity_event(propagate = PointerTraversal, auto_propagate)]
#[reflect(Clone, PartialEq)]
pub struct PointerScroll {
    /// The entity this pointer event happened for.
    pub entity: Entity,
    /// The pointer that triggered this event
    pub pointer: Pointer,
    /// The mouse scroll unit.
    pub unit: MouseScrollUnit,
    /// The horizontal scroll value.
    pub x: f32,
    /// The vertical scroll value.
    pub y: f32,
    /// Information about the picking intersection.
    pub hit: HitData,
    /// Touch phase of the input.
    ///
    /// When using a mouse, this will always be [`TouchPhase::Moved`].
    pub phase: TouchPhase,
}

impl_pointer_event!(PointerScroll);

impl PointerScroll {
    /// Converts the units to [`MouseScrollUnit::Line`]
    pub fn to_lines(&self, conversion_ratio: &MouseScrollPixelsPerLine) -> Self {
        if self.unit == MouseScrollUnit::Pixel {
            PointerScroll {
                entity: self.entity,
                pointer: self.pointer.clone(),
                unit: MouseScrollUnit::Line,
                x: self.x / *conversion_ratio,
                y: self.y / *conversion_ratio,
                hit: self.hit.clone(),
                phase: self.phase,
            }
        } else {
            self.clone()
        }
    }
    /// Converts the units to [`MouseScrollUnit::Pixel`]
    pub fn to_pixels(&self, conversion_ratio: &MouseScrollPixelsPerLine) -> Self {
        if self.unit == MouseScrollUnit::Line {
            PointerScroll {
                entity: self.entity,
                pointer: self.pointer.clone(),
                unit: MouseScrollUnit::Pixel,
                x: self.x * *conversion_ratio,
                y: self.y * *conversion_ratio,
                hit: self.hit.clone(),
                phase: self.phase,
            }
        } else {
            self.clone()
        }
    }
}

/// Dragging state.
#[derive(Clone, PartialEq, Debug, Reflect)]
#[reflect(Clone, PartialEq)]
pub struct DragEntry {
    /// The position of the pointer at drag start.
    ///
    /// This is stored in screen pixels, not world coordinates. Screen pixels go from top-left to
    /// bottom-right, whereas (in 2D) world coordinates go from bottom-left to top-right. Consider
    /// using [`Camera::viewport_to_world`](bevy_camera::Camera::viewport_to_world) or
    /// [`Camera::viewport_to_world_2d`](bevy_camera::Camera::viewport_to_world_2d) to
    /// convert from screen-space to world-space.
    pub start_pos: Vec2,
    /// The latest position of the pointer during this drag, used to compute deltas.
    ///
    /// This is stored in screen pixels, not world coordinates. Screen pixels go from top-left to
    /// bottom-right, whereas (in 2D) world coordinates go from bottom-left to top-right. Consider
    /// using [`Camera::viewport_to_world`](bevy_camera::Camera::viewport_to_world) or
    /// [`Camera::viewport_to_world_2d`](bevy_camera::Camera::viewport_to_world_2d) to
    /// convert from screen-space to world-space.
    pub latest_pos: Vec2,
}

/// An entry in the cache that drives the `pointer_events` system, storing additional data
/// about pointer button presses.
#[derive(Debug, Clone, Default, Reflect)]
#[reflect(Debug, Clone, Default)]
pub struct PointerButtonState {
    /// Stores the press location and start time for each button currently being pressed by the pointer.
    pub pressing: EntityHashMap<(Location, Instant, HitData)>,
    /// Stores the latest click time and count for each clicked entity.
    pub clicking: EntityHashMap<(Instant, u8)>,
    /// Stores the starting and current locations for each entity currently being dragged by the pointer.
    pub dragging: EntityHashMap<DragEntry>,
    /// Stores the hit data for each entity currently being dragged over by the pointer.
    pub dragging_over: EntityHashMap<HitData>,
}

impl PointerButtonState {
    /// Clears all press and drag data tracked for this button on its pointer.
    pub fn clear(&mut self) {
        self.pressing.clear();
        self.dragging.clear();
        self.dragging_over.clear();
    }
}

/// A cache map containing the ancestry of hovered entities
#[derive(Debug, Clone, Default, Deref, DerefMut, Reflect)]
#[reflect(Debug, Clone, Default)]
pub struct HoveredEntityAncestors(EntityHashMap<EntityHashSet>);

impl HoveredEntityAncestors {
    /// Clears self and rebuilds a map of every hovered entity to its ancestors.
    ///
    /// This map is used to calculate which entities should receive [`PointerEnter`] or [`PointerLeave`] events.
    pub fn rebuild(
        &mut self,
        hover_map: &HoverMap,
        pointer_state: &PointerState,
        ancestors_query: &Query<&ChildOf>,
    ) {
        self.clear();
        for hovered_entity in hover_map
            .iter()
            .flat_map(|(_, hashmap)| hashmap.iter().map(|data| *data.0))
        {
            // If the ancestors were already added into the map, do not re-fetch
            if self.contains_key(&hovered_entity) {
                continue;
            }
            // If the ancestors were previously fetched, just re-use the entry.
            if let Some(previous_entry) =
                pointer_state.hovered_entity_ancestors.get(&hovered_entity)
            {
                self.insert(hovered_entity, previous_entry.clone());
            } else {
                let mut ancestors = EntityHashSet::new();
                for member in ancestors_query.iter_ancestors(hovered_entity) {
                    ancestors.insert(member);
                }
                self.insert(hovered_entity, ancestors);
            }
        }
    }

    /// Returns a new combined `HashSet` of ancestors for the provided `hover_entities`
    pub fn get_ancestors_union(&self, hover_entities: &EntityHashSet) -> EntityHashSet {
        hover_entities
            .iter()
            .flat_map(|entity| self.get(entity))
            .flat_map(|set| set.iter().copied())
            .collect::<EntityHashSet>()
    }

    /// Returns the ancestors for the provided `hover_entity`, if it has been created
    pub fn get_ancestors(&self, hover_entity: &Entity) -> Option<&EntityHashSet> {
        self.get(hover_entity)
    }
}

/// State for all pointers.
#[derive(Debug, Clone, Default, Resource, Reflect)]
#[reflect(Debug, Clone, Default, Resource)]
pub struct PointerState {
    /// Pressing and dragging state, organized by pointer and button.
    pub pointer_buttons: HashMap<(PointerId, PointerButton), PointerButtonState>,
    /// A cache map providing the set of an entity's ancestors for a given hovered entity.
    pub hovered_entity_ancestors: HoveredEntityAncestors,
}

impl PointerState {
    /// Retrieves the current state for a specific pointer and button, if it has been created.
    pub fn get(&self, pointer_id: PointerId, button: PointerButton) -> Option<&PointerButtonState> {
        self.pointer_buttons.get(&(pointer_id, button))
    }

    /// Provides write access to the state of a pointer and button, creating it if it does not yet exist.
    pub fn get_mut(
        &mut self,
        pointer_id: PointerId,
        button: PointerButton,
    ) -> &mut PointerButtonState {
        self.pointer_buttons
            .entry((pointer_id, button))
            .or_default()
    }

    /// Retrieves the ancestors for a given hovered entity
    pub fn get_ancestors(&self, hovered_entity: &Entity) -> Option<&EntityHashSet> {
        self.hovered_entity_ancestors.get_ancestors(hovered_entity)
    }

    /// Retrieves the union of ancestors for the given hovered entities
    pub fn get_ancestors_union(&self, hovered_entities: &EntityHashSet) -> EntityHashSet {
        self.hovered_entity_ancestors
            .get_ancestors_union(hovered_entities)
    }

    /// Clears all the data associated with all of the buttons on a pointer. Does not free the underlying memory.
    pub fn clear(&mut self, pointer_id: PointerId) {
        for button in PointerButton::iter() {
            if let Some(state) = self.pointer_buttons.get_mut(&(pointer_id, button)) {
                state.clear();
            }
        }
    }
}

/// A helper system param for accessing the picking event writers.
#[derive(SystemParam)]
pub struct PickingMessageWriters<'w> {
    cancel_events: MessageWriter<'w, PointerCancel>,
    click_events: MessageWriter<'w, PointerClick>,
    pressed_events: MessageWriter<'w, PointerPress>,
    drag_drop_events: MessageWriter<'w, PointerDragDrop>,
    drag_end_events: MessageWriter<'w, PointerDragEnd>,
    drag_enter_events: MessageWriter<'w, PointerDragEnter>,
    drag_events: MessageWriter<'w, PointerDrag>,
    drag_leave_events: MessageWriter<'w, PointerDragLeave>,
    drag_over_events: MessageWriter<'w, PointerDragOver>,
    drag_start_events: MessageWriter<'w, PointerDragStart>,
    scroll_events: MessageWriter<'w, PointerScroll>,
    move_events: MessageWriter<'w, PointerMove>,
    out_events: MessageWriter<'w, PointerOut>,
    over_events: MessageWriter<'w, PointerOver>,
    leave_events: MessageWriter<'w, PointerLeave>,
    enter_events: MessageWriter<'w, PointerEnter>,
    released_events: MessageWriter<'w, PointerRelease>,
}

/// Dispatches interaction events to the target entities.
///
/// Within a single frame, events are dispatched in the following order:
/// + [`PointerOut`] → [`PointerLeave`] → [`PointerDragLeave`].
/// + [`PointerDragEnter`] → [`PointerEnter`] → [`PointerOver`].
/// + Any number of any of the following:
///   + For each movement: [`PointerDragStart`] → [`PointerDrag`] → [`PointerDragOver`] → [`PointerMove`].
///   + For each button press: [`PointerPress`] or [`PointerClick`] → [`PointerRelease`] → [`PointerDragDrop`] → [`PointerDragEnd`] → [`PointerDragLeave`].
///   + For each pointer cancellation: [`PointerCancel`].
///
/// Additionally, across multiple frames, the following are also strictly
/// ordered by the interaction state machine:
/// + When a pointer moves over the target:
///   [`PointerOver`], [`PointerEnter`], [`PointerMove`], [`PointerLeave`], [`PointerOut`].
/// + When a pointer presses buttons on the target:
///   [`PointerPress`], [`PointerClick`], [`PointerRelease`].
/// + When a pointer drags the target:
///   [`PointerDragStart`], [`PointerDrag`], [`PointerDragEnd`].
/// + When a pointer drags something over the target:
///   [`PointerDragEnter`], [`PointerDragOver`], [`PointerDragDrop`], [`PointerDragLeave`].
/// + When a pointer is canceled:
///   No other events will follow the [`PointerCancel`] event for that pointer.
///
/// Four events -- [`PointerOver`], [`PointerEnter`], [`PointerLeave`] and [`PointerOut`] -- are driven only by the [`HoverMap`].
/// The rest rely on additional data from the [`PointerInput`] event stream. To
/// receive these events for a custom pointer, you must add [`PointerInput`]
/// events.
///
/// When the pointer goes from hovering entity A to entity B, entity A will
/// receive [`PointerOut`] and [`PointerEnter`] and then entity B will receive [`PointerLeave`] and [`PointerOver`].
/// No entity will ever receive both an [`PointerOver`] and an [`PointerOut`] or
/// an [`PointerEnter`] and a [`PointerLeave`] event during the same frame.
///
/// When we account for event bubbling, the two pairs of events,
/// [`PointerOut`] [`PointerOver`] and [`PointerEnter`] [`PointerLeave`], behave differently. When the hovering focus shifts
/// between children, parent entities may receive redundant [`PointerOut`] → [`PointerOver`] pairs. In
/// the case of [`PointerEnter`] → [`PointerLeave`], shared parent entities will not receive [`PointerEnter`]
/// or [`PointerLeave`].
///
/// For cross-frame releases, [`PointerRelease`] targets the entity hovered in the *previous frame*,
/// rather than the current frame, and [`PointerClick`] targets the capturing entity if the pointer
/// was captured via [`PointerCaptureMap`](crate::hover::PointerCaptureMap) when released, or
/// otherwise the lowest common inclusive ancestor of the pressed entity and the entity hovered in
/// the *previous frame*. This is because touch pointers hover nothing on the frame they are
/// released. The end effect is that these two events can be received sequentially after a
/// [`PointerOut`] event (but always on the same frame as the [`PointerOut`] event). When a pointer
/// button is pressed and released on the same frame, both events use the current frame's
/// [`HoverMap`] (if non-empty) rather than [`PreviousHoverMap`].
///
/// Note: Though it is common for the [`PointerInput`] stream may contain
/// multiple pointer movements and presses each frame, the hover state is
/// determined only by the pointer's *final position*. Since the hover state
/// ultimately determines which entities receive events, this may mean that an
/// entity can receive events from before or after it was actually hovered.
pub fn pointer_events(
    // Input
    mut input_events: MessageReader<PointerInput>,
    // ECS State
    pointers: Query<(&PointerId, &PointerLocation)>,
    ancestors_query: Query<&ChildOf>,
    pointer_map: Res<PointerMap>,
    hover_map: Res<HoverMap>,
    previous_hover_map: Res<PreviousHoverMap>,
    previous_capture_map: Option<Res<PreviousPointerCaptureMap>>,
    picking_settings: Res<PickingSettings>,
    mut pointer_state: ResMut<PointerState>,
    mut hovered_entity_ancestors: Local<HoveredEntityAncestors>,
    mut sent_leave: Local<HashSet<(PointerId, Entity)>>,
    mut sent_enter: Local<HashSet<(PointerId, Entity)>>,
    mut last_known_locations: Local<HashMap<PointerId, Location>>,
    // Output
    mut commands: Commands,
    mut message_writers: PickingMessageWriters,
) {
    // Setup utilities
    let now = Instant::now();
    // Track last known locations so despawned pointers can still send `Out` and `Leave` events.
    last_known_locations.retain(|pointer_id, _| {
        pointer_map.get_entity(*pointer_id).is_some() || previous_hover_map.contains_key(pointer_id)
    });
    for (pointer_id, pointer) in &pointers {
        if let Some(location) = &pointer.location {
            last_known_locations.insert(*pointer_id, location.clone());
        }
    }
    let pointer_location = |pointer_id: PointerId| {
        pointer_map
            .get_entity(pointer_id)
            .and_then(|entity| pointers.get(entity).ok())
            .and_then(|(_, pointer)| pointer.location.clone())
            .or_else(|| last_known_locations.get(&pointer_id).cloned())
    };
    hovered_entity_ancestors.rebuild(&hover_map, &pointer_state, &ancestors_query);
    sent_leave.clear();
    sent_enter.clear();

    // If the entity was hovered by a specific pointer last frame...
    for (pointer_id, hovered_entity, hit) in previous_hover_map
        .iter()
        .flat_map(|(id, hashmap)| hashmap.iter().map(|data| (*id, *data.0, data.1.clone())))
    {
        // ...but is now not being hovered by that same pointer...
        if !hover_map
            .get(&pointer_id)
            .iter()
            .any(|e| e.contains_key(&hovered_entity))
        {
            let Some(location) = pointer_location(pointer_id) else {
                debug!(
                    "Unable to get location for pointer {:?} during pointer out",
                    pointer_id
                );
                continue;
            };

            let pointer = Pointer::new(pointer_id, location);

            // Always send Out events
            let out_event = PointerOut {
                pointer: pointer.clone(),
                entity: hovered_entity,
                hit: hit.clone(),
            };
            commands.trigger(out_event.clone());
            message_writers.out_events.write(out_event);

            // Potentially send `Leave` events to the entity and all of its ancestors
            let mut entities_to_send_leave =
                pointer_state.get_ancestors(&hovered_entity).map_or_else(
                    || {
                        ancestors_query
                            .iter_ancestors(hovered_entity)
                            .collect::<EntityHashSet>()
                    },
                    Clone::clone,
                );
            entities_to_send_leave.insert(hovered_entity);
            // Ensure we do not double send to any other entities that have already been sent to during this loop
            entities_to_send_leave.retain(|entity| !sent_leave.contains(&(pointer_id, *entity)));
            if !entities_to_send_leave.is_empty() {
                // Fetch the currently hovered entities and their ancestors
                let new_hovered_entities = get_hovered_entities(&hover_map, &pointer_id);
                let new_hovered_ancestors =
                    hovered_entity_ancestors.get_ancestors_union(&new_hovered_entities);
                let union = new_hovered_entities
                    .union(&new_hovered_ancestors)
                    .copied()
                    .collect::<EntityHashSet>();
                // Keep entities and ancestors that are not going to continue to be hovered over
                entities_to_send_leave.retain(|entity| !union.contains(entity));
                // Send `Leave` events for those entities.
                // Note that `Leave` events send without propagation; we manually calculated
                // which ancestors should receive one.
                for leave_event in entities_to_send_leave.iter().map(|entity| PointerLeave {
                    pointer: pointer.without_propagate(),
                    hit: hit.clone(),
                    was_in_bounds: is_directly_hovered(&previous_hover_map.0, &pointer_id, entity),
                    entity: *entity,
                }) {
                    let entity = leave_event.entity;
                    commands.trigger(leave_event.clone());
                    message_writers.leave_events.write(leave_event);
                    sent_leave.insert((pointer_id, entity));
                }
            }

            // Possibly send DragLeave events
            for button in PointerButton::iter() {
                let state = pointer_state.get_mut(pointer_id, button);
                state.dragging_over.remove(&hovered_entity);
                for drag_target in state.dragging.keys() {
                    let drag_leave_event = PointerDragLeave {
                        pointer: pointer.clone(),
                        entity: hovered_entity,
                        button,
                        dragged: *drag_target,
                        hit: hit.clone(),
                    };
                    commands.trigger(drag_leave_event.clone());
                    message_writers.drag_leave_events.write(drag_leave_event);
                }
            }
        }
    }

    // Iterate all currently hovered entities for each pointer
    for (pointer_id, hovered_entity, hit) in hover_map
        .iter()
        .flat_map(|(id, hashmap)| hashmap.iter().map(|data| (*id, *data.0, data.1.clone())))
    {
        // Continue if the pointer does not have a valid location.
        let Some(location) = pointer_location(pointer_id) else {
            debug!(
                "Unable to get location for pointer {:?} during pointer over",
                pointer_id
            );
            continue;
        };

        let pointer = Pointer::new(pointer_id, location);

        // For each button update its `dragging_over` state and possibly emit DragEnter events.
        for button in PointerButton::iter() {
            let state = pointer_state.get_mut(pointer_id, button);

            // Only update the `dragging_over` state if there is at least one entity being dragged.
            // Only emit DragEnter events for this `hovered_entity`, if it had no previous `dragging_over` state.
            if !state.dragging.is_empty()
                && state
                    .dragging_over
                    .insert(hovered_entity, hit.clone())
                    .is_none()
            {
                for drag_target in state.dragging.keys() {
                    let drag_enter_event = PointerDragEnter {
                        pointer: pointer.clone(),
                        entity: hovered_entity,
                        button,
                        dragged: *drag_target,
                        hit: hit.clone(),
                    };
                    commands.trigger(drag_enter_event.clone());
                    message_writers.drag_enter_events.write(drag_enter_event);
                }
            }
        }

        // If the `hovered_entity` was not hovered by the same pointer the previous frame...
        if !previous_hover_map
            .get(&pointer_id)
            .iter()
            .any(|e| e.contains_key(&hovered_entity))
        {
            // Potentially send `Enter` events to the entity and all of its ancestors
            let mut entities_to_send_enter = hovered_entity_ancestors
                .get_ancestors(&hovered_entity)
                .map_or_else(
                    || {
                        ancestors_query
                            .iter_ancestors(hovered_entity)
                            .collect::<EntityHashSet>()
                    },
                    Clone::clone,
                );
            entities_to_send_enter.insert(hovered_entity);
            // Ensure we do not double send to any other entities that have already been sent to during this loop
            entities_to_send_enter
                .retain(|entity: &Entity| !sent_enter.contains(&(pointer_id, *entity)));
            if !entities_to_send_enter.is_empty() {
                // Fetch the previously hovered entities and their ancestors
                let prev_hovered_entities = get_hovered_entities(&previous_hover_map, &pointer_id);
                let prev_hovered_ancestors =
                    pointer_state.get_ancestors_union(&prev_hovered_entities);
                let union = prev_hovered_entities
                    .union(&prev_hovered_ancestors)
                    .copied()
                    .collect::<EntityHashSet>();
                // Keep entities and ancestors that were not hovered over previously
                entities_to_send_enter.retain(|entity| !union.contains(entity));
                // Send `Enter` events for those entities.
                // Note that `Enter` events send without propagation; we manually calculated
                // which ancestors should receive one.
                for enter_event in entities_to_send_enter.iter().map(|entity| PointerEnter {
                    pointer: pointer.without_propagate(),
                    entity: *entity,
                    hit: hit.clone(),
                    is_in_bounds: is_directly_hovered(&hover_map.0, &pointer_id, entity),
                }) {
                    let entity = enter_event.entity;
                    commands.trigger(enter_event.clone());
                    message_writers.enter_events.write(enter_event);
                    sent_enter.insert((pointer_id, entity));
                }
            }

            // Always send Over events
            let over_event = PointerOver {
                pointer: pointer.clone(),
                entity: hovered_entity,
                hit: hit.clone(),
            };
            commands.trigger(over_event.clone());
            message_writers.over_events.write(over_event);
        }
    }

    // Update pointer_state with the current hovered entity ancestors
    // We swap with the Local SystemParam's map, which will be rebuilt
    // on the next invocation of `pointer_events`
    core::mem::swap(
        &mut hovered_entity_ancestors.0,
        &mut pointer_state.hovered_entity_ancestors,
    );

    // Track `(pointer_id, button)` pairs pressed earlier in this frame so a same-frame release
    // uses the current `hover_map` rather than going backwards in time to `previous_hover_map`.
    let mut pressed_this_frame = HashSet::<(PointerId, PointerButton)>::new();
    // Track pointers whose pre-frame capture has already been consumed by a `Release` or
    // `Cancel` in this frame so subsequent events do not reuse a stale capture.
    let mut consumed_captures = HashSet::<PointerId>::new();

    // Dispatch input events...
    for PointerInput {
        pointer_id,
        location,
        action,
    } in input_events.read().cloned()
    {
        let pointer = Pointer::new(pointer_id, location.clone());
        match action {
            PointerAction::Press(button) => {
                pressed_this_frame.insert((pointer_id, button));
                let state = pointer_state.get_mut(pointer_id, button);
                state.clicking.retain(|_, (last_click, _)| {
                    now - *last_click <= picking_settings.multi_click_interval
                });

                // If it's a press, emit a Pressed event and mark the hovered entities as pressed
                for (hovered_entity, hit) in hover_map
                    .get(&pointer_id)
                    .iter()
                    .flat_map(|h| h.iter().map(|(entity, data)| (*entity, data.clone())))
                {
                    let count = state
                        .clicking
                        .get(&hovered_entity)
                        .map_or(1, |(_, count)| count.saturating_add(1));
                    state.clicking.insert(hovered_entity, (now, count));
                    let pressed_event = PointerPress {
                        pointer: pointer.clone(),
                        entity: hovered_entity,
                        button,
                        hit: hit.clone(),
                        count,
                    };
                    commands.trigger(pressed_event.clone());
                    message_writers.pressed_events.write(pressed_event);
                    // Also insert the press into the state
                    state
                        .pressing
                        .insert(hovered_entity, (location.clone(), now, hit));
                }
            }
            PointerAction::Release(button) => {
                let state = pointer_state.get_mut(pointer_id, button);
                state.clicking.retain(|_, (last_click, _)| {
                    now - *last_click <= picking_settings.multi_click_interval
                });

                let captured = if consumed_captures.insert(pointer_id) {
                    previous_capture_map
                        .as_deref()
                        .and_then(|map| map.get(&pointer_id))
                } else {
                    None
                };

                let release_hovered = if pressed_this_frame.remove(&(pointer_id, button)) {
                    hover_map
                        .get(&pointer_id)
                        .filter(|hovered| !hovered.is_empty())
                        .or_else(|| previous_hover_map.get(&pointer_id))
                } else {
                    previous_hover_map.get(&pointer_id)
                };

                dispatch_release_clicks(
                    state,
                    &pointer,
                    button,
                    now,
                    release_hovered,
                    captured,
                    &ancestors_query,
                    &mut commands,
                    &mut message_writers.click_events,
                );

                // Always send Release events on the entities hovered for this release.
                if let Some(hovered_entities) = release_hovered {
                    for (&hovered_entity, hit) in hovered_entities {
                        let released_event = PointerRelease {
                            pointer: pointer.clone(),
                            button,
                            hit: hit.clone(),
                            entity: hovered_entity,
                        };
                        commands.trigger(released_event.clone());
                        message_writers.released_events.write(released_event);
                    }
                }

                // Then emit the drop events.
                for (drag_target, drag) in state.dragging.drain() {
                    // Emit DragDrop
                    for (dragged_over, hit) in state.dragging_over.iter() {
                        let drag_drop_event = PointerDragDrop {
                            pointer: pointer.clone(),
                            entity: *dragged_over,
                            button,
                            dropped: drag_target,
                            hit: hit.clone(),
                        };
                        commands.trigger(drag_drop_event.clone());
                        message_writers.drag_drop_events.write(drag_drop_event);
                    }
                    // Emit DragEnd
                    let drag_end_event = PointerDragEnd {
                        pointer: pointer.clone(),
                        entity: drag_target,
                        button,
                        distance: drag.latest_pos - drag.start_pos,
                    };
                    commands.trigger(drag_end_event.clone());
                    message_writers.drag_end_events.write(drag_end_event);
                    // Emit DragLeave
                    for (dragged_over, hit) in state.dragging_over.iter() {
                        let drag_leave_event = PointerDragLeave {
                            pointer: pointer.clone(),
                            entity: *dragged_over,
                            button,
                            dragged: drag_target,
                            hit: hit.clone(),
                        };
                        commands.trigger(drag_leave_event.clone());
                        message_writers.drag_leave_events.write(drag_leave_event);
                    }
                }

                // Finally, we can clear the state of everything relating to presses or drags.
                state.clear();
            }
            // Moved
            PointerAction::Move { delta } => {
                if delta == Vec2::ZERO {
                    continue; // If delta is zero, the following events will not be triggered.
                }
                // Triggers during movement even if not over an entity
                for button in PointerButton::iter() {
                    let state = pointer_state.get_mut(pointer_id, button);

                    // Emit DragEntry and DragStart the first time we move while pressing an entity
                    for (press_target, (location, _, hit)) in state.pressing.iter() {
                        if state.dragging.contains_key(press_target) {
                            continue; // This entity is already logged as being dragged
                        }
                        state.dragging.insert(
                            *press_target,
                            DragEntry {
                                start_pos: location.position,
                                latest_pos: location.position,
                            },
                        );
                        let drag_start_event = PointerDragStart {
                            pointer: pointer.clone(),
                            entity: *press_target,
                            button,
                            hit: hit.clone(),
                        };

                        commands.trigger(drag_start_event.clone());
                        message_writers.drag_start_events.write(drag_start_event);

                        // Insert dragging over state and emit DragEnter for hovered entities.
                        for (hovered_entity, hit) in hover_map
                            .get(&pointer_id)
                            .iter()
                            .flat_map(|h| h.iter().map(|(entity, data)| (*entity, data.to_owned())))
                            .filter(|(hovered_entity, _)| *hovered_entity != *press_target)
                        {
                            // Inserting the `dragging_over` state here ensures the `DragEnter` event won't be dispatched twice.
                            state.dragging_over.insert(hovered_entity, hit.clone());
                            let drag_enter_event = PointerDragEnter {
                                pointer: pointer.clone(),
                                entity: hovered_entity,
                                button,
                                dragged: *press_target,
                                hit: hit.clone(),
                            };
                            commands.trigger(drag_enter_event.clone());
                            message_writers.drag_enter_events.write(drag_enter_event);
                        }
                    }

                    // Emit Drag events to the entities we are dragging
                    for (drag_target, drag) in state.dragging.iter_mut() {
                        let delta = location.position - drag.latest_pos;
                        if delta == Vec2::ZERO {
                            continue; // No need to emit a Drag event if there is no movement
                        }
                        let drag_event = PointerDrag {
                            pointer: pointer.clone(),
                            entity: *drag_target,
                            button,
                            distance: location.position - drag.start_pos,
                            delta,
                        };
                        commands.trigger(drag_event.clone());
                        message_writers.drag_events.write(drag_event);

                        // Update drag position
                        drag.latest_pos = location.position;

                        // Emit corresponding DragOver to the hovered entities
                        for (hovered_entity, hit) in hover_map
                            .get(&pointer_id)
                            .iter()
                            .flat_map(|h| h.iter().map(|(entity, data)| (*entity, data.to_owned())))
                            .filter(|(hovered_entity, _)| *hovered_entity != *drag_target)
                        {
                            let drag_over_event = PointerDragOver {
                                pointer: pointer.clone(),
                                entity: hovered_entity,
                                button,
                                dragged: *drag_target,
                                hit: hit.clone(),
                            };
                            commands.trigger(drag_over_event.clone());
                            message_writers.drag_over_events.write(drag_over_event);
                        }
                    }
                }

                for (hovered_entity, hit) in hover_map
                    .get(&pointer_id)
                    .iter()
                    .flat_map(|h| h.iter().map(|(entity, data)| (*entity, data.to_owned())))
                {
                    // Emit Move events to the entities we are hovering
                    let move_event = PointerMove {
                        pointer: pointer.clone(),
                        entity: hovered_entity,
                        hit: hit.clone(),
                        delta,
                    };
                    commands.trigger(move_event.clone());
                    message_writers.move_events.write(move_event);
                }
            }
            PointerAction::Scroll { x, y, unit, phase } => {
                for (hovered_entity, hit) in hover_map
                    .get(&pointer_id)
                    .iter()
                    .flat_map(|h| h.iter().map(|(entity, data)| (*entity, data.clone())))
                {
                    // Emit Scroll events to the entities we are hovering
                    let scroll_event = PointerScroll {
                        pointer: pointer.clone(),
                        entity: hovered_entity,
                        unit,
                        x,
                        y,
                        hit: hit.clone(),
                        phase,
                    };
                    commands.trigger(scroll_event.clone());
                    message_writers.scroll_events.write(scroll_event);
                }
            }
            // Canceled
            PointerAction::Cancel => {
                // Emit a Cancel to the hovered entity.
                for (hovered_entity, hit) in hover_map
                    .get(&pointer_id)
                    .iter()
                    .flat_map(|h| h.iter().map(|(entity, data)| (*entity, data.to_owned())))
                {
                    let cancel_event = PointerCancel {
                        pointer: pointer.clone(),
                        entity: hovered_entity,
                        hit,
                    };
                    commands.trigger(cancel_event.clone());
                    message_writers.cancel_events.write(cancel_event);
                }
                // Clear the state for the canceled pointer
                pointer_state.clear(pointer_id);
                pressed_this_frame.retain(|(id, _)| *id != pointer_id);
                consumed_captures.insert(pointer_id);
            }
        }
    }
}

/// Dispatches [`PointerClick`] events for a [`PointerAction::Release`].
#[expect(
    clippy::too_many_arguments,
    reason = "internal helper borrowing state from `pointer_events`"
)]
fn dispatch_release_clicks(
    state: &mut PointerButtonState,
    pointer: &Pointer,
    button: PointerButton,
    now: Instant,
    hovered_entities: Option<&EntityHashMap<HitData>>,
    captured: Option<(Entity, &HitData)>,
    ancestors_query: &Query<&ChildOf>,
    commands: &mut Commands,
    click_events: &mut MessageWriter<PointerClick>,
) {
    if state.pressing.is_empty() {
        return;
    }

    // Per the W3C Pointer Events specification, if the pointer was captured when released,
    // dispatch the click directly to the capturing entity rather than computing an LCA.
    if let Some((captured_entity, captured_hit)) = captured {
        let (pressed_entity, press_instant) = state
            .pressing
            .get(&captured_entity)
            .map(|(_, instant, _)| (Some(captured_entity), *instant))
            .unwrap_or_else(|| {
                state
                    .pressing
                    .iter()
                    .max_by_key(|(entity, (_, instant, _))| (*instant, **entity))
                    .map(|(&entity, (_, instant, _))| (Some(entity), *instant))
                    .unwrap_or((None, now))
            });
        emit_pointer_click(
            state,
            pointer,
            button,
            captured_entity,
            pressed_entity,
            captured_hit,
            now,
            press_instant,
            commands,
            click_events,
        );
        return;
    }

    let Some(hovered_entities) = hovered_entities else {
        return;
    };

    let mut exact_matches = EntityHashSet::new();
    let mut unmatched_hovered = Vec::new();

    // Exact-match fast path: if a previously hovered entity was directly pressed, target it.
    for (&hovered_entity, hit) in hovered_entities {
        if let Some(press_instant) = state
            .pressing
            .get(&hovered_entity)
            .map(|(_, press_instant, _)| *press_instant)
        {
            exact_matches.insert(hovered_entity);
            emit_pointer_click(
                state,
                pointer,
                button,
                hovered_entity,
                Some(hovered_entity),
                hit,
                now,
                press_instant,
                commands,
                click_events,
            );
        } else {
            unmatched_hovered.push((hovered_entity, hit));
        }
    }

    if unmatched_hovered.is_empty() {
        return;
    }

    // LCA fallback for hovered entities that were not directly pressed.
    let pressed_ancestors =
        collect_pressed_ancestors(&state.pressing, hovered_entities, ancestors_query);
    if pressed_ancestors.is_empty() {
        return;
    }

    let mut exact_match_ancestors = EntityHashSet::new();
    if !exact_matches.is_empty() {
        for &matched in &exact_matches {
            exact_match_ancestors.insert(matched);
            exact_match_ancestors.extend(ancestors_query.iter_ancestors(matched));
        }
    }

    if unmatched_hovered.len() > 1 {
        unmatched_hovered.sort_by(|&(a_entity, a_hit), &(b_entity, b_hit)| {
            FloatOrd(a_hit.depth)
                .cmp(&FloatOrd(b_hit.depth))
                .then_with(|| a_entity.cmp(&b_entity))
        });
    }

    let mut lca_candidates = EntityHashMap::<(Entity, Instant, &HitData)>::new();
    for (hovered_entity, hit) in unmatched_hovered {
        if let Some((lca, pressed_entity, press_instant)) =
            find_lowest_common_ancestor(hovered_entity, &pressed_ancestors, ancestors_query)
            && !exact_match_ancestors.contains(&lca)
            && (exact_matches.is_empty()
                || !ancestors_query
                    .iter_ancestors(lca)
                    .any(|ancestor| exact_matches.contains(&ancestor)))
        {
            let click_hit = hovered_entities.get(&lca).unwrap_or(hit);
            lca_candidates
                .entry(lca)
                .or_insert((pressed_entity, press_instant, click_hit));
        }
    }

    if lca_candidates.len() > 1 {
        let mut strict_ancestors_of_lcas = EntityHashSet::new();
        for &lca in lca_candidates.keys() {
            strict_ancestors_of_lcas.extend(ancestors_query.iter_ancestors(lca));
        }
        lca_candidates.retain(|lca, _| !strict_ancestors_of_lcas.contains(lca));
    }

    let mut lca_clicks: Vec<_> = lca_candidates.into_iter().collect();
    if lca_clicks.len() > 1 {
        lca_clicks.sort_by(|&(a_lca, (_, _, a_hit)), &(b_lca, (_, _, b_hit))| {
            FloatOrd(a_hit.depth)
                .cmp(&FloatOrd(b_hit.depth))
                .then_with(|| a_lca.cmp(&b_lca))
        });
    }

    for (lca, (pressed_entity, press_instant, click_hit)) in lca_clicks {
        emit_pointer_click(
            state,
            pointer,
            button,
            lca,
            Some(pressed_entity),
            click_hit,
            now,
            press_instant,
            commands,
            click_events,
        );
    }
}

/// Collects the inclusive [`ChildOf`] ancestors of all pressed entities that did not already have an
/// exact match in `hovered_entities`, mapping each ancestor to `(pressed_entity, press_instant)`.
fn collect_pressed_ancestors(
    pressing: &EntityHashMap<(Location, Instant, HitData)>,
    hovered_entities: &EntityHashMap<HitData>,
    ancestors_query: &Query<&ChildOf>,
) -> EntityHashMap<(Entity, Instant)> {
    let mut unmatched_pressed: Vec<(Entity, Instant, f32)> = pressing
        .iter()
        .filter(|(pressed_entity, _)| !hovered_entities.contains_key(*pressed_entity))
        .map(|(&pressed_entity, (_, press_instant, hit))| {
            (pressed_entity, *press_instant, hit.depth)
        })
        .collect();
    if unmatched_pressed.len() > 1 {
        unmatched_pressed.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| FloatOrd(a.2).cmp(&FloatOrd(b.2)))
                .then_with(|| a.0.cmp(&b.0))
        });
    }

    let mut pressed_ancestors = EntityHashMap::<(Entity, Instant)>::new();
    for (pressed_entity, press_instant, _) in unmatched_pressed {
        for ancestor in
            core::iter::once(pressed_entity).chain(ancestors_query.iter_ancestors(pressed_entity))
        {
            pressed_ancestors
                .entry(ancestor)
                .or_insert((pressed_entity, press_instant));
        }
    }
    pressed_ancestors
}

/// Walks up the inclusive [`ChildOf`] ancestry of `hovered_entity` and returns the lowest ancestor
/// present in `pressed_ancestors`, along with its `(pressed_entity, press_instant)`.
fn find_lowest_common_ancestor(
    hovered_entity: Entity,
    pressed_ancestors: &EntityHashMap<(Entity, Instant)>,
    ancestors_query: &Query<&ChildOf>,
) -> Option<(Entity, Entity, Instant)> {
    core::iter::once(hovered_entity)
        .chain(ancestors_query.iter_ancestors(hovered_entity))
        .find_map(|ancestor| {
            pressed_ancestors
                .get(&ancestor)
                .map(|&(pressed_entity, press_instant)| (ancestor, pressed_entity, press_instant))
        })
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper emitting a single `PointerClick`"
)]
fn emit_pointer_click(
    state: &mut PointerButtonState,
    pointer: &Pointer,
    button: PointerButton,
    target: Entity,
    pressed_entity: Option<Entity>,
    hit: &HitData,
    now: Instant,
    press_instant: Instant,
    commands: &mut Commands,
    click_events: &mut MessageWriter<PointerClick>,
) {
    let entity_count = |entity: Entity| {
        if state.pressing.contains_key(&entity) {
            state.clicking.get(&entity).map_or(1, |(_, count)| *count)
        } else {
            state
                .clicking
                .get(&entity)
                .map_or(1, |(_, count)| count.saturating_add(1))
        }
    };
    let target_count = entity_count(target);
    let pressed_count = pressed_entity.map_or(1, entity_count);
    let count = target_count.max(pressed_count);
    state.clicking.insert(target, (now, count));

    let click_event = PointerClick {
        pointer: pointer.clone(),
        entity: target,
        button,
        hit: hit.clone(),
        duration: now - press_instant,
        count,
    };
    commands.trigger(click_event.clone());
    click_events.write(click_event);
}

#[cfg(test)]
mod tests {
    use bevy_app::App;
    use bevy_camera::{Camera, ManualTextureViewHandle};

    use super::*;
    use crate::hover::PointerCaptureMap;

    const POINTER_ID: PointerId = PointerId::Mouse;
    const STUB_LOCATION: Location = Location {
        target: NormalizedRenderTarget::TextureView(ManualTextureViewHandle(5)),
        position: Vec2::new(3., 4.),
    };

    fn initialize_app_for_test(app: &mut App) {
        // Init all the resources and messages necessary to run `pointer_events`
        app.init_resource::<HoverMap>()
            .init_resource::<PreviousHoverMap>()
            .init_resource::<PickingSettings>()
            .init_resource::<PointerState>()
            .init_resource::<PointerMap>()
            .add_message::<PointerInput>()
            .add_message::<PointerCancel>()
            .add_message::<PointerClick>()
            .add_message::<PointerPress>()
            .add_message::<PointerDragDrop>()
            .add_message::<PointerDragEnd>()
            .add_message::<PointerDragEnter>()
            .add_message::<PointerDrag>()
            .add_message::<PointerDragLeave>()
            .add_message::<PointerDragOver>()
            .add_message::<PointerDragStart>()
            .add_message::<PointerScroll>()
            .add_message::<PointerMove>()
            .add_message::<PointerOut>()
            .add_message::<PointerOver>()
            .add_message::<PointerLeave>()
            .add_message::<PointerEnter>()
            .add_message::<PointerRelease>();

        // Register `Window` so `PointerTraversal` can query `Option<&Window>` when bubbling events.
        app.world_mut().register_component::<Window>();

        // Initialize the pointer map resource manually with a stub location for the mouse
        app.world_mut()
            .spawn((POINTER_ID, PointerLocation::new(STUB_LOCATION)));
    }

    fn update_hover_map_with_hovered_entities(app: &mut App, camera: Entity, entities: &[Entity]) {
        let mut hover_map = HoverMap::default();
        let mut entity_map = EntityHashMap::with_capacity(entities.len());
        for entity in entities {
            entity_map.insert(
                *entity,
                HitData {
                    depth: 0.0,
                    camera,
                    position: None,
                    normal: None,
                    extra: None,
                },
            );
        }
        hover_map.insert(PointerId::Mouse, entity_map);

        let previous_hover_map = app.world().resource::<HoverMap>().0.clone();
        app.world_mut()
            .insert_resource(PreviousHoverMap(previous_hover_map));
        app.world_mut().insert_resource(hover_map);
    }

    #[test]
    fn enter_leave_events() {
        // the bool distinguishes between different *_in_bounds bool vals
        #[derive(Resource, Default)]
        struct EnterEventCounts(HashMap<(Entity, bool), usize>);

        #[derive(Resource, Default)]
        struct LeaveEventCounts(HashMap<(Entity, bool), usize>);

        fn observe_enter(event: On<PointerEnter>, mut counts: ResMut<EnterEventCounts>) {
            *counts
                .0
                .entry((event.entity, event.event().is_in_bounds))
                .or_insert(0_usize) += 1;
        }

        fn observe_leave(event: On<PointerLeave>, mut counts: ResMut<LeaveEventCounts>) {
            *counts
                .0
                .entry((event.entity, event.event().was_in_bounds))
                .or_insert(0_usize) += 1;
        }

        fn assert_msg_event_counts(app: &App, enter_count: usize, leave_count: usize) {
            let enter_messages = app.world().resource::<Messages<PointerEnter>>();
            let leave_messages = app.world().resource::<Messages<PointerLeave>>();
            assert_eq!(enter_messages.len(), enter_count);
            assert_eq!(leave_messages.len(), leave_count);
        }

        fn assert_observer_event_counts(
            app: &App,
            entity: Entity,
            enter_in_bounds_counts: usize,
            enter_out_of_bounds_counts: usize,
            leave_in_bounds_counts: usize,
            leave_out_of_bounds_counts: usize,
        ) {
            assert_eq!(
                *app.world()
                    .resource::<EnterEventCounts>()
                    .0
                    .get(&(entity, true))
                    .unwrap_or(&0),
                enter_in_bounds_counts
            );
            assert_eq!(
                *app.world()
                    .resource::<EnterEventCounts>()
                    .0
                    .get(&(entity, false))
                    .unwrap_or(&0),
                enter_out_of_bounds_counts
            );
            assert_eq!(
                *app.world()
                    .resource::<LeaveEventCounts>()
                    .0
                    .get(&(entity, true))
                    .unwrap_or(&0),
                leave_in_bounds_counts
            );
            assert_eq!(
                *app.world()
                    .resource::<LeaveEventCounts>()
                    .0
                    .get(&(entity, false))
                    .unwrap_or(&0),
                leave_out_of_bounds_counts
            );
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<EnterEventCounts>()
            .init_resource::<LeaveEventCounts>();
        let enter_messages = app.world().resource::<Messages<PointerEnter>>();
        let leave_messages = app.world().resource::<Messages<PointerLeave>>();
        assert_eq!(enter_messages.len(), 0);
        assert_eq!(leave_messages.len(), 0);
        // Setup test entities
        let camera = app.world_mut().spawn(Camera::default()).id();
        let child_one = app
            .world_mut()
            .spawn_empty()
            .observe(observe_enter)
            .observe(observe_leave)
            .id();
        let child_two = app
            .world_mut()
            .spawn_empty()
            .observe(observe_enter)
            .observe(observe_leave)
            .id();
        let parent = app
            .world_mut()
            .spawn_empty()
            .add_children(&[child_one, child_two])
            .observe(observe_enter)
            .observe(observe_leave)
            .id();

        // FIRST: child_one is hovered over
        update_hover_map_with_hovered_entities(&mut app, camera, &[child_one]);

        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // child_one received an in_bounds `Enter` event
        // The parent received an indirect `Enter` event because its child was hovered into
        assert_msg_event_counts(&app, 2, 0);
        assert_observer_event_counts(&app, parent, 0, 1, 0, 0);
        assert_observer_event_counts(&app, child_one, 1, 0, 0, 0);
        assert_observer_event_counts(&app, child_two, 0, 0, 0, 0);
        app.world_mut().increment_change_tick();
        // ---

        // SECOND: child_one is hovered out of, child_two and parent are directly hovered over
        update_hover_map_with_hovered_entities(&mut app, camera, &[child_two, parent]);

        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // child_one received an in_bounds `Leave` event.
        // child_two received an in_bounds `Enter` event.
        // The parent did not receive any events because it is a shared ancestor
        assert_msg_event_counts(&app, 3, 1);
        assert_observer_event_counts(&app, parent, 0, 1, 0, 0);
        assert_observer_event_counts(&app, child_one, 1, 0, 1, 0);
        assert_observer_event_counts(&app, child_two, 1, 0, 0, 0);
        app.world_mut().increment_change_tick();
        // ---

        // THIRD: child_two is hovered out of, parent is still hovered
        update_hover_map_with_hovered_entities(&mut app, camera, &[parent]);

        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // child_two received an in_bounds `Leave` event.
        assert_msg_event_counts(&app, 3, 2);
        assert_observer_event_counts(&app, parent, 0, 1, 0, 0);
        assert_observer_event_counts(&app, child_one, 1, 0, 1, 0);
        assert_observer_event_counts(&app, child_two, 1, 0, 1, 0);
        app.world_mut().increment_change_tick();
        // ---

        // FOURTH: child_two is hovered back into, parent is no longer directly hovered
        update_hover_map_with_hovered_entities(&mut app, camera, &[child_two]);

        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // child_two received an in_bounds `Enter` event
        // The parent did not receive an `Leave` event because its child is still hovered
        assert_msg_event_counts(&app, 4, 2);
        assert_observer_event_counts(&app, parent, 0, 1, 0, 0);
        assert_observer_event_counts(&app, child_one, 1, 0, 1, 0);
        assert_observer_event_counts(&app, child_two, 2, 0, 1, 0);
        app.world_mut().increment_change_tick();
        // ---

        // FIFTH: child_two is hovered out of
        update_hover_map_with_hovered_entities(&mut app, camera, &[]);

        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // child_two received one in_bounds `Leave` event
        // The parent received one indirect `Leave` event because the pointer is no longer hovering
        // any of its children
        assert_msg_event_counts(&app, 4, 4);
        assert_observer_event_counts(&app, parent, 0, 1, 0, 1);
        assert_observer_event_counts(&app, child_one, 1, 0, 1, 0);
        assert_observer_event_counts(&app, child_two, 2, 0, 2, 0);
        app.world_mut().increment_change_tick();
        // ---

        // FINAL: parent and child_one are directly hovered into
        update_hover_map_with_hovered_entities(&mut app, camera, &[parent, child_one]);

        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // The parent received one in_bounds `Enter` event
        // child_one received one in_bounds `Enter` event
        assert_msg_event_counts(&app, 6, 4);
        assert_observer_event_counts(&app, parent, 1, 1, 0, 1);
        assert_observer_event_counts(&app, child_one, 2, 0, 1, 0);
        assert_observer_event_counts(&app, child_two, 2, 0, 2, 0);
        app.world_mut().increment_change_tick();
        // ---
    }

    #[test]
    fn despawned_pointer_sends_out_and_leave_events() {
        #[derive(Resource, Default)]
        struct Counts {
            out: usize,
            leave: usize,
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<Counts>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let hovered = app
            .world_mut()
            .spawn_empty()
            .observe(|_: On<PointerOut>, mut counts: ResMut<Counts>| counts.out += 1)
            .observe(|_: On<PointerLeave>, mut counts: ResMut<Counts>| counts.leave += 1)
            .id();

        // The mouse pointer hovers the entity.
        update_hover_map_with_hovered_entities(&mut app, camera, &[hovered]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());
        assert_eq!(app.world().resource::<Messages<PointerEnter>>().len(), 1);

        // The mouse pointer is despawned. `generate_hovermap` then drops it from the hover map.
        let pointer = app
            .world()
            .resource::<PointerMap>()
            .get_entity(POINTER_ID)
            .unwrap();
        app.world_mut().despawn(pointer);
        let previous_hover_map = app.world().resource::<HoverMap>().0.clone();
        app.world_mut()
            .insert_resource(PreviousHoverMap(previous_hover_map));
        app.world_mut().insert_resource(HoverMap::default());
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        let counts = app.world().resource::<Counts>();
        assert_eq!(counts.out, 1);
        assert_eq!(counts.leave, 1);
        assert_eq!(app.world().resource::<Messages<PointerLeave>>().len(), 1);
    }

    fn send_pointer_action(app: &mut App, action: PointerAction) {
        app.world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .write(PointerInput::new(POINTER_ID, STUB_LOCATION, action));
    }

    fn clear_click_and_release_messages(app: &mut App) {
        app.world_mut()
            .resource_mut::<Messages<PointerClick>>()
            .clear();
        app.world_mut()
            .resource_mut::<Messages<PointerRelease>>()
            .clear();
    }

    #[test]
    fn click_dispatches_on_same_entity_and_bubbles() {
        #[derive(Resource, Default)]
        struct ClickLog(Vec<(Entity, Entity, u8)>);

        fn log_click(click: On<PointerClick>, mut log: ResMut<ClickLog>) {
            log.0
                .push((click.entity, click.original_event_target(), click.count));
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<ClickLog>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let child = app.world_mut().spawn_empty().observe(log_click).id();
        let parent = app
            .world_mut()
            .spawn_empty()
            .add_child(child)
            .observe(log_click)
            .id();

        // Hover and press on `child`.
        update_hover_map_with_hovered_entities(&mut app, camera, &[child]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // Release while `child` was hovered in the previous frame.
        update_hover_map_with_hovered_entities(&mut app, camera, &[child]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        let log = &app.world().resource::<ClickLog>().0;
        assert_eq!(log, &[(child, child, 1), (parent, child, 1)]);

        let click_messages = app.world().resource::<Messages<PointerClick>>();
        assert_eq!(click_messages.len(), 1);
        let release_messages = app.world().resource::<Messages<PointerRelease>>();
        assert_eq!(release_messages.len(), 1);
    }

    #[test]
    fn click_dispatches_on_lca_when_drifting_between_siblings() {
        #[derive(Resource, Default)]
        struct ClickLog(Vec<(Entity, Entity)>);

        #[derive(Resource, Default)]
        struct ReleaseLog(Vec<Entity>);

        fn log_click(click: On<PointerClick>, mut log: ResMut<ClickLog>) {
            log.0.push((click.entity, click.original_event_target()));
        }

        fn log_release(release: On<PointerRelease>, mut log: ResMut<ReleaseLog>) {
            log.0.push(release.entity);
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<ClickLog>()
            .init_resource::<ReleaseLog>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let text_span = app
            .world_mut()
            .spawn_empty()
            .observe(log_click)
            .observe(log_release)
            .id();
        let chevron = app
            .world_mut()
            .spawn_empty()
            .observe(log_click)
            .observe(log_release)
            .id();
        let row = app
            .world_mut()
            .spawn_empty()
            .add_children(&[text_span, chevron])
            .observe(log_click)
            .id();
        let tree = app
            .world_mut()
            .spawn_empty()
            .add_child(row)
            .observe(log_click)
            .id();

        // Press on `text_span`.
        update_hover_map_with_hovered_entities(&mut app, camera, &[text_span]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // Drift onto `chevron`.
        update_hover_map_with_hovered_entities(&mut app, camera, &[chevron]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // Release while `chevron` is hovered (now in `previous_hover_map`).
        update_hover_map_with_hovered_entities(&mut app, camera, &[chevron]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // Neither leaf receives `PointerClick`; `row` is targeted and bubbles to `tree`.
        let log = &app.world().resource::<ClickLog>().0;
        assert_eq!(log, &[(row, row), (tree, row)]);

        // `PointerRelease` still targets `chevron`.
        assert_eq!(app.world().resource::<ReleaseLog>().0, &[chevron]);
        assert_eq!(app.world().resource::<Messages<PointerClick>>().len(), 1);
    }

    #[test]
    fn click_dispatches_on_lca_between_parent_and_child() {
        #[derive(Resource, Default)]
        struct ClickLog(Vec<(Entity, Entity, u8)>);

        fn log_click(click: On<PointerClick>, mut log: ResMut<ClickLog>) {
            log.0
                .push((click.entity, click.original_event_target(), click.count));
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<ClickLog>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let child = app.world_mut().spawn_empty().observe(log_click).id();
        let parent = app
            .world_mut()
            .spawn_empty()
            .add_child(child)
            .observe(log_click)
            .id();

        // 1. Press on `child`, release on `parent` -> LCA is `parent` (count 1).
        update_hover_map_with_hovered_entities(&mut app, camera, &[child]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[parent]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[parent]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<ClickLog>().0, &[(parent, parent, 1)]);

        // 2. Press on `parent`, release on `child` -> LCA is `parent` (count 2, not double-incremented).
        app.world_mut().resource_mut::<ClickLog>().0.clear();
        clear_click_and_release_messages(&mut app);

        update_hover_map_with_hovered_entities(&mut app, camera, &[parent]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<ClickLog>().0, &[(parent, parent, 2)]);
        assert_eq!(app.world().resource::<Messages<PointerClick>>().len(), 1);
    }

    #[test]
    fn click_emits_nothing_for_unrelated_entities() {
        #[derive(Resource, Default)]
        struct ClickCount(usize);

        fn count_click(_: On<PointerClick>, mut count: ResMut<ClickCount>) {
            count.0 += 1;
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<ClickCount>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let child_a = app.world_mut().spawn_empty().observe(count_click).id();
        let _root_a = app
            .world_mut()
            .spawn_empty()
            .add_child(child_a)
            .observe(count_click)
            .id();
        let child_b = app.world_mut().spawn_empty().observe(count_click).id();
        let _root_b = app
            .world_mut()
            .spawn_empty()
            .add_child(child_b)
            .observe(count_click)
            .id();

        // Press on `child_a`, drift to `child_b`, release.
        update_hover_map_with_hovered_entities(&mut app, camera, &[child_a]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_b]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_b]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<ClickCount>().0, 0);
        assert_eq!(app.world().resource::<Messages<PointerClick>>().len(), 0);
        assert_eq!(app.world().resource::<Messages<PointerRelease>>().len(), 1);
    }

    #[test]
    fn click_lca_multi_click_count_increments() {
        #[derive(Resource, Default)]
        struct ClickCounts(Vec<u8>);

        fn record_count(click: On<PointerClick>, mut counts: ResMut<ClickCounts>) {
            counts.0.push(click.count);
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<ClickCounts>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let child_a = app.world_mut().spawn_empty().id();
        let child_b = app.world_mut().spawn_empty().id();
        let _parent = app
            .world_mut()
            .spawn_empty()
            .add_children(&[child_a, child_b])
            .observe(record_count)
            .id();

        // First drifted click: `child_a` -> `child_b` (LCA = `parent`).
        update_hover_map_with_hovered_entities(&mut app, camera, &[child_a]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_b]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_b]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // Second drifted click within `multi_click_interval`: `child_b` -> `child_a` (LCA = `parent`).
        update_hover_map_with_hovered_entities(&mut app, camera, &[child_b]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_a]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_a]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<ClickCounts>().0, &[1, 2]);
    }

    #[test]
    fn click_lca_deduplicates_multi_hovered_entities() {
        #[derive(Resource, Default)]
        struct ClickTargets(Vec<(Entity, Entity)>);

        fn record_target(click: On<PointerClick>, mut targets: ResMut<ClickTargets>) {
            targets
                .0
                .push((click.entity, click.original_event_target()));
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<ClickTargets>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let child_a = app.world_mut().spawn_empty().observe(record_target).id();
        let child_b = app.world_mut().spawn_empty().observe(record_target).id();
        let parent = app
            .world_mut()
            .spawn_empty()
            .add_children(&[child_a, child_b])
            .observe(record_target)
            .id();

        // Case 1: Press on `[child_a, parent]` (non-blocking child), release on `[child_b, parent]`.
        // `parent` must receive only a single `PointerClick`.
        update_hover_map_with_hovered_entities(&mut app, camera, &[child_a, parent]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_b, parent]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_b, parent]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(
            app.world().resource::<ClickTargets>().0,
            &[(parent, parent)]
        );
        assert_eq!(app.world().resource::<Messages<PointerClick>>().len(), 1);

        // Case 2: Press on `[child_a]`, release on `[child_a, parent]`.
        // `child_a` gets the exact-match click (bubbling once to `parent`); no second click on `parent`.
        app.world_mut().resource_mut::<ClickTargets>().0.clear();
        clear_click_and_release_messages(&mut app);

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_a]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_a, parent]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_a, parent]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(
            app.world().resource::<ClickTargets>().0,
            &[(child_a, child_a), (parent, child_a)]
        );
        assert_eq!(app.world().resource::<Messages<PointerClick>>().len(), 1);
    }

    #[test]
    fn click_lca_handles_despawned_pressed_entity() {
        let mut app = App::new();
        initialize_app_for_test(&mut app);

        let camera = app.world_mut().spawn(Camera::default()).id();
        let child_a = app.world_mut().spawn_empty().id();
        let child_b = app.world_mut().spawn_empty().id();
        let _parent = app
            .world_mut()
            .spawn_empty()
            .add_children(&[child_a, child_b])
            .id();

        // Press on `child_a`.
        update_hover_map_with_hovered_entities(&mut app, camera, &[child_a]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // Despawn `child_a` before releasing on `child_b`.
        app.world_mut().despawn(child_a);
        update_hover_map_with_hovered_entities(&mut app, camera, &[child_b]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_b]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<Messages<PointerClick>>().len(), 0);
        assert_eq!(app.world().resource::<Messages<PointerRelease>>().len(), 1);
    }

    #[test]
    fn click_clean_then_drifted_counts_as_double_click() {
        #[derive(Resource, Default)]
        struct ClickCounts(Vec<u8>);

        fn record_count(click: On<PointerClick>, mut counts: ResMut<ClickCounts>) {
            counts.0.push(click.count);
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<ClickCounts>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let text_span = app.world_mut().spawn_empty().id();
        let chevron = app.world_mut().spawn_empty().id();
        let _row = app
            .world_mut()
            .spawn_empty()
            .add_children(&[text_span, chevron])
            .observe(record_count)
            .id();

        // First click: clean click on `text_span` (bubbles to `row` with count 1).
        update_hover_map_with_hovered_entities(&mut app, camera, &[text_span]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[text_span]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // Second click within `multi_click_interval`: press `text_span`, drift onto `chevron`
        // (LCA is `row`, which should observe count 2).
        update_hover_map_with_hovered_entities(&mut app, camera, &[text_span]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[chevron]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[chevron]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<ClickCounts>().0, &[1, 2]);
    }

    #[test]
    fn drag_then_single_click_on_released_entity_is_single_click() {
        #[derive(Resource, Default)]
        struct ClickCounts(Vec<u8>);

        #[derive(Resource, Default)]
        struct IconLog {
            presses: Vec<u8>,
            clicks: Vec<u8>,
        }

        fn record_count(click: On<PointerClick>, mut counts: ResMut<ClickCounts>) {
            counts.0.push(click.count);
        }

        fn record_icon_press(press: On<PointerPress>, mut log: ResMut<IconLog>) {
            log.presses.push(press.count);
        }

        fn record_icon_click(click: On<PointerClick>, mut log: ResMut<IconLog>) {
            log.clicks.push(click.count);
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<ClickCounts>()
            .init_resource::<IconLog>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let label = app.world_mut().spawn_empty().id();
        let icon = app
            .world_mut()
            .spawn_empty()
            .observe(record_icon_press)
            .observe(record_icon_click)
            .id();
        let _header = app
            .world_mut()
            .spawn_empty()
            .add_children(&[label, icon])
            .observe(record_count)
            .id();

        // First gesture: press `label`, drift onto `icon` (LCA is `header`, count 1).
        update_hover_map_with_hovered_entities(&mut app, camera, &[label]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[icon]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[icon]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<ClickCounts>().0, &[1]);
        assert!(app.world().resource::<IconLog>().clicks.is_empty());

        // Second gesture within `multi_click_interval`: clean click on `icon` must stay count 1.
        update_hover_map_with_hovered_entities(&mut app, camera, &[icon]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[icon]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<IconLog>().presses, &[1]);
        assert_eq!(app.world().resource::<IconLog>().clicks, &[1]);
        assert_eq!(app.world().resource::<ClickCounts>().0, &[1, 1]);

        // Also verify the reverse: clean click on `icon`, then drifted click `label` -> `icon`
        // does not fabricate a double-click on `header`.
        app.world_mut().resource_mut::<ClickCounts>().0.clear();
        app.world_mut()
            .resource_mut::<PointerState>()
            .get_mut(POINTER_ID, PointerButton::Primary)
            .clicking
            .clear();

        update_hover_map_with_hovered_entities(&mut app, camera, &[icon]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[icon]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[label]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[icon]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[icon]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<ClickCounts>().0, &[1, 1]);
    }

    #[test]
    fn click_captured_pointer_dispatches_to_capturing_entity() {
        use crate::{backend::PointerHits, hover::generate_hovermap};

        #[derive(Resource, Default)]
        struct ClickLog(Vec<(Entity, Entity)>);

        fn log_click(click: On<PointerClick>, mut log: ResMut<ClickLog>) {
            log.0.push((click.entity, click.original_event_target()));
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<PointerCaptureMap>()
            .init_resource::<PreviousPointerCaptureMap>()
            .init_resource::<ClickLog>()
            .add_message::<PointerHits>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        // Two completely unrelated root entities (no common `ChildOf` ancestor).
        let pressed_entity = app.world_mut().spawn_empty().observe(log_click).id();
        let capturing_entity = app.world_mut().spawn_empty().observe(log_click).id();
        let other_entity = app.world_mut().spawn_empty().observe(log_click).id();

        let make_hit = |depth| HitData {
            depth,
            camera,
            position: None,
            normal: None,
            extra: None,
        };

        // Frame 1: pointer hits `pressed_entity` and presses.
        app.world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .write(PointerHits::new(
                POINTER_ID,
                vec![(pressed_entity, make_hit(0.0))],
                0.0,
            ));
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // Unrelated `capturing_entity` captures the pointer.
        app.world_mut().resource_mut::<PointerCaptureMap>().capture(
            POINTER_ID,
            capturing_entity,
            make_hit(1.0),
        );

        // Frame 2: pointer physically moves over `other_entity`, but capture locks hover to
        // `capturing_entity`.
        app.world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .write(PointerHits::new(
                POINTER_ID,
                vec![(other_entity, make_hit(0.0))],
                0.0,
            ));
        assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // Frame 3: pointer releases while still physically over `other_entity`.
        app.world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .write(PointerHits::new(
                POINTER_ID,
                vec![(other_entity, make_hit(0.0))],
                0.0,
            ));
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        // Capture was released, and `PointerClick` targeted `capturing_entity` directly.
        assert!(!app
            .world()
            .resource::<PointerCaptureMap>()
            .is_captured(&POINTER_ID));
        assert_eq!(
            app.world().resource::<ClickLog>().0,
            &[(capturing_entity, capturing_entity)]
        );
        assert_eq!(app.world().resource::<Messages<PointerClick>>().len(), 1);
    }

    #[test]
    fn click_captured_multi_click_count_increments() {
        use crate::{backend::PointerHits, hover::generate_hovermap};

        #[derive(Resource, Default)]
        struct ClickLog(Vec<(Entity, u8)>);

        fn log_click(click: On<PointerClick>, mut log: ResMut<ClickLog>) {
            log.0.push((click.original_event_target(), click.count));
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<PointerCaptureMap>()
            .init_resource::<PreviousPointerCaptureMap>()
            .init_resource::<ClickLog>()
            .add_message::<PointerHits>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let child = app.world_mut().spawn_empty().id();
        let parent = app
            .world_mut()
            .spawn_empty()
            .add_child(child)
            .observe(log_click)
            .id();

        let make_hit = |depth| HitData {
            depth,
            camera,
            position: None,
            normal: None,
            extra: None,
        };

        let press_child_then_capture_release = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Messages<PointerHits>>()
                .write(PointerHits::new(
                    POINTER_ID,
                    vec![(child, make_hit(0.0))],
                    0.0,
                ));
            send_pointer_action(app, PointerAction::Press(PointerButton::Primary));
            assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
            assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

            app.world_mut().resource_mut::<PointerCaptureMap>().capture(
                POINTER_ID,
                parent,
                make_hit(1.0),
            );
            assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
            assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

            send_pointer_action(app, PointerAction::Release(PointerButton::Primary));
            assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
            assert!(app.world_mut().run_system_cached(pointer_events).is_ok());
        };

        // Two rapid captured clicks pressing `child` while `parent` captures.
        press_child_then_capture_release(&mut app);
        press_child_then_capture_release(&mut app);
        assert_eq!(
            app.world().resource::<ClickLog>().0,
            &[(parent, 1), (parent, 2)]
        );

        // Clean click on `child`, then press `child` and capture onto `parent`.
        app.world_mut().resource_mut::<ClickLog>().0.clear();
        app.world_mut()
            .resource_mut::<PointerState>()
            .get_mut(POINTER_ID, PointerButton::Primary)
            .clicking
            .clear();

        app.world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .write(PointerHits::new(
                POINTER_ID,
                vec![(child, make_hit(0.0))],
                0.0,
            ));
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        app.world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .write(PointerHits::new(
                POINTER_ID,
                vec![(child, make_hit(0.0))],
                0.0,
            ));
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        press_child_then_capture_release(&mut app);
        assert_eq!(
            app.world().resource::<ClickLog>().0,
            &[(child, 1), (parent, 2)]
        );
    }

    #[test]
    fn click_same_frame_move_press_release_targets_current_hovered() {
        #[derive(Resource, Default)]
        struct ClickLog(Vec<(Entity, u8)>);

        #[derive(Resource, Default)]
        struct ReleaseLog(Vec<Entity>);

        fn log_click(click: On<PointerClick>, mut log: ResMut<ClickLog>) {
            log.0.push((click.original_event_target(), click.count));
        }

        fn log_release(release: On<PointerRelease>, mut log: ResMut<ReleaseLog>) {
            log.0.push(release.original_event_target());
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<ClickLog>()
            .init_resource::<ReleaseLog>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let child_a = app.world_mut().spawn_empty().id();
        let child_b = app.world_mut().spawn_empty().id();
        let _parent = app
            .world_mut()
            .spawn_empty()
            .add_children(&[child_a, child_b])
            .observe(log_click)
            .observe(log_release)
            .id();

        // 1. Same-frame Move(A -> B) + Press + Release must target `child_b`, not `parent`.
        update_hover_map_with_hovered_entities(&mut app, camera, &[child_a]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_b]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<ClickLog>().0, &[(child_b, 1)]);
        assert_eq!(app.world().resource::<ReleaseLog>().0, &[child_b]);
        assert_eq!(app.world().resource::<Messages<PointerClick>>().len(), 1);

        // 2. Same-frame Press + Release with empty `previous_hover_map` (e.g. fresh pointer tap).
        app.world_mut().resource_mut::<ClickLog>().0.clear();
        app.world_mut().resource_mut::<ReleaseLog>().0.clear();
        app.world_mut()
            .resource_mut::<PointerState>()
            .get_mut(POINTER_ID, PointerButton::Primary)
            .clicking
            .clear();
        clear_click_and_release_messages(&mut app);

        app.world_mut().insert_resource(PreviousHoverMap::default());
        app.world_mut().insert_resource(HoverMap::default());
        update_hover_map_with_hovered_entities(&mut app, camera, &[child_b]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<ClickLog>().0, &[(child_b, 1)]);
        assert_eq!(app.world().resource::<ReleaseLog>().0, &[child_b]);

        // 3. Cross-frame release followed by same-frame Press + Release (`[Release, Press, Release]`).
        app.world_mut().resource_mut::<ClickLog>().0.clear();
        app.world_mut().resource_mut::<ReleaseLog>().0.clear();
        app.world_mut()
            .resource_mut::<PointerState>()
            .get_mut(POINTER_ID, PointerButton::Primary)
            .clicking
            .clear();
        clear_click_and_release_messages(&mut app);

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_a]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        update_hover_map_with_hovered_entities(&mut app, camera, &[child_b]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(
            app.world().resource::<ClickLog>().0,
            &[(child_a, 1), (child_b, 1)]
        );
        assert_eq!(app.world().resource::<ReleaseLog>().0, &[child_a, child_b]);
    }

    #[test]
    fn click_lca_deduplicates_ancestor_descendant_chains() {
        #[derive(Resource, Default)]
        struct ClickTargets(Vec<(Entity, Entity)>);

        fn record_target(click: On<PointerClick>, mut targets: ResMut<ClickTargets>) {
            targets
                .0
                .push((click.entity, click.original_event_target()));
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<ClickTargets>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let reset = |app: &mut App| {
            app.world_mut().resource_mut::<ClickTargets>().0.clear();
            clear_click_and_release_messages(app);
        };
        let drag_release = |app: &mut App, pressed: &[Entity], released: &[Entity]| {
            update_hover_map_with_hovered_entities(app, camera, pressed);
            send_pointer_action(app, PointerAction::Press(PointerButton::Primary));
            assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

            update_hover_map_with_hovered_entities(app, camera, released);
            assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

            update_hover_map_with_hovered_entities(app, camera, released);
            send_pointer_action(app, PointerAction::Release(PointerButton::Primary));
            assert!(app.world_mut().run_system_cached(pointer_events).is_ok());
        };

        // 1. Intermediate wrapper (`panel -> row -> [a, b]`): exact match on `panel` suppresses
        //    the descendant LCA click on `row`.
        let a1 = app.world_mut().spawn_empty().id();
        let b1 = app.world_mut().spawn_empty().id();
        let row = app
            .world_mut()
            .spawn_empty()
            .add_children(&[a1, b1])
            .observe(record_target)
            .id();
        let panel1 = app
            .world_mut()
            .spawn_empty()
            .add_child(row)
            .observe(record_target)
            .id();

        drag_release(&mut app, &[a1, panel1], &[b1, panel1]);
        assert_eq!(
            app.world().resource::<ClickTargets>().0,
            &[(panel1, panel1)]
        );
        assert_eq!(app.world().resource::<Messages<PointerClick>>().len(), 1);

        // 2. Nested LCAs (`root -> [panel -> [a, b], c, d]`): only `panel` fires and bubbles once
        //    to `root`.
        reset(&mut app);
        let a2 = app.world_mut().spawn_empty().id();
        let b2 = app.world_mut().spawn_empty().id();
        let c2 = app.world_mut().spawn_empty().id();
        let d2 = app.world_mut().spawn_empty().id();
        let panel2 = app
            .world_mut()
            .spawn_empty()
            .add_children(&[a2, b2])
            .observe(record_target)
            .id();
        let root2 = app
            .world_mut()
            .spawn_empty()
            .add_children(&[panel2, c2, d2])
            .observe(record_target)
            .id();

        drag_release(&mut app, &[a2, c2], &[b2, d2]);
        assert_eq!(
            app.world().resource::<ClickTargets>().0,
            &[(panel2, panel2), (root2, panel2)]
        );
        assert_eq!(app.world().resource::<Messages<PointerClick>>().len(), 1);

        // 3. Exact match on descendant + LCA on ancestor (`panel -> [a, b, c]`): only `a` fires
        //    and bubbles once to `panel`.
        reset(&mut app);
        let a3 = app.world_mut().spawn_empty().observe(record_target).id();
        let b3 = app.world_mut().spawn_empty().id();
        let c3 = app.world_mut().spawn_empty().id();
        let panel3 = app
            .world_mut()
            .spawn_empty()
            .add_children(&[a3, b3, c3])
            .observe(record_target)
            .id();

        drag_release(&mut app, &[a3, c3], &[a3, b3]);
        assert_eq!(
            app.world().resource::<ClickTargets>().0,
            &[(a3, a3), (panel3, a3)]
        );
        assert_eq!(app.world().resource::<Messages<PointerClick>>().len(), 1);

        // 4. Sibling non-blocking overlay (`root -> [panel -> [a, b], overlay]`): both `overlay`
        //    (exact match) and `panel` (LCA) fire so non-blocking overlays do not suppress LCA
        //    beneath them.
        reset(&mut app);
        let a4 = app.world_mut().spawn_empty().id();
        let b4 = app.world_mut().spawn_empty().id();
        let panel4 = app.world_mut().spawn_empty().add_children(&[a4, b4]).id();
        let overlay = app.world_mut().spawn_empty().id();
        let _root4 = app
            .world_mut()
            .spawn_empty()
            .add_children(&[panel4, overlay])
            .id();

        drag_release(&mut app, &[a4, overlay], &[b4, overlay]);
        let click_messages = app.world().resource::<Messages<PointerClick>>();
        let mut cursor = click_messages.get_cursor();
        let targets: Vec<Entity> = cursor
            .read(click_messages)
            .map(|click| click.entity)
            .collect();
        assert_eq!(targets.len(), 2);
        assert!(targets.contains(&overlay));
        assert!(targets.contains(&panel4));
    }

    #[test]
    fn click_capture_is_consumed_within_frame_and_survives_pointer_removal() {
        use crate::{backend::PointerHits, hover::generate_hovermap};

        #[derive(Resource, Default)]
        struct ClickLog(Vec<Entity>);

        fn log_click(click: On<PointerClick>, mut log: ResMut<ClickLog>) {
            log.0.push(click.original_event_target());
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<PointerCaptureMap>()
            .init_resource::<PreviousPointerCaptureMap>()
            .init_resource::<ClickLog>()
            .add_message::<PointerHits>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let child_a = app.world_mut().spawn_empty().observe(log_click).id();
        let child_b = app.world_mut().spawn_empty().observe(log_click).id();
        let capturing_entity = app.world_mut().spawn_empty().observe(log_click).id();

        let make_hit = |depth| HitData {
            depth,
            camera,
            position: None,
            normal: None,
            extra: None,
        };

        // 1. `[Release, Press, Release]` in one frame: first release consumes the capture and
        //    targets `capturing_entity`; second press+release targets `child_b`.
        app.world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .write(PointerHits::new(
                POINTER_ID,
                vec![(child_a, make_hit(0.0))],
                0.0,
            ));
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        app.world_mut().resource_mut::<PointerCaptureMap>().capture(
            POINTER_ID,
            capturing_entity,
            make_hit(1.0),
        );
        app.world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .write(PointerHits::new(
                POINTER_ID,
                vec![(child_b, make_hit(0.0))],
                0.0,
            ));
        assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        app.world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .write(PointerHits::new(
                POINTER_ID,
                vec![(child_b, make_hit(0.0))],
                0.0,
            ));
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(
            app.world().resource::<ClickLog>().0,
            &[capturing_entity, child_b]
        );

        // 2. `[Cancel, Press, Release]` in one frame: `Cancel` consumes the pre-frame capture so
        //    the following press+release targets `child_b`.
        app.world_mut().resource_mut::<ClickLog>().0.clear();
        app.world_mut()
            .resource_mut::<PointerCaptureMap>()
            .0
            .clear();
        let mut prev_capture = PreviousPointerCaptureMap::default();
        prev_capture
            .0
            .insert(POINTER_ID, (capturing_entity, make_hit(1.0)));
        app.world_mut().insert_resource(prev_capture);
        app.world_mut().insert_resource(PreviousHoverMap::default());
        app.world_mut().insert_resource(HoverMap::default());
        update_hover_map_with_hovered_entities(&mut app, camera, &[child_b]);
        send_pointer_action(&mut app, PointerAction::Cancel);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<ClickLog>().0, &[child_b]);

        // 3. Despawned touch pointer on its release frame still delivers the captured click.
        app.world_mut().resource_mut::<ClickLog>().0.clear();
        app.world_mut()
            .resource_mut::<PointerCaptureMap>()
            .0
            .clear();
        app.world_mut()
            .resource_mut::<PreviousPointerCaptureMap>()
            .0
            .clear();

        let touch_id = PointerId::Touch(7);
        let touch_entity = app
            .world_mut()
            .spawn((touch_id, PointerLocation::new(STUB_LOCATION)))
            .id();

        app.world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .write(PointerHits::new(
                touch_id,
                vec![(child_a, make_hit(0.0))],
                0.0,
            ));
        app.world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .write(PointerInput::new(
                touch_id,
                STUB_LOCATION,
                PointerAction::Press(PointerButton::Primary),
            ));
        assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        app.world_mut().resource_mut::<PointerCaptureMap>().capture(
            touch_id,
            capturing_entity,
            make_hit(1.0),
        );
        app.world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .write(PointerHits::new(
                touch_id,
                vec![(child_b, make_hit(0.0))],
                0.0,
            ));
        assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        app.world_mut().despawn(touch_entity);
        app.world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .write(PointerInput::new(
                touch_id,
                STUB_LOCATION,
                PointerAction::Release(PointerButton::Primary),
            ));
        assert!(app.world_mut().run_system_cached(generate_hovermap).is_ok());
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert!(!app
            .world()
            .resource::<PointerCaptureMap>()
            .is_captured(&touch_id));
        assert_eq!(app.world().resource::<ClickLog>().0, &[capturing_entity]);
    }

    #[test]
    fn click_touch_lca_and_deterministic_hit_selection() {
        #[derive(Resource, Default)]
        struct ClickLog(Vec<(Entity, f32)>);

        fn log_click(click: On<PointerClick>, mut log: ResMut<ClickLog>) {
            log.0.push((click.original_event_target(), click.hit.depth));
        }

        let mut app = App::new();
        initialize_app_for_test(&mut app);
        app.init_resource::<ClickLog>();

        let camera = app.world_mut().spawn(Camera::default()).id();
        let make_hit = |depth| HitData {
            depth,
            camera,
            position: None,
            normal: None,
            extra: None,
        };
        let set_pointer_hover = |app: &mut App, pointer_id: PointerId, hits: &[(Entity, f32)]| {
            let mut entity_map = EntityHashMap::with_capacity(hits.len());
            for &(entity, depth) in hits {
                entity_map.insert(entity, make_hit(depth));
            }
            let prev = app.world().resource::<HoverMap>().0.clone();
            let mut next = HoverMap::default();
            if !entity_map.is_empty() {
                next.insert(pointer_id, entity_map);
            }
            app.world_mut().insert_resource(PreviousHoverMap(prev));
            app.world_mut().insert_resource(next);
        };

        let a_back = app.world_mut().spawn_empty().id();
        let a_front = app.world_mut().spawn_empty().id();
        let b_back = app.world_mut().spawn_empty().id();
        let b_front = app.world_mut().spawn_empty().id();
        let parent = app
            .world_mut()
            .spawn_empty()
            .add_children(&[a_back, a_front, b_back, b_front])
            .observe(log_click)
            .id();

        // 1. Touch drift LCA (`Touch(1)`): press `a_front`, move to `b_front`, release with empty
        //    `hover_map` (as touch pointers do on their release frame).
        let touch_one = PointerId::Touch(1);
        app.world_mut()
            .spawn((touch_one, PointerLocation::new(STUB_LOCATION)));

        set_pointer_hover(&mut app, touch_one, &[(a_front, 1.0)]);
        app.world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .write(PointerInput::new(
                touch_one,
                STUB_LOCATION,
                PointerAction::Press(PointerButton::Primary),
            ));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        set_pointer_hover(&mut app, touch_one, &[(b_front, 2.0)]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        set_pointer_hover(&mut app, touch_one, &[]);
        app.world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .write(PointerInput::new(
                touch_one,
                STUB_LOCATION,
                PointerAction::Release(PointerButton::Primary),
            ));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<ClickLog>().0, &[(parent, 2.0)]);

        // 2. Touch single-frame tap (`Touch(2)`): empty `previous_hover_map`, `hover_map` holds
        //    `a_front`.
        app.world_mut().resource_mut::<ClickLog>().0.clear();
        let touch_two = PointerId::Touch(2);
        app.world_mut()
            .spawn((touch_two, PointerLocation::new(STUB_LOCATION)));

        app.world_mut().insert_resource(HoverMap::default());
        set_pointer_hover(&mut app, touch_two, &[(a_front, 1.0)]);
        app.world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .write(PointerInput::new(
                touch_two,
                STUB_LOCATION,
                PointerAction::Press(PointerButton::Primary),
            ));
        app.world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .write(PointerInput::new(
                touch_two,
                STUB_LOCATION,
                PointerAction::Release(PointerButton::Primary),
            ));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<ClickLog>().0, &[(a_front, 1.0)]);

        // 3. Deterministic LCA hit selection: frontmost released hit (`depth = 2.0`) wins over
        //    back hit (`depth = 6.0`).
        app.world_mut().resource_mut::<ClickLog>().0.clear();
        set_pointer_hover(&mut app, POINTER_ID, &[(a_back, 5.0), (a_front, 1.0)]);
        send_pointer_action(&mut app, PointerAction::Press(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        set_pointer_hover(&mut app, POINTER_ID, &[(b_back, 6.0), (b_front, 2.0)]);
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        set_pointer_hover(&mut app, POINTER_ID, &[(b_back, 6.0), (b_front, 2.0)]);
        send_pointer_action(&mut app, PointerAction::Release(PointerButton::Primary));
        assert!(app.world_mut().run_system_cached(pointer_events).is_ok());

        assert_eq!(app.world().resource::<ClickLog>().0, &[(parent, 2.0)]);
    }
}
