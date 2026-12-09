#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(unsafe_code)]
#![doc(
    html_logo_url = "https://bevy.org/assets/icon.png",
    html_favicon_url = "https://bevy.org/assets/icon.png"
)]

//! Animation for the game engine Bevy

extern crate alloc;

pub mod animation_curves;
pub mod blendable;
pub mod gltf_curves;
pub mod graph;
#[cfg(feature = "bevy_mesh")]
mod morph;
pub mod transition;

mod animation_event;
mod util;

pub use animation_event::*;

use core::{
    any::TypeId,
    cell::RefCell,
    fmt::Debug,
    hash::{Hash, Hasher},
    iter, slice,
};
use graph::BlendNodeType;
use prelude::AnimationCurveEvaluator;

use crate::{
    graph::{BlendGraphHandle, ThreadedBlendGraphs, ThreadedBlendSubgraph},
    prelude::{BlendableProperty, EvaluatorId},
};

use bevy_app::{App, MainScheduleOrder, Plugin, PostUpdate, PreUpdate};
use bevy_asset::{Asset, AssetApp, AssetId, Assets};
use bevy_ecs::{
    entity::EntityHashMap, prelude::*, resource::IsResource, schedule::ScheduleLabel,
    world::EntityMutExcept,
};
use bevy_math::FloatOrd;
use bevy_platform::{
    collections::{HashMap, HashSet},
    hash::NoOpHash,
};
use bevy_reflect::{prelude::ReflectDefault, Reflect, TypePath};
use bevy_time::Time;
use bevy_utils::{PreHashMap, PreHashMapExt, TypeIdHashMap};
use petgraph::Direction;
use serde::{Deserialize, Serialize};
use thread_local::ThreadLocal;
use tracing::{enabled, trace, warn, Level};
use uuid::Uuid;

/// The animation prelude.
///
/// This includes the most common types in this crate, re-exported for your convenience.
pub mod prelude {
    #[doc(hidden)]
    pub use crate::{
        animated_field, animation_curves::*, blendable::*, graph::*, transition::*,
        ActiveAnimation, AnimatedBy, AnimationAdvanceSystems, AnimationApply,
        AnimationApplySystems, AnimationClip, AnimationEvent, AnimationPlayer, AnimationPlugin,
        AnimationTargetId, RepeatAnimation, VariableCurve,
    };
}

use crate::{
    animation_curves::AnimationCurve,
    graph::{BlendGraph, BlendGraphAssetLoader, BlendNodeIndex},
    transition::{advance_transitions, expire_completed_transitions},
};
use alloc::sync::Arc;

/// The [UUID namespace] of animation targets (e.g. bones).
///
/// [UUID namespace]: https://en.wikipedia.org/wiki/Universally_unique_identifier#Versions_3_and_5_(namespace_name-based)
pub static ANIMATION_TARGET_NAMESPACE: Uuid = Uuid::from_u128(0x3179f519d9274ff2b5966fd077023911);

/// Contains an [animation curve] which is used to animate a property of an entity.
///
/// [animation curve]: AnimationCurve
#[derive(Debug, TypePath)]
pub struct VariableCurve(pub Box<dyn AnimationCurve>);

impl Clone for VariableCurve {
    fn clone(&self) -> Self {
        Self(AnimationCurve::clone_value(&*self.0))
    }
}

impl VariableCurve {
    /// Create a new [`VariableCurve`] from an [animation curve].
    ///
    /// [animation curve]: AnimationCurve
    pub fn new(animation_curve: impl AnimationCurve) -> Self {
        Self(Box::new(animation_curve))
    }
}

/// A list of [`VariableCurve`]s and the [`AnimationTargetId`]s to which they
/// apply.
///
/// Because animation clips refer to targets by UUID, they can target any
/// entity with that ID.
#[derive(Asset, Reflect, Clone, Debug, Default)]
#[reflect(Clone, Default)]
pub struct AnimationClip {
    // This field is ignored by reflection because AnimationCurves can contain things that are not reflect-able
    #[reflect(ignore, clone)]
    curves: AnimationCurves,
    events: AnimationEvents,
    duration: f32,
}

#[derive(Reflect, Debug, Clone)]
#[reflect(Clone)]
struct TimedAnimationEvent {
    time: f32,
    event: AnimationEventData,
}

#[derive(Reflect, Debug, Clone)]
#[reflect(Clone)]
struct AnimationEventData {
    #[reflect(ignore, clone)]
    trigger: AnimationEventFn,
}

impl AnimationEventData {
    fn trigger(&self, commands: &mut Commands, entity: Entity, time: f32, weight: f32) {
        (self.trigger.0)(commands, entity, time, weight);
    }
}

#[derive(Reflect, Clone)]
#[reflect(opaque)]
#[reflect(Clone, Default, Debug)]
struct AnimationEventFn(Arc<dyn Fn(&mut Commands, Entity, f32, f32) + Send + Sync>);

impl Default for AnimationEventFn {
    fn default() -> Self {
        Self(Arc::new(|_commands, _entity, _time, _weight| {}))
    }
}

impl Debug for AnimationEventFn {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("AnimationEventFn").finish()
    }
}

#[derive(Reflect, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone)]
#[reflect(Clone)]
enum AnimationEventTarget {
    Root,
    Node(AnimationTargetId),
}

type AnimationEvents = HashMap<AnimationEventTarget, Vec<TimedAnimationEvent>>;

/// A mapping from [`AnimationTargetId`] (e.g. bone in a skinned mesh) to the
/// animation curves.
pub type AnimationCurves = HashMap<AnimationTargetId, Vec<VariableCurve>, NoOpHash>;

/// A component that identifies which parts of an [`AnimationClip`] asset can
/// be applied to an entity. Typically used alongside the
/// [`AnimatedBy`] component.
///
/// `AnimationTargetId` is implemented as a [UUID]. When importing an armature
/// or an animation clip, asset loaders typically use the full path name from
/// the armature to the bone to generate these UUIDs. The ID is unique to the
/// full path name and based only on the names. So, for example, any imported
/// armature with a bone at the root named `Hips` will assign the same
/// [`AnimationTargetId`] to its root bone. Likewise, any imported animation
/// clip that animates a root bone named `Hips` will reference the same
/// [`AnimationTargetId`]. Any animation is playable on any armature as long as
/// the bone names match, which allows for easy animation retargeting.
///
/// Note that asset loaders generally use the *full* path name to generate the
/// [`AnimationTargetId`]. Thus a bone named `Chest` directly connected to a
/// bone named `Hips` will have a different ID from a bone named `Chest` that's
/// connected to a bone named `Stomach`.
///
/// [UUID]: https://en.wikipedia.org/wiki/Universally_unique_identifier
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Reflect, Debug, Serialize, Deserialize, Component,
)]
#[reflect(Component, Clone)]
pub struct AnimationTargetId(pub Uuid);

impl Hash for AnimationTargetId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let (hi, lo) = self.0.as_u64_pair();
        state.write_u64(hi ^ lo);
    }
}

/// A component that links an animated entity to an entity containing an
/// [`AnimationPlayer`]. Typically used alongside the [`AnimationTargetId`]
/// component - the linked `AnimationPlayer` plays [`AnimationClip`] assets, and
/// the `AnimationTargetId` identifies which curves in the `AnimationClip` will
/// affect the target entity.
///
/// By convention, asset loaders add [`AnimationTargetId`] components to the
/// descendants of an [`AnimationPlayer`], as well as to the [`AnimationPlayer`]
/// entity itself, but Bevy doesn't require this in any way. So, for example,
/// it's entirely possible for an [`AnimationPlayer`] to animate a target that
/// it isn't an ancestor of. If you add a new bone to or delete a bone from an
/// armature at runtime, you may want to update the [`AnimationTargetId`]
/// component as appropriate, as Bevy won't do this automatically.
///
/// Note that each entity can only be animated by one animation player at a
/// time. However, you can change [`AnimatedBy`] components at runtime and
/// link them to a different player.
#[derive(Clone, Copy, Component, Reflect, Debug, FromTemplate)]
#[reflect(Component, Clone)]
pub struct AnimatedBy(#[entities] pub Entity);

impl AnimationClip {
    /// [`VariableCurve`]s for each animation target. Indexed by the [`AnimationTargetId`].
    #[inline]
    pub fn curves(&self) -> &AnimationCurves {
        &self.curves
    }

    /// Get mutable references of [`VariableCurve`]s for each animation target. Indexed by the [`AnimationTargetId`].
    #[inline]
    pub fn curves_mut(&mut self) -> &mut AnimationCurves {
        &mut self.curves
    }

    /// Gets the curves for a single animation target.
    ///
    /// Returns `None` if this clip doesn't animate the target.
    #[inline]
    pub fn curves_for_target(
        &self,
        target_id: AnimationTargetId,
    ) -> Option<&'_ Vec<VariableCurve>> {
        self.curves.get(&target_id)
    }

    /// Gets mutable references of the curves for a single animation target.
    ///
    /// Returns `None` if this clip doesn't animate the target.
    #[inline]
    pub fn curves_for_target_mut(
        &mut self,
        target_id: AnimationTargetId,
    ) -> Option<&'_ mut Vec<VariableCurve>> {
        self.curves.get_mut(&target_id)
    }

    /// Duration of the clip, represented in seconds.
    #[inline]
    pub fn duration(&self) -> f32 {
        self.duration
    }

    /// Set the duration of the clip in seconds.
    #[inline]
    pub fn set_duration(&mut self, duration_sec: f32) {
        self.duration = duration_sec;
    }

    /// Adds an [`AnimationCurve`] that can target an entity with the given
    /// [`AnimationTargetId`] component.
    ///
    /// If the curve extends beyond the current duration of this clip, this
    /// method lengthens this clip to include the entire time span that the
    /// curve covers.
    ///
    /// More specifically:
    /// - This clip will be sampled on the interval `[0, duration]`.
    /// - Each curve in the clip is sampled by first clamping the sample time to its [domain].
    /// - Curves that extend forever never contribute to the duration.
    ///
    /// For example, a curve with domain `[2, 5]` will extend the clip to cover `[0, 5]`
    /// when added and will produce the same output on the entire interval `[0, 2]` because
    /// these time values all get clamped to `2`.
    ///
    /// By contrast, a curve with domain `[-10, ∞]` will never extend the clip duration when
    /// added and will be sampled only on `[0, duration]`, ignoring all negative time values.
    ///
    /// [domain]: AnimationCurve::domain
    pub fn add_curve_to_target(
        &mut self,
        target_id: AnimationTargetId,
        curve: impl AnimationCurve,
    ) {
        self.add_variable_curve_to_target(target_id, VariableCurve::new(curve));
    }

    /// Like [`add_curve_to_target`], but adding a [`VariableCurve`] directly.
    ///
    /// Under normal circumstances, that method is generally more convenient.
    ///
    /// [`add_curve_to_target`]: AnimationClip::add_curve_to_target
    pub fn add_variable_curve_to_target(
        &mut self,
        target_id: AnimationTargetId,
        variable_curve: VariableCurve,
    ) {
        // Update the duration of the animation by this curve duration if it's longer
        let end = variable_curve.0.domain().end();
        if end.is_finite() {
            self.duration = self.duration.max(end);
        }
        self.curves
            .entry(target_id)
            .or_default()
            .push(variable_curve);
    }

    /// Add an [`EntityEvent`] with no [`AnimationTargetId`].
    ///
    /// The `event` will be cloned and triggered on the [`AnimationPlayer`] entity once the `time` (in seconds)
    /// is reached in the animation.
    ///
    /// See also [`add_event_to_target`](Self::add_event_to_target).
    pub fn add_event(&mut self, time: f32, event: impl AnimationEvent) {
        self.add_event_fn(
            time,
            move |commands: &mut Commands, target: Entity, _time: f32, _weight: f32| {
                commands.trigger_with(event.clone(), AnimationEventTrigger { target });
            },
        );
    }

    /// Add an [`EntityEvent`] with an [`AnimationTargetId`].
    ///
    /// The `event` will be cloned and triggered on the entity matching the target once the `time` (in seconds)
    /// is reached in the animation.
    ///
    /// Use [`add_event`](Self::add_event) instead if you don't have a specific target.
    pub fn add_event_to_target(
        &mut self,
        target_id: AnimationTargetId,
        time: f32,
        event: impl AnimationEvent,
    ) {
        self.add_event_fn_to_target(
            target_id,
            time,
            move |commands: &mut Commands, target: Entity, _time: f32, _weight: f32| {
                commands.trigger_with(event.clone(), AnimationEventTrigger { target });
            },
        );
    }

    /// Samples a [`BlendableProperty`] of a specific [`AnimationTargetId`].
    ///
    /// See [`crate::morph::WeightsCurveSample`] if you want to sample [`crate::morph::WeightsCurve`].
    ///
    /// # Examples
    /// ```
    /// # use bevy_animation::prelude::*;
    /// # use bevy_animation::{animated_field, AnimationTargetId};
    /// #
    /// # use bevy_ecs::prelude::Name;
    /// # use bevy_math::Vec3;
    /// # use bevy_transform::components::Transform;
    /// let mut clip = AnimationClip::default();
    /// let blendable_curve = BlendableCurve::new(
    ///     animated_field!(Transform::translation),
    ///     BlendableKeyframeCurve::new([
    ///         (0.0, Vec3::new(0., 0., 1.)),
    ///         (1.0, Vec3::new(1., 0., 0.)),
    ///     ])
    ///     .expect("Failed to create power level curve"),
    /// );
    /// let target_1 = AnimationTargetId::from_name(&Name::new("Target 1"));
    /// clip.add_curve_to_target(target_1, blendable_curve);
    /// let value = clip.sample_clamped(animated_field!(Transform::translation), target_1, 1.0);
    /// assert_eq!(value, Some(Vec3::new(1., 0., 0.)));
    /// ```
    pub fn sample_clamped<P: BlendableProperty>(
        &self,
        blendable_property: P,
        target: AnimationTargetId,
        time: f32,
    ) -> Option<P::Property> {
        let curves = self.curves_for_target(target)?;
        for curve in curves {
            if curve.0.evaluator_id() == blendable_property.evaluator_id()
                && let Ok(sample) = curve.0.sample_clamped(time).downcast::<P::Property>()
            {
                return Some(*sample);
            }
        }
        None
    }

    /// Add an event function with no [`AnimationTargetId`] to this [`AnimationClip`].
    ///
    /// The `func` will trigger on the [`AnimationPlayer`] entity once the `time` (in seconds)
    /// is reached in the animation.
    ///
    /// For a simpler [`EntityEvent`]-based alternative, see [`AnimationClip::add_event`].
    /// See also [`add_event_to_target`](Self::add_event_to_target).
    ///
    /// ```
    /// # use bevy_animation::AnimationClip;
    /// # let mut clip = AnimationClip::default();
    /// clip.add_event_fn(1.0, |commands, entity, time, weight| {
    ///   println!("Animation event triggered {entity:#?} at time {time} with weight {weight}");
    /// })
    /// ```
    pub fn add_event_fn(
        &mut self,
        time: f32,
        func: impl Fn(&mut Commands, Entity, f32, f32) + Send + Sync + 'static,
    ) {
        self.add_event_internal(AnimationEventTarget::Root, time, func);
    }

    /// Add an event function with an [`AnimationTargetId`].
    ///
    /// The `func` will trigger on the entity matching the target once the `time` (in seconds)
    /// is reached in the animation.
    ///
    /// For a simpler [`EntityEvent`]-based alternative, see [`AnimationClip::add_event_to_target`].
    /// Use [`add_event`](Self::add_event) instead if you don't have a specific target.
    ///
    /// ```
    /// # use bevy_animation::{AnimationClip, AnimationTargetId};
    /// # let mut clip = AnimationClip::default();
    /// clip.add_event_fn_to_target(AnimationTargetId::from_iter(["Arm", "Hand"]), 1.0, |commands, entity, time, weight| {
    ///   println!("Animation event triggered {entity:#?} at time {time} with weight {weight}");
    /// })
    /// ```
    pub fn add_event_fn_to_target(
        &mut self,
        target_id: AnimationTargetId,
        time: f32,
        func: impl Fn(&mut Commands, Entity, f32, f32) + Send + Sync + 'static,
    ) {
        self.add_event_internal(AnimationEventTarget::Node(target_id), time, func);
    }

    fn add_event_internal(
        &mut self,
        target: AnimationEventTarget,
        time: f32,
        trigger_fn: impl Fn(&mut Commands, Entity, f32, f32) + Send + Sync + 'static,
    ) {
        self.duration = self.duration.max(time);
        let triggers = self.events.entry(target).or_default();
        match triggers.binary_search_by_key(&FloatOrd(time), |e| FloatOrd(e.time)) {
            Ok(index) | Err(index) => triggers.insert(
                index,
                TimedAnimationEvent {
                    time,
                    event: AnimationEventData {
                        trigger: AnimationEventFn(Arc::new(trigger_fn)),
                    },
                },
            ),
        }
    }

    /// Returns true if this animation clip is *relevant* to the animation
    /// target with the given ID.
    ///
    /// An animation clip is relevant if it animates the given target and/or has
    /// events that fire for the given target.
    pub(crate) fn is_relevant_to_target(&self, animation_target_id: AnimationTargetId) -> bool {
        self.curves_for_target(animation_target_id).is_some()
            || self
                .events
                .get(&AnimationEventTarget::Node(animation_target_id))
                .is_some_and(|events| !events.is_empty())
    }
}

