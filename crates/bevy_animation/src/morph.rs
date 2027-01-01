use crate::{
    animation_curves::{AnimationCurve, AnimationCurveEvaluator, EvaluatorId},
    blendable::Blendable,
    graph::BlendNodeIndex,
    AnimationEntityMut, AnimationEvaluationError,
};
use bevy_curve::{iterable::IterableCurve, Interval};
use bevy_mesh::morph::MorphWeights;
use bevy_reflect::{FromReflect, Reflect, Reflectable};
use core::{
    any::{Any, TypeId},
    fmt::Debug,
};

/// This type allows an [`IterableCurve`] valued in `f32` to be used as an [`AnimationCurve`]
/// that animates [morph weights].
///
/// [morph weights]: MorphWeights
#[derive(Debug, Clone, Reflect, FromReflect)]
#[reflect(from_reflect = false)]
pub struct WeightsCurve<C>(pub C);

#[derive(Reflect)]
struct WeightsCurveEvaluator {
    /// The values of the stack, in which each element is a list of morph target
    /// weights.
    ///
    /// The stack elements are concatenated and tightly packed together.
    ///
    /// The number of elements in this stack will always be a multiple of
    /// [`Self::morph_target_count`].
    stack_morph_target_weights: Vec<f32>,

    /// The blend weights and graph node indices for each element of the stack.
    ///
    /// This should have as many elements as there are stack nodes. In other
    /// words, `Self::stack_morph_target_weights.len() *
    /// Self::morph_target_counts as usize ==
    /// Self::stack_blend_weights_and_graph_nodes`.
    stack_blend_weights_and_graph_nodes: Vec<(f32, BlendNodeIndex)>,

    /// The morph target weights in the blend register, if any.
    ///
    /// This field should be ignored if [`Self::blend_register_blend_weight`] is
    /// `None`. If non-empty, it will always have [`Self::morph_target_count`]
    /// elements in it.
    blend_register_morph_target_weights: Vec<f32>,

    /// The weight in the blend register.
    ///
    /// This will be `None` if the blend register is empty. In that case,
    /// [`Self::blend_register_morph_target_weights`] will be empty.
    blend_register_blend_weight: Option<f32>,

    /// The number of morph targets that are to be animated.
    morph_target_count: Option<u32>,
}

/// Type indicating that the sampled value from an animation curve is coming from a
/// [`WeightsCurve`].
///
/// You shouldn't need to interact with this type unless you're manually evaluating animation
/// curves.
#[derive(Reflect)]
pub struct WeightsCurveSample(pub Vec<f32>);

impl<C> AnimationCurve for WeightsCurve<C>
where
    C: IterableCurve<f32> + Debug + Clone + Reflectable,
{
    fn clone_value(&self) -> Box<dyn AnimationCurve> {
        Box::new(self.clone())
    }

    fn domain(&self) -> Interval {
        self.0.domain()
    }

    fn evaluator_id(&self) -> EvaluatorId<'_> {
        EvaluatorId::Type(TypeId::of::<WeightsCurveEvaluator>())
    }

    fn create_evaluator(&self) -> Box<dyn AnimationCurveEvaluator> {
        Box::new(WeightsCurveEvaluator {
            stack_morph_target_weights: vec![],
            stack_blend_weights_and_graph_nodes: vec![],
            blend_register_morph_target_weights: vec![],
            blend_register_blend_weight: None,
            morph_target_count: None,
        })
    }

    fn apply(
        &self,
        curve_evaluator: &mut dyn AnimationCurveEvaluator,
        t: f32,
        weight: f32,
        graph_node: BlendNodeIndex,
    ) -> Result<(), AnimationEvaluationError> {
        let curve_evaluator = (curve_evaluator as &mut dyn Any)
            .downcast_mut::<WeightsCurveEvaluator>()
            .unwrap();

        let prev_morph_target_weights_len = curve_evaluator.stack_morph_target_weights.len();
        curve_evaluator
            .stack_morph_target_weights
            .extend(self.0.sample_iter_clamped(t));
        curve_evaluator.morph_target_count = Some(
            (curve_evaluator.stack_morph_target_weights.len() - prev_morph_target_weights_len)
                as u32,
        );

        curve_evaluator
            .stack_blend_weights_and_graph_nodes
            .push((weight, graph_node));
        Ok(())
    }

    fn sample_clamped(&self, t: f32) -> Box<dyn Any> {
        Box::new(WeightsCurveSample(
            self.0.sample_iter_clamped(t).collect::<Vec<f32>>(),
        ))
    }
}

