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
    any::Any,
    any::TypeId,
    cell::RefCell,
    fmt::Debug,
    hash::{Hash, Hasher},
    iter, slice,
};
use graph::BlendNodeType;
use prelude::AnimationCurveEvaluator;

use crate::{
    graph::{BlendGraphHandle, ThreadedBlendGraphs},
    prelude::{BlendableCurveEvaluator, BlendableProperty, EvaluatorId},
};

use bevy_app::{App, MainScheduleOrder, Plugin, PostUpdate, PreUpdate};
use bevy_asset::{Asset, AssetApp, Assets};
use bevy_ecs::{
    lifecycle::HookContext,
    prelude::*,
    resource::IsResource,
    schedule::ScheduleLabel,
    system::entity_command,
    world::{DeferredWorld, EntityMutExcept},
};
use bevy_math::{FloatOrd, Quat, Vec3};
use bevy_platform::{collections::HashMap, hash::NoOpHash};
use bevy_reflect::{prelude::ReflectDefault, Reflect, TypePath};
use bevy_time::Time;
use bevy_transform::components::Transform;
use bevy_utils::{PreHashMap, PreHashMapExt, TypeIdHashMap};
use serde::{Deserialize, Serialize};
use thread_local::ThreadLocal;
use tracing::{trace, warn};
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

/// Contains the root motion extracted by the [`AnimationPlayer`].
#[derive(Debug, Clone, Component, Default, PartialEq, Reflect)]
#[reflect(Component, Default)]
pub struct RootMotion {
    /// Translation delta with the previous frame.
    pub translation_delta: Vec3,
    /// Rotation delta with the previous frame.
    pub rotation_delta: Quat,
}

