use core::f32::consts::TAU;

use bevy_app::{Plugin, PostUpdate};
use bevy_asset::{Asset, Assets};
use bevy_color::{Hsla, Hsva, Hwba};
use bevy_ecs::{
    change_detection::{DetectChanges, DetectChangesMut, Ref},
    component::Component,
    entity::Entity,
    hierarchy::{ChildOf, Children},
    observer::On,
    query::{Has, With},
    reflect::ReflectComponent,
    schedule::IntoScheduleConfigs,
    system::{Commands, Query, Res, ResMut},
    template::FromTemplate,
};
use bevy_math::Vec2;
use bevy_picking::{
    cursor::EntityCursor,
    events::{PointerCancel, PointerDrag, PointerDragEnd, PointerDragStart, PointerPress},
    hover::PointerCaptureMap,
    Pickable,
};
use bevy_reflect::{prelude::ReflectDefault, Reflect, TypePath};
use bevy_render::render_resource::AsBindGroup;
use bevy_scene::prelude::*;
use bevy_shader::ShaderRef;
use bevy_ui::{
    percent, px, AlignSelf, BorderColor, BorderRadius, ComputedNode, ComputedUiRenderTargetInfo,
    Display, InteractionDisabled, Node, Outline, PositionType, UiGlobalTransform, UiRect, UiScale,
    UiTransform, Val2,
};
use bevy_ui_render::{prelude::UiMaterial, ui_material::MaterialNode, UiMaterialPlugin};
use bevy_ui_widgets::ValueChange;

use crate::{palette, theme::ThemeBackgroundColor, tokens, FeathersSystems};

// Constants must be the same as in `color_wheel.wesl`
const RING_WIDTH: f32 = 12.0;
const SPACING: f32 = 4.0;
const MIN_HEIGHT: f32 = 100.0;
const PADDING: f32 = 4.0;
const MIN_DIAMETER: f32 = MIN_HEIGHT - 2.0 * PADDING;

const THUMB_SIZE: f32 = 10.0;

/// A "triangle-in-ring" color wheel widget, which is a 2d picker that allows selecting all three
/// components of a HWB color space. It consists of a hue ring surrounding a triangle where the
/// corners are max whiteness, max blackness, and zero whiteness/blackness.
///
/// This is spawnable by inheriting it as a "scene component".
///
/// The control emits a [`ValueChange<ColorWheelValue>`] containing the `hue`, `whiteness` and
/// `blackness` of the selection.
///
/// The control does not do any color space conversions internally, except when converting for
/// display.
#[derive(
    SceneComponent, FromTemplate, Debug, Reflect, Copy, PartialEq, Eq, Hash, Default, Clone,
)]
#[reflect(Component)]
#[require(ColorWheelDragState)]
pub struct FeathersColorWheel;

/// Component that contains the selected `hue` on the ring, and the `whiteness` and `blackness`
/// selected within the triangle.
///
/// This is also emitted by [`FeathersColorWheel`] via [`ValueChange`] when the selection
/// changes.
#[derive(Component, Debug, Default, Clone, Copy, PartialEq, Reflect)]
#[reflect(Component, Clone, Default)]
pub struct ColorWheelValue {
    /// Hue in degrees, in the range [0, 360).
    pub hue: f32,
    /// Whiteness in the range [0, 1].
    pub whiteness: f32,
    /// Blackness in the range [0, 1].
    pub blackness: f32,
}

impl ColorWheelValue {
    /// Sets [`ColorWheelValue`] from [`Hwba`] color.
    pub fn from_hwba(hwba: Hwba) -> Self {
        ColorWheelValue {
            hue: hwba.hue,
            whiteness: hwba.whiteness,
            blackness: hwba.blackness,
        }
    }

    /// Sets [`ColorWheelValue`] from [`Hsla`] color.
    pub fn from_hsla(hsla: Hsla) -> Self {
        Self::from_hwba(hsla.into())
    }