/// Repetition behavior of an animation.
#[derive(Reflect, Debug, PartialEq, Eq, Copy, Clone, Default)]
#[reflect(Clone, Default)]
pub enum RepeatAnimation {
    /// The animation will finish after running once.
    #[default]
    Never,
    /// The animation will finish after running "n" times.
    Count(u32),
    /// The animation will never finish.
    Forever,
}

/// Why Bevy failed to evaluate an animation.
#[derive(Clone, Debug)]
pub enum AnimationEvaluationError {
    /// The component to be animated isn't present on the animation target.
    ///
    /// To fix this error, make sure the entity to be animated contains all
    /// components that have animation curves.
    ComponentNotPresent(TypeId),

    /// The component to be animated was present, but the property on the
    /// component wasn't present.
    PropertyNotPresent(TypeId),

    /// An internal error occurred in the implementation of
    /// [`AnimationCurveEvaluator`].
    ///
    /// You shouldn't ordinarily see this error unless you implemented
    /// [`AnimationCurveEvaluator`] yourself. The contained [`TypeId`] is the ID
    /// of the curve evaluator.
    InconsistentEvaluatorImplementation(TypeId),
}

/// An animation that an [`AnimationPlayer`] is currently either playing or was
/// playing, but is presently paused.
///
/// A stopped animation is considered no longer active.
#[derive(Debug, Clone, Copy, Reflect)]
#[reflect(Clone, Default)]
pub struct ActiveAnimation {
    /// The factor by which the weight from the [`BlendGraph`] is multiplied.
    weight: f32,
    repeat: RepeatAnimation,
    speed: f32,
    /// Total time the animation has been played.
    ///
    /// Note: Time does not increase when the animation is paused or after it has completed.
    elapsed: f32,
    /// The timestamp inside of the animation clip.
    ///
    /// Note: This will always be in the range [0.0, animation clip duration]
    seek_time: f32,
    /// The `seek_time` of the previous tick, if any.
    last_seek_time: Option<f32>,
    /// Number of times the animation has completed.
    /// If the animation is playing in reverse, this increments when the animation passes the start.
    completions: u32,
    /// `true` if the animation was completed at least once this tick.
    just_completed: bool,
    paused: bool,
}

impl Default for ActiveAnimation {
    fn default() -> Self {
        Self {
            weight: 1.0,
            repeat: RepeatAnimation::default(),
            speed: 1.0,
            elapsed: 0.0,
            seek_time: 0.0,
            last_seek_time: None,
            completions: 0,
            just_completed: false,
            paused: false,
        }
    }
}

impl ActiveAnimation {
    /// Check if the animation has finished, based on its repetition behavior and the number of
    /// times it has repeated.
    ///
    /// Note: An animation with `RepeatAnimation::Forever` will never finish.
    #[inline]
    pub fn is_finished(&self) -> bool {
        match self.repeat {
            RepeatAnimation::Forever => false,
            RepeatAnimation::Never => self.completions >= 1,
            RepeatAnimation::Count(n) => self.completions >= n,
        }
    }

    /// Check if the animation has finished, based on its repetition behavior and the number of
    /// times it has repeated, since at least the last frame.
    ///
    /// Note: An animation with `RepeatAnimation::Forever` will never finish.
    pub fn is_finished_and_applied(&self) -> bool {
        self.is_finished() && !self.just_completed()
    }

    /// Update the animation given the delta time and the duration of the clip being played.
    #[inline]
    fn update(&mut self, delta: f32, clip_duration: f32) {
        self.just_completed = false;
        self.last_seek_time.get_or_insert(self.seek_time);

        if self.is_finished() {
            return;
        }

        self.elapsed += delta;
        self.seek_time += delta * self.speed;

        let over_time = self.speed > 0.0 && self.seek_time >= clip_duration;
        let under_time = self.speed < 0.0 && self.seek_time < 0.0;

        if over_time || under_time {
            self.just_completed = true;
            self.completions += 1;
        }
        if clip_duration == 0.0 {
            self.seek_time = 0.0;
            return;
        }
        if self.is_finished() {
            return;
        }
        if self.seek_time >= clip_duration {
            self.seek_time %= clip_duration;
        }
        // Note: assumes delta is never lower than -clip_duration
        if self.seek_time < 0.0 {
            self.seek_time += clip_duration;
        }
    }

    /// Marks the events up to the current [`seek_time`](Self::seek_time) as triggered.
    #[inline]
    fn mark_events_triggered(&mut self) {
        self.last_seek_time = Some(self.seek_time);
    }

    /// Reset back to the initial state as if no time has elapsed.
    pub fn replay(&mut self) {
        self.just_completed = false;
        self.completions = 0;
        self.elapsed = 0.0;
        self.last_seek_time = None;
        self.seek_time = 0.0;
    }

    /// Returns the current weight of this animation.
    pub fn weight(&self) -> f32 {
        self.weight
    }

    /// Sets the weight of this animation.
    ///
    /// This scales the node's [`BlendGraph`] weight for this player only,
    /// including blend and additive blend nodes.
    pub fn set_weight(&mut self, weight: f32) -> &mut Self {
        self.weight = weight;
        self
    }

    /// Pause the animation.
    ///
    /// Note that a paused animation can still be driven with [`seek_to`](Self::seek_to),
    /// which will trigger events.
    pub fn pause(&mut self) -> &mut Self {
        self.paused = true;
        self
    }

    /// Unpause the animation.
    pub fn resume(&mut self) -> &mut Self {
        self.paused = false;
        self
    }

    /// Returns true if this animation is currently paused.
    ///
    /// Note that paused animations are still [`ActiveAnimation`]s.
    #[inline]
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Sets the repeat mode for this playing animation.
    pub fn set_repeat(&mut self, repeat: RepeatAnimation) -> &mut Self {
        self.repeat = repeat;
        self
    }

    /// Marks this animation as repeating forever.
    pub fn repeat(&mut self) -> &mut Self {
        self.set_repeat(RepeatAnimation::Forever)
    }

    /// Returns the repeat mode assigned to this active animation.
    pub fn repeat_mode(&self) -> RepeatAnimation {
        self.repeat
    }

    /// Returns the number of times this animation has completed.
    pub fn completions(&self) -> u32 {
        self.completions
    }

    /// Returns true if the animation is playing in reverse.
    pub fn is_playback_reversed(&self) -> bool {
        self.speed < 0.0
    }

    /// Returns the speed of the animation playback.
    pub fn speed(&self) -> f32 {
        self.speed
    }

    /// Sets the speed of the animation playback.
    pub fn set_speed(&mut self, speed: f32) -> &mut Self {
        self.speed = speed;
        self
    }

    /// Returns the amount of time the animation has been playing.
    pub fn elapsed(&self) -> f32 {
        self.elapsed
    }

    /// Returns the last seek time of the animation.
    pub fn last_seek_time(&self) -> Option<f32> {
        self.last_seek_time
    }

    /// Returns true if the animation was completed at least once this tick.
    pub fn just_completed(&self) -> bool {
        self.just_completed
    }

    /// Returns the seek time of the animation.
    ///
    /// This is nonnegative and no more than the clip duration.
    pub fn seek_time(&self) -> f32 {
        self.seek_time
    }

    /// Seeks to a specific time in the animation.
    ///
    /// This will not trigger events between the current time and `seek_time`.
    /// Use [`seek_to`](Self::seek_to) if this is desired.
    pub fn set_seek_time(&mut self, seek_time: f32) -> &mut Self {
        self.last_seek_time = Some(seek_time);
        self.seek_time = seek_time;
        self
    }

    /// Seeks to a specific time in the animation.
    ///
    /// Note that any events between the current time and `seek_time`
    /// will be triggered on the next update.
    /// Use [`set_seek_time`](Self::set_seek_time) if this is undesired.
    pub fn seek_to(&mut self, seek_time: f32) -> &mut Self {
        self.last_seek_time = Some(self.seek_time);
        self.seek_time = seek_time;
        self
    }

    /// Seeks to the beginning of the animation.
    ///
    /// Note that any events between the current time and `0.0`
    /// will be triggered on the next update.
    /// Use [`set_seek_time`](Self::set_seek_time) if this is undesired.
    pub fn rewind(&mut self) -> &mut Self {
        self.last_seek_time = Some(self.seek_time);
        self.seek_time = 0.0;
        self
    }
}

/// Animation controls.
///
/// Automatically added to any root animations of a scene when it is
/// spawned.
#[derive(Component, Default, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct AnimationPlayer {
    active_animations: HashMap<BlendNodeIndex, ActiveAnimation>,
}

// This is needed since `#[derive(Clone)]` does not generate optimized `clone_from`.
impl Clone for AnimationPlayer {
    fn clone(&self) -> Self {
        Self {
            active_animations: self.active_animations.clone(),
        }
    }

    fn clone_from(&mut self, source: &Self) {
        self.active_animations.clone_from(&source.active_animations);
    }
}

/// Temporary data that the [`animate_targets`] system maintains.
#[derive(Default)]
pub struct AnimationEvaluationState {
    /// Stores all [`AnimationCurveEvaluator`]s corresponding to properties that
    /// we've seen so far.
    ///
    /// This is a mapping from the id of an animation curve evaluator to
    /// the animation curve evaluator itself.
    ///
    /// For efficiency's sake, the [`AnimationCurveEvaluator`]s are cached from
    /// frame to frame and animation target to animation target. Therefore,
    /// there may be entries in this list corresponding to properties that the
    /// current [`AnimationPlayer`] doesn't animate. To iterate only over the
    /// properties that are currently being animated, consult the
    /// [`Self::current_evaluators`] set.
    evaluators: AnimationCurveEvaluators,

    /// The set of [`AnimationCurveEvaluator`] types that the current
    /// [`AnimationPlayer`] is animating.
    ///
    /// This is built up as new curve evaluators are encountered during graph
    /// traversal.
    current_evaluators: CurrentEvaluators,
}

#[derive(Default)]
struct AnimationCurveEvaluators {
    component_property_curve_evaluators:
        PreHashMap<(TypeId, usize), Box<dyn AnimationCurveEvaluator>>,
    type_id_curve_evaluators: TypeIdHashMap<Box<dyn AnimationCurveEvaluator>>,
}

impl AnimationCurveEvaluators {
    #[inline]
    pub(crate) fn get_mut(&mut self, id: EvaluatorId) -> Option<&mut dyn AnimationCurveEvaluator> {
        match id {
            EvaluatorId::ComponentField(component_property) => self
                .component_property_curve_evaluators
                .get_mut(component_property),
            EvaluatorId::Type(type_id) => self.type_id_curve_evaluators.get_mut(&type_id),
        }
        .map(|e| &mut **e)
    }

    #[inline]
    pub(crate) fn get_or_insert_with(
        &mut self,
        id: EvaluatorId,
        func: impl FnOnce() -> Box<dyn AnimationCurveEvaluator>,
    ) -> &mut dyn AnimationCurveEvaluator {
        match id {
            EvaluatorId::ComponentField(component_property) => &mut **self
                .component_property_curve_evaluators
                .get_or_insert_with(component_property, func),
            EvaluatorId::Type(type_id) => match self.type_id_curve_evaluators.entry(type_id) {
                bevy_utils::TypeIdHashMapEntry::Occupied(occupied_entry) => {
                    &mut **occupied_entry.into_mut()
                }
                bevy_utils::TypeIdHashMapEntry::Vacant(vacant_entry) => {
                    &mut **vacant_entry.insert(func())
                }
            },
        }
    }
}

#[derive(Default)]
struct CurrentEvaluators {
    component_properties: PreHashMap<(TypeId, usize), ()>,
    type_ids: TypeIdHashMap<()>,
}

impl CurrentEvaluators {
    pub(crate) fn keys(&self) -> impl Iterator<Item = EvaluatorId<'_>> {
        self.component_properties
            .keys()
            .map(EvaluatorId::ComponentField)
            .chain(self.type_ids.keys().copied().map(EvaluatorId::Type))
    }

    pub(crate) fn clear(
        &mut self,
        mut visit: impl FnMut(EvaluatorId) -> Result<(), AnimationEvaluationError>,
    ) -> Result<(), AnimationEvaluationError> {
        for (key, _) in self.component_properties.drain() {
            (visit)(EvaluatorId::ComponentField(&key))?;
        }

        for (key, _) in self.type_ids.drain() {
            (visit)(EvaluatorId::Type(key))?;
        }

        Ok(())
    }

    #[inline]
    pub(crate) fn insert(&mut self, id: EvaluatorId) {
        match id {
            EvaluatorId::ComponentField(component_property) => {
                self.component_properties.insert(*component_property, ());
            }
            EvaluatorId::Type(type_id) => {
                self.type_ids.insert(type_id, ());
            }
        }
    }
}

impl AnimationPlayer {
    /// Start playing an animation, restarting it if necessary.
    pub fn start(&mut self, animation: BlendNodeIndex) -> &mut ActiveAnimation {
        let playing_animation = self.active_animations.entry(animation).or_default();
        playing_animation.replay();
        playing_animation
    }

    /// Start playing an animation, unless the requested animation is already playing.
    pub fn play(&mut self, animation: BlendNodeIndex) -> &mut ActiveAnimation {
        self.active_animations.entry(animation).or_default()
    }

    /// Stops playing the given animation, removing it from the list of playing
    /// animations.
    pub fn stop(&mut self, animation: BlendNodeIndex) -> &mut Self {
        self.active_animations.remove(&animation);
        self
    }

    /// Stops all currently-playing animations.
    pub fn stop_all(&mut self) -> &mut Self {
        self.active_animations.clear();
        self
    }

    /// Iterates through all animations that this [`AnimationPlayer`] is
    /// currently playing.
    pub fn playing_animations(&self) -> impl Iterator<Item = (&BlendNodeIndex, &ActiveAnimation)> {
        self.active_animations.iter()
    }

    /// Iterates through all animations that this [`AnimationPlayer`] is
    /// currently playing, mutably.
    pub fn playing_animations_mut(
        &mut self,
    ) -> impl Iterator<Item = (&BlendNodeIndex, &mut ActiveAnimation)> {
        self.active_animations.iter_mut()
    }

    /// Returns true if the animation is currently playing or paused, or false
    /// if the animation is stopped.
    pub fn is_playing_animation(&self, animation: BlendNodeIndex) -> bool {
        self.active_animations.contains_key(&animation)
    }

    /// Check if all playing animations have finished, according to the repetition behavior.
    pub fn all_finished(&self) -> bool {
        self.active_animations
            .values()
            .all(ActiveAnimation::is_finished)
    }

    /// Check if all playing animations have finished, according to the repetition behavior, since
    /// at least the last frame.
    pub fn all_finished_and_applied(&self) -> bool {
        self.active_animations
            .values()
            .all(ActiveAnimation::is_finished_and_applied)
    }

    /// Check if any playing animation has just completed.
    pub fn any_just_completed(&self) -> bool {
        self.active_animations
            .values()
            .any(ActiveAnimation::just_completed)
    }

    /// Check if all playing animations are paused.
    #[doc(alias = "is_paused")]
    pub fn all_paused(&self) -> bool {
        self.active_animations
            .values()
            .all(ActiveAnimation::is_paused)
    }

    /// Pause all playing animations.
    #[doc(alias = "pause")]
    pub fn pause_all(&mut self) -> &mut Self {
        for (_, playing_animation) in self.playing_animations_mut() {
            playing_animation.pause();
        }
        self
    }

    /// Resume all active animations.
    #[doc(alias = "resume")]
    pub fn resume_all(&mut self) -> &mut Self {
        for (_, playing_animation) in self.playing_animations_mut() {
            playing_animation.resume();
        }
        self
    }

    /// Rewinds all active animations.
    #[doc(alias = "rewind")]
    pub fn rewind_all(&mut self) -> &mut Self {
        for (_, playing_animation) in self.playing_animations_mut() {
            playing_animation.rewind();
        }
        self
    }

    /// Multiplies the speed of all active animations by the given factor.
    #[doc(alias = "set_speed")]
    pub fn adjust_speeds(&mut self, factor: f32) -> &mut Self {
        for (_, playing_animation) in self.playing_animations_mut() {
            let new_speed = playing_animation.speed() * factor;
            playing_animation.set_speed(new_speed);
        }
        self
    }

