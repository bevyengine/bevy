//! Crossfading between animations with [`AnimationTransitions`].
//!
//! In the future, this is intended to serve as the building block for
//! animation state machines.

use crate::{
    graph::{BlendGraph, BlendGraphHandle, BlendNodeIndex, BlendNodeType},
    ActiveAnimation, AnimationPlayer,
};
use bevy_asset::Assets;
use bevy_ecs::{
    component::Component,
    reflect::ReflectComponent,
    system::{Query, Res},
};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_time::Time;
use core::{f32, num::NonZeroUsize, time::Duration};

/// Manages crossfades between animation nodes of an [`AnimationPlayer`].
///
/// Transitions are organized into independent *flows*. Each flow has at most
/// one current node, and transitioning a flow crossfades from its current node
/// to a new one, without affecting the nodes of any other flow. This allows,
/// for example, transitioning between locomotion animations in one flow while
/// another flow transitions between hand poses:
///
/// - Flow 0: idle, walk, run, etc. Affects the whole body.
/// - Flow 1: open hand, closed hand, etc. Affects only the hand bones,
///   through an [animation mask].
///
/// Flows don't know which bones they affect: masking and additive blending are
/// configured on the [`BlendGraph`] itself. Keeping track of which flow
/// controls which nodes is up to the user.
///
/// [`AnimationTransitions::new`] creates a single flow, which is enough when
/// only one animation needs to play at a time. Use
/// [`AnimationTransitions::new_with_flow`] for more.
///
/// When using [`AnimationTransitions`], start animations through it rather than
/// directly through the [`AnimationPlayer`]. The [`AnimationTransitions`]
/// component manages the weights of all the animations and will get
/// confused if the animations are started directly via the [`AnimationPlayer`].
///
/// Transitioning away from an animation node has different behavior depending
/// on the node it's transitioning from:
/// - Clip: once a transition away from a clip completes, the clip is stopped.
/// - Blend/Add: nodes are kept at weight 0 instead of being stopped, so playing
///   one directly through the [`AnimationPlayer`] leaves it silent until
///   [`ActiveAnimation::set_weight`] is called.
///
/// [animation mask]: crate::graph::AnimationMask
#[derive(Component, Reflect)]
#[reflect(Component, Default, Clone)]
#[require(BlendGraphHandle, AnimationPlayer)]
pub struct AnimationTransitions {
    transitions: Vec<AnimationTransition>,
    /// The current node of each flow, or `None` if nothing was played on that
    /// flow yet.
    flows: Vec<Option<BlendNodeIndex>>,
}

impl Clone for AnimationTransitions {
    fn clone(&self) -> Self {
        Self {
            transitions: self.transitions.clone(),
            flows: self.flows.clone(),
        }
    }

    fn clone_from(&mut self, source: &Self) {
        self.transitions.clone_from(&source.transitions);
        self.flows.clone_from(&source.flows);
    }
}

/// An animation node that is being faded out as part of a transition within a
/// flow.
#[derive(Debug, Clone, Copy, Reflect)]
#[reflect(Clone)]
pub struct AnimationTransition {
    /// The current weight. Starts at the weight the node had when the
    /// transition started, and goes to 0 during the fade-out.
    current_weight: f32,
    /// How much to decrease `current_weight` per second.
    weight_decline: f32,
    /// The node being faded out.
    node: BlendNodeIndex,
    /// The flow this transition belongs to.
    flow: usize,
}

impl Default for AnimationTransitions {
    fn default() -> Self {
        Self::new()
    }
}

impl AnimationTransitions {
    /// Creates an [`AnimationTransitions`] component with a single flow.
    pub fn new() -> Self {
        Self::new_with_flow(NonZeroUsize::MIN)
    }

    /// Creates an [`AnimationTransitions`] component with `flow_amount` flows,
    /// i.e. the number of animations that can be transitioned independently.
    pub fn new_with_flow(flow_amount: NonZeroUsize) -> Self {
        Self {
            transitions: Vec::new(),
            flows: vec![None; flow_amount.get()],
        }
    }

    /// Returns the current node of the given flow, or `None` if nothing was
    /// played on it yet or if `flow_position` is out of bounds.
    pub fn current_node(&self, flow_position: usize) -> Option<BlendNodeIndex> {
        self.flows.get(flow_position).cloned().flatten()
    }