    /// Sets [`ColorWheelValue`] from [`Hsva`] color.
    pub fn from_hsva(hsva: Hsva) -> Self {
        Self::from_hwba(hsva.into())
    }

    /// Converts [`ColorWheelValue`] into [`Hwba`] color. Alpha is always 1.0.
    pub fn to_hwba(self) -> Hwba {
        Hwba::hwb(self.hue, self.whiteness, self.blackness)
    }

    /// Converts [`ColorWheelValue`] into [`Hsla`] color. Alpha is always 1.0.
    pub fn to_hsla(self) -> Hsla {
        self.to_hwba().into()
    }

    /// Converts [`ColorWheelValue`] into [`Hsva`] color. Alpha is always 1.0.
    pub fn to_hsva(self) -> Hsva {
        self.to_hwba().into()
    }
}

/// Marker identifying the inner element of the color wheel.
#[derive(Component, Default, Clone, Reflect)]
#[reflect(Component, Clone, Default)]
struct ColorWheelInner;

/// Marker identifying the thumb element of the triangle.
#[derive(Component, Default, Clone, Reflect)]
#[reflect(Component, Clone, Default)]
struct ColorWheelTriangleThumb;

/// Marker identifying the thumb element of the surrounding ring.
#[derive(Component, Default, Clone, Reflect)]
#[reflect(Component, Clone, Default)]
struct ColorWheelRingThumb;

/// Component used to manage the state of a color wheel during dragging. A drag that starts in the
/// ring only changes the hue, and a drag that starts in the triangle only changes
/// whiteness/blackness.
#[derive(Component, Default, Reflect)]
#[reflect(Component)]
struct ColorWheelDragState {
    /// The segment the most recent press landed in, or `None`.
    segment: Option<ColorWheelSegment>,
    /// Whether a drag is in progress.
    dragging: bool,
}

/// The part of the widget a press or drag interacts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Reflect)]
enum ColorWheelSegment {
    Ring,
    Triangle,
}

#[derive(AsBindGroup, Asset, TypePath, Default, Debug, Clone)]
struct ColorWheelMaterial {
    #[uniform(0)]
    hue: f32,

    #[uniform(0)]
    scale: f32,

    #[cfg(all(feature = "webgl", target_family = "wasm", not(feature = "webgpu")))]
    #[uniform(0)]
    _webgl2_padding_8b: Vec2,
}

impl UiMaterial for ColorWheelMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://bevy_feathers/assets/shaders/color_wheel.wesl".into()
    }
}

impl FeathersColorWheel {
    fn scene() -> impl Scene {
        bsn! {
            Node {
                display: Display::Flex,
                min_height: px(MIN_HEIGHT),
                aspect_ratio: 1.0f32,
                flex_grow: 0.,
                flex_shrink: 1.,
                align_self: AlignSelf::FlexStart,
                padding: UiRect::all(px(PADDING)),
                border_radius: BorderRadius::all(percent(50)),
            }
            ColorWheelValue
            ThemeBackgroundColor(tokens::COLOR_PLANE_BG)
            EntityCursor::System(bevy_window::SystemCursorIcon::Crosshair)
            Children [
                Node {
                    align_self: AlignSelf::Stretch,
                    flex_grow: 1.0,
                }
                ColorWheelInner
                Children [
                    Node {
                        position_type: PositionType::Absolute,
                        left: percent(0),
                        top: percent(0),
                        width: px(THUMB_SIZE),
                        height: px(THUMB_SIZE),
                        border: px(1),
                        border_radius: BorderRadius::MAX,
                    }
                    ColorWheelTriangleThumb
                    BorderColor::all(palette::WHITE)
                    Outline {
                        width: px(1),
                        offset: px(0),
                        color: palette::BLACK
                    }
                    Pickable::IGNORE
                    --
                    Node {
                        position_type: PositionType::Absolute,
                        left: percent(0),
                        top: percent(0),
                        width: px(THUMB_SIZE),
                        height: px(THUMB_SIZE),
                        border: px(1),
                        border_radius: BorderRadius::MAX,
                    }
                    ColorWheelRingThumb
                    BorderColor::all(palette::WHITE)
                    Outline {
                        width: px(1),
                        offset: px(0),
                        color: palette::BLACK
                    }
                    Pickable::IGNORE
                ]
            ]
        }
    }
}

