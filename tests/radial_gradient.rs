//! Compatibility and rendering tests for radial gradient focal offsets.
#![cfg(feature = "bevy_ui")]
use bevy::{prelude::*, reflect::structs::DynamicStruct};

#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
#[path = "radial_gradient/render.rs"]
mod render;

#[test]
fn old_reflected_gradient() {
    let gradient = RadialGradient {
        position: UiPosition::LEFT,
        stops: vec![Color::WHITE.into(), Color::BLACK.into()],
        ..default()
    };
    let mut old = DynamicStruct::default();
    old.insert("position", gradient.position);
    old.insert("color_space", gradient.color_space);
    old.insert("shape", gradient.shape);
    old.insert("stops", gradient.stops.clone());
    assert_eq!(RadialGradient::from_reflect(&old), Some(gradient));
}

#[cfg(feature = "serialize")]
#[test]
fn pre_focal_offset_ron_defaults_to_center() {
    // Serialized with the RadialGradient definition from 0a077b635.
    let old = include_str!("fixtures/radial_gradient_legacy.ron");
    let gradient: RadialGradient = ron::from_str(old).unwrap();
    assert_eq!(
        gradient,
        RadialGradient {
            color_space: InterpolationColorSpace::LinearRgba,
            position: UiPosition::RIGHT,
            shape: RadialGradientShape::Circle(px(60)),
            stops: vec![ColorStop::default()],
            focal_offset: UiPosition::CENTER,
        }
    );
}

#[cfg(feature = "serialize")]
#[test]
fn named_ron_and_round_trip() {
    let mut gradient = RadialGradient {
        position: UiPosition::RIGHT,
        ..default()
    };
    let named = ron::to_string(&gradient).unwrap();
    assert_eq!(ron::from_str::<RadialGradient>(&named).unwrap(), gradient);
    gradient.focal_offset = UiPosition::CENTER.at_percent(25., -10.);
    assert_eq!(
        ron::from_str::<RadialGradient>(&ron::to_string(&gradient).unwrap()).unwrap(),
        gradient
    );
}