    /// Seeks all active animations forward or backward by the same amount.
    ///
    /// To seek forward, pass a positive value; to seek negative, pass a
    /// negative value. Values below 0.0 or beyond the end of the animation clip
    /// are clamped appropriately.
    #[doc(alias = "seek_to")]
    pub fn seek_all_by(&mut self, amount: f32) -> &mut Self {
        for (_, playing_animation) in self.playing_animations_mut() {
            let new_time = playing_animation.seek_time();
            playing_animation.seek_to(new_time + amount);
        }
        self
    }

    /// Returns the [`ActiveAnimation`] associated with the given blend
    /// node if it's currently playing.
    ///
    /// If the animation isn't currently active, returns `None`.
    pub fn animation(&self, animation: BlendNodeIndex) -> Option<&ActiveAnimation> {
        self.active_animations.get(&animation)
    }

    /// Returns a mutable reference to the [`ActiveAnimation`] associated with
    /// the given blend node if it's currently active.
    ///
    /// If the animation isn't currently active, returns `None`.
    pub fn animation_mut(&mut self, animation: BlendNodeIndex) -> Option<&mut ActiveAnimation> {
        self.active_animations.get_mut(&animation)
    }
}

/// A system that triggers untargeted animation events for the currently-playing animations.
fn trigger_untargeted_animation_events(
    mut commands: Commands,
    clips: Res<Assets<AnimationClip>>,
    graphs: Res<Assets<BlendGraph>>,
    mut players: Query<(Entity, &mut AnimationPlayer, &BlendGraphHandle)>,
) {
    for (entity, mut player, graph_id) in &mut players {
        // The graph might not have loaded yet. Safely bail.
        let Some(graph) = graphs.get(graph_id) else {
            continue;
        };

        let active_animations = &mut player.bypass_change_detection().active_animations;
        for (index, active_animation) in active_animations.iter_mut() {
            let Some(clip) = graph
                .get(*index)
                .and_then(|node| match &node.node_type {
                    BlendNodeType::Clip(handle) => Some(handle),
                    BlendNodeType::Blend | BlendNodeType::Add => None,
                })
                .and_then(|id| clips.get(id))
            else {
                continue;
            };

            let triggered_events =
                TriggeredEvents::from_animation(AnimationEventTarget::Root, clip, active_animation);
            for TimedAnimationEvent { time, event } in
                triggered_events.iter().flat_map(|e| e.iter())
            {
                event.trigger(&mut commands, entity, *time, active_animation.weight);
            }

            active_animation.mark_events_triggered();
        }
    }
}

/// A system that advances the time for all playing animations.
pub fn advance_animations(
    time: Res<Time>,
    animation_clips: Res<Assets<AnimationClip>>,
    blend_graphs: Res<Assets<BlendGraph>>,
    mut players: Query<(&mut AnimationPlayer, &BlendGraphHandle)>,
) {
    let delta_seconds = time.delta_secs();
    players
        .par_iter_mut()
        .for_each(|(mut player, graph_handle)| {
            let Some(blend_graph) = blend_graphs.get(graph_handle) else {
                return;
            };

            // Tick animations, and schedule them.

            let AnimationPlayer {
                ref mut active_animations,
                ..
            } = *player;

            for (&node_index, active_animation) in active_animations.iter_mut() {
                // Tick the animation if necessary.
                if !active_animation.paused
                    && let Some(node) = blend_graph.get(node_index)
                    && let BlendNodeType::Clip(ref clip_handle) = node.node_type
                    && let Some(clip) = animation_clips.get(clip_handle)
                {
                    active_animation.update(delta_seconds, clip.duration);
                }
            }
        });
}

/// Cached per-player active blend graph data maintained by the [`animate_targets`] system.
#[doc(hidden)]
#[derive(Default)]
pub struct ActivePlayersCache {
    /// Per-player evaluation mode and sparse active graph cache, keyed by player entity.
    players: EntityHashMap<PlayerCacheEntry>,
    /// Reusable buffer of active clip nodes for the player currently being prepared.
    active_clips: Vec<BlendNodeIndex>,
    /// Reusable upward-walk stack sized to active ancestors (`O(A * D)`).
    work_stack: Vec<BlendNodeIndex>,
    /// Reusable set of nodes reachable upward from active clips (`O(A * D)`).
    reachable_upward: HashSet<BlendNodeIndex>,
    /// Reusable flat list of active `(parent, child)` edges (`O(A * D)`).
    parent_child_edges: Vec<(BlendNodeIndex, BlendNodeIndex)>,
    /// Reusable iterative postorder DFS stack (`O(A * D)`).
    dfs_stack: Vec<DfsAction>,
    /// Monotonically increasing frame stamp used to prune idle and despawned players.
    generation: u64,
}

#[derive(Default)]
struct PlayerCacheEntry {
    generation: u64,
    blend_graph_id: AssetId<BlendGraph>,
    has_active_blend_override: bool,
    mode: PlayerEvalMode,
}

#[derive(Default)]
enum PlayerEvalMode {
    #[default]
    Dense,
    Sparse(SparsePlayerGraph),
}

#[derive(Default)]
struct SparsePlayerGraph {
    /// Postorder traversal containing only active nodes reachable from `BlendGraph::root`.
    nodes: Vec<ActiveGraphNode>,
    /// Flattened sorted active child edges for active `Blend` and `Add` nodes.
    edges: Vec<BlendNodeIndex>,
    /// Active clip payloads indexed by `ActiveGraphNodeKind::Clip { clip_entry }`.
    clips: Vec<ActiveClipData>,
    /// Active node indices reachable from root (`O(A * D)` entries) for target-subgraph filtering.
    active_nodes: HashSet<BlendNodeIndex>,
}

struct ActiveClipData {
    clip_id: AssetId<AnimationClip>,
    active_animation: ActiveAnimation,
}

struct ActiveGraphNode {
    node_index: BlendNodeIndex,
    node_weight: f32,
    computed_mask: u64,
    kind: ActiveGraphNodeKind,
}

#[derive(Clone, Copy)]
enum ActiveGraphNodeKind {
    Blend { edge_start: u32, edge_end: u32 },
    Add { edge_start: u32, edge_end: u32 },
    Clip { clip_entry: u32 },
}

enum DfsAction {
    Enter {
        node_index: BlendNodeIndex,
        parent_mask: u64,
    },
    Exit(ActiveGraphNode),
}

impl SparsePlayerGraph {
    fn clear(&mut self) {
        self.nodes.clear();
        self.edges.clear();
        self.clips.clear();
        self.active_nodes.clear();
    }
}

impl ActivePlayersCache {
    /// Refreshes per-player active graphs for the current frame and prunes idle/despawned players.
    ///
    /// Returns `true` if at least one player has an active clip to evaluate.
    fn update<'a>(
        &mut self,
        players: impl IntoIterator<Item = (Entity, &'a AnimationPlayer, &'a BlendGraphHandle)>,
        clips: &Assets<AnimationClip>,
        graphs: &Assets<BlendGraph>,
        threaded_blend_graphs: &ThreadedBlendGraphs,
    ) -> bool {
        self.generation = self.generation.wrapping_add(1);
        let current_generation = self.generation;
        let mut visited_players = 0usize;

        for (player_entity, animation_player, blend_graph_handle) in players {
            if animation_player.active_animations.is_empty() {
                continue;
            }

            let blend_graph_id = blend_graph_handle.id();
            let Some(blend_graph) = graphs.get(blend_graph_id) else {
                continue;
            };
            if !threaded_blend_graphs
                .threaded_graphs
                .contains_key(&blend_graph_id)
            {
                continue;
            }

            self.active_clips.clear();
            let mut has_active_blend_override = false;
            for (&node_index, active_animation) in &animation_player.active_animations {
                let Some(node) = blend_graph.get(node_index) else {
                    continue;
                };
                match &node.node_type {
                    BlendNodeType::Clip(clip_handle) => {
                        if active_animation.weight != 0.0 && clips.get(clip_handle).is_some() {
                            self.active_clips.push(node_index);
                        }
                    }
                    BlendNodeType::Blend | BlendNodeType::Add => {
                        has_active_blend_override = true;
                    }
                }
            }

            if self.active_clips.is_empty() {
                continue;
            }

            let node_count = blend_graph.graph.node_count();
            let is_dense = node_count <= 4 || self.active_clips.len() * 2 >= node_count;
            if !is_dense {
                // Sparse path: walk upward from only the active clips to the root (`O(A * D)`).
                self.work_stack.clear();
                self.reachable_upward.clear();
                self.parent_child_edges.clear();

                for &clip_node in &self.active_clips {
                    if self.reachable_upward.insert(clip_node) {
                        self.work_stack.push(clip_node);
                    }
                }

                while let Some(child) = self.work_stack.pop() {
                    if child == blend_graph.root {
                        continue;
                    }
                    for parent in blend_graph
                        .graph
                        .neighbors_directed(child, Direction::Incoming)
                    {
                        if !matches!(
                            blend_graph.get(parent).map(|node| &node.node_type),
                            Some(BlendNodeType::Blend | BlendNodeType::Add)
                        ) {
                            continue;
                        }
                        self.parent_child_edges.push((parent, child));
                        if self.reachable_upward.insert(parent) {
                            self.work_stack.push(parent);
                        }
                    }
                }

                if !self.reachable_upward.contains(&blend_graph.root) {
                    continue;
                }

                self.parent_child_edges.sort_unstable();
            }

            let entry = self.players.entry(player_entity).or_default();
            entry.generation = current_generation;
            entry.blend_graph_id = blend_graph_id;
            entry.has_active_blend_override = has_active_blend_override;
            if is_dense {
                entry.mode = PlayerEvalMode::Dense;
            } else {
                let sparse = match &mut entry.mode {
                    PlayerEvalMode::Sparse(sparse) => sparse,
                    mode => {
                        *mode = PlayerEvalMode::Sparse(SparsePlayerGraph::default());
                        let PlayerEvalMode::Sparse(sparse) = mode else {
                            unreachable!()
                        };
                        sparse
                    }
                };
                Self::populate_sparse_graph(
                    sparse,
                    blend_graph,
                    animation_player,
                    has_active_blend_override,
                    &self.parent_child_edges,
                    &mut self.dfs_stack,
                );
            }
            visited_players += 1;
        }

        if self.players.len() > visited_players {
            self.players
                .retain(|_, entry| entry.generation == current_generation);
        }

        !self.players.is_empty()
    }

    fn populate_sparse_graph(
        sparse: &mut SparsePlayerGraph,
        blend_graph: &BlendGraph,
        animation_player: &AnimationPlayer,
        has_active_blend_override: bool,
        parent_child_edges: &[(BlendNodeIndex, BlendNodeIndex)],
        dfs_stack: &mut Vec<DfsAction>,
    ) {
        sparse.clear();
        dfs_stack.clear();
        dfs_stack.push(DfsAction::Enter {
            node_index: blend_graph.root,
            parent_mask: 0,
        });

        while let Some(action) = dfs_stack.pop() {
            match action {
                DfsAction::Enter {
                    node_index,
                    parent_mask,
                } => {
                    let Some(blend_graph_node) = blend_graph.get(node_index) else {
                        continue;
                    };
                    let computed_mask = parent_mask | blend_graph_node.mask;
                    match &blend_graph_node.node_type {
                        BlendNodeType::Clip(clip_handle) => {
                            if let Some(&active_animation) = animation_player.animation(node_index)
                                && active_animation.weight != 0.0
                            {
                                let clip_entry = sparse.clips.len() as u32;
                                sparse.clips.push(ActiveClipData {
                                    clip_id: clip_handle.id(),
                                    active_animation,
                                });
                                sparse.nodes.push(ActiveGraphNode {
                                    node_index,
                                    node_weight: blend_graph_node
                                        .active_weight(Some(&active_animation)),
                                    computed_mask,
                                    kind: ActiveGraphNodeKind::Clip { clip_entry },
                                });
                                sparse.active_nodes.insert(node_index);
                            }
                        }
                        BlendNodeType::Blend | BlendNodeType::Add => {
                            let first = parent_child_edges
                                .partition_point(|&(parent, _)| parent < node_index);
                            let rest = &parent_child_edges[first..];
                            let count = rest.partition_point(|&(parent, _)| parent == node_index);
                            let kids = &rest[..count];
                            if kids.is_empty() {
                                continue;
                            }
                            let edge_start = sparse.edges.len() as u32;
                            sparse.edges.extend(kids.iter().map(|&(_, child)| child));
                            let edge_end = sparse.edges.len() as u32;
                            let active_animation = has_active_blend_override
                                .then(|| animation_player.animation(node_index))
                                .flatten();
                            let kind = match &blend_graph_node.node_type {
                                BlendNodeType::Blend => ActiveGraphNodeKind::Blend {
                                    edge_start,
                                    edge_end,
                                },
                                BlendNodeType::Add => ActiveGraphNodeKind::Add {
                                    edge_start,
                                    edge_end,
                                },
                                BlendNodeType::Clip(_) => unreachable!(),
                            };
                            dfs_stack.push(DfsAction::Exit(ActiveGraphNode {
                                node_index,
                                node_weight: blend_graph_node.active_weight(active_animation),
                                computed_mask,
                                kind,
                            }));
                            // Push children in ascending order so LIFO pop visits them descending,
                            // matching `ThreadedBlendGraph::build_from`.
                            for &(_, child) in kids {
                                dfs_stack.push(DfsAction::Enter {
                                    node_index: child,
                                    parent_mask: computed_mask,
                                });
                            }
                        }
                    }
                }
                DfsAction::Exit(active_node) => {
                    sparse.active_nodes.insert(active_node.node_index);
                    sparse.nodes.push(active_node);
                }
            }
        }
    }
}

#[inline]
fn evaluate_combine_node(
    evaluation_state: &mut AnimationEvaluationState,
    edges: impl Iterator<Item = BlendNodeIndex>,
    additive: bool,
    node_weight: f32,
    node_index: BlendNodeIndex,
) {
    for edge in edges {
        let result = if additive {
            evaluation_state.add_all(edge)
        } else {
            evaluation_state.blend_all(edge)
        };
        if let Err(err) = result {
            warn!("Failed to blend animation: {:?}", err);
        }
    }

    if let Err(err) = evaluation_state.push_blend_register_all(node_weight, node_index) {
        warn!("Animation blending failed: {:?}", err);
    }
}

#[inline]
fn evaluate_active_clip(
    par_commands: &ParallelCommands,
    entity: Entity,
    target_id: AnimationTargetId,
    clip: &AnimationClip,
    active_animation: &ActiveAnimation,
    node_weight: f32,
    blend_graph_node_index: BlendNodeIndex,
    evaluation_state: &mut AnimationEvaluationState,
) {
    // Trigger all animation events that occurred this tick, if any.
    if let Some(triggered_events) = TriggeredEvents::from_animation(
        AnimationEventTarget::Node(target_id),
        clip,
        active_animation,
    ) && !triggered_events.is_empty()
    {
        let active_weight = active_animation.weight;
        par_commands.command_scope(move |mut commands| {
            for TimedAnimationEvent { time, event } in triggered_events.iter() {
                event.trigger(&mut commands, entity, *time, active_weight);
            }
        });
    }

    let Some(curves) = clip.curves_for_target(target_id) else {
        return;
    };

    let seek_time = active_animation.seek_time;

    for curve in curves {
        // Fetch the curve evaluator. Curve evaluator types
        // are unique to each property, but shared among all
        // curve types. For example, given two curve types A
        // and B, `RotationCurve<A>` and `RotationCurve<B>`
        // will both yield a `RotationCurveEvaluator` and
        // therefore will share the same evaluator in this
        // table.
        let curve_evaluator_id = (*curve.0).evaluator_id();
        let curve_evaluator = evaluation_state
            .evaluators
            .get_or_insert_with(curve_evaluator_id.clone(), || curve.0.create_evaluator());

        evaluation_state
            .current_evaluators
            .insert(curve_evaluator_id);

        if let Err(err) = AnimationCurve::apply(
            &*curve.0,
            curve_evaluator,
            seek_time,
            node_weight,
            blend_graph_node_index,
        ) {
            warn!("Animation application failed: {:?}", err);
        }
    }
}