/// Positions of the triangle's corners for a given hue, relative to the center.
fn triangle_corners(hue_angle: f32, triangle_radius: f32) -> (Vec2, Vec2, Vec2) {
    (
        Vec2::from_angle(hue_angle) * triangle_radius,
        Vec2::from_angle(hue_angle + TAU / 3.0) * triangle_radius,
        Vec2::from_angle(hue_angle - TAU / 3.0) * triangle_radius,
    )
}

fn update_wheel_color(
    q_color_wheel: Query<(Entity, Ref<FeathersColorWheel>, Ref<ColorWheelValue>)>,
    q_children: Query<&Children>,
    q_info: Query<Ref<ComputedUiRenderTargetInfo>>,
    q_material_node: Query<&MaterialNode<ColorWheelMaterial>>,
    q_computed_node: Query<Ref<ComputedNode>>,
    mut q_transform: Query<&mut UiTransform>,
    mut r_materials: ResMut<Assets<ColorWheelMaterial>>,
    mut commands: Commands,
) {
    for (wheel_ent, wheel, wheel_value) in q_color_wheel.iter() {
        // Find the inner entity
        let Ok(children) = q_children.get(wheel_ent) else {
            continue;
        };
        let Some(inner_ent) = children.first() else {
            continue;
        };

        // Scale computed for current frame in UiSystems::Propagate
        let Ok(inner_info) = q_info.get(*inner_ent) else {
            continue;
        };
        let scale = inner_info.scale_factor();

        if let Ok(material_node) = q_material_node.get(*inner_ent) {
            // Node component exists, update it
            if let Some(mut material) = r_materials.get_mut(material_node.id())
                && (material.hue != wheel_value.hue || material.scale != scale)
            {
                material.hue = wheel_value.hue;
                material.scale = scale;
            }
        } else {
            // Insert new node component
            let material = r_materials.add(ColorWheelMaterial {
                hue: wheel_value.hue,
                scale,
                #[cfg(all(feature = "webgl", target_family = "wasm", not(feature = "webgpu")))]
                _webgl2_padding_8b: Default::default(),
            });
            commands.entity(*inner_ent).insert(MaterialNode(material));
        }

        let value_changed = wheel.is_changed() || wheel_value.is_changed();

        // The thumb positions depend on the inner node's layout size, so they also must be
        // refreshed when the node is resized, not just when the value changes.
        let Ok(inner_node) = q_computed_node.get(*inner_ent) else {
            continue;
        };
        if !value_changed && !inner_node.is_changed() {
            continue;
        }

        // Find the triangle thumb.
        let Ok(children_inner) = q_children.get(*inner_ent) else {
            continue;
        };
        let Some(thumb_ent) = children_inner.first() else {
            continue;
        };

        // Get size in logical pixels to account for screen scaling.
        let size = inner_node.size() * inner_node.inverse_scale_factor();

        // Ensure square aspect ratio.
        let min_side = size.min_element();
        if min_side <= 0.0 {
            continue;
        }
        let min_side = min_side.max(MIN_DIAMETER);
        let center = size * 0.5;

        // Position the triangle thumb relative to the corners.
        let hue_angle = wheel_value.hue.to_radians();
        let triangle_radius = min_side * 0.5 - (RING_WIDTH + 2.0 * SPACING);
        let (hue_point, white_point, black_point) = triangle_corners(hue_angle, triangle_radius);
        let offset = hue_point
            + (white_point - hue_point) * wheel_value.whiteness
            + (black_point - hue_point) * wheel_value.blackness;
        position_thumb(&mut q_transform, *thumb_ent, center + offset);

        // Find the ring thumb.
        let Some(ring_thumb_ent) = children_inner.get(1) else {
            continue;
        };

        // Position ring thumb centered in the ring width and at the hue value.
        let ring_offset = Vec2::from_angle(hue_angle) * (min_side - RING_WIDTH) * 0.5;
        position_thumb(&mut q_transform, *ring_thumb_ent, center + ring_offset);
    }
}