impl WeightsCurveEvaluator {
    fn combine(
        &mut self,
        graph_node: BlendNodeIndex,
        additive: bool,
    ) -> Result<(), AnimationEvaluationError> {
        let Some(&(_, top_graph_node)) = self.stack_blend_weights_and_graph_nodes.last() else {
            return Ok(());
        };
        if top_graph_node != graph_node {
            return Ok(());
        }

        let (weight_to_blend, _) = self.stack_blend_weights_and_graph_nodes.pop().unwrap();
        let stack_iter = self.stack_morph_target_weights.drain(
            (self.stack_morph_target_weights.len() - self.morph_target_count.unwrap() as usize)..,
        );

        match self.blend_register_blend_weight {
            None => {
                self.blend_register_blend_weight = Some(weight_to_blend);
                self.blend_register_morph_target_weights.clear();

                // In the additive case, the values pushed onto the blend register need
                // to be scaled by the weight.
                if additive {
                    self.blend_register_morph_target_weights
                        .extend(stack_iter.map(|m| m * weight_to_blend));
                } else {
                    self.blend_register_morph_target_weights.extend(stack_iter);
                }
            }

            Some(ref mut current_weight) => {
                *current_weight += weight_to_blend;
                for (dest, src) in self
                    .blend_register_morph_target_weights
                    .iter_mut()
                    .zip(stack_iter)
                {
                    if additive {
                        *dest += src * weight_to_blend;
                    } else if *current_weight != 0.0 {
                        *dest = f32::interpolate(dest, &src, weight_to_blend / *current_weight);
                    }
                }
            }
        }

        Ok(())
    }
}

impl AnimationCurveEvaluator for WeightsCurveEvaluator {
    fn blend(&mut self, graph_node: BlendNodeIndex) -> Result<(), AnimationEvaluationError> {
        self.combine(graph_node, /*additive=*/ false)
    }

    fn add(&mut self, graph_node: BlendNodeIndex) -> Result<(), AnimationEvaluationError> {
        self.combine(graph_node, /*additive=*/ true)
    }

    fn push_blend_register(
        &mut self,
        weight: f32,
        graph_node: BlendNodeIndex,
    ) -> Result<(), AnimationEvaluationError> {
        match self.blend_register_blend_weight.take() {
            Some(blend_register_weight) if blend_register_weight != 0.0 => {
                self.stack_morph_target_weights
                    .append(&mut self.blend_register_morph_target_weights);
                self.stack_blend_weights_and_graph_nodes
                    .push((weight, graph_node));
            }
            _ => self.blend_register_morph_target_weights.clear(),
        }
        Ok(())
    }

    fn commit(&mut self, mut entity: AnimationEntityMut) -> Result<(), AnimationEvaluationError> {
        if self.stack_morph_target_weights.is_empty() {
            return Ok(());
        }

        // Compute the index of the first morph target in the last element of
        // the stack.
        let index_of_first_morph_target =
            self.stack_morph_target_weights.len() - self.morph_target_count.unwrap() as usize;

        let mut weights = entity.get_mut::<MorphWeights>().ok_or_else(|| {
            AnimationEvaluationError::ComponentNotPresent(TypeId::of::<MorphWeights>())
        })?;
        let values = &self.stack_morph_target_weights[index_of_first_morph_target..];
        let len = weights.weights().len().min(values.len());
        if weights.weights()[..len] != values[..len] {
            weights.weights_mut()[..len].copy_from_slice(&values[..len]);
        }
        self.stack_morph_target_weights.clear();
        self.stack_blend_weights_and_graph_nodes.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_only_marks_changes_to_the_morph_weights_being_animated() {
        use bevy_ecs::prelude::{DetectChanges, World};
        let mut world = World::new();
        let id = world
            .spawn(MorphWeights::new(vec![0., 0.5, 1.], None).unwrap())
            .id();
        let mut query = world.query::<AnimationEntityMut>();
        let mut evaluator = WeightsCurveEvaluator {
            stack_morph_target_weights: vec![],
            stack_blend_weights_and_graph_nodes: vec![],
            blend_register_morph_target_weights: vec![],
            blend_register_blend_weight: None,
            morph_target_count: Some(2),
        };
        for (value, changed) in [(0., false), (0.25, true), (0.25, false)] {
            world.clear_trackers();
            evaluator.stack_morph_target_weights.extend([value, 0.5]);
            evaluator
                .commit(query.get_mut(&mut world, id).unwrap())
                .unwrap();
            let weights = world.entity(id).get_ref::<MorphWeights>().unwrap();
            assert_eq!(weights.is_changed(), changed);
            assert_eq!(weights.weights(), &[value, 0.5, 1.]);
            assert!(evaluator.stack_morph_target_weights.is_empty());
        }
    }

    #[test]
    fn blend_node_with_zero_weight_inputs_is_skipped() {
        let [sibling, blend, blend_child] = [1, 2, 3].map(BlendNodeIndex::new);
        let mut evaluator = WeightsCurveEvaluator {
            stack_morph_target_weights: vec![3.0, 3.0, 2.0, 2.0],
            stack_blend_weights_and_graph_nodes: vec![(1.0, sibling), (0.0, blend_child)],
            blend_register_morph_target_weights: vec![],
            blend_register_blend_weight: None,
            morph_target_count: Some(2),
        };
        evaluator.combine(blend_child, false).unwrap();
        evaluator.push_blend_register(1.0, blend).unwrap();
        evaluator.combine(blend, false).unwrap();
        evaluator.combine(sibling, false).unwrap();

        assert_eq!(evaluator.blend_register_morph_target_weights, [3.0, 3.0]);
    }
}