fn evaluate_target_subgraph(
    par_commands: &ParallelCommands,
    entity: Entity,
    target_id: AnimationTargetId,
    clips: &Assets<AnimationClip>,
    blend_graph: &BlendGraph,
    threaded_blend_subgraph: &ThreadedBlendSubgraph,
    animation_player: &AnimationPlayer,
    active_filter: Option<&HashSet<BlendNodeIndex>>,
    has_active_blend_override: bool,
    evaluation_state: &mut AnimationEvaluationState,
) {
    for (sorted_node_index, &blend_graph_node_index) in
        threaded_blend_subgraph.threaded_graph.iter().enumerate()
    {
        if active_filter.is_some_and(|active| !active.contains(&blend_graph_node_index)) {
            continue;
        }

        let Some(blend_graph_node) = blend_graph.get(blend_graph_node_index) else {
            continue;
        };

        let sorted_edge_range_start =
            threaded_blend_subgraph.sorted_edge_list_offsets[sorted_node_index];
        let sorted_edge_range_end = threaded_blend_subgraph
            .sorted_edge_list_offsets
            .get(sorted_node_index + 1)
            .copied()
            .unwrap_or(threaded_blend_subgraph.sorted_edges.len() as u32);

        match &blend_graph_node.node_type {
            BlendNodeType::Blend | BlendNodeType::Add => {
                let active_animation = has_active_blend_override
                    .then(|| animation_player.animation(blend_graph_node_index))
                    .flatten();
                let node_weight = blend_graph_node.active_weight(active_animation);
                let edges = threaded_blend_subgraph.sorted_edges
                    [sorted_edge_range_start as usize..sorted_edge_range_end as usize]
                    .iter()
                    .copied()
                    .filter(|edge| active_filter.is_none_or(|active| active.contains(edge)));

                evaluate_combine_node(
                    evaluation_state,
                    edges,
                    matches!(blend_graph_node.node_type, BlendNodeType::Add),
                    node_weight,
                    blend_graph_node_index,
                );
            }

            BlendNodeType::Clip(animation_clip_handle) => {
                let Some(active_animation) = animation_player.animation(blend_graph_node_index)
                else {
                    continue;
                };

                // If the weight is zero, stop here.
                if active_animation.weight == 0.0 {
                    continue;
                }

                let Some(clip) = clips.get(animation_clip_handle) else {
                    continue;
                };

                let node_weight = blend_graph_node.active_weight(Some(active_animation));

                evaluate_active_clip(
                    par_commands,
                    entity,
                    target_id,
                    clip,
                    active_animation,
                    node_weight,
                    blend_graph_node_index,
                    evaluation_state,
                );
            }
        }
    }
}

/// A type alias for [`EntityMutExcept`] as used in animation.
pub type AnimationEntityMut<'w, 's> = EntityMutExcept<
    'w,
    's,
    (
        AnimationTargetId,
        AnimatedBy,
        AnimationPlayer,
        BlendGraphHandle,
    ),
>;

/// A system that modifies animation targets (e.g. bones in a skinned mesh)
/// according to the currently-playing animations.
pub fn animate_targets(
    par_commands: ParallelCommands,
    clips: Res<Assets<AnimationClip>>,
    graphs: Res<Assets<BlendGraph>>,
    threaded_blend_graphs: Res<ThreadedBlendGraphs>,
    players: Query<(Entity, &AnimationPlayer, &BlendGraphHandle)>,
    mut targets: Query<
        (Entity, &AnimationTargetId, &AnimatedBy, AnimationEntityMut),
        Without<IsResource>,
    >,
    animation_evaluation_state: Local<ThreadLocal<RefCell<AnimationEvaluationState>>>,
    mut active_players_cache: Local<ActivePlayersCache>,
) {
    let any_active_player =
        active_players_cache.update(players.iter(), &clips, &graphs, &threaded_blend_graphs);

    if !any_active_player && !enabled!(Level::TRACE) {
        return;
    }

    let active_players = &active_players_cache.players;

    // Evaluate all animation targets in parallel.
    targets
        .par_iter_mut()
        .for_each(|(entity, &target_id, &AnimatedBy(player_id), entity_mut)| {
            let Some(player_cache) = active_players.get(&player_id) else {
                if enabled!(Level::TRACE) && players.get(player_id).is_err() {
                    trace!(
                        "Either an animation player {} or a graph was missing for the target \
                         entity {} ({:?}); no animations will play this frame",
                        player_id,
                        entity_mut.id(),
                        entity_mut.get::<Name>(),
                    );
                }
                return;
            };

            let blend_graph_id = player_cache.blend_graph_id;

            // The graph might not have loaded yet. Safely bail.
            let Some(blend_graph) = graphs.get(blend_graph_id) else {
                return;
            };

            let Some(threaded_blend_graph) =
                threaded_blend_graphs.threaded_graphs.get(&blend_graph_id)
            else {
                return;
            };

            let Some(threaded_blend_subgraph) = threaded_blend_graph
                .animation_target_to_threaded_subgraph
                .get(&target_id)
            else {
                trace!(
                    "Failed to find threaded subgraph for {:?}; animation won't play",
                    target_id
                );
                return;
            };

            let mut evaluation_state = animation_evaluation_state.get_or_default().borrow_mut();
            let evaluation_state = &mut *evaluation_state;

            match &player_cache.mode {
                PlayerEvalMode::Sparse(sparse)
                    if sparse.nodes.len() * 2 <= threaded_blend_subgraph.threaded_graph.len() =>
                {
                    let target_mask = if blend_graph.mask_groups.is_empty() {
                        0
                    } else {
                        blend_graph
                            .mask_groups
                            .get(&target_id)
                            .copied()
                            .unwrap_or_default()
                    };

                    // Evaluate the player's pre-pruned active graph directly.
                    for active_node in &sparse.nodes {
                        if target_mask & active_node.computed_mask != 0 {
                            continue;
                        }

                        match active_node.kind {
                            ActiveGraphNodeKind::Blend {
                                edge_start,
                                edge_end,
                            }
                            | ActiveGraphNodeKind::Add {
                                edge_start,
                                edge_end,
                            } => {
                                evaluate_combine_node(
                                    evaluation_state,
                                    sparse.edges[edge_start as usize..edge_end as usize]
                                        .iter()
                                        .copied(),
                                    matches!(active_node.kind, ActiveGraphNodeKind::Add { .. }),
                                    active_node.node_weight,
                                    active_node.node_index,
                                );
                            }

                            ActiveGraphNodeKind::Clip { clip_entry } => {
                                let clip_data = &sparse.clips[clip_entry as usize];
                                if let Some(clip) = clips.get(clip_data.clip_id) {
                                    evaluate_active_clip(
                                        &par_commands,
                                        entity,
                                        target_id,
                                        clip,
                                        &clip_data.active_animation,
                                        active_node.node_weight,
                                        active_node.node_index,
                                        evaluation_state,
                                    );
                                }
                            }
                        }
                    }
                }
                mode => {
                    let Ok((_, animation_player, _)) = players.get(player_id) else {
                        return;
                    };
                    let active_filter = match mode {
                        PlayerEvalMode::Sparse(sparse) => Some(&sparse.active_nodes),
                        PlayerEvalMode::Dense => None,
                    };
                    evaluate_target_subgraph(
                        &par_commands,
                        entity,
                        target_id,
                        &clips,
                        blend_graph,
                        threaded_blend_subgraph,
                        animation_player,
                        active_filter,
                        player_cache.has_active_blend_override,
                        evaluation_state,
                    );
                }
            }

            if let Err(err) = evaluation_state.commit_all(entity_mut) {
                warn!("Animation application failed: {:?}", err);
            }
        });
}

/// Systems that move state forward.
///
/// This set exists in [`PreUpdate`].
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AnimationAdvanceSystems;

/// The schedule that contains animation systems that catch up state changes and put them in action.
///
/// This is inserted before [`PostUpdate`].
/// If you want to order your own schedule relative this schedule and the [`PostUpdate`] schedule,
/// keep in mind, that this schedule is inserted before [`PostUpdate`], when the [`AnimationPlugin`]
/// is building.
///
/// See the [`bevy_app::Main`] schedule for some details about how schedules are run.
#[derive(ScheduleLabel, Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AnimationApply;

/// This set exists in [`AnimationApply`].
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnimationApplySystems {
    /// Systems that extract, process or rebuild data or data structures to ensure they are ready
    /// for the update.
    Prepare,
    /// Systems that catch up state changes and put them in action.
    Apply,
    /// Systems that have to run last and complete the update cycle.
    Cleanup,
}

/// Adds animation support to an app
#[derive(Default)]
pub struct AnimationPlugin;

impl Plugin for AnimationPlugin {
    fn build(&self, app: &mut App) {
        app.init_schedule(AnimationApply);
        let mut main_schedule_order = app.world_mut().resource_mut::<MainScheduleOrder>();
        main_schedule_order.insert_before(PostUpdate, AnimationApply);

        app.init_asset::<AnimationClip>()
            .init_asset::<BlendGraph>()
            .init_asset_loader::<BlendGraphAssetLoader>()
            .register_asset_reflect::<AnimationClip>()
            .register_asset_reflect::<BlendGraph>()
            .init_resource::<ThreadedBlendGraphs>()
            .configure_sets(
                AnimationApply,
                (
                    AnimationApplySystems::Prepare,
                    AnimationApplySystems::Apply,
                    AnimationApplySystems::Cleanup,
                )
                    .chain(),
            )
            .add_systems(
                PreUpdate,
                (
                    advance_transitions.in_set(AnimationAdvanceSystems),
                    advance_animations.in_set(AnimationAdvanceSystems),
                )
                    .chain(),
            )
            .add_systems(
                AnimationApply,
                (
                    graph::thread_blend_graphs.in_set(AnimationApplySystems::Prepare),
                    animate_targets.in_set(AnimationApplySystems::Apply),
                    trigger_untargeted_animation_events.in_set(AnimationApplySystems::Apply),
                    expire_completed_transitions.in_set(AnimationApplySystems::Cleanup),
                )
                    .chain(),
            );
    }
}

impl AnimationTargetId {
    /// Creates a new [`AnimationTargetId`] by hashing a list of names.
    ///
    /// Typically, this will be the path from the animation root to the
    /// animation target (e.g. bone) that is to be animated.
    pub fn from_names<'a>(names: impl Iterator<Item = &'a Name>) -> Self {
        AnimationTargetId::from_iter(names.map(Name::as_str))
    }

    /// Creates a new [`AnimationTargetId`] by hashing a single name.
    pub fn from_name(name: &Name) -> Self {
        Self::from_names(iter::once(name))
    }
}

impl<T: AsRef<str>> FromIterator<T> for AnimationTargetId {
    /// Creates a new [`AnimationTargetId`] by hashing a list of strings.
    ///
    /// Typically, this will be the path from the animation root to the
    /// animation target (e.g. bone) that is to be animated.
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut blake3 = blake3::Hasher::new();
        blake3.update(ANIMATION_TARGET_NAMESPACE.as_bytes());
        for str in iter {
            let str = str.as_ref();
            // Include the string's length as a fixed-width `u64` in the hash.
            // This avoids ["ab"] and ["a", "b"] returning the same id while
            // keeping hashes identical across 32-bit and 64-bit platforms.
            blake3.update(&(str.len() as u64).to_le_bytes());
            blake3.update(str.as_bytes());
        }
        let hash = blake3.finalize().as_bytes()[0..16].try_into().unwrap();
        Self(*uuid::Builder::from_sha1_bytes(hash).as_uuid())
    }
}

impl From<&Name> for AnimationTargetId {
    fn from(name: &Name) -> Self {
        AnimationTargetId::from_name(name)
    }
}

impl AnimationEvaluationState {
    /// Calls [`AnimationCurveEvaluator::blend`] on all curve evaluator types
    /// that we've been building up for a single target.
    ///
    /// The given `node_index` is the node that we're evaluating.
    fn blend_all(&mut self, node_index: BlendNodeIndex) -> Result<(), AnimationEvaluationError> {
        for curve_evaluator_type in self.current_evaluators.keys() {
            self.evaluators
                .get_mut(curve_evaluator_type)
                .unwrap()
                .blend(node_index)?;
        }
        Ok(())
    }

    /// Calls [`AnimationCurveEvaluator::add`] on all curve evaluator types
    /// that we've been building up for a single target.
    ///
    /// The given `node_index` is the node that we're evaluating.
    fn add_all(&mut self, node_index: BlendNodeIndex) -> Result<(), AnimationEvaluationError> {
        for curve_evaluator_type in self.current_evaluators.keys() {
            self.evaluators
                .get_mut(curve_evaluator_type)
                .unwrap()
                .add(node_index)?;
        }
        Ok(())
    }

    /// Calls [`AnimationCurveEvaluator::push_blend_register`] on all curve
    /// evaluator types that we've been building up for a single target.
    ///
    /// The `weight` parameter is the weight that should be pushed onto the
    /// stack, while the `node_index` parameter is the node that we're
    /// evaluating.
    fn push_blend_register_all(
        &mut self,
        weight: f32,
        node_index: BlendNodeIndex,
    ) -> Result<(), AnimationEvaluationError> {
        for curve_evaluator_type in self.current_evaluators.keys() {
            self.evaluators
                .get_mut(curve_evaluator_type)
                .unwrap()
                .push_blend_register(weight, node_index)?;
        }
        Ok(())
    }

    /// Calls [`AnimationCurveEvaluator::commit`] on all curve evaluator types
    /// that we've been building up for a single target.
    ///
    /// This is the call that actually writes the computed values into the
    /// components being animated.
    fn commit_all(
        &mut self,
        mut entity_mut: AnimationEntityMut,
    ) -> Result<(), AnimationEvaluationError> {
        self.current_evaluators.clear(|id| {
            self.evaluators
                .get_mut(id)
                .unwrap()
                .commit(entity_mut.reborrow())
        })
    }
}

/// All the events from an [`AnimationClip`] that occurred this tick.
#[derive(Debug, Clone)]
struct TriggeredEvents<'a> {
    direction: TriggeredEventsDir,
    lower: &'a [TimedAnimationEvent],
    upper: &'a [TimedAnimationEvent],
}

impl<'a> TriggeredEvents<'a> {
    fn from_animation(
        target: AnimationEventTarget,
        clip: &'a AnimationClip,
        active_animation: &ActiveAnimation,
    ) -> Option<Self> {
        let events = clip.events.get(&target)?;
        let last_time = active_animation.last_seek_time?;
        let this_time = active_animation.seek_time;
        let paused = active_animation.paused;
        let is_finished = active_animation.is_finished();

        // Return early if the animation have finished on a previous tick.
        if is_finished && (paused || !active_animation.just_completed) {
            return None;
        }

        // The animation completed this tick, while still playing.
        let looping = !paused && active_animation.just_completed && !is_finished;
        // The reverse is deduced from which direction `seek_time` moved
        // in relation to the `last_seek_time`, unless it's looping.
        let reverse = if looping || this_time == last_time {
            active_animation.is_playback_reversed()
        } else {
            this_time < last_time
        };
        let direction = match (reverse, looping) {
            (false, false) => TriggeredEventsDir::Forward,
            (false, true) => TriggeredEventsDir::ForwardLooping,
            (true, false) => TriggeredEventsDir::Reverse,
            (true, true) => TriggeredEventsDir::ReverseLooping,
        };

        let (lower, upper) = match direction {
            // Return all events where last_time <= event.time < this_time.
            TriggeredEventsDir::Forward => {
                let start = events.partition_point(|event| event.time < last_time);
                // The animation finished this tick, return any remaining events.
                if is_finished {
                    (&events[start..], &events[0..0])
                } else {
                    let end = events.partition_point(|event| event.time < this_time);
                    (&events[start..end], &events[0..0])
                }
            }
            // Return all events where this_time < event.time <= last_time.
            TriggeredEventsDir::Reverse => {
                let end = events.partition_point(|event| event.time <= last_time);
                // The animation finished, return any remaining events.
                if is_finished {
                    (&events[..end], &events[0..0])
                } else {
                    let start = events.partition_point(|event| event.time <= this_time);
                    (&events[start..end], &events[0..0])
                }
            }
            // The animation is looping this tick and we have to return events where
            // either last_tick <= event.time or event.time < this_tick.
            TriggeredEventsDir::ForwardLooping => {
                let upper_start = events.partition_point(|event| event.time < last_time);
                let lower_end = events.partition_point(|event| event.time < this_time);

                let upper = &events[upper_start..];
                let lower = &events[..lower_end];
                (lower, upper)
            }
            // The animation is looping this tick and we have to return events where
            // either last_tick >= event.time or event.time > this_tick.
            TriggeredEventsDir::ReverseLooping => {
                let lower_end = events.partition_point(|event| event.time <= last_time);
                let upper_start = events.partition_point(|event| event.time <= this_time);

                let upper = &events[upper_start..];
                let lower = &events[..lower_end];
                (lower, upper)
            }
        };
        Some(Self {
            direction,
            lower,
            upper,
        })
    }

    fn is_empty(&self) -> bool {
        self.lower.is_empty() && self.upper.is_empty()
    }