/// Centers a thumb on `position`, in logical pixels relative to the inner node's top-left corner.
fn position_thumb(q_transform: &mut Query<&mut UiTransform>, thumb_ent: Entity, position: Vec2) {
    let Ok(mut thumb_transform) = q_transform.get_mut(thumb_ent) else {
        return;
    };
    let mut updated_transform = *thumb_transform;
    updated_transform.translation =
        Val2::px(position.x - THUMB_SIZE * 0.5, position.y - THUMB_SIZE * 0.5);
    thumb_transform.set_if_neq(updated_transform);
}

/// Determine which segment of the widget a pointer position hits, and the value the widget
/// would take at that position.
///
/// When `drag_segment` is `Some`, the value is computed for that segment regardless of where
/// the pointer is.
fn get_segment_value(
    current: &ColorWheelValue,
    node: &ComputedNode,
    node_target: &ComputedUiRenderTargetInfo,
    transform: &UiGlobalTransform,
    pointer_position: Vec2,
    ui_scale: f32,
    drag_segment: Option<ColorWheelSegment>,
) -> Option<(ColorWheelSegment, ColorWheelValue)> {
    let inverse_transform = transform.try_inverse()?;
    let inverse_scale = node.inverse_scale_factor();
    let local = inverse_transform
        .transform_point2(pointer_position * node_target.scale_factor() / ui_scale)
        * inverse_scale;
    let min_side = node.size().min_element() * inverse_scale;
    if min_side <= 0.0 {
        return None;
    }
    let min_side = min_side.max(MIN_DIAMETER);
    let pos = local / min_side;
    let radial = pos.length();

    let triangle_radius = 0.5 - (RING_WIDTH + 2.0 * SPACING) / min_side;

    // Select segment based on distance from center, with SPACING pixels of wiggle room.
    let spacing = SPACING / min_side;
    let segment = if let Some(segment) = drag_segment {
        segment
    } else if radial <= triangle_radius + spacing {
        ColorWheelSegment::Triangle
    } else if radial <= 0.5 + spacing {
        ColorWheelSegment::Ring
    } else {
        return None;
    };

    let value = match segment {
        ColorWheelSegment::Ring => {
            // Keep the current hue when radial is 0.
            if radial > 0.0 {
                ColorWheelValue {
                    hue: pos.to_angle().rem_euclid(TAU).to_degrees(),
                    ..*current
                }
            } else {
                *current
            }
        }
        ColorWheelSegment::Triangle => {
            let hue_angle = current.hue.to_radians();
            let (hue_point, white_point, black_point) =
                triangle_corners(hue_angle, triangle_radius);

            let area = (white_point - hue_point).perp_dot(black_point - hue_point);
            let mut whiteness = (pos - hue_point).perp_dot(black_point - hue_point) / area;
            let mut blackness = (white_point - hue_point).perp_dot(pos - hue_point) / area;

            // Clamp positions outside the triangle
            whiteness = whiteness.clamp(0.0, 1.0);
            blackness = blackness.clamp(0.0, 1.0);
            let wb = whiteness + blackness;
            if wb > 1.0 {
                whiteness /= wb;
                blackness /= wb;
            }
            ColorWheelValue {
                hue: current.hue,
                whiteness,
                blackness,
            }
        }
    };

    Some((segment, value))
}

