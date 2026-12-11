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
    fn combine<const ADDITIVE: bool>(
        &mut self,
        graph_node: BlendNodeIndex,
    ) -> Result<(), AnimationEvaluationError> {
        let Some(&(_, top_graph_node)) = self.stack_blend_weights_and_graph_nodes.last() else {
            return Ok(());
        };
        if top_graph_node != graph_node {
            return Ok(());
        }

        let (weight_to_blend, _) = self.stack_blend_weights_and_graph_nodes.pop().unwrap();
        let start =
            self.stack_morph_target_weights.len() - self.morph_target_count.unwrap() as usize;
        let src_weights = &self.stack_morph_target_weights[start..];

        match self.blend_register_blend_weight {
            None => {
                self.blend_register_blend_weight = Some(weight_to_blend);
                self.blend_register_morph_target_weights.clear();

                // In the additive case, the values pushed onto the blend register need
                // to be scaled by the weight.
                if ADDITIVE {
                    self.blend_register_morph_target_weights
                        .extend(src_weights.iter().map(|&weight| weight * weight_to_blend));
                } else {
                    self.blend_register_morph_target_weights
                        .extend_from_slice(src_weights);
                }
            }

            Some(ref mut current_weight) => {
                *current_weight += weight_to_blend;
                if ADDITIVE {
                    let len = self
                        .blend_register_morph_target_weights
                        .len()
                        .min(src_weights.len());
                    for (dest, &src) in self.blend_register_morph_target_weights[..len]
                        .iter_mut()
                        .zip(&src_weights[..len])
                    {
                        *dest += src * weight_to_blend;
                    }
                } else if *current_weight != 0.0 {
                    let factor = weight_to_blend / *current_weight;
                    let len = self
                        .blend_register_morph_target_weights
                        .len()
                        .min(src_weights.len());
                    for (dest, src) in self.blend_register_morph_target_weights[..len]
                        .iter_mut()
                        .zip(&src_weights[..len])
                    {
                        *dest = f32::interpolate(dest, src, factor);
                    }
                }
            }
        }

        self.stack_morph_target_weights.truncate(start);

        Ok(())
    }
}

impl AnimationCurveEvaluator for WeightsCurveEvaluator {
    fn blend(&mut self, graph_node: BlendNodeIndex) -> Result<(), AnimationEvaluationError> {
        self.combine::<false>(graph_node)
    }