    /// Crossfades flow `0` from its current node to `new_node` over `duration`.
    ///
    /// See [`AnimationTransitions::transition_flows`] if you want to transition a specific flow.
    pub fn transition<'p>(
        &mut self,
        player: &'p mut AnimationPlayer,
        new_node: BlendNodeIndex,
        duration: Duration,
    ) -> &'p mut ActiveAnimation {
        self.transition_flows_unchecked(player, new_node, 0, duration)
    }

    /// Crossfades the given flow from its current node to `new_node` over
    /// `duration`, and starts playing `new_node` on the [`AnimationPlayer`].
    ///
    /// Other flows are not affected. If nothing was played on this flow yet,
    /// `new_node` starts playing at full weight.
    ///
    /// Returns `None` and does nothing if `flow_position` is out of bounds.
    /// See [`AnimationTransitions::transition_flows_unchecked`] for a variant
    /// that panics instead.
    pub fn transition_flows<'p>(
        &mut self,
        player: &'p mut AnimationPlayer,
        new_node: BlendNodeIndex,
        flow_position: usize,
        duration: Duration,
    ) -> Option<&'p mut ActiveAnimation> {
        let current_node = self.flows.get_mut(flow_position)?;

        // Fade out the previous node of this flow, starting from its current weight
        if let Some(old_node) = current_node.replace(new_node)
            && old_node != new_node
            && let Some(old_animation) = player.animation_mut(old_node)
            && !old_animation.is_paused()
        {
            self.transitions.push(AnimationTransition {
                current_weight: old_animation.weight,
                weight_decline: duration.as_secs_f32().recip(),
                node: old_node,
                flow: flow_position,
            });
        }

        // If this flow is already transitioning away from this node, cancel the
        // transition. Otherwise the transition ending would incorrectly stop
        // the new node.
        let transitions_amount = self.transitions.len();
        self.transitions
            .retain(|transition| transition.flow != flow_position || transition.node != new_node);

        // A node that was being faded out is still playing, so keep it going
        // instead of restarting it from the beginning.
        if self.transitions.len() < transitions_amount {
            Some(player.play(new_node))
        } else {
            Some(player.start(new_node))
        }
    }

    /// Like [`AnimationTransitions::transition_flows`], but panics instead of
    /// returning `None` if `flow_position` is out of bounds.
    ///
    /// # Panics
    ///
    /// Panics if `flow_position` is out of bounds.
    pub fn transition_flows_unchecked<'p>(
        &mut self,
        player: &'p mut AnimationPlayer,
        new_node: BlendNodeIndex,
        flow_position: usize,
        duration: Duration,
    ) -> &'p mut ActiveAnimation {
        let flow_amount = self.flows.len();
        self.transition_flows(player, new_node, flow_position, duration)
            .unwrap_or_else(|| {
                panic!("Flow position {flow_position} is out of bounds (flow amount is {flow_amount})!")
            })
    }
}

/// A system that advances the crossfades of [`AnimationTransitions`] and
/// updates the weights of the animations they control.
pub fn handle_node_transition(
    mut query: Query<(&mut AnimationTransitions, &mut AnimationPlayer)>,
    time: Res<Time>,
) {
    // Within each flow, we use a "greedy layer" system. The most recent
    // transition gets as much weight as it wants, and the remaining amount is
    // divided between the older ones, eventually culminating in the current
    // node of the flow receiving whatever's left. Each flow distributes its
    // own weight, so transitions in one flow don't affect another.
    for (mut animation_transitions, mut player) in query.iter_mut() {
        let animation_transitions = &mut *animation_transitions;
        for (flow, current_node) in animation_transitions.flows.iter().enumerate() {
            let mut remaining_weight = 1.0;

            for transition in animation_transitions
                .transitions
                .iter_mut()
                .rev()
                .filter(|transition| transition.flow == flow)
            {
                transition.current_weight = (transition.current_weight
                    - transition.weight_decline * time.delta_secs())
                .max(0.0);

                let Some(animation) = player.animation_mut(transition.node) else {
                    continue;
                };
                animation.weight = transition.current_weight * remaining_weight;
                remaining_weight -= animation.weight;
            }

            if let Some(current_node) = current_node
                && let Some(animation) = player.animation_mut(*current_node)
            {
                animation.weight = remaining_weight;
            }
        }
    }
}