    fn iter(&self) -> TriggeredEventsIter<'_> {
        match self.direction {
            TriggeredEventsDir::Forward => TriggeredEventsIter::Forward(self.lower.iter()),
            TriggeredEventsDir::Reverse => TriggeredEventsIter::Reverse(self.lower.iter().rev()),
            TriggeredEventsDir::ForwardLooping => TriggeredEventsIter::ForwardLooping {
                upper: self.upper.iter(),
                lower: self.lower.iter(),
            },
            TriggeredEventsDir::ReverseLooping => TriggeredEventsIter::ReverseLooping {
                lower: self.lower.iter().rev(),
                upper: self.upper.iter().rev(),
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum TriggeredEventsDir {
    /// The animation is playing normally
    Forward,
    /// The animation is playing in reverse
    Reverse,
    /// The animation is looping this tick
    ForwardLooping,
    /// The animation playing in reverse and looping this tick
    ReverseLooping,
}

#[derive(Debug, Clone)]
enum TriggeredEventsIter<'a> {
    Forward(slice::Iter<'a, TimedAnimationEvent>),
    Reverse(iter::Rev<slice::Iter<'a, TimedAnimationEvent>>),
    ForwardLooping {
        upper: slice::Iter<'a, TimedAnimationEvent>,
        lower: slice::Iter<'a, TimedAnimationEvent>,
    },
    ReverseLooping {
        lower: iter::Rev<slice::Iter<'a, TimedAnimationEvent>>,
        upper: iter::Rev<slice::Iter<'a, TimedAnimationEvent>>,
    },
}

impl<'a> Iterator for TriggeredEventsIter<'a> {
    type Item = &'a TimedAnimationEvent;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            TriggeredEventsIter::Forward(iter) => iter.next(),
            TriggeredEventsIter::Reverse(rev) => rev.next(),
            TriggeredEventsIter::ForwardLooping { upper, lower } => {
                upper.next().or_else(|| lower.next())
            }
            TriggeredEventsIter::ReverseLooping { lower, upper } => {
                lower.next().or_else(|| upper.next())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        self as bevy_animation,
        prelude::{BlendableCurve, BlendableKeyframeCurve},
    };
    use bevy_app::TaskPoolPlugin;
    use bevy_asset::{AssetPlugin, Handle};
    use bevy_curve::{ConstantCurve, Interval};
    use bevy_ecs::system::RunSystemOnce;
    use bevy_math::Vec3;
    use bevy_reflect::map::{DynamicMap, Map};
    use bevy_time::{TimePlugin, TimeUpdateStrategy};
    use bevy_transform::components::Transform;
    use core::time::Duration;

    use super::*;

    #[derive(AnimationEvent, Reflect, Clone)]
    struct A;

    /// Advances one frame, after the previous frame's events were triggered.
    fn tick(active_animation: &mut ActiveAnimation, delta: f32, clip_duration: f32) {
        active_animation.mark_events_triggered();
        active_animation.update(delta, clip_duration);
    }

    #[track_caller]
    fn assert_triggered_events_with(
        active_animation: &ActiveAnimation,
        clip: &AnimationClip,
        expected: impl Into<Vec<f32>>,
    ) {
        let Some(events) =
            TriggeredEvents::from_animation(AnimationEventTarget::Root, clip, active_animation)
        else {
            assert_eq!(expected.into(), Vec::<f32>::new());
            return;
        };
        let got: Vec<_> = events.iter().map(|t| t.time).collect();
        assert_eq!(
            expected.into(),
            got,
            "\n{events:#?}\nlast_time: {:?}\nthis_time:{}",
            active_animation.last_seek_time,
            active_animation.seek_time
        );
    }

    #[test]
    fn test_multiple_events_triggers() {
        let mut active_animation = ActiveAnimation {
            repeat: RepeatAnimation::Forever,
            ..Default::default()
        };
        let mut clip = AnimationClip {
            duration: 1.0,
            ..Default::default()
        };
        clip.add_event(0.5, A);
        clip.add_event(0.5, A);
        clip.add_event(0.5, A);

        assert_triggered_events_with(&active_animation, &clip, []);
        tick(&mut active_animation, 0.8, clip.duration); // 0.0 : 0.8
        assert_triggered_events_with(&active_animation, &clip, [0.5, 0.5, 0.5]);

        clip.add_event(1.0, A);
        clip.add_event(0.0, A);
        clip.add_event(1.0, A);
        clip.add_event(0.0, A);

        tick(&mut active_animation, 0.4, clip.duration); // 0.8 : 0.2
        assert_triggered_events_with(&active_animation, &clip, [1.0, 1.0, 0.0, 0.0]);
    }

    #[test]
    fn test_events_triggers() {
        let mut active_animation = ActiveAnimation::default();
        let mut clip = AnimationClip::default();
        clip.add_event(0.2, A);
        clip.add_event(0.0, A);
        assert_eq!(0.2, clip.duration);

        assert_triggered_events_with(&active_animation, &clip, []);
        tick(&mut active_animation, 0.1, clip.duration); // 0.0 : 0.1
        assert_triggered_events_with(&active_animation, &clip, [0.0]);
        tick(&mut active_animation, 0.1, clip.duration); // 0.1 : 0.2
        assert_triggered_events_with(&active_animation, &clip, [0.2]);
        tick(&mut active_animation, 0.1, clip.duration); // 0.2 : 0.2
        assert_triggered_events_with(&active_animation, &clip, []);
        tick(&mut active_animation, 0.1, clip.duration); // 0.2 : 0.2
        assert_triggered_events_with(&active_animation, &clip, []);

        active_animation.speed = -1.0;
        active_animation.completions = 0;
        assert_triggered_events_with(&active_animation, &clip, []);
        tick(&mut active_animation, 0.1, clip.duration); // 0.2 : 0.1
        assert_triggered_events_with(&active_animation, &clip, [0.2]);
        tick(&mut active_animation, 0.1, clip.duration); // 0.1 : 0.0
        assert_triggered_events_with(&active_animation, &clip, []);
        tick(&mut active_animation, 0.1, clip.duration); // 0.0 : 0.0
        assert_triggered_events_with(&active_animation, &clip, [0.0]);
        tick(&mut active_animation, 0.1, clip.duration); // 0.0 : 0.0
        assert_triggered_events_with(&active_animation, &clip, []);
    }

    #[test]
    fn test_events_triggers_looping() {
        let mut active_animation = ActiveAnimation {
            repeat: RepeatAnimation::Forever,
            ..Default::default()
        };
        let mut clip = AnimationClip::default();
        clip.add_event(0.3, A);
        clip.add_event(0.0, A);
        clip.add_event(0.2, A);
        assert_eq!(0.3, clip.duration);

        assert_triggered_events_with(&active_animation, &clip, []);
        tick(&mut active_animation, 0.1, clip.duration); // 0.0 : 0.1
        assert_triggered_events_with(&active_animation, &clip, [0.0]);
        tick(&mut active_animation, 0.1, clip.duration); // 0.1 : 0.2
        assert_triggered_events_with(&active_animation, &clip, []);
        tick(&mut active_animation, 0.1, clip.duration); // 0.2 : 0.3
        assert_triggered_events_with(&active_animation, &clip, [0.2, 0.3]);
        tick(&mut active_animation, 0.1, clip.duration); // 0.3 : 0.1
        assert_triggered_events_with(&active_animation, &clip, [0.0]);
        tick(&mut active_animation, 0.1, clip.duration); // 0.1 : 0.2
        assert_triggered_events_with(&active_animation, &clip, []);

        active_animation.speed = -1.0;
        tick(&mut active_animation, 0.1, clip.duration); // 0.2 : 0.1
        assert_triggered_events_with(&active_animation, &clip, [0.2]);
        tick(&mut active_animation, 0.1, clip.duration); // 0.1 : 0.0
        assert_triggered_events_with(&active_animation, &clip, []);
        tick(&mut active_animation, 0.1, clip.duration); // 0.0 : 0.2
        assert_triggered_events_with(&active_animation, &clip, [0.0, 0.3]);
        tick(&mut active_animation, 0.1, clip.duration); // 0.2 : 0.1
        assert_triggered_events_with(&active_animation, &clip, [0.2]);
        tick(&mut active_animation, 0.1, clip.duration); // 0.1 : 0.0
        assert_triggered_events_with(&active_animation, &clip, []);

        active_animation.replay();
        tick(&mut active_animation, clip.duration, clip.duration); // 0.0 : 0.0
        assert_triggered_events_with(&active_animation, &clip, [0.0, 0.3, 0.2]);

        active_animation.replay();
        active_animation.seek_time = clip.duration;
        active_animation.last_seek_time = Some(clip.duration);
        tick(&mut active_animation, clip.duration, clip.duration); // 0.3 : 0.0
        assert_triggered_events_with(&active_animation, &clip, [0.3, 0.2]);
    }

    mod active_animation_duration_zero {
        use super::*;

        #[test]
        fn test_events_triggers() {
            let mut active_animation = ActiveAnimation::default();
            let mut clip = AnimationClip::default();
            clip.add_event(0.0, A);
            assert_eq!(0.0, clip.duration);

            assert_triggered_events_with(&active_animation, &clip, []);
            tick(&mut active_animation, 0.1, clip.duration);
            assert_triggered_events_with(&active_animation, &clip, [0.0]);
            tick(&mut active_animation, 0.1, clip.duration);
            assert_triggered_events_with(&active_animation, &clip, []);
            assert_eq!(0.0, active_animation.seek_time);

            active_animation = ActiveAnimation {
                speed: -1.0,
                ..Default::default()
            };
            assert_triggered_events_with(&active_animation, &clip, []);
            tick(&mut active_animation, 0.1, clip.duration);
            assert_triggered_events_with(&active_animation, &clip, [0.0]);
            tick(&mut active_animation, 0.1, clip.duration);
            assert_triggered_events_with(&active_animation, &clip, []);
            assert_eq!(0.0, active_animation.seek_time);
        }

        #[test]
        fn test_events_triggers_looping() {
            let mut active_animation = ActiveAnimation {
                repeat: RepeatAnimation::Forever,
                ..Default::default()
            };
            let mut clip = AnimationClip::default();
            clip.add_event(0.0, A);
            assert_eq!(0.0, clip.duration);

            assert_triggered_events_with(&active_animation, &clip, []);
            tick(&mut active_animation, 0.1, clip.duration);
            assert_triggered_events_with(&active_animation, &clip, [0.0]);
            tick(&mut active_animation, 0.1, clip.duration);
            assert_triggered_events_with(&active_animation, &clip, [0.0]);
            assert_eq!(0.0, active_animation.seek_time);

            active_animation = ActiveAnimation {
                repeat: RepeatAnimation::Forever,
                speed: -1.0,
                ..Default::default()
            };
            assert_triggered_events_with(&active_animation, &clip, []);
            tick(&mut active_animation, 0.1, clip.duration);
            assert_triggered_events_with(&active_animation, &clip, [0.0]);
            tick(&mut active_animation, 0.1, clip.duration);
            assert_triggered_events_with(&active_animation, &clip, [0.0]);
            assert_eq!(0.0, active_animation.seek_time);
        }

        #[test]
        fn test_events_triggers_looping_after_seek_to() {
            let mut active_animation = ActiveAnimation {
                repeat: RepeatAnimation::Forever,
                ..Default::default()
            };
            let mut clip = AnimationClip::default();
            clip.add_event(0.0, A);

            active_animation.seek_to(11.0); // 0.0 : 11.0
            assert_triggered_events_with(&active_animation, &clip, [0.0]);
            tick(&mut active_animation, 0.1, clip.duration); // 11.0 : 0.0
            assert_triggered_events_with(&active_animation, &clip, []);
            tick(&mut active_animation, 0.1, clip.duration); // 0.0 : 0.0
            assert_triggered_events_with(&active_animation, &clip, [0.0]);
            assert_eq!(0.0, active_animation.seek_time);
        }
    }

    mod seek {
        use super::*;

        fn clip() -> AnimationClip {
            let mut clip = AnimationClip::default();
            clip.add_event(0.0, A);
            clip.add_event(0.25, A);
            clip.add_event(0.5, A);
            clip.set_duration(1.0);
            clip
        }

        #[test]
        fn seek_fires_crossed_events_once() {
            let clip = clip();
            let mut active_animation = ActiveAnimation::default();
            active_animation.pause().set_seek_time(0.1);

            active_animation.seek_to(0.6); // 0.1 : 0.6
            assert_triggered_events_with(&active_animation, &clip, [0.25, 0.5]);
            active_animation.mark_events_triggered(); // 0.6 : 0.6
            assert_triggered_events_with(&active_animation, &clip, []);

            active_animation.seek_to(0.1); // 0.6 : 0.1
            assert_triggered_events_with(&active_animation, &clip, [0.5, 0.25]);
            active_animation.mark_events_triggered(); // 0.1 : 0.1
            assert_triggered_events_with(&active_animation, &clip, []);
        }

        #[test]
        fn paused_on_event_does_not_refire() {
            let clip = clip();
            let mut active_animation = ActiveAnimation::default();
            tick(&mut active_animation, 0.2, clip.duration); // 0.0 : 0.2
            active_animation.mark_events_triggered();
            tick(&mut active_animation, 0.1, clip.duration); // 0.2 : 0.3
            assert_triggered_events_with(&active_animation, &clip, [0.25]);
            active_animation.mark_events_triggered(); // 0.3 : 0.3

            active_animation.pause();
            assert_triggered_events_with(&active_animation, &clip, []);
        }

        #[test]
        fn paused_after_loop_does_not_refire() {
            let clip = clip();
            let mut active_animation = ActiveAnimation {
                repeat: RepeatAnimation::Forever,
                ..Default::default()
            };
            tick(&mut active_animation, 0.9, clip.duration); // 0.0 : 0.9
            tick(&mut active_animation, 0.2, clip.duration); // 0.9 : 0.1, just completed
            active_animation.mark_events_triggered(); // 0.1 : 0.1

            active_animation.pause();
            assert_triggered_events_with(&active_animation, &clip, []);
        }

        #[test]
        fn paused_after_finishing_fires_nothing() {
            let clip = clip();
            let mut active_animation = ActiveAnimation::default();
            tick(&mut active_animation, 1.5, clip.duration);
            assert!(active_animation.is_finished());

            active_animation.pause().seek_to(0.3);
            assert_triggered_events_with(&active_animation, &clip, []);
        }

        #[test]
        fn seek_while_playing_fires_crossed_events() {
            let clip = clip();
            let mut active_animation = ActiveAnimation::default();
            tick(&mut active_animation, 0.1, clip.duration); // 0.0 : 0.1
            assert_triggered_events_with(&active_animation, &clip, [0.0]);
            active_animation.mark_events_triggered();

            active_animation.seek_to(0.45);
            active_animation.update(0.1, clip.duration); // 0.1 : 0.55
            assert_triggered_events_with(&active_animation, &clip, [0.25, 0.5]);
        }

        #[test]
        fn seek_backward_while_playing_fires_crossed_events_in_reverse() {
            let clip = clip();
            let mut active_animation = ActiveAnimation::default();
            active_animation.set_seek_time(0.6);

            active_animation.seek_to(0.2);
            active_animation.update(0.1, clip.duration); // 0.6 : 0.3
            assert_triggered_events_with(&active_animation, &clip, [0.5]);
        }

        #[test]
        fn set_seek_time_while_playing_fires_nothing_skipped() {
            let clip = clip();
            let mut active_animation = ActiveAnimation::default();
            tick(&mut active_animation, 0.1, clip.duration); // 0.0 : 0.1
            active_animation.mark_events_triggered();

            active_animation.set_seek_time(0.6);
            active_animation.update(0.1, clip.duration); // 0.6 : 0.7
            assert_triggered_events_with(&active_animation, &clip, []);
        }
    }

    #[test]
    fn active_weight_scales_graph_weight() {
        let node = graph::BlendGraphNode {
            node_type: BlendNodeType::Blend,
            mask: 0,
            weight: 2.0,
        };
        let mut active_animation = ActiveAnimation::default();
        active_animation.set_weight(0.25);

        assert_eq!(node.active_weight(Some(&active_animation)), 0.5);
        assert_eq!(node.active_weight(None), 2.0);
    }

    #[test]
    fn test_blend_node_index_as_key_of_dynamic_map() {
        let mut map = DynamicMap::default();
        map.insert_boxed(
            Box::new(BlendNodeIndex::new(0)),
            Box::new(ActiveAnimation::default()),
        );
    }

    #[test]
    fn test_animation_target_id() {
        let paths = &[
            vec![],
            vec![""],
            vec!["", ""],
            vec!["a"],
            vec!["a", "a"],
            vec!["a", "b"],
            vec!["b", "a"],
            vec!["aa"],
            vec!["ab"],
            vec!["ba"],
            vec!["abc"],
            vec!["a", "b", "c"],
            vec!["ab", "c"],
            vec!["a", "bc"],
        ];

        // Test that different paths map to a different `AnimationTargetId`.
        for (li, lp) in paths.iter().enumerate() {
            for rp in paths.iter().skip(li + 1) {
                let lt = AnimationTargetId::from_iter(lp.iter());
                let rt = AnimationTargetId::from_iter(rp.iter());

                assert!(lt != rt, "{:?} and {:?} collided. {:?} ", lp, rp, lt);
            }
        }

        // Test that `from_iter` is equivalent to `from_names`.
        for str_path in paths {
            let name_path = str_path.iter().map(|&s| Name::from(s)).collect::<Vec<_>>();

            assert_eq!(
                AnimationTargetId::from_iter(str_path),
                AnimationTargetId::from_names(name_path.iter()),
                "{:?} {:?}",
                str_path,
                name_path
            );
        }
    }

    #[test]
    fn test_animation_target_id_is_platform_independent() {
        // Expected UUIDs produced using fixed-width 64-bit little-endian string lengths,
        // preserving compatibility with existing 64-bit hashes across all architectures
        // (including 32-bit targets such as wasm32).
        let cases: &[(&[&str], &str)] = &[
            (&[], "77da024c-dd93-5d43-8f9a-2af3d4b17c5b"),
            (&[""], "ea83f7ca-536c-5f62-bb2b-362d5f2cad69"),
            (&["", ""], "e4babacb-c388-5b98-b406-ddc3d644a17d"),
            (&["a"], "8c7055a2-6c1a-57cf-8939-10ce21bf2910"),
            (&["ab"], "d44e73cb-cdc2-5080-a0bc-74a0d628c148"),
            (&["a", "b"], "1c35e6a3-9b95-5fd2-a9c7-4bf7f2aa401b"),
            (
                &["Root", "Spine", "Head"],
                "143c6eef-2ad4-5db9-8774-287c06cb1459",
            ),
            (&["🦴"], "5598dbb7-6903-5b8d-9580-e045ee2b8b31"),
        ];

        for (path, expected_uuid) in cases {
            let mut hasher = blake3::Hasher::new();
            hasher.update(ANIMATION_TARGET_NAMESPACE.as_bytes());
            for segment in *path {
                hasher.update(&(segment.len() as u64).to_le_bytes());
                hasher.update(segment.as_bytes());
            }
            let hash: [u8; 16] = hasher.finalize().as_bytes()[0..16].try_into().unwrap();
            let reference = AnimationTargetId(*uuid::Builder::from_sha1_bytes(hash).as_uuid());
            let expected = AnimationTargetId(Uuid::parse_str(expected_uuid).unwrap());
            assert_eq!(reference, expected, "reference mismatch for path {path:?}");

            let actual = AnimationTargetId::from_iter(path.iter().copied());
            assert_eq!(actual, expected, "from_iter mismatch for path {path:?}");

            let names: Vec<Name> = path.iter().map(|&s| Name::from(s)).collect();
            assert_eq!(
                AnimationTargetId::from_names(names.iter()),
                expected,
                "from_names mismatch for path {path:?}"
            );
        }

        // Verify a RON-serialized blend graph authored on 64-bit deserializes with
        // matching `AnimationTargetId` mask_groups keys on any platform.
        let serialized_ron = r#"(graph:(nodes:[(node_type:Blend,mask:0,weight:1.0)],node_holes:[],edge_property:directed,edges:[]),root:0,mask_groups:{("143c6eef-2ad4-5db9-8774-287c06cb1459"):4})"#;
        let deserialized: graph::SerializedBlendGraph = ron::from_str(serialized_ron).unwrap();
        let target_id = AnimationTargetId::from_iter(["Root", "Spine", "Head"]);
        assert_eq!(deserialized.mask_groups.get(&target_id), Some(&4));
    }

    #[test]
    fn test_sample_at_time() {
        let mut clip = AnimationClip::default();
        let blendable_curve = BlendableCurve::new(
            animated_field!(Transform::translation),
            BlendableKeyframeCurve::new([
                (0.0, Vec3::new(0., 0., 1.)),
                (1.0, Vec3::new(1., 0., 0.)),
            ])
            .expect("Failed to create power level curve"),
        );
        let target_1 = AnimationTargetId::from_name(&Name::new("Target 1"));
        let target_2 = AnimationTargetId::from_name(&Name::new("Target 2"));
        clip.add_curve_to_target(target_1, blendable_curve);
        let value = clip.sample_clamped(animated_field!(Transform::translation), target_1, 1.0);
        assert_eq!(value, Some(Vec3::new(1., 0., 0.)));
        let value = clip.sample_clamped(animated_field!(Transform::scale), target_1, 1.0);
        assert_eq!(value, None);
        let value = clip.sample_clamped(animated_field!(Transform::translation), target_2, 1.0);
        assert_eq!(value, None);
    }

    #[test]
    fn test_shared_clip_mask() {
        for use_root in [false, true] {
            let mut app = App::new();
            app.add_plugins((
                TaskPoolPlugin::default(),
                TimePlugin,
                AssetPlugin::default(),
                AnimationPlugin,
            ));

            let masked_id = AnimationTargetId::from_name(&Name::new("masked"));
            let unmasked_id = AnimationTargetId::from_name(&Name::new("unmasked"));
            let mut add_clip = |translation: Vec3| {
                let mut clip = AnimationClip::default();
                for target_id in [masked_id, unmasked_id] {
                    clip.add_curve_to_target(
                        target_id,
                        BlendableCurve::new(
                            animated_field!(Transform::translation),
                            ConstantCurve::new(Interval::EVERYWHERE, translation),
                        ),
                    );
                }
                app.world_mut()
                    .resource_mut::<Assets<AnimationClip>>()
                    .add(clip)
            };
            let shared_clip = add_clip(Vec3::new(1.0, 2.0, 3.0));
            let zero_clip = add_clip(Vec3::ZERO);

            let mut graph = BlendGraph::new();
            let root = graph.root;
            graph.add_target_to_mask_group(masked_id, 0);
            let masked = graph.add_blend_with_mask(1, 2.0, root);
            let parent = if use_root {
                root
            } else {
                graph.add_blend(1.0, root)
            };
            let shared = graph.add_clip(shared_clip, 1.0, masked);
            graph.add_edge(parent, shared);
            let zero = graph.add_clip(zero_clip, 1.0, root);
            let graph = app
                .world_mut()
                .resource_mut::<Assets<BlendGraph>>()
                .add(graph);

            let mut player = AnimationPlayer::default();
            player.play(shared);
            player.play(zero);
            let player = app
                .world_mut()
                .spawn((player, BlendGraphHandle(graph)))
                .id();
            let [masked_entity, unmasked_entity] = [masked_id, unmasked_id].map(|target_id| {
                app.world_mut()
                    .spawn((target_id, AnimatedBy(player), Transform::default()))
                    .id()
            });

            app.update();
            app.update();

            for (entity, expected) in [
                (masked_entity, Vec3::new(1.0, 2.0, 3.0) / 2.0),
                (unmasked_entity, Vec3::new(1.0, 2.0, 3.0) * 3.0 / 4.0),
            ] {
                let translation = app.world().get::<Transform>(entity).unwrap().translation;
                assert!(
                    translation.abs_diff_eq(expected, 1e-6),
                    "expected {expected}, got {translation}"
                );
            }
        }
    }

    fn animation_test_app() -> App {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            TimePlugin,
            AssetPlugin::default(),
            AnimationPlugin,
        ));
        app
    }

    fn add_constant_translation_clip(
        app: &mut App,
        targets: &[(AnimationTargetId, Vec3)],
    ) -> Handle<AnimationClip> {
        let mut clip = AnimationClip::default();
        for &(target_id, translation) in targets {
            clip.add_curve_to_target(
                target_id,
                BlendableCurve::new(
                    animated_field!(Transform::translation),
                    ConstantCurve::new(Interval::EVERYWHERE, translation),
                ),
            );
        }
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(clip)
    }

    #[test]
    fn test_sparse_large_graph_matches_small_graph() {
        let mut app = animation_test_app();
        let target_ids: Vec<AnimationTargetId> = (0..10)
            .map(|i| AnimationTargetId::from_name(&Name::new(format!("bone_{i}"))))
            .collect();

        let mut clip_handles = Vec::with_capacity(150);
        for clip_idx in 0..150 {
            let curves: Vec<(AnimationTargetId, Vec3)> = target_ids
                .iter()
                .enumerate()
                .map(|(bone_idx, &target_id)| {
                    (
                        target_id,
                        Vec3::new(
                            (clip_idx + 1) as f32,
                            (bone_idx + 1) as f32,
                            (clip_idx * 10 + bone_idx) as f32,
                        ),
                    )
                })
                .collect();
            clip_handles.push(add_constant_translation_clip(&mut app, &curves));
        }

        // Large sparse graph with 150 clips, only 2 active.
        let mut sparse_graph = BlendGraph::new();
        let sparse_nodes: Vec<BlendNodeIndex> = clip_handles
            .iter()
            .map(|handle| sparse_graph.add_clip(handle.clone(), 1.0, sparse_graph.root))
            .collect();
        let sparse_graph_handle = app
            .world_mut()
            .resource_mut::<Assets<BlendGraph>>()
            .add(sparse_graph);

        let mut sparse_player = AnimationPlayer::default();
        sparse_player.play(sparse_nodes[5]).set_weight(0.7);
        sparse_player.play(sparse_nodes[140]).set_weight(0.3);
        let sparse_player_entity = app
            .world_mut()
            .spawn((sparse_player, BlendGraphHandle(sparse_graph_handle)))
            .id();

        // Small reference graph containing only the 2 active clips.
        let mut small_graph = BlendGraph::new();
        let small_a = small_graph.add_clip(clip_handles[5].clone(), 1.0, small_graph.root);
        let small_b = small_graph.add_clip(clip_handles[140].clone(), 1.0, small_graph.root);
        let small_graph_handle = app
            .world_mut()
            .resource_mut::<Assets<BlendGraph>>()
            .add(small_graph);

        let mut small_player = AnimationPlayer::default();
        small_player.play(small_a).set_weight(0.7);
        small_player.play(small_b).set_weight(0.3);
        let small_player_entity = app
            .world_mut()
            .spawn((small_player, BlendGraphHandle(small_graph_handle)))
            .id();

        let sparse_targets: Vec<Entity> = target_ids
            .iter()
            .map(|&target_id| {
                app.world_mut()
                    .spawn((
                        target_id,
                        AnimatedBy(sparse_player_entity),
                        Transform::default(),
                    ))
                    .id()
            })
            .collect();
        let small_targets: Vec<Entity> = target_ids
            .iter()
            .map(|&target_id| {
                app.world_mut()
                    .spawn((
                        target_id,
                        AnimatedBy(small_player_entity),
                        Transform::default(),
                    ))
                    .id()
            })
            .collect();

        app.update();
        app.update();

        for (bone_idx, (&sparse_entity, &small_entity)) in
            sparse_targets.iter().zip(&small_targets).enumerate()
        {
            let sparse_translation = app
                .world()
                .get::<Transform>(sparse_entity)
                .unwrap()
                .translation;
            let small_translation = app
                .world()
                .get::<Transform>(small_entity)
                .unwrap()
                .translation;
            let expected = Vec3::new(6.0, (bone_idx + 1) as f32, (50 + bone_idx) as f32).lerp(
                Vec3::new(141.0, (bone_idx + 1) as f32, (1400 + bone_idx) as f32),
                0.3 / (0.7 + 0.3),
            );
            assert!(
                sparse_translation.abs_diff_eq(small_translation, 1e-5),
                "bone {bone_idx}: sparse {sparse_translation} != small {small_translation}"
            );
            assert!(
                sparse_translation.abs_diff_eq(expected, 1e-5),
                "bone {bone_idx}: sparse {sparse_translation} != expected {expected}"
            );
        }
    }

    #[test]
    fn test_zero_weight_active_clip_is_silent_and_triggers_no_events() {
        #[derive(AnimationEvent, Clone)]
        struct TargetMarkerEvent(u32);

        #[derive(Resource, Default)]
        struct ObservedTargetEvents(Vec<(Entity, u32)>);

        let mut app = animation_test_app();
        app.init_resource::<ObservedTargetEvents>();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
        app.add_observer(
            |event: On<TargetMarkerEvent>, mut observed: ResMut<ObservedTargetEvents>| {
                observed.0.push((event.trigger().target, event.0));
            },
        );

        let target_id = AnimationTargetId::from_name(&Name::new("target"));

        let mut zero_clip = AnimationClip::default();
        zero_clip.set_duration(1.0);
        zero_clip.add_curve_to_target(
            target_id,
            BlendableCurve::new(
                animated_field!(Transform::translation),
                ConstantCurve::new(Interval::EVERYWHERE, Vec3::splat(99.0)),
            ),
        );
        zero_clip.add_event_to_target(target_id, 0.1, TargetMarkerEvent(1));
        let zero_clip = app
            .world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(zero_clip);

        let mut active_clip = AnimationClip::default();
        active_clip.set_duration(1.0);
        active_clip.add_curve_to_target(
            target_id,
            BlendableCurve::new(
                animated_field!(Transform::translation),
                ConstantCurve::new(Interval::EVERYWHERE, Vec3::new(4.0, 5.0, 6.0)),
            ),
        );
        active_clip.add_event_to_target(target_id, 0.1, TargetMarkerEvent(2));
        let active_clip = app
            .world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(active_clip);

        let mut graph = BlendGraph::new();
        let zero_node = graph.add_clip(zero_clip, 1.0, graph.root);
        let active_node = graph.add_clip(active_clip, 1.0, graph.root);
        let graph = app
            .world_mut()
            .resource_mut::<Assets<BlendGraph>>()
            .add(graph);

        let mut player = AnimationPlayer::default();
        player.play(zero_node).set_weight(0.0);
        let player_entity = app
            .world_mut()
            .spawn((player, BlendGraphHandle(graph)))
            .id();
        let initial_translation = Vec3::new(1.0, 2.0, 3.0);
        let target_entity = app
            .world_mut()
            .spawn((
                target_id,
                AnimatedBy(player_entity),
                Transform::from_translation(initial_translation),
            ))
            .id();

        // First update publishes AssetEvent::Added without advancing animation time.
        app.update();

        // Second update threads the graph and advances time (below Virtual time's 250ms default
        // max_delta) across the 0.1s event timestamp.
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            200,
        )));
        app.update();