fn emit_color_wheel_value_change(
    commands: &mut Commands,
    source: Entity,
    value: ColorWheelValue,
    is_final: bool,
) {
    commands.trigger(ValueChange {
        source,
        value,
        is_final,
    });
}

fn on_pointer_press(
    mut press: On<PointerPress>,
    mut q_color_wheels: Query<
        (
            &ColorWheelValue,
            &mut ColorWheelDragState,
            Has<InteractionDisabled>,
        ),
        With<FeathersColorWheel>,
    >,
    q_color_wheel_inner: Query<
        (
            &ComputedNode,
            &ComputedUiRenderTargetInfo,
            &UiGlobalTransform,
            &ChildOf,
        ),
        With<ColorWheelInner>,
    >,
    ui_scale: Res<UiScale>,
    mut commands: Commands,
) {
    if let Ok((node, node_target, transform, parent)) = q_color_wheel_inner.get(press.entity)
        && let Ok((value, mut state, disabled)) = q_color_wheels.get_mut(parent.0)
    {
        press.propagate(false);
        if !disabled {
            let segment_value = get_segment_value(
                value,
                node,
                node_target,
                transform,
                press.pointer.position,
                ui_scale.0,
                None,
            );
            state.segment = segment_value.map(|(segment, _)| segment);
            if let Some((_, new_value)) = segment_value {
                emit_color_wheel_value_change(&mut commands, parent.0, new_value, false);
            }
        }
    }
}

fn on_drag_start(
    mut drag_start: On<PointerDragStart>,
    mut capture_map: ResMut<PointerCaptureMap>,
    mut q_color_wheels: Query<
        (&mut ColorWheelDragState, Has<InteractionDisabled>),
        With<FeathersColorWheel>,
    >,
    q_color_wheel_inner: Query<&ChildOf, With<ColorWheelInner>>,
) {
    if let Ok(parent) = q_color_wheel_inner.get(drag_start.entity)
        && let Ok((mut state, disabled)) = q_color_wheels.get_mut(parent.0)
    {
        drag_start.propagate(false);
        if !disabled {
            state.dragging = true;
            capture_map.capture(
                drag_start.pointer.id,
                drag_start.entity,
                drag_start.hit.clone(),
            );
        }
    }
}

fn on_drag(
    mut drag: On<PointerDrag>,
    q_color_wheels: Query<
        (
            &ColorWheelValue,
            &ColorWheelDragState,
            Has<InteractionDisabled>,
        ),
        With<FeathersColorWheel>,
    >,
    q_color_wheel_inner: Query<
        (
            &ComputedNode,
            &ComputedUiRenderTargetInfo,
            &UiGlobalTransform,
            &ChildOf,
        ),
        With<ColorWheelInner>,
    >,
    ui_scale: Res<UiScale>,
    mut commands: Commands,
) {
    if let Ok((node, node_target, transform, parent)) = q_color_wheel_inner.get(drag.entity)
        && let Ok((value, state, disabled)) = q_color_wheels.get(parent.0)
    {
        drag.propagate(false);
        if state.dragging
            && state.segment.is_some()
            && !disabled
            && let Some((_, new_value)) = get_segment_value(
                value,
                node,
                node_target,
                transform,
                drag.pointer.position,
                ui_scale.0,
                state.segment,
            )
        {
            emit_color_wheel_value_change(&mut commands, parent.0, new_value, false);
        }
    }
}