/// A system that removes transitions that have completed from
/// [`AnimationTransitions`], and stops the nodes they faded out.
///
/// Expired clips are stopped, but expired Blend/Add nodes are kept at
/// weight 0 instead, since a node the [`AnimationPlayer`] has no entry for
/// weighs in at its full graph weight.
pub fn expire_completed_transitions(
    graphs: Res<Assets<BlendGraph>>,
    mut query: Query<(
        &mut AnimationTransitions,
        &mut AnimationPlayer,
        Option<&BlendGraphHandle>,
    )>,
) {
    for (mut animation_transitions, mut player, graph) in query.iter_mut() {
        let graph = graph.and_then(|graph| graphs.get(graph));
        animation_transitions.transitions.retain(|transition| {
            if transition.current_weight > 0.0 {
                return true;
            }
            let node_type = graph
                .and_then(|graph| graph.get(transition.node))
                .map(|node| &node.node_type);
            // A stopped blend or additive node would weigh in fully again, so it stays
            // silent instead.
            if let Some(BlendNodeType::Blend | BlendNodeType::Add) = node_type {
                if let Some(animation) = player.animation_mut(transition.node) {
                    animation.set_weight(0.0);
                }
            } else {
                player.stop(transition.node);
            }
            false
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_asset::Handle;
    use bevy_ecs::{system::RunSystemOnce, world::World};

    fn setup(flow_amount: usize) -> World {
        let mut world = World::new();
        world.insert_resource(Time::<()>::default());
        world.init_resource::<Assets<BlendGraph>>();
        world.spawn(AnimationTransitions::new_with_flow(
            flow_amount.try_into().unwrap(),
        ));
        world
    }

    fn transition(world: &mut World, node: BlendNodeIndex, flow: usize, duration: Duration) {
        let (mut transitions, mut player) = world
            .query::<(&mut AnimationTransitions, &mut AnimationPlayer)>()
            .single_mut(world)
            .unwrap();
        transitions.transition_flows_unchecked(&mut player, node, flow, duration);
    }

    fn tick(world: &mut World, delta: Duration) {
        world.resource_mut::<Time>().advance_by(delta);
        world.run_system_once(handle_node_transition).unwrap();
        world.run_system_once(expire_completed_transitions).unwrap();
    }

    #[track_caller]
    fn assert_weight(world: &mut World, node: BlendNodeIndex, expected: Option<f32>) {
        let player = world.query::<&AnimationPlayer>().single(world).unwrap();
        let weight = player.animation(node).map(ActiveAnimation::weight);
        match (weight, expected) {
            (Some(weight), Some(expected)) => assert!(
                (weight - expected).abs() < 1e-5,
                "node {node:?}: expected weight {expected}, got {weight}"
            ),
            _ => assert_eq!(weight, expected, "node {node:?}"),
        }
    }

    #[test]
    fn transitioning_one_flow_does_not_affect_another() {
        let [a, b, c] = [1, 2, 3].map(BlendNodeIndex::new);
        let mut world = setup(2);
        transition(&mut world, a, 0, Duration::ZERO);
        transition(&mut world, b, 1, Duration::ZERO);
        tick(&mut world, Duration::from_millis(100));
        assert_weight(&mut world, a, Some(1.0));
        assert_weight(&mut world, b, Some(1.0));

        // Crossfade flow 0 from a to c, while flow 1 keeps playing b.
        transition(&mut world, c, 0, Duration::from_secs(1));
        tick(&mut world, Duration::from_millis(250));
        assert_weight(&mut world, a, Some(0.75));
        assert_weight(&mut world, c, Some(0.25));
        assert_weight(&mut world, b, Some(1.0));

        tick(&mut world, Duration::from_secs(1));
        assert_weight(&mut world, a, None);
        assert_weight(&mut world, c, Some(1.0));
        assert_weight(&mut world, b, Some(1.0));
    }

    #[test]
    fn flows_transition_simultaneously_and_independently() {
        let [a, b, c, d] = [1, 2, 3, 4].map(BlendNodeIndex::new);
        let mut world = setup(2);
        transition(&mut world, a, 0, Duration::ZERO);
        transition(&mut world, b, 1, Duration::ZERO);
        tick(&mut world, Duration::from_millis(100));

        // Crossfade both flows at the same time: a -> c and b -> d.
        transition(&mut world, c, 0, Duration::from_secs(1));
        transition(&mut world, d, 1, Duration::from_secs(1));
        tick(&mut world, Duration::from_millis(250));
        assert_weight(&mut world, a, Some(0.75));
        assert_weight(&mut world, c, Some(0.25));
        assert_weight(&mut world, b, Some(0.75));
        assert_weight(&mut world, d, Some(0.25));

        tick(&mut world, Duration::from_secs(1));
        assert_weight(&mut world, a, None);
        assert_weight(&mut world, b, None);
        assert_weight(&mut world, c, Some(1.0));
        assert_weight(&mut world, d, Some(1.0));
    }

    #[test]
    fn transitioning_out_of_bounds_flow_does_nothing() {
        let a = BlendNodeIndex::new(1);
        let mut transitions = AnimationTransitions::new();
        let mut player = AnimationPlayer::default();

        assert!(transitions
            .transition_flows(&mut player, a, 1, Duration::ZERO)
            .is_none());
        assert!(transitions.transitions.is_empty());
        assert!(!player.is_playing_animation(a));
    }

    #[test]
    #[should_panic(expected = "Flow position 1 is out of bounds")]
    fn transitioning_out_of_bounds_flow_unchecked_panics() {
        let a = BlendNodeIndex::new(1);
        let mut transitions = AnimationTransitions::new();
        let mut player = AnimationPlayer::default();

        transitions.transition_flows_unchecked(&mut player, a, 1, Duration::ZERO);
    }

    #[test]
    fn transitioning_back_to_a_fading_node_keeps_it_playing() {
        let [a, c] = [1, 3].map(BlendNodeIndex::new);
        let mut world = setup(1);
        transition(&mut world, a, 0, Duration::ZERO);
        tick(&mut world, Duration::from_millis(100));
        let mut player = world
            .query::<&mut AnimationPlayer>()
            .single_mut(&mut world)
            .unwrap();
        player.animation_mut(a).unwrap().seek_to(0.5);

        // Start fading a out, then go back to it before the fade completes.
        transition(&mut world, c, 0, Duration::from_secs(1));
        tick(&mut world, Duration::from_millis(500));
        transition(&mut world, a, 0, Duration::from_secs(1));
        tick(&mut world, Duration::from_millis(250));
        tick(&mut world, Duration::from_secs(1));

        assert_weight(&mut world, a, Some(1.0));
        assert_weight(&mut world, c, None);

        // a kept playing from where it was instead of restarting.
        let player = world.query::<&AnimationPlayer>().single(&world).unwrap();
        assert_eq!(player.animation(a).unwrap().seek_time(), 0.5);
    }

    #[test]
    fn expiring_keeps_blend_nodes_silent_and_stops_clips() {
        let mut graph = BlendGraph::new();
        let blend = graph.add_blend(1.0, graph.root);
        let clip = graph.add_clip(Handle::default(), 1.0, graph.root);
        let mut graphs = Assets::<BlendGraph>::default();
        let graph = graphs.add(graph);

        let mut player = AnimationPlayer::default();
        player.play(blend);
        player.play(clip);
        let expired = |node| AnimationTransition {
            current_weight: 0.0,
            weight_decline: 1.0,
            node,
            flow: 0,
        };
        let transitions = AnimationTransitions {
            transitions: vec![expired(blend), expired(clip)],
            flows: vec![None],
        };

        let mut world = World::new();
        world.insert_resource(graphs);
        let entity = world
            .spawn((player, transitions, BlendGraphHandle(graph)))
            .id();
        world.run_system_once(expire_completed_transitions).unwrap();

        let player = world.get::<AnimationPlayer>(entity).unwrap();
        assert_eq!(
            player.animation(blend).map(ActiveAnimation::weight),
            Some(0.0)
        );
        assert!(player.animation(clip).is_none());
    }
}
