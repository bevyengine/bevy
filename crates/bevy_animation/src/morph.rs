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

    fn make_evaluator(
        count: usize,
        entries: &[(f32, BlendNodeIndex, &[f32])],
    ) -> WeightsCurveEvaluator {
        let mut stack = Vec::with_capacity(count * entries.len());
        let mut meta = Vec::with_capacity(entries.len());
        for &(weight, node, values) in entries {
            stack.extend_from_slice(values);
            meta.push((weight, node));
        }
        WeightsCurveEvaluator {
            stack_morph_target_weights: stack,
            stack_blend_weights_and_graph_nodes: meta,
            blend_register_morph_target_weights: vec![],
            blend_register_blend_weight: None,
            morph_target_count: Some(count as u32),
        }
    }

    #[test]
    fn blend_node_with_zero_weight_inputs_is_skipped() {
        let [sibling, blend, blend_child] = [1, 2, 3].map(BlendNodeIndex::new);
        let mut evaluator = make_evaluator(
            2,
            &[(1.0, sibling, &[3.0, 3.0]), (0.0, blend_child, &[2.0, 2.0])],
        );
        evaluator.combine::<false>(blend_child).unwrap();
        evaluator.push_blend_register(1.0, blend).unwrap();
        evaluator.combine::<false>(blend).unwrap();
        evaluator.combine::<false>(sibling).unwrap();

        assert_eq!(evaluator.blend_register_morph_target_weights, [3.0, 3.0]);
    }

    #[test]
    fn blend_and_add_handle_simd_remainders_and_cancelling_weights() {
        let [a, b, c] = [1, 2, 3].map(BlendNodeIndex::new);

        // Cover scalar, SIMD-aligned, and non-multiple remainder lengths.
        for count in [1, 3, 4, 65] {
            let wa: Vec<f32> = (0..count).map(|i| i as f32 * 0.01 + 0.1).collect();
            let wb: Vec<f32> = (0..count).map(|i| (count - i) as f32 * 0.02).collect();
            let wc: Vec<f32> = (0..count).map(|i| (i % 7) as f32 * 0.1 - 0.3).collect();

            let mut blend_eval =
                make_evaluator(count, &[(0.25, a, &wa), (0.5, b, &wb), (0.25, c, &wc)]);
            blend_eval.blend(c).unwrap();
            blend_eval.blend(b).unwrap();
            blend_eval.blend(a).unwrap();
            assert!(blend_eval.stack_morph_target_weights.is_empty());
            let expected_blend: Vec<f32> = (0..count)
                .map(|i| 0.25 * wa[i] + 0.5 * wb[i] + 0.25 * wc[i])
                .collect();
            assert_weights_approx_eq(
                &blend_eval.blend_register_morph_target_weights,
                &expected_blend,
            );

            let mut add_eval =
                make_evaluator(count, &[(1.5, a, &wa), (-0.5, b, &wb), (0.4, c, &wc)]);
            add_eval.add(c).unwrap();
            add_eval.add(b).unwrap();
            add_eval.add(a).unwrap();
            assert!(add_eval.stack_morph_target_weights.is_empty());
            let expected_add: Vec<f32> = (0..count)
                .map(|i| 1.5 * wa[i] - 0.5 * wb[i] + 0.4 * wc[i])
                .collect();
            assert_weights_approx_eq(&add_eval.blend_register_morph_target_weights, &expected_add);
        }

        // Cancelling weights (+1.0, -1.0) must avoid division by zero and stay finite.
        let wa = vec![1.0; 65];
        let wb = vec![5.0; 65];
        let wc: Vec<f32> = (0..65).map(|i| i as f32 * 0.1).collect();
        let mut eval = make_evaluator(65, &[(2.0, a, &wa), (-1.0, b, &wb), (1.0, c, &wc)]);
        eval.blend(c).unwrap();
        eval.blend(b).unwrap();
        assert_eq!(eval.blend_register_blend_weight, Some(0.0));
        assert_eq!(eval.blend_register_morph_target_weights, wc);
        eval.blend(a).unwrap();
        assert_weights_approx_eq(&eval.blend_register_morph_target_weights, &wa);
    }

    #[test]
    fn combine_handles_mismatched_lengths() {
        let node = BlendNodeIndex::new(1);

        let mut longer_reg = make_evaluator(2, &[(1.0, node, &[10.0, 20.0])]);
        longer_reg.blend_register_morph_target_weights = vec![1.0, 2.0, 3.0, 4.0];
        longer_reg.blend_register_blend_weight = Some(1.0);
        longer_reg.blend(node).unwrap();
        assert!(longer_reg.stack_morph_target_weights.is_empty());
        assert_weights_approx_eq(
            &longer_reg.blend_register_morph_target_weights,
            &[5.5, 11.0, 3.0, 4.0],
        );

        let mut shorter_reg = make_evaluator(4, &[(0.5, node, &[10.0, 20.0, 30.0, 40.0])]);
        shorter_reg.blend_register_morph_target_weights = vec![1.0, 2.0];
        shorter_reg.blend_register_blend_weight = Some(1.0);
        shorter_reg.add(node).unwrap();
        assert!(shorter_reg.stack_morph_target_weights.is_empty());
        assert_weights_approx_eq(
            &shorter_reg.blend_register_morph_target_weights,
            &[6.0, 12.0],
        );
    }

    #[test]
    fn commit_copies_blended_weights_and_clamps_to_target_length() {
        const COUNT: usize = 65;
        let [clip_a, clip_b, root] = [1, 2, 3].map(BlendNodeIndex::new);

        let weights_a: Vec<f32> = (0..COUNT).map(|i| i as f32 * 0.01).collect();
        let weights_b: Vec<f32> = (0..COUNT).map(|i| 1.0 - i as f32 * 0.01).collect();
        let curve_a = WeightsCurve(
            WideLinearKeyframeCurve::new(
                [0.0, 1.0],
                [weights_a.clone(), weights_a.clone()].concat(),
            )
            .unwrap(),
        );
        let curve_b = WeightsCurve(
            WideLinearKeyframeCurve::new(
                [0.0, 1.0],
                [weights_b.clone(), weights_b.clone()].concat(),
            )
            .unwrap(),
        );

        let mut world = World::new();
        let matching = world
            .spawn(MorphWeights::new(vec![0.0; COUNT], None).unwrap())
            .id();
        let shorter = world
            .spawn(MorphWeights::new(vec![0.0; 10], None).unwrap())
            .id();
        let longer = world
            .spawn(MorphWeights::new(vec![99.0; COUNT + 5], None).unwrap())
            .id();
        let mut query = world.query::<AnimationEntityMut>();

        let mut evaluator = make_evaluator(COUNT, &[]);

        for (entity, expected_len) in [(matching, COUNT), (shorter, 10), (longer, COUNT)] {
            curve_a.apply(&mut evaluator, 0.5, 0.25, clip_a).unwrap();
            curve_b.apply(&mut evaluator, 0.5, 0.75, clip_b).unwrap();
            evaluator.blend(clip_b).unwrap();
            evaluator.blend(clip_a).unwrap();
            evaluator.push_blend_register(1.0, root).unwrap();
            evaluator
                .commit(query.get_mut(&mut world, entity).unwrap())
                .unwrap();

            let expected: Vec<f32> = (0..expected_len)
                .map(|i| 0.25 * weights_a[i] + 0.75 * weights_b[i])
                .collect();
            let actual = world.get::<MorphWeights>(entity).unwrap().weights();
            assert_weights_approx_eq(&actual[..expected_len], &expected);
        }
        assert_eq!(
            &world.get::<MorphWeights>(longer).unwrap().weights()[COUNT..],
            &[99.0; 5]
        );
    }
}