    fn add(&mut self, graph_node: BlendNodeIndex) -> Result<(), AnimationEvaluationError> {
        self.combine::<true>(graph_node)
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

        let mut morph_weights = entity.get_mut::<MorphWeights>().ok_or_else(|| {
            AnimationEvaluationError::ComponentNotPresent(TypeId::of::<MorphWeights>())
        })?;
        let dest = morph_weights.weights_mut();
        let src = &self.stack_morph_target_weights[index_of_first_morph_target..];
        let len = dest.len().min(src.len());
        dest[..len].copy_from_slice(&src[..len]);

        self.stack_morph_target_weights.clear();
        self.stack_blend_weights_and_graph_nodes.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gltf_curves::WideLinearKeyframeCurve;
    use bevy_ecs::world::World;
    use bevy_mesh::morph::MAX_MORPH_WEIGHTS;

    #[track_caller]
    fn assert_weights_approx_eq(actual: &[f32], expected: &[f32]) {
        assert_eq!(actual.len(), expected.len());
        for (i, (&a, &e)) in actual.iter().zip(expected).enumerate() {
            assert!(
                (a - e).abs() <= 1e-5,
                "morph weight mismatch at index {i}: expected {e}, got {a}"
            );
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
        evaluator.combine::<false>(blend_child).unwrap();
        evaluator.push_blend_register(1.0, blend).unwrap();
        evaluator.combine::<false>(blend).unwrap();
        evaluator.combine::<false>(sibling).unwrap();

        assert_eq!(evaluator.blend_register_morph_target_weights, [3.0, 3.0]);
    }

    #[test]
    fn blend_many_morph_targets() {
        // Use a count that is not a multiple of common SIMD widths (4/8/16)
        // to exercise both vectorized chunks and scalar remainder handling.
        const COUNT: usize = 65;

        let [clip_a, clip_b, clip_c] = [1, 2, 3].map(BlendNodeIndex::new);
        let weights_a: Vec<f32> = (0..COUNT).map(|i| i as f32 * 0.01).collect();
        let weights_b: Vec<f32> = (0..COUNT).map(|i| (COUNT - i) as f32 * 0.02).collect();
        let weights_c: Vec<f32> = (0..COUNT).map(|i| (i % 7) as f32 * 0.1 - 0.3).collect();

        let (w_a, w_b, w_c) = (0.25, 0.5, 0.25);

        let mut stack = Vec::with_capacity(COUNT * 3);
        stack.extend_from_slice(&weights_a);
        stack.extend_from_slice(&weights_b);
        stack.extend_from_slice(&weights_c);

        let mut evaluator = WeightsCurveEvaluator {
            stack_morph_target_weights: stack,
            stack_blend_weights_and_graph_nodes: vec![(w_a, clip_a), (w_b, clip_b), (w_c, clip_c)],
            blend_register_morph_target_weights: vec![],
            blend_register_blend_weight: None,
            morph_target_count: Some(COUNT as u32),
        };

        evaluator.blend(clip_c).unwrap();
        assert_eq!(evaluator.stack_morph_target_weights.len(), COUNT * 2);
        assert_eq!(evaluator.blend_register_morph_target_weights, weights_c);

        evaluator.blend(clip_b).unwrap();
        assert_eq!(evaluator.stack_morph_target_weights.len(), COUNT);

        evaluator.blend(clip_a).unwrap();
        assert!(evaluator.stack_morph_target_weights.is_empty());
        assert!(evaluator.stack_blend_weights_and_graph_nodes.is_empty());
        assert_eq!(evaluator.blend_register_blend_weight, Some(1.0));

        let expected: Vec<f32> = (0..COUNT)
            .map(|i| w_a * weights_a[i] + w_b * weights_b[i] + w_c * weights_c[i])
            .collect();
        assert_weights_approx_eq(&evaluator.blend_register_morph_target_weights, &expected);
    }

    #[test]
    fn add_many_morph_targets() {
        const COUNT: usize = 65;

        let [clip_a, clip_b, clip_c] = [1, 2, 3].map(BlendNodeIndex::new);
        let weights_a: Vec<f32> = (0..COUNT).map(|i| i as f32 * 0.01 + 0.1).collect();
        let weights_b: Vec<f32> = (0..COUNT).map(|i| (i % 5) as f32 * 0.25).collect();
        let weights_c: Vec<f32> = (0..COUNT).map(|i| (COUNT - i) as f32 * 0.03).collect();

        let (w_a, w_b, w_c) = (1.5, -0.5, 0.4);

        let mut stack = Vec::with_capacity(COUNT * 3);
        stack.extend_from_slice(&weights_a);
        stack.extend_from_slice(&weights_b);
        stack.extend_from_slice(&weights_c);

        let mut evaluator = WeightsCurveEvaluator {
            stack_morph_target_weights: stack,
            stack_blend_weights_and_graph_nodes: vec![(w_a, clip_a), (w_b, clip_b), (w_c, clip_c)],
            blend_register_morph_target_weights: vec![],
            blend_register_blend_weight: None,
            morph_target_count: Some(COUNT as u32),
        };

        // First additive clip initializes the empty blend register scaled by its weight.
        evaluator.add(clip_c).unwrap();
        assert_eq!(evaluator.stack_morph_target_weights.len(), COUNT * 2);
        let expected_first: Vec<f32> = weights_c.iter().map(|&w| w * w_c).collect();
        assert_weights_approx_eq(
            &evaluator.blend_register_morph_target_weights,
            &expected_first,
        );

        // Subsequent additive clips accumulate scaled weights (including negative weights).
        evaluator.add(clip_b).unwrap();
        assert_eq!(evaluator.stack_morph_target_weights.len(), COUNT);

        evaluator.add(clip_a).unwrap();
        assert!(evaluator.stack_morph_target_weights.is_empty());
        assert!(evaluator.stack_blend_weights_and_graph_nodes.is_empty());
        assert!((evaluator.blend_register_blend_weight.unwrap() - (w_a + w_b + w_c)).abs() <= 1e-5);

        let expected: Vec<f32> = (0..COUNT)
            .map(|i| weights_c[i] * w_c + weights_b[i] * w_b + weights_a[i] * w_a)
            .collect();
        assert_weights_approx_eq(&evaluator.blend_register_morph_target_weights, &expected);
    }

    #[test]
    fn blend_cancelling_weights_does_not_divide_by_zero() {
        const COUNT: usize = 65;

        let [clip_a, clip_b, clip_c] = [1, 2, 3].map(BlendNodeIndex::new);
        let weights_a = vec![1.0; COUNT];
        let weights_b = vec![5.0; COUNT];
        let weights_c: Vec<f32> = (0..COUNT).map(|i| i as f32 * 0.1).collect();

        let mut stack = Vec::with_capacity(COUNT * 3);
        stack.extend_from_slice(&weights_a);
        stack.extend_from_slice(&weights_b);
        stack.extend_from_slice(&weights_c);

        let mut evaluator = WeightsCurveEvaluator {
            stack_morph_target_weights: stack,
            stack_blend_weights_and_graph_nodes: vec![(2.0, clip_a), (-1.0, clip_b), (1.0, clip_c)],
            blend_register_morph_target_weights: vec![],
            blend_register_blend_weight: None,
            morph_target_count: Some(COUNT as u32),
        };

        evaluator.blend(clip_c).unwrap();
        assert_eq!(evaluator.blend_register_blend_weight, Some(1.0));
        assert_eq!(evaluator.blend_register_morph_target_weights, weights_c);

        // Combining +1.0 and -1.0 yields current_weight == 0.0: must avoid division by zero,
        // preserve existing register values, and still pop from the stack.
        evaluator.blend(clip_b).unwrap();
        assert_eq!(evaluator.blend_register_blend_weight, Some(0.0));
        assert_eq!(evaluator.stack_morph_target_weights.len(), COUNT);
        assert!(evaluator
            .blend_register_morph_target_weights
            .iter()
            .copied()
            .all(f32::is_finite));
        assert_eq!(evaluator.blend_register_morph_target_weights, weights_c);

        // Combining another clip with non-zero weight recovers cleanly with factor = 1.0.
        evaluator.blend(clip_a).unwrap();
        assert_eq!(evaluator.blend_register_blend_weight, Some(2.0));
        assert!(evaluator.stack_morph_target_weights.is_empty());
        assert_weights_approx_eq(&evaluator.blend_register_morph_target_weights, &weights_a);
    }

    #[test]
    fn combine_handles_mismatched_lengths_and_empty_inputs() {
        let [node_a, node_b] = [1, 2].map(BlendNodeIndex::new);

        // Non-matching node or empty stack is a no-op.
        let mut empty_eval = WeightsCurveEvaluator {
            stack_morph_target_weights: vec![],
            stack_blend_weights_and_graph_nodes: vec![],
            blend_register_morph_target_weights: vec![],
            blend_register_blend_weight: None,
            morph_target_count: Some(0),
        };
        empty_eval.blend(node_a).unwrap();
        assert_eq!(empty_eval.blend_register_blend_weight, None);

        // Zero morph targets across both None and Some branches (blend and add).
        empty_eval
            .stack_blend_weights_and_graph_nodes
            .extend([(1.0, node_a), (1.0, node_b)]);
        empty_eval.blend(node_b).unwrap();
        empty_eval.add(node_a).unwrap();
        assert_eq!(empty_eval.blend_register_blend_weight, Some(2.0));
        assert!(empty_eval.blend_register_morph_target_weights.is_empty());
        assert!(empty_eval.stack_morph_target_weights.is_empty());

        // Blend register longer than stack slice: only overlapping prefix is blended;
        // stack is still truncated.
        let mut longer_reg = WeightsCurveEvaluator {
            stack_morph_target_weights: vec![10.0, 20.0],
            stack_blend_weights_and_graph_nodes: vec![(1.0, node_a)],
            blend_register_morph_target_weights: vec![1.0, 2.0, 3.0, 4.0],
            blend_register_blend_weight: Some(1.0),
            morph_target_count: Some(2),
        };
        longer_reg.blend(node_a).unwrap();
        assert!(longer_reg.stack_morph_target_weights.is_empty());
        assert_weights_approx_eq(
            &longer_reg.blend_register_morph_target_weights,
            &[5.5, 11.0, 3.0, 4.0],
        );

        // Stack slice longer than blend register: only overlapping prefix is accumulated;
        // full stack slice is truncated.
        let mut shorter_reg = WeightsCurveEvaluator {
            stack_morph_target_weights: vec![10.0, 20.0, 30.0, 40.0],
            stack_blend_weights_and_graph_nodes: vec![(0.5, node_a)],
            blend_register_morph_target_weights: vec![1.0, 2.0],
            blend_register_blend_weight: Some(1.0),
            morph_target_count: Some(4),
        };
        shorter_reg.add(node_a).unwrap();
        assert!(shorter_reg.stack_morph_target_weights.is_empty());
        assert_weights_approx_eq(
            &shorter_reg.blend_register_morph_target_weights,
            &[6.0, 12.0],
        );
    }

    #[test]
    fn multiple_blend_push_commit_cycles_and_morph_weights_commit() {
        const COUNT: usize = 65;

        let [clip_a, clip_b, root] = [1, 2, 3].map(BlendNodeIndex::new);

        let mut world = World::new();
        let matching_entity = world
            .spawn(MorphWeights::new(vec![0.0; COUNT], None).unwrap())
            .id();
        let shorter_entity = world
            .spawn(MorphWeights::new(vec![0.0; 10], None).unwrap())
            .id();
        let longer_entity = world
            .spawn(MorphWeights::new(vec![99.0; COUNT + 5], None).unwrap())
            .id();
        let missing_entity = world.spawn_empty().id();
        let mut query = world.query::<AnimationEntityMut>();

        let mut evaluator = WeightsCurveEvaluator {
            stack_morph_target_weights: vec![],
            stack_blend_weights_and_graph_nodes: vec![],
            blend_register_morph_target_weights: vec![],
            blend_register_blend_weight: None,
            morph_target_count: Some(COUNT as u32),
        };

        // Cycle 1: Normal blend via `WeightsCurve::apply` -> `blend` -> `push_blend_register`
        // -> `commit` (matching length).
        let weights_a: Vec<f32> = (0..COUNT).map(|i| i as f32 * 0.01).collect();
        let weights_b: Vec<f32> = (0..COUNT).map(|i| 1.0 - i as f32 * 0.01).collect();
        let mut curve_a_values = Vec::with_capacity(COUNT * 2);
        curve_a_values.extend_from_slice(&weights_a);
        curve_a_values.extend_from_slice(&weights_a);
        let mut curve_b_values = Vec::with_capacity(COUNT * 2);
        curve_b_values.extend_from_slice(&weights_b);
        curve_b_values.extend_from_slice(&weights_b);
        let curve_a =
            WeightsCurve(WideLinearKeyframeCurve::new([0.0, 1.0], curve_a_values).unwrap());
        let curve_b =
            WeightsCurve(WideLinearKeyframeCurve::new([0.0, 1.0], curve_b_values).unwrap());

        curve_a.apply(&mut evaluator, 0.5, 0.25, clip_a).unwrap();
        curve_b.apply(&mut evaluator, 0.5, 0.75, clip_b).unwrap();
        evaluator.blend(clip_b).unwrap();
        evaluator.blend(clip_a).unwrap();
        evaluator.push_blend_register(1.0, root).unwrap();
        assert_eq!(evaluator.stack_morph_target_weights.len(), COUNT);
        assert!(evaluator.blend_register_morph_target_weights.is_empty());

        evaluator
            .commit(query.get_mut(&mut world, matching_entity).unwrap())
            .unwrap();
        assert!(evaluator.stack_morph_target_weights.is_empty());
        assert!(evaluator.stack_blend_weights_and_graph_nodes.is_empty());

        let expected_cycle_1: Vec<f32> = (0..COUNT)
            .map(|i| 0.25 * weights_a[i] + 0.75 * weights_b[i])
            .collect();
        assert_weights_approx_eq(
            world
                .get::<MorphWeights>(matching_entity)
                .unwrap()
                .weights(),
            &expected_cycle_1,
        );

        // Cycle 2: Reuse evaluator for additive blend -> commit into shorter MorphWeights.
        curve_a.apply(&mut evaluator, 0.5, 2.0, clip_a).unwrap();
        curve_b.apply(&mut evaluator, 0.5, 0.5, clip_b).unwrap();
        evaluator.add(clip_b).unwrap();
        evaluator.add(clip_a).unwrap();
        evaluator.push_blend_register(1.0, root).unwrap();
        assert_eq!(evaluator.stack_morph_target_weights.len(), COUNT);

        evaluator
            .commit(query.get_mut(&mut world, shorter_entity).unwrap())
            .unwrap();
        assert!(evaluator.stack_morph_target_weights.is_empty());
        assert!(evaluator.stack_blend_weights_and_graph_nodes.is_empty());

        let expected_cycle_2: Vec<f32> = (0..10)
            .map(|i| 2.0 * weights_a[i] + 0.5 * weights_b[i])
            .collect();
        assert_weights_approx_eq(
            world.get::<MorphWeights>(shorter_entity).unwrap().weights(),
            &expected_cycle_2,
        );

        // Cycle 3: Commit with multiple stack frames present copies only the top element
        // into longer MorphWeights without overwriting trailing elements.
        curve_a.apply(&mut evaluator, 0.5, 1.0, clip_a).unwrap();
        curve_b.apply(&mut evaluator, 0.5, 1.0, clip_b).unwrap();
        evaluator
            .commit(query.get_mut(&mut world, longer_entity).unwrap())
            .unwrap();
        assert!(evaluator.stack_morph_target_weights.is_empty());
        assert!(evaluator.stack_blend_weights_and_graph_nodes.is_empty());

        let longer_weights = world.get::<MorphWeights>(longer_entity).unwrap().weights();
        assert_weights_approx_eq(&longer_weights[..COUNT], &weights_b);
        assert_eq!(&longer_weights[COUNT..], [99.0; 5].as_slice());

        // Cycle 4: Committing an empty stack succeeds even if MorphWeights is missing.
        evaluator
            .commit(query.get_mut(&mut world, missing_entity).unwrap())
            .unwrap();

        // Cycle 5: Committing a non-empty stack to an entity without `MorphWeights`
        // returns `ComponentNotPresent`.
        curve_a.apply(&mut evaluator, 0.5, 1.0, clip_a).unwrap();
        let err = evaluator
            .commit(query.get_mut(&mut world, missing_entity).unwrap())
            .unwrap_err();
        assert!(matches!(
            err,
            AnimationEvaluationError::ComponentNotPresent(id) if id == TypeId::of::<MorphWeights>()
        ));
    }

    #[test]
    fn nan_weight_propagates_through_combine() {
        const COUNT: usize = 9;
        let [clip_a, clip_b] = [1, 2].map(BlendNodeIndex::new);

        // Non-additive blend with NaN weight: `NaN != 0.0` is true, so interpolation
        // must not be skipped and NaN must propagate through all targets.
        let mut blend_eval = WeightsCurveEvaluator {
            stack_morph_target_weights: vec![1.0; COUNT * 2],
            stack_blend_weights_and_graph_nodes: vec![(f32::NAN, clip_a), (1.0, clip_b)],
            blend_register_morph_target_weights: vec![],
            blend_register_blend_weight: None,
            morph_target_count: Some(COUNT as u32),
        };
        blend_eval.blend(clip_b).unwrap();
        blend_eval.blend(clip_a).unwrap();
        assert!(blend_eval.stack_morph_target_weights.is_empty());
        assert!(blend_eval.blend_register_blend_weight.unwrap().is_nan());
        assert_eq!(blend_eval.blend_register_morph_target_weights.len(), COUNT);
        assert!(blend_eval
            .blend_register_morph_target_weights
            .iter()
            .copied()
            .all(f32::is_nan));

        // Additive combine with NaN weight propagates through both empty and non-empty registers.
        let mut add_eval = WeightsCurveEvaluator {
            stack_morph_target_weights: vec![1.0; COUNT * 2],
            stack_blend_weights_and_graph_nodes: vec![(f32::NAN, clip_a), (1.0, clip_b)],
            blend_register_morph_target_weights: vec![],
            blend_register_blend_weight: None,
            morph_target_count: Some(COUNT as u32),
        };
        add_eval.add(clip_b).unwrap();
        add_eval.add(clip_a).unwrap();
        assert!(add_eval.stack_morph_target_weights.is_empty());
        assert!(add_eval.blend_register_blend_weight.unwrap().is_nan());
        assert!(add_eval
            .blend_register_morph_target_weights
            .iter()
            .copied()
            .all(f32::is_nan));

        let mut add_first_nan = WeightsCurveEvaluator {
            stack_morph_target_weights: vec![1.0; COUNT],
            stack_blend_weights_and_graph_nodes: vec![(f32::NAN, clip_a)],
            blend_register_morph_target_weights: vec![],
            blend_register_blend_weight: None,
            morph_target_count: Some(COUNT as u32),
        };
        add_first_nan.add(clip_a).unwrap();
        assert!(add_first_nan.stack_morph_target_weights.is_empty());
        assert!(add_first_nan.blend_register_blend_weight.unwrap().is_nan());
        assert!(add_first_nan
            .blend_register_morph_target_weights
            .iter()
            .copied()
            .all(f32::is_nan));
    }

    #[test]
    fn combine_and_commit_edge_target_counts() {
        let [clip_a, clip_b, root] = [1, 2, 3].map(BlendNodeIndex::new);

        for count in [1, 3, 4, MAX_MORPH_WEIGHTS] {
            let mut world = World::new();
            let entity = world
                .spawn(MorphWeights::new(vec![0.0; count], None).unwrap())
                .id();
            let mut query = world.query::<AnimationEntityMut>();

            let weights_a: Vec<f32> = (0..count).map(|i| i as f32 * 0.005 + 0.1).collect();
            let weights_b: Vec<f32> = (0..count).map(|i| (count - i) as f32 * 0.004).collect();

            // Non-additive blend + commit.
            let mut stack = Vec::with_capacity(count * 2);
            stack.extend_from_slice(&weights_a);
            stack.extend_from_slice(&weights_b);
            let mut evaluator = WeightsCurveEvaluator {
                stack_morph_target_weights: stack,
                stack_blend_weights_and_graph_nodes: vec![(0.3, clip_a), (0.7, clip_b)],
                blend_register_morph_target_weights: vec![],
                blend_register_blend_weight: None,
                morph_target_count: Some(count as u32),
            };

            evaluator.blend(clip_b).unwrap();
            evaluator.blend(clip_a).unwrap();
            evaluator.push_blend_register(1.0, root).unwrap();
            evaluator
                .commit(query.get_mut(&mut world, entity).unwrap())
                .unwrap();

            assert!(evaluator.stack_morph_target_weights.is_empty());
            assert!(evaluator.blend_register_morph_target_weights.is_empty());
            let expected_blend: Vec<f32> = (0..count)
                .map(|i| 0.3 * weights_a[i] + 0.7 * weights_b[i])
                .collect();
            assert_weights_approx_eq(
                world.get::<MorphWeights>(entity).unwrap().weights(),
                &expected_blend,
            );

            // Additive combine + commit reusing the same evaluator.
            evaluator
                .stack_morph_target_weights
                .extend_from_slice(&weights_a);
            evaluator
                .stack_morph_target_weights
                .extend_from_slice(&weights_b);
            evaluator
                .stack_blend_weights_and_graph_nodes
                .extend([(0.5, clip_a), (1.5, clip_b)]);

            evaluator.add(clip_b).unwrap();
            evaluator.add(clip_a).unwrap();
            evaluator.push_blend_register(1.0, root).unwrap();
            evaluator
                .commit(query.get_mut(&mut world, entity).unwrap())
                .unwrap();

            assert!(evaluator.stack_morph_target_weights.is_empty());
            assert!(evaluator.blend_register_morph_target_weights.is_empty());
            let expected_add: Vec<f32> = (0..count)
                .map(|i| 0.5 * weights_a[i] + 1.5 * weights_b[i])
                .collect();
            assert_weights_approx_eq(
                world.get::<MorphWeights>(entity).unwrap().weights(),
                &expected_add,
            );
        }
    }
}