        assert_eq!(
            app.world()
                .get::<Transform>(target_entity)
                .unwrap()
                .translation,
            initial_translation
        );
        assert!(app.world().resource::<ObservedTargetEvents>().0.is_empty());

        // Now play both the zero-weight clip and an active non-zero clip simultaneously.
        {
            let mut player = app
                .world_mut()
                .get_mut::<AnimationPlayer>(player_entity)
                .unwrap();
            player.start(zero_node).set_weight(0.0);
            player.start(active_node);
        }

        app.update();

        let translation = app
            .world()
            .get::<Transform>(target_entity)
            .unwrap()
            .translation;
        assert!(
            translation.abs_diff_eq(Vec3::new(4.0, 5.0, 6.0), 1e-6),
            "expected (4, 5, 6), got {translation}"
        );
        assert_eq!(
            app.world().resource::<ObservedTargetEvents>().0,
            vec![(target_entity, 2)]
        );
    }

    #[test]
    fn test_nested_blend_and_add_nodes_with_inactive_branches() {
        let mut app = animation_test_app();
        let target_id = AnimationTargetId::from_name(&Name::new("nested_target"));

        let clip_a =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(2.0, 0.0, 0.0))]);
        let clip_b =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(4.0, 0.0, 0.0))]);
        let additive_clip =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(0.0, 10.0, 0.0))]);
        let inactive_1 =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(500.0, 0.0, 0.0))]);
        let inactive_2 =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(0.0, 500.0, 0.0))]);
        let inactive_3 =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(0.0, 0.0, 500.0))]);
        let inactive_sibling =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::splat(100.0))]);

        let mut graph = BlendGraph::new();
        let root = graph.root;

        // Completely inactive nested branch under root.
        let inactive_branch = graph.add_blend(1.0, root);
        let inactive_nested_add = graph.add_additive_blend(1.0, inactive_branch);
        graph.add_clip(inactive_1, 1.0, inactive_nested_add);
        graph.add_clip(inactive_2, 1.0, inactive_nested_add);

        // Active additive branch combining a nested blend node, an additive clip, and an inactive branch.
        let active_add = graph.add_additive_blend(1.0, root);
        let base_blend = graph.add_blend(1.0, active_add);
        let clip_a_node = graph.add_clip(clip_a, 1.0, base_blend);
        let clip_b_node = graph.add_clip(clip_b, 1.0, base_blend);
        graph.add_clip(inactive_sibling, 1.0, base_blend);
        let additive_node = graph.add_clip(additive_clip, 1.0, active_add);
        let inactive_add_branch = graph.add_blend(1.0, active_add);
        graph.add_clip(inactive_3, 1.0, inactive_add_branch);

        let graph = app
            .world_mut()
            .resource_mut::<Assets<BlendGraph>>()
            .add(graph);

        let mut player = AnimationPlayer::default();
        player.play(clip_a_node);
        player.play(clip_b_node);
        player.play(additive_node).set_weight(0.5);
        let player_entity = app
            .world_mut()
            .spawn((player, BlendGraphHandle(graph)))
            .id();
        let target_entity = app
            .world_mut()
            .spawn((target_id, AnimatedBy(player_entity), Transform::default()))
            .id();

        app.update();
        app.update();

        // base_blend = avg((2, 0, 0), (4, 0, 0)) = (3, 0, 0); active_add = (3, 0, 0) * 1.0 + (0, 10, 0) * 0.5.
        let translation = app
            .world()
            .get::<Transform>(target_entity)
            .unwrap()
            .translation;
        assert!(
            translation.abs_diff_eq(Vec3::new(3.0, 5.0, 0.0), 1e-6),
            "expected (3, 5, 0), got {translation}"
        );

        // Override the nested blend node's weight on the player to 2.0: (3, 0, 0) * 2.0 + (0, 10, 0) * 0.5.
        app.world_mut()
            .get_mut::<AnimationPlayer>(player_entity)
            .unwrap()
            .play(base_blend)
            .set_weight(2.0);
        app.update();

        let translation = app
            .world()
            .get::<Transform>(target_entity)
            .unwrap()
            .translation;
        assert!(
            translation.abs_diff_eq(Vec3::new(6.0, 5.0, 0.0), 1e-6),
            "expected (6, 5, 0), got {translation}"
        );
    }

    #[test]
    fn test_switching_active_clips_across_frames_no_stale_state() {
        let mut app = animation_test_app();
        let target_id = AnimationTargetId::from_name(&Name::new("switch_target"));

        let mut graph = BlendGraph::new();
        let clip_nodes: Vec<BlendNodeIndex> = (0..80)
            .map(|i| {
                let clip = add_constant_translation_clip(
                    &mut app,
                    &[(target_id, Vec3::new((i + 1) as f32, 0.0, 0.0))],
                );
                graph.add_clip(clip, 1.0, graph.root)
            })
            .collect();
        let graph = app
            .world_mut()
            .resource_mut::<Assets<BlendGraph>>()
            .add(graph);

        let mut player = AnimationPlayer::default();
        player.play(clip_nodes[2]);
        let player_entity = app
            .world_mut()
            .spawn((player, BlendGraphHandle(graph)))
            .id();
        let target_entity = app
            .world_mut()
            .spawn((target_id, AnimatedBy(player_entity), Transform::default()))
            .id();

        app.update();
        app.update();
        assert!(app
            .world()
            .get::<Transform>(target_entity)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(3.0, 0.0, 0.0), 1e-6));

        // Switch to a different clip; clip 2 must not bleed through.
        {
            let mut player = app
                .world_mut()
                .get_mut::<AnimationPlayer>(player_entity)
                .unwrap();
            player.stop(clip_nodes[2]);
            player.play(clip_nodes[75]);
        }
        app.update();
        assert!(app
            .world()
            .get::<Transform>(target_entity)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(76.0, 0.0, 0.0), 1e-6));

        // Stop all clips and verify target transform is left untouched.
        app.world_mut()
            .get_mut::<AnimationPlayer>(player_entity)
            .unwrap()
            .stop_all();
        let manual = Vec3::new(7.0, 8.0, 9.0);
        app.world_mut()
            .get_mut::<Transform>(target_entity)
            .unwrap()
            .translation = manual;
        app.update();
        assert_eq!(
            app.world()
                .get::<Transform>(target_entity)
                .unwrap()
                .translation,
            manual
        );

        // Resume with another clip after being idle to verify cached buffer reuse.
        app.world_mut()
            .get_mut::<AnimationPlayer>(player_entity)
            .unwrap()
            .play(clip_nodes[10]);
        app.update();
        assert!(app
            .world()
            .get::<Transform>(target_entity)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(11.0, 0.0, 0.0), 1e-6));
    }

    #[test]
    fn test_shared_clip_mask_with_sparse_active_graph() {
        for use_root in [false, true] {
            let mut app = animation_test_app();
            let masked_id = AnimationTargetId::from_name(&Name::new("masked"));
            let unmasked_id = AnimationTargetId::from_name(&Name::new("unmasked"));

            let shared_clip = add_constant_translation_clip(
                &mut app,
                &[
                    (masked_id, Vec3::new(1.0, 2.0, 3.0)),
                    (unmasked_id, Vec3::new(1.0, 2.0, 3.0)),
                ],
            );
            let zero_clip = add_constant_translation_clip(
                &mut app,
                &[(masked_id, Vec3::ZERO), (unmasked_id, Vec3::ZERO)],
            );

            let mut graph = BlendGraph::new();
            let root = graph.root;
            graph.add_target_to_mask_group(masked_id, 0);
            let masked = graph.add_blend_with_mask(1, 2.0, root);
            let parent = if use_root {
                root
            } else {
                graph.add_blend(1.0, root)
            };
            let shared = graph.add_clip(shared_clip, 1.0, masked);
            graph.add_edge(parent, shared);
            let zero = graph.add_clip(zero_clip, 1.0, root);

            // Add 20 inactive clips affecting both targets so the player's active graph is
            // smaller than each target's subgraph and exercises direct active-graph evaluation
            // with shared masked DAG nodes.
            for _ in 0..20 {
                let inactive_clip = add_constant_translation_clip(
                    &mut app,
                    &[
                        (masked_id, Vec3::splat(50.0)),
                        (unmasked_id, Vec3::splat(50.0)),
                    ],
                );
                graph.add_clip(inactive_clip, 1.0, root);
            }

            let graph = app
                .world_mut()
                .resource_mut::<Assets<BlendGraph>>()
                .add(graph);

            let mut player = AnimationPlayer::default();
            player.play(shared);
            player.play(zero);
            let player = app
                .world_mut()
                .spawn((player, BlendGraphHandle(graph)))
                .id();
            let [masked_entity, unmasked_entity] = [masked_id, unmasked_id].map(|target_id| {
                app.world_mut()
                    .spawn((target_id, AnimatedBy(player), Transform::default()))
                    .id()
            });

            app.update();
            app.update();

            for (entity, expected) in [
                (masked_entity, Vec3::new(1.0, 2.0, 3.0) / 2.0),
                (unmasked_entity, Vec3::new(1.0, 2.0, 3.0) * 3.0 / 4.0),
            ] {
                let translation = app.world().get::<Transform>(entity).unwrap().translation;
                assert!(
                    translation.abs_diff_eq(expected, 1e-6),
                    "use_root={use_root}: expected {expected}, got {translation}"
                );
            }
        }
    }

    #[test]
    fn test_target_sparse_branch_skips_inactive_nodes() {
        let mut app = animation_test_app();
        let target_ids: Vec<AnimationTargetId> = (0..20)
            .map(|i| AnimationTargetId::from_name(&Name::new(format!("sparse_bone_{i}"))))
            .collect();

        let mut graph = BlendGraph::new();
        let root = graph.root;

        // Bone 0 has a small subgraph (7 nodes) with active clips, inactive clips, an inactive
        // branch, and a player-level weight override on its blend node.
        let bone0_blend = graph.add_blend(1.0, root);
        let bone0_active_clip =
            add_constant_translation_clip(&mut app, &[(target_ids[0], Vec3::new(10.0, 0.0, 0.0))]);
        let bone0_inactive_clip =
            add_constant_translation_clip(&mut app, &[(target_ids[0], Vec3::new(999.0, 0.0, 0.0))]);
        let bone0_active_node = graph.add_clip(bone0_active_clip, 1.0, bone0_blend);
        graph.add_clip(bone0_inactive_clip, 1.0, bone0_blend);

        let bone0_second_clip =
            add_constant_translation_clip(&mut app, &[(target_ids[0], Vec3::new(1.0, 0.0, 0.0))]);
        let bone0_second_node = graph.add_clip(bone0_second_clip, 1.0, root);

        let bone0_inactive_branch = graph.add_blend(1.0, root);
        let bone0_inactive_clip_2 =
            add_constant_translation_clip(&mut app, &[(target_ids[0], Vec3::new(888.0, 0.0, 0.0))]);
        graph.add_clip(bone0_inactive_clip_2, 1.0, bone0_inactive_branch);

        // Bones 1..20 each have an active clip so the player's active graph has 23 nodes, and
        // 30 extra inactive clips keep the graph sparse (`21 * 2 < 56`), causing bone 0 (subgraph
        // size 7 < 23 * 2) to take the target-subgraph branch filtered by `sparse.active_nodes`.
        let mut other_active_nodes = Vec::new();
        for (i, &target_id) in target_ids.iter().enumerate().skip(1) {
            let clip = add_constant_translation_clip(
                &mut app,
                &[(target_id, Vec3::new(0.0, i as f32, 0.0))],
            );
            other_active_nodes.push(graph.add_clip(clip, 1.0, root));
        }
        for i in 0..30 {
            let clip = add_constant_translation_clip(
                &mut app,
                &[(target_ids[1 + (i % 19)], Vec3::splat(500.0))],
            );
            graph.add_clip(clip, 1.0, root);
        }

        let graph = app
            .world_mut()
            .resource_mut::<Assets<BlendGraph>>()
            .add(graph);

        let mut player = AnimationPlayer::default();
        player.play(bone0_blend).set_weight(2.0);
        player.play(bone0_active_node);
        player.play(bone0_second_node);
        for node in other_active_nodes {
            player.play(node);
        }
        let player_entity = app
            .world_mut()
            .spawn((player, BlendGraphHandle(graph)))
            .id();

        let target_entities: Vec<Entity> = target_ids
            .iter()
            .map(|&target_id| {
                app.world_mut()
                    .spawn((target_id, AnimatedBy(player_entity), Transform::default()))
                    .id()
            })
            .collect();

        app.update();
        app.update();

        // Bone 0 blends (10, 0, 0) with weight 2.0 and (1, 0, 0) with weight 1.0 => (7, 0, 0).
        let bone0_translation = app
            .world()
            .get::<Transform>(target_entities[0])
            .unwrap()
            .translation;
        assert!(
            bone0_translation.abs_diff_eq(Vec3::new(7.0, 0.0, 0.0), 1e-6),
            "expected (7, 0, 0), got {bone0_translation}"
        );

        for (i, &entity) in target_entities.iter().enumerate().skip(1) {
            let translation = app.world().get::<Transform>(entity).unwrap().translation;
            assert!(
                translation.abs_diff_eq(Vec3::new(0.0, i as f32, 0.0), 1e-6),
                "bone {i}: expected (0, {i}, 0), got {translation}"
            );
        }
    }

    #[test]
    fn test_idle_and_despawned_player_cleanup() {
        let mut app = animation_test_app();
        let target_id = AnimationTargetId::from_name(&Name::new("cleanup_target"));

        let clip_1 =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(10.0, 0.0, 0.0))]);
        let clip_2 =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(20.0, 0.0, 0.0))]);
        let clip_3 =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(30.0, 0.0, 0.0))]);

        let mut graph = BlendGraph::new();
        let node_1 = graph.add_clip(clip_1, 1.0, graph.root);
        let node_2 = graph.add_clip(clip_2, 1.0, graph.root);
        let node_3 = graph.add_clip(clip_3, 1.0, graph.root);
        let graph = app
            .world_mut()
            .resource_mut::<Assets<BlendGraph>>()
            .add(graph);

        let idle_player = app
            .world_mut()
            .spawn((AnimationPlayer::default(), BlendGraphHandle(graph.clone())))
            .id();
        let mut player_1 = AnimationPlayer::default();
        player_1.play(node_1);
        let active_player_1 = app
            .world_mut()
            .spawn((player_1, BlendGraphHandle(graph.clone())))
            .id();
        let mut player_2 = AnimationPlayer::default();
        player_2.play(node_2);
        let active_player_2 = app
            .world_mut()
            .spawn((player_2, BlendGraphHandle(graph.clone())))
            .id();

        let idle_initial = Vec3::new(3.0, 4.0, 5.0);
        let idle_target = app
            .world_mut()
            .spawn((
                target_id,
                AnimatedBy(idle_player),
                Transform::from_translation(idle_initial),
            ))
            .id();
        let target_1 = app
            .world_mut()
            .spawn((target_id, AnimatedBy(active_player_1), Transform::default()))
            .id();
        let target_2 = app
            .world_mut()
            .spawn((target_id, AnimatedBy(active_player_2), Transform::default()))
            .id();

        app.update();
        app.update();

        assert_eq!(
            app.world()
                .get::<Transform>(idle_target)
                .unwrap()
                .translation,
            idle_initial
        );
        assert!(app
            .world()
            .get::<Transform>(target_1)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(10.0, 0.0, 0.0), 1e-6));
        assert!(app
            .world()
            .get::<Transform>(target_2)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(20.0, 0.0, 0.0), 1e-6));

        // Verify ActivePlayersCache skips permanently idle players and prunes despawned players.
        {
            let world = app.world();
            let clips = world.resource::<Assets<AnimationClip>>();
            let graphs = world.resource::<Assets<BlendGraph>>();
            let threaded = world.resource::<ThreadedBlendGraphs>();
            let player_entry = |entity: Entity| {
                (
                    entity,
                    world.get::<AnimationPlayer>(entity).unwrap(),
                    world.get::<BlendGraphHandle>(entity).unwrap(),
                )
            };

            let mut cache = ActivePlayersCache::default();
            assert!(cache.update(
                [
                    player_entry(idle_player),
                    player_entry(active_player_1),
                    player_entry(active_player_2),
                ],
                clips,
                graphs,
                threaded,
            ));
            assert_eq!(cache.players.len(), 2);
            assert!(!cache.players.contains_key(&idle_player));
            assert!(cache.players.contains_key(&active_player_1));
            assert!(cache.players.contains_key(&active_player_2));

            // Despawning active_player_1 removes its cached entry on the next update.
            assert!(cache.update(
                [player_entry(idle_player), player_entry(active_player_2)],
                clips,
                graphs,
                threaded,
            ));
            assert_eq!(cache.players.len(), 1);
            assert!(!cache.players.contains_key(&active_player_1));
            assert!(cache.players.contains_key(&active_player_2));

            // Transitioning active_player_2 to idle removes its cached entry immediately
            // rather than retaining idle entries.
            let idle_player_2 = AnimationPlayer::default();
            let graph_handle = world.get::<BlendGraphHandle>(active_player_2).unwrap();
            assert!(!cache.update(
                [
                    player_entry(idle_player),
                    (active_player_2, &idle_player_2, graph_handle),
                ],
                clips,
                graphs,
                threaded,
            ));
            assert!(cache.players.is_empty());
        }

        // End-to-end despawn of active_player_1 and spawn of a new player in the App.
        app.world_mut().despawn(active_player_1);
        let orphaned_pos = Vec3::new(1.0, 1.0, 1.0);
        app.world_mut()
            .get_mut::<Transform>(target_1)
            .unwrap()
            .translation = orphaned_pos;

        let mut player_3 = AnimationPlayer::default();
        player_3.play(node_3);
        let active_player_3 = app
            .world_mut()
            .spawn((player_3, BlendGraphHandle(graph)))
            .id();
        let target_3 = app
            .world_mut()
            .spawn((target_id, AnimatedBy(active_player_3), Transform::default()))
            .id();

        app.update();

        assert_eq!(
            app.world().get::<Transform>(target_1).unwrap().translation,
            orphaned_pos
        );
        assert!(app
            .world()
            .get::<Transform>(target_2)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(20.0, 0.0, 0.0), 1e-6));
        assert!(app
            .world()
            .get::<Transform>(target_3)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(30.0, 0.0, 0.0), 1e-6));
    }

    #[test]
    fn test_paused_active_clip_holds_pose_and_fires_events_only_when_seeking() {
        #[derive(AnimationEvent, Clone)]
        struct PausedTestEvent;

        #[derive(Resource, Default)]
        struct PausedEventCount(usize);

        let mut app = animation_test_app();
        app.init_resource::<PausedEventCount>();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
        app.add_observer(
            |_event: On<PausedTestEvent>, mut count: ResMut<PausedEventCount>| {
                count.0 += 1;
            },
        );

        let target_id = AnimationTargetId::from_name(&Name::new("paused_target"));
        let mut clip = AnimationClip::default();
        clip.set_duration(1.0);
        clip.add_curve_to_target(
            target_id,
            BlendableCurve::new(
                animated_field!(Transform::translation),
                BlendableKeyframeCurve::new([(0.0, Vec3::ZERO), (1.0, Vec3::new(10.0, 0.0, 0.0))])
                    .unwrap(),
            ),
        );
        clip.add_event_to_target(target_id, 0.1, PausedTestEvent);
        let clip_handle = app
            .world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(clip);

        let mut graph = BlendGraph::new();
        let clip_node = graph.add_clip(clip_handle, 1.0, graph.root);
        // Add inactive clips so the player exercises the sparse path.
        for _ in 0..15 {
            let inactive =
                add_constant_translation_clip(&mut app, &[(target_id, Vec3::splat(9.0))]);
            graph.add_clip(inactive, 1.0, graph.root);
        }
        let graph_handle = app
            .world_mut()
            .resource_mut::<Assets<BlendGraph>>()
            .add(graph);

        let mut player = AnimationPlayer::default();
        player.play(clip_node).set_seek_time(0.5).pause();
        let player_entity = app
            .world_mut()
            .spawn((player, BlendGraphHandle(graph_handle)))
            .id();
        let target_entity = app
            .world_mut()
            .spawn((target_id, AnimatedBy(player_entity), Transform::default()))
            .id();

        app.update();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            200,
        )));
        app.update();

        let player_ref = app.world().get::<AnimationPlayer>(player_entity).unwrap();
        assert_eq!(player_ref.animation(clip_node).unwrap().seek_time(), 0.5);
        assert!(app
            .world()
            .get::<Transform>(target_entity)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(5.0, 0.0, 0.0), 1e-6));
        assert_eq!(app.world().resource::<PausedEventCount>().0, 0);

        // Seeking back across the event while paused fires it once, not again while the pose is held.
        app.world_mut()
            .get_mut::<AnimationPlayer>(player_entity)
            .unwrap()
            .animation_mut(clip_node)
            .unwrap()
            .seek_to(0.0);
        app.update();
        app.update();
        assert_eq!(app.world().resource::<PausedEventCount>().0, 1);

        // Resuming from 0.0 advances time by 0.2s, applies the pose at t = 0.2, and fires the event.
        app.world_mut()
            .get_mut::<AnimationPlayer>(player_entity)
            .unwrap()
            .animation_mut(clip_node)
            .unwrap()
            .resume();
        app.update();

        let player_ref = app.world().get::<AnimationPlayer>(player_entity).unwrap();
        assert!((player_ref.animation(clip_node).unwrap().seek_time() - 0.2).abs() < 1e-6);
        assert!(app
            .world()
            .get::<Transform>(target_entity)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(2.0, 0.0, 0.0), 1e-6));
        assert_eq!(app.world().resource::<PausedEventCount>().0, 2);
    }

    #[test]
    fn test_zero_weight_blend_and_add_node_overrides() {
        #[derive(AnimationEvent, Clone)]
        struct ChildBlendEvent;

        #[derive(Resource, Default)]
        struct ChildBlendEvents(usize);

        let mut app = animation_test_app();
        app.init_resource::<ChildBlendEvents>();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
        app.add_observer(
            |_event: On<ChildBlendEvent>, mut count: ResMut<ChildBlendEvents>| {
                count.0 += 1;
            },
        );

        let target_id = AnimationTargetId::from_name(&Name::new("override_target"));
        let active_clip =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(10.0, 0.0, 0.0))]);

        let mut blend_child_clip = AnimationClip::default();
        blend_child_clip.set_duration(1.0);
        blend_child_clip.add_curve_to_target(
            target_id,
            BlendableCurve::new(
                animated_field!(Transform::translation),
                ConstantCurve::new(Interval::EVERYWHERE, Vec3::new(50.0, 0.0, 0.0)),
            ),
        );
        blend_child_clip.add_event_to_target(target_id, 0.1, ChildBlendEvent);
        let blend_child_clip = app
            .world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(blend_child_clip);

        let add_child_clip =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(0.0, 100.0, 0.0))]);

        let mut graph = BlendGraph::new();
        let root = graph.root;
        let active_node = graph.add_clip(active_clip, 1.0, root);

        // Blend and Add nodes overridden to weight 0.0 (as `expire_completed_transitions` does).
        let zero_blend = graph.add_blend(1.0, root);
        let blend_child_node = graph.add_clip(blend_child_clip, 1.0, zero_blend);
        let zero_add = graph.add_additive_blend(1.0, root);
        let add_child_node = graph.add_clip(add_child_clip, 1.0, zero_add);

        // Expired empty Blend/Add nodes with no active descendant clips.
        let expired_empty_blend = graph.add_blend(1.0, root);
        let expired_empty_add = graph.add_additive_blend(1.0, root);

        for _ in 0..15 {
            let inactive =
                add_constant_translation_clip(&mut app, &[(target_id, Vec3::splat(7.0))]);
            graph.add_clip(inactive, 1.0, root);
        }

        let graph_handle = app
            .world_mut()
            .resource_mut::<Assets<BlendGraph>>()
            .add(graph);

        let mut player = AnimationPlayer::default();
        player.play(active_node);
        player.play(zero_blend).set_weight(0.0);
        player.play(blend_child_node);
        player.play(zero_add).set_weight(0.0);
        player.play(add_child_node);
        player.play(expired_empty_blend).set_weight(0.0);
        player.play(expired_empty_add).set_weight(0.0);
        let player_entity = app
            .world_mut()
            .spawn((player, BlendGraphHandle(graph_handle)))
            .id();
        let target_entity = app
            .world_mut()
            .spawn((target_id, AnimatedBy(player_entity), Transform::default()))
            .id();

        app.update();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            200,
        )));
        app.update();

        // Zero-weight Blend/Add subtrees contribute 0 to the final pose, while the active clip
        // under `zero_blend` still fires its targeted event.
        assert!(app
            .world()
            .get::<Transform>(target_entity)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(10.0, 0.0, 0.0), 1e-6));
        assert_eq!(app.world().resource::<ChildBlendEvents>().0, 1);

        // Stopping all clips while leaving only weight-0 Blend/Add overrides treats the player as idle.
        {
            let mut player = app
                .world_mut()
                .get_mut::<AnimationPlayer>(player_entity)
                .unwrap();
            player.stop(active_node);
            player.stop(blend_child_node);
            player.stop(add_child_node);
        }
        let world = app.world();
        let mut cache = ActivePlayersCache::default();
        assert!(!cache.update(
            [(
                player_entity,
                world.get::<AnimationPlayer>(player_entity).unwrap(),
                world.get::<BlendGraphHandle>(player_entity).unwrap(),
            )],
            world.resource::<Assets<AnimationClip>>(),
            world.resource::<Assets<BlendGraph>>(),
            world.resource::<ThreadedBlendGraphs>(),
        ));
        assert!(cache.players.is_empty());
    }

    #[test]
    fn test_shared_non_leaf_blend_node_with_asymmetric_masks() {
        let mut app = animation_test_app();
        let masked_id = AnimationTargetId::from_name(&Name::new("masked_dag"));
        let unmasked_id = AnimationTargetId::from_name(&Name::new("unmasked_dag"));

        let clip_a = add_constant_translation_clip(
            &mut app,
            &[
                (masked_id, Vec3::new(2.0, 4.0, 6.0)),
                (unmasked_id, Vec3::new(2.0, 4.0, 6.0)),
            ],
        );
        let clip_b = add_constant_translation_clip(
            &mut app,
            &[
                (masked_id, Vec3::new(6.0, 8.0, 10.0)),
                (unmasked_id, Vec3::new(6.0, 8.0, 10.0)),
            ],
        );
        let zero_clip = add_constant_translation_clip(
            &mut app,
            &[(masked_id, Vec3::ZERO), (unmasked_id, Vec3::ZERO)],
        );

        let mut graph = BlendGraph::new();
        let root = graph.root;
        graph.add_target_to_mask_group(masked_id, 0);

        let masked_branch = graph.add_blend_with_mask(1, 2.0, root);
        let unmasked_branch = graph.add_blend(1.0, root);
        // Shared non-leaf Blend node reachable via both masked and unmasked parent paths.
        let shared_blend = graph.add_blend(1.0, masked_branch);
        graph.add_edge(unmasked_branch, shared_blend);
        let clip_a_node = graph.add_clip(clip_a, 1.0, shared_blend);
        let clip_b_node = graph.add_clip(clip_b, 1.0, shared_blend);
        let zero_node = graph.add_clip(zero_clip, 1.0, root);

        // Add inactive clips so both targets exercise the sparse direct active-graph path.
        for _ in 0..20 {
            let inactive = add_constant_translation_clip(
                &mut app,
                &[
                    (masked_id, Vec3::splat(77.0)),
                    (unmasked_id, Vec3::splat(77.0)),
                ],
            );
            graph.add_clip(inactive, 1.0, root);
        }

        let graph_handle = app
            .world_mut()
            .resource_mut::<Assets<BlendGraph>>()
            .add(graph);

        let mut player = AnimationPlayer::default();
        player.play(clip_a_node);
        player.play(clip_b_node);
        player.play(zero_node);
        let player_entity = app
            .world_mut()
            .spawn((player, BlendGraphHandle(graph_handle)))
            .id();

        let [masked_entity, unmasked_entity] = [masked_id, unmasked_id].map(|target_id| {
            app.world_mut()
                .spawn((target_id, AnimatedBy(player_entity), Transform::default()))
                .id()
        });

        app.update();
        app.update();

        // `shared_blend` evaluates to avg((2, 4, 6), (6, 8, 10)) = (4, 6, 8).
        // Masked target blends unmasked_branch (w=1) with zero (w=1) => (2, 3, 4).
        // Unmasked target blends masked_branch (w=2), unmasked_branch (w=1), zero (w=1) => (3, 4.5, 6).
        for (entity, expected) in [
            (masked_entity, Vec3::new(2.0, 3.0, 4.0)),
            (unmasked_entity, Vec3::new(3.0, 4.5, 6.0)),
        ] {
            let translation = app.world().get::<Transform>(entity).unwrap().translation;
            assert!(
                translation.abs_diff_eq(expected, 1e-6),
                "expected {expected}, got {translation}"
            );
        }
    }

    #[test]
    fn test_swapping_blend_graph_handle_on_existing_player() {
        let mut app = animation_test_app();
        let target_id = AnimationTargetId::from_name(&Name::new("swap_target"));

        // Large sparse graph (30 clips).
        let mut large_graph = BlendGraph::new();
        let large_nodes: Vec<BlendNodeIndex> = (0..30)
            .map(|i| {
                let clip = add_constant_translation_clip(
                    &mut app,
                    &[(target_id, Vec3::new(i as f32, 0.0, 0.0))],
                );
                large_graph.add_clip(clip, 1.0, large_graph.root)
            })
            .collect();
        let large_graph_handle = app
            .world_mut()
            .resource_mut::<Assets<BlendGraph>>()
            .add(large_graph);

        // Smaller dense graph (2 clips, node_count = 3 <= 4).
        let mut small_graph = BlendGraph::new();
        let small_clip =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(7.0, 8.0, 9.0))]);
        let small_clip_2 =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(1.0, 1.0, 1.0))]);
        let small_node = small_graph.add_clip(small_clip, 1.0, small_graph.root);
        small_graph.add_clip(small_clip_2, 1.0, small_graph.root);
        let small_graph_handle = app
            .world_mut()
            .resource_mut::<Assets<BlendGraph>>()
            .add(small_graph);

        let mut player = AnimationPlayer::default();
        player.play(large_nodes[25]);
        let player_entity = app
            .world_mut()
            .spawn((player, BlendGraphHandle(large_graph_handle.clone())))
            .id();
        let target_entity = app
            .world_mut()
            .spawn((target_id, AnimatedBy(player_entity), Transform::default()))
            .id();

        app.update();
        app.update();
        assert!(app
            .world()
            .get::<Transform>(target_entity)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(25.0, 0.0, 0.0), 1e-6));

        // Swap to the smaller graph while intentionally keeping the out-of-bounds `large_nodes[25]`
        // entry in `AnimationPlayer` alongside `small_node`.
        app.world_mut()
            .get_mut::<BlendGraphHandle>(player_entity)
            .unwrap()
            .0 = small_graph_handle;
        app.world_mut()
            .get_mut::<AnimationPlayer>(player_entity)
            .unwrap()
            .play(small_node);
        app.update();
        assert!(app
            .world()
            .get::<Transform>(target_entity)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(7.0, 8.0, 9.0), 1e-6));

        // Swap back from Dense to Sparse on the same player.
        app.world_mut()
            .get_mut::<BlendGraphHandle>(player_entity)
            .unwrap()
            .0 = large_graph_handle;
        {
            let mut player = app
                .world_mut()
                .get_mut::<AnimationPlayer>(player_entity)
                .unwrap();
            player.stop_all();
            player.play(large_nodes[10]);
        }
        app.update();
        assert!(app
            .world()
            .get::<Transform>(target_entity)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(10.0, 0.0, 0.0), 1e-6));
    }

    #[test]
    fn test_unloaded_clip_handle_alongside_loaded_clip() {
        let mut app = animation_test_app();
        let target_id = AnimationTargetId::from_name(&Name::new("unloaded_target"));

        let loaded_clip =
            add_constant_translation_clip(&mut app, &[(target_id, Vec3::new(12.0, 34.0, 56.0))]);

        let mut graph = BlendGraph::new();
        let unloaded_node = graph.add_clip(Handle::default(), 1.0, graph.root);
        let loaded_node = graph.add_clip(loaded_clip, 1.0, graph.root);
        for _ in 0..15 {
            let inactive =
                add_constant_translation_clip(&mut app, &[(target_id, Vec3::splat(3.0))]);
            graph.add_clip(inactive, 1.0, graph.root);
        }
        let graph_handle = app
            .world_mut()
            .resource_mut::<Assets<BlendGraph>>()
            .add(graph);

        let mut player = AnimationPlayer::default();
        player.play(unloaded_node);
        let player_entity = app
            .world_mut()
            .spawn((player, BlendGraphHandle(graph_handle)))
            .id();
        let initial = Vec3::new(2.0, 3.0, 4.0);
        let target_entity = app
            .world_mut()
            .spawn((
                target_id,
                AnimatedBy(player_entity),
                Transform::from_translation(initial),
            ))
            .id();

        // Only the unloaded clip is playing: target must stay untouched with no panic.
        app.update();
        app.update();
        assert_eq!(
            app.world()
                .get::<Transform>(target_entity)
                .unwrap()
                .translation,
            initial
        );

        // Playing the loaded clip alongside the unloaded clip applies only the loaded clip.
        app.world_mut()
            .get_mut::<AnimationPlayer>(player_entity)
            .unwrap()
            .play(loaded_node);
        app.update();
        assert!(app
            .world()
            .get::<Transform>(target_entity)
            .unwrap()
            .translation
            .abs_diff_eq(Vec3::new(12.0, 34.0, 56.0), 1e-6));
    }

    #[test]
    fn test_advance_animations_paused_stale_and_blend_nodes() {
        let mut app = App::new();
        app.add_plugins(TaskPoolPlugin::default());

        let mut clips = Assets::<AnimationClip>::default();
        let mut playing_clip = AnimationClip::default();
        playing_clip.set_duration(2.0);
        let playing_clip_handle = clips.add(playing_clip);

        let mut paused_clip = AnimationClip::default();
        paused_clip.set_duration(2.0);
        let paused_clip_handle = clips.add(paused_clip);

        let mut graph = BlendGraph::new();
        let blend_node = graph.add_blend(1.0, graph.root);
        let add_node = graph.add_additive_blend(1.0, graph.root);
        let playing_node = graph.add_clip(playing_clip_handle, 1.0, blend_node);
        let paused_node = graph.add_clip(paused_clip_handle, 1.0, blend_node);
        let unloaded_node = graph.add_clip(Handle::default(), 1.0, add_node);
        let stale_node = BlendNodeIndex::new(999);

        let mut graphs = Assets::<BlendGraph>::default();
        let graph_handle = graphs.add(graph);

        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_secs_f32(0.25));

        let mut player = AnimationPlayer::default();
        player.play(playing_node);
        player.play(paused_node).pause();
        player.play(unloaded_node);
        player.play(blend_node);
        player.play(add_node);
        player.play(stale_node);

        let world = app.world_mut();
        world.insert_resource(time);
        world.insert_resource(clips);
        world.insert_resource(graphs);
        let player_entity = world.spawn((player, BlendGraphHandle(graph_handle))).id();

        world.run_system_once(advance_animations).unwrap();

        let player = world.get::<AnimationPlayer>(player_entity).unwrap();
        let playing = player.animation(playing_node).unwrap();
        assert!((playing.seek_time() - 0.25).abs() < 1e-6);
        assert!((playing.elapsed() - 0.25).abs() < 1e-6);
        assert_eq!(playing.last_seek_time(), Some(0.0));

        for unchanged in [paused_node, unloaded_node, blend_node, add_node, stale_node] {
            let anim = player.animation(unchanged).unwrap();
            assert_eq!(anim.seek_time(), 0.0);
            assert_eq!(anim.elapsed(), 0.0);
            assert_eq!(anim.last_seek_time(), None);
        }
    }
}