/// Finds the root bone by recursively searching in the `entity` hierarchy an entity with the requested name.
/// `entity` itself is tested so you can call this function directly on the rig entity.
pub fn find_root_bone_recursive(
    entity: Entity,
    q_children: &Query<&Children>,
    q_name: &Query<&Name>,
    q_animation_target_id: &Query<&AnimationTargetId>,
    name: &Name,
) -> Option<AnimationTargetId> {
    if let Ok(entity_name) = q_name.get(entity)
        && name == entity_name
    {
        return q_animation_target_id.get(entity).ok().copied();
    }
    if let Ok(children) = q_children.get(entity) {
        for child in children {
            let found =
                find_root_bone_recursive(*child, q_children, q_name, q_animation_target_id, name);
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

/// How [`RootMotion`] should be extracted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Reflect)]
#[reflect(Default, Clone)]
pub enum RootMotionMode {
    /// Extract only translation from the root target.
    Translation,
    /// Extract both translation and rotation from the root target.
    #[default]
    TranslationAndRotation,
}

impl RootMotionMode {
    /// Returns true if the translation should be extracted
    pub fn should_extract_translation(&self) -> bool {
        // Note: All cases are explicitly handled so we don't forget to change
        // this match if new options are added.
        match self {
            Self::Translation | Self::TranslationAndRotation => true,
        }
    }

    /// Returns true if the rotation should be extracted
    pub fn should_extract_rotation(&self) -> bool {
        match self {
            Self::Translation => false,
            Self::TranslationAndRotation => true,
        }
    }
}

/// Configures the root motion for the entity. This must be placed in the same entity as the [`AnimationPlayer`].
#[derive(Debug, Component, Clone, Copy, PartialEq, Eq, Reflect)]
#[component(on_remove = Self::on_remove)]
pub struct RootMotionConfig {
    /// Describes which components of the bone should be extracted.
    pub root_motion_mode: RootMotionMode,
    /// The bone used for root motion. Depending on the [`RootMotionMode`],
    /// that means that the bone will no longer translate and / or rotate.
    /// You can easily find the root bone by name using [`find_root_bone_recursive`].
    pub root_motion_target: AnimationTargetId,
}
impl RootMotionConfig {
    fn on_remove(mut world: DeferredWorld, ctx: HookContext) {
        // Use queue_silenced because the entity may be despawned before the command is applied
        world
            .commands()
            .entity(ctx.entity)
            .queue_silenced(entity_command::remove::<RootMotion>());
    }
}

/// Animation controls.
///
/// Automatically added to any root animations of a scene when it is
/// spawned.
#[derive(Component, Default, Reflect)]
#[reflect(Component, Default, Clone)]
#[component(on_remove=Self::on_remove)]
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

    fn on_remove(mut world: DeferredWorld<'_>, context: HookContext) {
        // Removes potential [`RootMotion`] added by the [`AnimationPlayer`]
        // Use queue_silenced because the entity may be despawned before the command is applied
        world
            .commands()
            .entity(context.entity)
            .queue_silenced(entity_command::remove::<RootMotion>());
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

            for node_index in blend_graph.graph.node_indices() {
                let node = &blend_graph[node_index];

                if let Some(active_animation) = active_animations.get_mut(&node_index) {
                    // Tick the animation if necessary.
                    if !active_animation.paused
                        && let BlendNodeType::Clip(ref clip_handle) = node.node_type
                        && let Some(clip) = animation_clips.get(clip_handle)
                    {
                        active_animation.update(delta_seconds, clip.duration);
                    }
                }
            }
        });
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
        RootMotionConfig,
    ),
>;

fn root_motion_translation_delta(
    clip: &AnimationClip,
    active_animation: &ActiveAnimation,
    curve: &dyn AnimationCurve,
) -> Vec3 {
    let mut result = Vec3::ZERO;
    let reverse = active_animation.is_playback_reversed();
    let is_finished = active_animation.is_finished();

    // Return early if the animation have finished on a previous tick.
    if is_finished && !active_animation.just_completed {
        return result;
    }

    // The animation completed this tick, while still playing.
    let looping = active_animation.just_completed && !is_finished;

    let Some(mut last_time) = active_animation.last_seek_time else {
        return result;
    };
    let this_time = active_animation.seek_time;

    if looping {
        let last_translation = *(curve.sample_clamped(last_time).downcast::<Vec3>().unwrap());
        if reverse {
            result += *(curve.sample_clamped(0.).downcast::<Vec3>().unwrap()) - last_translation;
            last_time = clip.duration;
        } else {
            result += *(curve
                .sample_clamped(clip.duration)
                .downcast::<Vec3>()
                .unwrap())
                - last_translation;
            last_time = 0.;
        }
    }

    result + *(curve.sample_clamped(this_time).downcast::<Vec3>().unwrap())
        - *(curve.sample_clamped(last_time).downcast::<Vec3>().unwrap())
}

fn root_motion_rotation_delta(
    clip: &AnimationClip,
    active_animation: &ActiveAnimation,
    curve: &dyn AnimationCurve,
) -> Quat {
    let mut result = Quat::IDENTITY;
    let reverse = active_animation.is_playback_reversed();
    let is_finished = active_animation.is_finished();

    // Return early if the animation have finished on a previous tick.
    if is_finished && !active_animation.just_completed {
        return result;
    }

    // The animation completed this tick, while still playing.
    let looping = active_animation.just_completed && !is_finished;

    let Some(mut last_time) = active_animation.last_seek_time else {
        return result;
    };
    let this_time = active_animation.seek_time;

    if looping {
        let last_rotation = *(curve.sample_clamped(last_time).downcast::<Quat>().unwrap());
        if reverse {
            let current_rotation = *(curve.sample_clamped(0.).downcast::<Quat>().unwrap());
            result = current_rotation * last_rotation.inverse();
            last_time = clip.duration;
        } else {
            let current_rotation = *(curve
                .sample_clamped(clip.duration)
                .downcast::<Quat>()
                .unwrap());
            result = current_rotation * last_rotation.inverse();
            last_time = 0.;
        }
    }

    (*(curve.sample_clamped(this_time).downcast::<Quat>().unwrap())
        * (curve.sample_clamped(last_time).downcast::<Quat>().unwrap()).inverse())
        * result
}

/// A system that modifies animation targets (e.g. bones in a skinned mesh)
/// according to the currently-playing animations.
pub fn animate_targets(
    par_commands: ParallelCommands,
    clips: Res<Assets<AnimationClip>>,
    graphs: Res<Assets<BlendGraph>>,
    threaded_blend_graphs: Res<ThreadedBlendGraphs>,
    players: Query<(
        Entity,
        &AnimationPlayer,
        &BlendGraphHandle,
        Option<&RootMotionConfig>,
    )>,
    mut targets: Query<
        (Entity, &AnimationTargetId, &AnimatedBy, AnimationEntityMut),
        Without<IsResource>,
    >,
    animation_evaluation_state: Local<ThreadLocal<RefCell<AnimationEvaluationState>>>,
) {
    let translation_field = animated_field!(Transform::translation);
    let rotation_field = animated_field!(Transform::rotation);
    // Evaluate all animation targets in parallel.
    targets.par_iter_mut().for_each(
        |(entity, &target_id, &AnimatedBy(player_id), mut entity_mut)| {
            let (
                animation_player_entity,
                animation_player,
                blend_graph_id,
                maybe_root_motion_config,
            ) = if let Ok((player_entity, player, graph_handle, config)) = players.get(player_id) {
                (player_entity, player, graph_handle.id(), config)
            } else {
                trace!(
                    "Either an animation player {} or a graph was missing for the target \
                         entity {} ({:?}); no animations will play this frame",
                    player_id,
                    entity_mut.id(),
                    entity_mut.get::<Name>(),
                );
                return;
            };

            // The graph might not have loaded yet. Safely bail.
            let Some(blend_graph) = graphs.get(blend_graph_id) else {
                return;
            };

            let Some(threaded_blend_graph) =
                threaded_blend_graphs.threaded_graphs.get(&blend_graph_id)
            else {
                return;
            };

            // Get root motion configuration
            let is_root_target = maybe_root_motion_config
                .is_some_and(|config| config.root_motion_target == target_id);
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

            // Evaluate the graph.
            for (sorted_node_index, &blend_graph_node_index) in
                threaded_blend_subgraph.threaded_graph.iter().enumerate()
            {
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

                let active_animation = animation_player.animation(blend_graph_node_index);
                let node_weight = blend_graph_node.active_weight(active_animation);

                match blend_graph_node.node_type {
                    BlendNodeType::Blend => {
                        // This is a blend node.
                        for edge_index in sorted_edge_range_start..sorted_edge_range_end {
                            if let Err(err) = evaluation_state.blend_all(
                                threaded_blend_subgraph.sorted_edges[edge_index as usize],
                            ) {
                                warn!("Failed to blend animation: {:?}", err);
                            }
                        }

                        if let Err(err) = evaluation_state
                            .push_blend_register_all(node_weight, blend_graph_node_index)
                        {
                            warn!("Animation blending failed: {:?}", err);
                        }
                    }

                    BlendNodeType::Add => {
                        // This is an additive blend node.
                        for edge_index in sorted_edge_range_start..sorted_edge_range_end {
                            if let Err(err) = evaluation_state
                                .add_all(threaded_blend_subgraph.sorted_edges[edge_index as usize])
                            {
                                warn!("Failed to blend animation: {:?}", err);
                            }
                        }

                        if let Err(err) = evaluation_state
                            .push_blend_register_all(node_weight, blend_graph_node_index)
                        {
                            warn!("Animation blending failed: {:?}", err);
                        }
                    }

                    BlendNodeType::Clip(ref animation_clip_handle) => {
                        // This is a clip node.
                        let Some(active_animation) = active_animation else {
                            continue;
                        };

                        // If the weight is zero, stop here.
                        if active_animation.weight == 0.0 {
                            continue;
                        }

                        let Some(clip) = clips.get(animation_clip_handle) else {
                            continue;
                        };

                        // Trigger all animation events that occurred this tick, if any.
                        if let Some(triggered_events) = TriggeredEvents::from_animation(
                            AnimationEventTarget::Node(target_id),
                            clip,
                            active_animation,
                        ) && !triggered_events.is_empty()
                        {
                            par_commands.command_scope(move |mut commands| {
                                for TimedAnimationEvent { time, event } in triggered_events.iter() {
                                    event.trigger(
                                        &mut commands,
                                        entity,
                                        *time,
                                        active_animation.weight,
                                    );
                                }
                            });
                        }

                        let Some(curves) = clip.curves_for_target(target_id) else {
                            continue;
                        };

                        let seek_time = active_animation.seek_time;

                        if is_root_target && let Some(config) = maybe_root_motion_config {
                            let extract_translation =
                                config.root_motion_mode.should_extract_translation();
                            let extract_rotation =
                                config.root_motion_mode.should_extract_rotation();
                            for curve in curves {
                                let curve_evaluator_id = (*curve.0).evaluator_id();
                                let curve_evaluator =
                                    evaluation_state.fetch_curve_evaluator(curve.0.as_ref());
                                if extract_translation
                                    && curve_evaluator_id == translation_field.evaluator_id()
                                {
                                    let curve_evaluator = (curve_evaluator as &mut dyn Any)
                                        .downcast_mut::<BlendableCurveEvaluator<Vec3>>()
                                        .unwrap();
                                    let value = root_motion_translation_delta(
                                        clip,
                                        active_animation,
                                        curve.0.as_ref(),
                                    );
                                    curve_evaluator.push_value(
                                        value,
                                        node_weight,
                                        blend_graph_node_index,
                                    );
                                } else if extract_rotation
                                    && curve_evaluator_id == rotation_field.evaluator_id()
                                {
                                    let curve_evaluator = (curve_evaluator as &mut dyn Any)
                                        .downcast_mut::<BlendableCurveEvaluator<Quat>>()
                                        .unwrap();
                                    let value = root_motion_rotation_delta(
                                        clip,
                                        active_animation,
                                        curve.0.as_ref(),
                                    );
                                    curve_evaluator.push_value(
                                        value,
                                        node_weight,
                                        blend_graph_node_index,
                                    );
                                } else {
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
                        } else {
                            for curve in curves {
                                let curve_evaluator =
                                    evaluation_state.fetch_curve_evaluator(curve.0.as_ref());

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
                    }
                }
            }

            if let Err(err) = evaluation_state.commit_all(&mut entity_mut) {
                warn!("Animation application failed: {:?}", err);
            }

            if is_root_target && let Some(config) = maybe_root_motion_config {
                let mut root_motion_transform = entity_mut.get_mut::<Transform>().unwrap();
                let translation_delta = if config.root_motion_mode.should_extract_translation() {
                    core::mem::take(&mut root_motion_transform.translation)
                } else {
                    Default::default()
                };
                let rotation_delta = if config.root_motion_mode.should_extract_rotation() {
                    core::mem::take(&mut root_motion_transform.rotation)
                } else {
                    Default::default()
                };
                par_commands.command_scope(move |mut commands| {
                    commands.entity(animation_player_entity).insert(RootMotion {
                        translation_delta,
                        rotation_delta,
                    });
                });
            }
        },
    );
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
        entity_mut: &mut AnimationEntityMut,
    ) -> Result<(), AnimationEvaluationError> {
        self.current_evaluators
            .clear(|id| self.evaluators.get_mut(id).unwrap().commit(entity_mut))
    }

    /// Fetch the curve evaluator. Curve evaluator types
    /// are unique to each property, but shared among all
    /// curve types. For example, given two curve types A
    /// and B, `RotationCurve<A>` and `RotationCurve<B>`
    /// will both yield a `RotationCurveEvaluator` and
    /// therefore will share the same evaluator in this
    /// table.
    fn fetch_curve_evaluator<'a>(
        &'a mut self,
        curve: &(dyn AnimationCurve + 'static),
    ) -> &'a mut (dyn AnimationCurveEvaluator + 'static) {
        let curve_evaluator = self
            .evaluators
            .get_or_insert_with(curve.evaluator_id(), || curve.create_evaluator());
        self.current_evaluators.insert(curve.evaluator_id());
        curve_evaluator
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
    use core::time::Duration;

    use crate::{
        self as bevy_animation,
        prelude::{BlendableCurve, BlendableKeyframeCurve},
    };
    use bevy_app::{Last, ScheduleRunnerPlugin, TaskPoolPlugin};
    use bevy_asset::AssetPlugin;
    use bevy_curve::{ConstantCurve, Interval};
    use bevy_math::Vec3;
    use bevy_reflect::map::{DynamicMap, Map};
    use bevy_time::{TimePlugin, TimeSystems, TimeUpdateStrategy, Virtual};
    use bevy_transform::components::Transform;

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

    #[track_caller]
    fn compare_root_motion(
        expected_translation: Vec3,
        expected_rotation: Quat,
        found: &RootMotion,
    ) {
        let translation_diff = expected_translation - found.translation_delta;
        const TRANSLATION_DELTA_ERROR: f32 = 0.00001;
        const ROTATION_DELTA_ERROR: f32 = 0.01;
        assert!(
            translation_diff.x.abs() <= TRANSLATION_DELTA_ERROR,
            "Expected: {} | Found {}",
            expected_translation.x,
            found.translation_delta.x
        );
        assert!(
            translation_diff.y.abs() <= TRANSLATION_DELTA_ERROR,
            "Expected: {} | Found {}",
            expected_translation.y,
            found.translation_delta.y
        );
        assert!(
            translation_diff.z.abs() <= TRANSLATION_DELTA_ERROR,
            "Expected: {} | Found {}",
            expected_translation.z,
            found.translation_delta.z
        );
        assert!(
            expected_rotation.angle_between(found.rotation_delta) <= ROTATION_DELTA_ERROR,
            "Expected: {} | Found {} | Angle : {}",
            expected_rotation,
            found.rotation_delta,
            expected_rotation.angle_between(found.rotation_delta)
        );
    }

    #[track_caller]
    fn root_motion_tests(
        app: &mut App,
        tick_count: u32,
        target_translation: Vec3,
        target_rotation: Quat,
        animator_entity: Entity,
        animated_entity: Entity,
    ) {
        let mut accumulated_deltas = RootMotion::default();
        for _ in 0..tick_count {
            app.update();
            let root_motion = app.world().get::<RootMotion>(animator_entity).unwrap();
            accumulated_deltas.translation_delta += root_motion.translation_delta;
            accumulated_deltas.rotation_delta =
                root_motion.rotation_delta * accumulated_deltas.rotation_delta;
            // Check if the transform is erased in the root target
            assert_eq!(
                Transform::IDENTITY,
                *app.world()
                    .get_entity(animated_entity)
                    .unwrap()
                    .get::<Transform>()
                    .unwrap()
            );
        }
        compare_root_motion(target_translation, target_rotation, &accumulated_deltas);
    }

    #[test]
    fn test_root_motion() {
        let mut app = App::new();
        app.add_plugins((
            TimePlugin,
            ScheduleRunnerPlugin::default(),
            AssetPlugin::default(),
            AnimationPlugin,
        ));
        // Animations settings
        let play_count = 3;
        // Choose tick_count such that ticks are not align perfectly with animation loops
        let tick_count = 10;
        let slow_speed = 1.0;
        let fast_speed = 2.0;
        let clip_duration = 1.0;
        let total_duration = (play_count as f32 * clip_duration) / slow_speed;
        let tick_duration = total_duration / tick_count as f32;
        // Force each update to a fix duration
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(
            tick_duration,
        )));
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .set_max_delta(Duration::MAX);
        // Auto remove finished animations
        app.add_systems(
            Last,
            (move |q_players: Query<&mut AnimationPlayer>| {
                for mut player in q_players {
                    player
                        .active_animations
                        .retain(|_, animation| !animation.is_finished());
                }
            })
            .after(TimeSystems),
        );
        let mut clip = AnimationClip::default();
        let target_translation = Vec3::new(100., 200., 400.);
        let target_rotation =
            Quat::from_axis_angle(Vec3::Z, 1.0) * Quat::from_axis_angle(Vec3::X, 1.0);
        let root_target = AnimationTargetId::from_name(&Name::new("Root"));
        let translation_curve = BlendableCurve::new(
            animated_field!(Transform::translation),
            BlendableKeyframeCurve::new([(0.0, Vec3::ZERO), (clip_duration, target_translation)])
                .expect("Failed to create curve"),
        );
        clip.add_curve_to_target(root_target, translation_curve);
        let rotation_curve = BlendableCurve::new(
            animated_field!(Transform::rotation),
            BlendableKeyframeCurve::new([(0.0, Quat::IDENTITY), (clip_duration, target_rotation)])
                .expect("Failed to create curve"),
        );
        clip.add_curve_to_target(root_target, rotation_curve);
        let mut graph = BlendGraph::default();
        let clip_handle = {
            let mut r_clips = app
                .world_mut()
                .get_resource_mut::<Assets<AnimationClip>>()
                .unwrap();
            r_clips.add(clip)
        };
        // Add multiple clips
        let mut animation_player = AnimationPlayer::default();
        let slow_animation = graph.add_clip(clip_handle.clone(), 1.0, graph.root);
        animation_player
            .play(slow_animation)
            .set_speed(slow_speed)
            .set_repeat(RepeatAnimation::Count(play_count));
        let fast_animation = graph.add_clip(clip_handle.clone(), 1.0, graph.root);
        animation_player
            .play(fast_animation)
            .set_speed(fast_speed)
            .set_repeat(RepeatAnimation::Count(play_count));
        let graph_handle = {
            let mut r_graphs = app
                .world_mut()
                .get_resource_mut::<Assets<BlendGraph>>()
                .unwrap();
            BlendGraphHandle(r_graphs.add(graph))
        };
        // Update to create the ThreadedBlendGraph
        app.update();
        // Spawn entities
        let animator_entity = app
            .world_mut()
            .spawn((
                animation_player,
                graph_handle,
                RootMotionConfig {
                    root_motion_target: root_target,
                    root_motion_mode: Default::default(),
                },
            ))
            .id();
        let animated_entity = app
            .world_mut()
            .spawn((
                AnimatedBy(animator_entity),
                root_target,
                Transform::default(),
            ))
            .id();

        // Compute how much time each animation will be applied according to there speed and duration
        let both_animation_duration = play_count as f32 * clip_duration / fast_speed;
        let slow_only_animation_duration = total_duration - both_animation_duration;
        let applied_factor = slow_only_animation_duration * slow_speed
            + both_animation_duration * (fast_speed + slow_speed) / 2.;
        let final_translation = target_translation * applied_factor;
        let final_rotation = Quat::IDENTITY.slerp(target_rotation, applied_factor);

        // Forward tests
        root_motion_tests(
            &mut app,
            tick_count,
            final_translation,
            final_rotation,
            animator_entity,
            animated_entity,
        );

        // Setup for backward
        let slow_speed = -slow_speed;
        let fast_speed = -fast_speed;
        {
            let mut player_entity = app.world_mut().get_entity_mut(animator_entity).unwrap();
            let mut animation_player = player_entity.get_mut::<AnimationPlayer>().unwrap();
            assert_eq!(0, animation_player.active_animations.len());
            animation_player
                .play(slow_animation)
                .set_repeat(RepeatAnimation::Count(play_count))
                .set_speed(slow_speed)
                .seek_to(clip_duration);
            animation_player
                .play(fast_animation)
                .set_repeat(RepeatAnimation::Count(play_count))
                .set_speed(fast_speed)
                .seek_to(clip_duration);
        }

        // Backward tests
        root_motion_tests(
            &mut app,
            tick_count,
            -final_translation,
            final_rotation.inverse(),
            animator_entity,
            animated_entity,
        );

        // Test if RootMotion is removed when root motion is disabled
        app.world_mut()
            .entity_mut(animator_entity)
            .remove::<RootMotionConfig>();

        app.update();
        assert!(app
            .world_mut()
            .entity_mut(animator_entity)
            .get::<RootMotion>()
            .is_none());
    }

    #[test]
    fn test_root_motion_cleaning() {
        let mut world = World::new();
        let mut animation_player_entity =
            world.spawn((AnimationPlayer::default(), RootMotion::default()));
        animation_player_entity.remove::<AnimationPlayer>();
        assert!(animation_player_entity.get::<RootMotion>().is_none());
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
}
