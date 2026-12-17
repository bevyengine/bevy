use bevy_animation::{
    animated_field,
    animation_curves::{BlendableCurve, WeightsCurve},
    gltf_curves::{
        CubicKeyframeCurve, CubicRotationCurve, SteppedKeyframeCurve, WideCubicKeyframeCurve,
        WideLinearKeyframeCurve, WideSteppedKeyframeCurve,
    },
    AnimationClip, AnimationTargetId, VariableCurve,
};
use bevy_curve::{ConstantCurve, Interval, UnevenSampleAutoCurve};
use bevy_ecs::name::Name;
use bevy_math::{Quat, Vec3, Vec4};
use bevy_platform::collections::{HashMap, HashSet};
use bevy_transform::components::Transform;
use gltf::{accessor::Iter, animation::util::ReadOutputs};
use tracing::warn;

use crate::GltfError;

/// Loads the [`bevy_animation::AnimationClip`] from the [`gltf::Animation`].
pub(crate) fn load_animation(
    animation: &gltf::Animation<'_>,
    buffer_data: &[Vec<u8>],
    paths: &HashMap<usize, (usize, Vec<Name>)>,
    animation_roots: &mut HashSet<usize>,
) -> Result<AnimationClip, GltfError> {
    let mut animation_clip = AnimationClip::default();
    for channel in animation.channels() {
        let node = channel.target().node();
        let interpolation = channel.sampler().interpolation();
        let reader = channel.reader(|buffer| Some(&buffer_data[buffer.index()]));
        let keyframe_timestamps: Vec<f32> = if let Some(inputs) = reader.read_inputs() {
            match inputs {
                Iter::Standard(times) => times.collect(),
                Iter::Sparse(_) => {
                    warn!("Sparse accessor not supported for animation sampler input");
                    continue;
                }
            }
        } else {
            warn!("Animations without a sampler input are not supported");
            return Err(GltfError::MissingAnimationSampler(animation.index()));
        };

        if keyframe_timestamps.is_empty() {
            warn!("Tried to load animation with no keyframe timestamps");
            continue;
        }

        let maybe_curve: Option<VariableCurve> = if let Some(outputs) = reader.read_outputs() {
            match outputs {
                ReadOutputs::Translations(tr) => {
                    let translation_property = animated_field!(Transform::translation);
                    let translations: Vec<Vec3> = tr.map(Vec3::from).collect();
                    if keyframe_timestamps.len() == 1 {
                        Some(VariableCurve::new(BlendableCurve::new(
                            translation_property,
                            ConstantCurve::new(Interval::EVERYWHERE, translations[0]),
                        )))
                    } else {
                        match interpolation {
                            gltf::animation::Interpolation::Linear => UnevenSampleAutoCurve::new(
                                keyframe_timestamps.into_iter().zip(translations),
                            )
                            .ok()
                            .map(|curve| {
                                VariableCurve::new(BlendableCurve::new(translation_property, curve))
                            }),
                            gltf::animation::Interpolation::Step => SteppedKeyframeCurve::new(
                                keyframe_timestamps.into_iter().zip(translations),
                            )
                            .ok()
                            .map(|curve| {
                                VariableCurve::new(BlendableCurve::new(translation_property, curve))
                            }),
                            gltf::animation::Interpolation::CubicSpline => {
                                CubicKeyframeCurve::new(keyframe_timestamps, translations)
                                    .ok()
                                    .map(|curve| {
                                        VariableCurve::new(BlendableCurve::new(
                                            translation_property,
                                            curve,
                                        ))
                                    })
                            }
                        }
                    }
                }
                ReadOutputs::Rotations(rots) => {
                    let rotation_property = animated_field!(Transform::rotation);
                    let rotations: Vec<Quat> = rots.into_f32().map(Quat::from_array).collect();
                    if keyframe_timestamps.len() == 1 {
                        Some(VariableCurve::new(BlendableCurve::new(
                            rotation_property,
                            ConstantCurve::new(Interval::EVERYWHERE, rotations[0]),
                        )))
                    } else {
                        match interpolation {
                            gltf::animation::Interpolation::Linear => UnevenSampleAutoCurve::new(
                                keyframe_timestamps.into_iter().zip(rotations),
                            )
                            .ok()
                            .map(|curve| {
                                VariableCurve::new(BlendableCurve::new(rotation_property, curve))
                            }),
                            gltf::animation::Interpolation::Step => SteppedKeyframeCurve::new(
                                keyframe_timestamps.into_iter().zip(rotations),
                            )
                            .ok()
                            .map(|curve| {
                                VariableCurve::new(BlendableCurve::new(rotation_property, curve))
                            }),
                            gltf::animation::Interpolation::CubicSpline => CubicRotationCurve::new(
                                keyframe_timestamps,
                                rotations.into_iter().map(Vec4::from),
                            )
                            .ok()
                            .map(|curve| {
                                VariableCurve::new(BlendableCurve::new(rotation_property, curve))
                            }),
                        }
                    }
                }
                ReadOutputs::Scales(scale) => {
                    let scale_property = animated_field!(Transform::scale);
                    let scales: Vec<Vec3> = scale.map(Vec3::from).collect();
                    if keyframe_timestamps.len() == 1 {
                        Some(VariableCurve::new(BlendableCurve::new(
                            scale_property,
                            ConstantCurve::new(Interval::EVERYWHERE, scales[0]),
                        )))
                    } else {
                        match interpolation {
                            gltf::animation::Interpolation::Linear => UnevenSampleAutoCurve::new(
                                keyframe_timestamps.into_iter().zip(scales),
                            )
                            .ok()
                            .map(|curve| {
                                VariableCurve::new(BlendableCurve::new(scale_property, curve))
                            }),
                            gltf::animation::Interpolation::Step => SteppedKeyframeCurve::new(
                                keyframe_timestamps.into_iter().zip(scales),
                            )
                            .ok()
                            .map(|curve| {
                                VariableCurve::new(BlendableCurve::new(scale_property, curve))
                            }),
                            gltf::animation::Interpolation::CubicSpline => {
                                CubicKeyframeCurve::new(keyframe_timestamps, scales)
                                    .ok()
                                    .map(|curve| {
                                        VariableCurve::new(BlendableCurve::new(
                                            scale_property,
                                            curve,
                                        ))
                                    })
                            }
                        }
                    }
                }
                ReadOutputs::MorphTargetWeights(weights) => {
                    let weights: Vec<f32> = weights.into_f32().collect();
                    if keyframe_timestamps.len() == 1 {
                        #[expect(
                            clippy::unnecessary_map_on_constructor,
                            reason = "While the mapping is unnecessary, it is much more readable at this level of indentation. Additionally, mapping makes it more consistent with the other branches."
                        )]
                        Some(ConstantCurve::new(Interval::EVERYWHERE, weights))
                            .map(WeightsCurve)
                            .map(VariableCurve::new)
                    } else {
                        match interpolation {
                            gltf::animation::Interpolation::Linear => {
                                WideLinearKeyframeCurve::new(keyframe_timestamps, weights)
                                    .ok()
                                    .map(WeightsCurve)
                                    .map(VariableCurve::new)
                            }
                            gltf::animation::Interpolation::Step => {
                                WideSteppedKeyframeCurve::new(keyframe_timestamps, weights)
                                    .ok()
                                    .map(WeightsCurve)
                                    .map(VariableCurve::new)
                            }
                            gltf::animation::Interpolation::CubicSpline => {
                                WideCubicKeyframeCurve::new(keyframe_timestamps, weights)
                                    .ok()
                                    .map(WeightsCurve)
                                    .map(VariableCurve::new)
                            }
                        }
                    }
                }
            }
        } else {
            warn!("Animations without a sampler output are not supported");
            return Err(GltfError::MissingAnimationSampler(animation.index()));
        };

        let Some(curve) = maybe_curve else {
            warn!(
                "Invalid keyframe data for node {}; curve could not be constructed",
                node.index()
            );
            continue;
        };

        if let Some((root_index, path)) = paths.get(&node.index()) {
            animation_roots.insert(*root_index);
            animation_clip
                .add_variable_curve_to_target(AnimationTargetId::from_names(path.iter()), curve);
        } else {
            warn!(
                "Animation ignored for node {}: part of its hierarchy is missing a name",
                node.index()
            );
        }
    }
    Ok(animation_clip)
}
