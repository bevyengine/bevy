---
title: "Change detection for animated properties and `MorphWeights`"
pull_requests: [27246]
---

`BlendableCurve` and `WeightsCurve` no longer mark a component as changed when the blended values equal the values on the animation target.
This avoids unnecessary work such as transform propagation when an animation is paused or a curve is constant.
Seeking a paused animation to a different value still marks the component as changed.

If your system needs the current pose every frame, remove the `Changed<Transform>` or `Changed<MorphWeights>` filter from its query.
For example, use `Query<&Transform, With<AnimatedBy>>` in `PostUpdate` to read the targets' transforms after `AnimationApply`.

If you implement `BlendableProperty` (formerly `AnimatableProperty`), the associated `Property` type must now implement `PartialEq`.
Change the return type of `get_mut` to `Result<Mut<'a, Self::Property>, AnimationEvaluationError>`.
Use `Mut::map_unchanged` or `Mut::filter_map_unchanged` to access the field without marking the component as changed before the comparison.