fn on_drag_end(
    mut drag_end: On<PointerDragEnd>,
    mut capture_map: ResMut<PointerCaptureMap>,
    mut q_color_wheels: Query<
        (
            &ColorWheelValue,
            &mut ColorWheelDragState,
            Has<InteractionDisabled>,
        ),
        With<FeathersColorWheel>,
    >,
    q_color_wheel_inner: Query<
        (
            &ComputedNode,
            &ComputedUiRenderTargetInfo,
            &UiGlobalTransform,
            &ChildOf,
        ),
        With<ColorWheelInner>,
    >,
    ui_scale: Res<UiScale>,
    mut commands: Commands,
) {
    if let Ok((node, node_target, transform, parent)) = q_color_wheel_inner.get(drag_end.entity)
        && let Ok((value, mut state, disabled)) = q_color_wheels.get_mut(parent.0)
    {
        drag_end.propagate(false);
        if state.dragging
            && state.segment.is_some()
            && !disabled
            && let Some((_, new_value)) = get_segment_value(
                value,
                node,
                node_target,
                transform,
                drag_end.pointer.position,
                ui_scale.0,
                state.segment,
            )
        {
            emit_color_wheel_value_change(&mut commands, parent.0, new_value, true);
        }
        state.segment = None;
        state.dragging = false;
        capture_map.release(drag_end.pointer.id);
    }
}

fn on_drag_cancel(
    drag_cancel: On<PointerCancel>,
    mut q_color_wheels: Query<&mut ColorWheelDragState, With<FeathersColorWheel>>,
    q_color_wheel_inner: Query<&ChildOf, With<ColorWheelInner>>,
) {
    if let Ok(parent) = q_color_wheel_inner.get(drag_cancel.entity)
        && let Ok(mut state) = q_color_wheels.get_mut(parent.0)
    {
        state.segment = None;
        state.dragging = false;
    }
}

/// Plugin which registers the observers for updating the wheel color.
pub struct ColorWheelPlugin;

impl Plugin for ColorWheelPlugin {
    fn build(&self, app: &mut bevy_app::App) {
        app.register_type::<ValueChange<ColorWheelValue>>();
        app.add_plugins(UiMaterialPlugin::<ColorWheelMaterial>::default());
        // Ensure thumbs stay inside ring/triangle on next frame when scale and/or layout change
        app.add_systems(PostUpdate, update_wheel_color.in_set(FeathersSystems));
        app.add_observer(on_pointer_press)
            .add_observer(on_drag_start)
            .add_observer(on_drag)
            .add_observer(on_drag_end)
            .add_observer(on_drag_cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_math::Affine2;

    #[test]
    fn color_wheel_preserves_hue_at_zero_saturation_max_lightness() {
        let white = ColorWheelValue::from_hsla(Hsla::hsl(120.0, 0.0, 1.0));
        assert_eq!(white.hue, 120.0);
        assert_eq!(white.whiteness, 1.0);
        assert_eq!(white.blackness, 0.0);

        let node = ComputedNode {
            size: Vec2::splat(256.0),
            inverse_scale_factor: 1.0,
            ..Default::default()
        };
        let target = ComputedUiRenderTargetInfo::default();
        let transform = UiGlobalTransform::from(Affine2::from_translation(Vec2::splat(128.0)));

        // Dragging on the ring at +Y (90°) updates hue while keeping whiteness/blackness.
        let (segment, ring_val) = get_segment_value(
            &white,
            &node,
            &target,
            &transform,
            Vec2::new(128.0, 128.0 + 122.0),
            1.0,
            None,
        )
        .expect("ring hit");
        assert_eq!(segment, ColorWheelSegment::Ring);
        assert!((ring_val.hue - 90.0).abs() < 1e-4);
        assert_eq!(ring_val.whiteness, 1.0);
        assert_eq!(ring_val.blackness, 0.0);

        // Dragging inside the triangle preserves hue while changing whiteness/blackness.
        let (segment, tri_val) = get_segment_value(
            &ring_val,
            &node,
            &target,
            &transform,
            Vec2::new(128.0, 128.0),
            1.0,
            None,
        )
        .expect("triangle hit");
        assert_eq!(segment, ColorWheelSegment::Triangle);
        assert!((tri_val.hue - 90.0).abs() < 1e-4);
        assert!((tri_val.whiteness - 1.0 / 3.0).abs() < 1e-4);
        assert!((tri_val.blackness - 1.0 / 3.0).abs() < 1e-4);
    }
}
