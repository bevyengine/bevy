//! Framework for positioning of popups, tooltips, and other popover UI elements.

use bevy_app::{App, Plugin, PostUpdate};
use bevy_ecs::{
    change_detection::DetectChangesMut,
    component::Component,
    entity::Entity,
    hierarchy::{ChildOf, Children},
    query::Without,
    reflect::ReflectComponent,
    schedule::IntoScheduleConfigs,
    system::{ParamSet, Query},
    template::FromTemplate,
};
use bevy_math::{Affine2, Mat2, Rect, Rot2, Vec2};
use bevy_picking::Pickable;
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_ui::{
    ComputedNode, ComputedUiRenderTargetInfo, ComputedUiTargetCamera, FixedNode, Node,
    PositionType, UiGlobalTransform, UiSystems, UiTransform, Val2, ValContext,
};

use crate::update_scrollbar_thumb;

/// Which side of the parent element the popover element should be placed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Reflect)]
pub enum PopoverSide {
    /// The popover element should be placed above the parent.
    Top,
    /// The popover element should be placed below the parent.
    #[default]
    Bottom,
    /// The popover element should be placed to the left of the parent.
    Left,
    /// The popover element should be placed to the right of the parent.
    Right,
}

impl PopoverSide {
    /// Returns the side that is the mirror image of this side.
    pub fn mirror(&self) -> Self {
        match self {
            PopoverSide::Top => PopoverSide::Bottom,
            PopoverSide::Bottom => PopoverSide::Top,
            PopoverSide::Left => PopoverSide::Right,
            PopoverSide::Right => PopoverSide::Left,
        }
    }
}

/// How the popover element should be aligned to the parent element. The alignment will be along an
/// axis that is perpendicular to the direction of the popover side. So for example, if the popup is
/// positioned below the parent, then the [`PopoverAlign`] variant controls the horizontal alignment
/// of the popup.
#[derive(Debug, Default, Clone, Copy, PartialEq, Reflect)]
pub enum PopoverAlign {
    /// The starting edge of the popover element should be aligned to the starting edge of the
    /// parent.
    #[default]
    Start,
    /// The center of the popover element should be aligned to the center of the parent.
    Center,
    /// The ending edge of the popover element should be aligned to the ending edge of the parent.
    End,
}

/// Indicates a possible position of a popover element relative to it's parent. You can
/// specify multiple possible positions; the positioning code will check to see if there is
/// sufficient space to display the popup without being clipped by the window edge. If any position
/// has sufficient room, it will pick the first one; if there are none, then it will pick the least
/// bad one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Reflect)]
pub struct PopoverPlacement {
    /// The side of the parent entity where the popover element should be placed.
    pub side: PopoverSide,

    /// How the popover element should be aligned to the parent entity.
    pub align: PopoverAlign,

    /// The size of the gap between the parent and the popover element, in logical pixels. This will
    /// offset the popover along the direction of `side`.
    pub gap: f32,
}

/// Component which is inserted into a popover element to make it dynamically position relative to
/// an parent element.
#[derive(Component, PartialEq, Default, Reflect)]
#[reflect(Component)]
#[require(FixedNode)]
pub struct Popover {
    /// List of potential positions for the popover element relative to the parent.
    pub positions: Vec<PopoverPlacement>,

    /// Indicates how close to the window edge the popup is allowed to go.
    pub window_margin: f32,
}

impl Clone for Popover {
    fn clone(&self) -> Self {
        Self {
            positions: self.positions.clone(),
            window_margin: self.window_margin,
        }
    }
}

/// The anchor of a [`Popover`]: its parent, another UI node or a point. Without this component the
/// anchor is the parent. With an entity or a point the popover may have any parent, as long as that
/// parent is not rotated.
///
/// A popover is left where it is while its anchor entity is missing or targets another camera.
/// Clipping and scrolling of the anchor are not taken into account.
#[derive(Component, FromTemplate, Clone, Copy, Debug, Default, PartialEq, Reflect)]
#[reflect(Component, Default, Clone, Debug, PartialEq)]
pub enum PopoverAnchor {
    /// Position against the parent UI node.
    #[default]
    Parent,
    /// Position against another UI node.
    Entity(#[entities] Entity),
    /// Position against a point in UI space: logical pixels after [`UiScale`](bevy_ui::UiScale)
    /// from the top left of the target camera's viewport.
    Point(Vec2),
}

/// Marks a direct child of a [`Popover`] as its arrow. The arrow is placed outside the edge facing
/// the anchor, with the bottom of its node on that edge, and rotated to point at the anchor.
/// Draw the arrow pointing up, filling its node.
///
/// While the arrow cannot point at the anchor without entering the corner margin, it and its
/// descendants are hidden by collapsing their transforms to a point.
/// Its node is positioned absolutely and ignores picking. On a rotated or scaled popover the arrow
/// stays on the edge, but it is aimed from the untransformed popover and may miss the anchor.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Reflect)]
#[reflect(Component, Default, Clone, Debug, PartialEq)]
#[require(PopoverArrowPosition, Pickable = Pickable::IGNORE)]
pub struct PopoverArrow {
    /// Smallest allowed distance between a side of the arrow and a corner of the popover, in
    /// logical pixels. This keeps the arrow clear of rounded corners.
    pub corner_margin: f32,
}

/// Where a [`PopoverArrow`] was placed, written in the same pass that positions the popover.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Reflect)]
#[reflect(Component, Default, Clone, Debug, PartialEq)]
pub struct PopoverArrowPosition {
    /// The edge of the popover the arrow sits on, which is the edge facing the anchor.
    pub edge: PopoverSide,
    /// Distance along that edge from its left or top end to the arrow's center, in logical pixels.
    pub offset: f32,
    /// Whether the arrow points at the anchor. The arrow is hidden when it does not.
    pub points_at_anchor: bool,
}

const ARROW_TOLERANCE: f32 = 0.5;

impl PopoverArrowPosition {
    fn compute(
        popover: Rect,
        anchor: Rect,
        side: PopoverSide,
        corner_margin: f32,
        arrow_width: f32,
    ) -> Self {
        let edge = side.mirror();
        let (start, length, anchor_min, anchor_max) = match edge {
            PopoverSide::Top | PopoverSide::Bottom => {
                (popover.min.x, popover.width(), anchor.min.x, anchor.max.x)
            }
            PopoverSide::Left | PopoverSide::Right => {
                (popover.min.y, popover.height(), anchor.min.y, anchor.max.y)
            }
        };
        let target = (anchor_min + anchor_max) * 0.5 - start;
        let min_offset = corner_margin + arrow_width * 0.5;
        let offset = if length <= 2.0 * min_offset {
            length * 0.5
        } else {
            target.clamp(min_offset, length - min_offset)
        };
        let tip = start + offset;
        let points_at_anchor =
            tip >= anchor_min - ARROW_TOLERANCE && tip <= anchor_max + ARROW_TOLERANCE;
        Self {
            edge,
            offset,
            points_at_anchor,
        }
    }

    fn center(&self, popover: Rect, arrow_height: f32) -> Vec2 {
        let half_height = arrow_height * 0.5;
        match self.edge {
            PopoverSide::Top => Vec2::new(popover.min.x + self.offset, popover.min.y - half_height),
            PopoverSide::Bottom => {
                Vec2::new(popover.min.x + self.offset, popover.max.y + half_height)
            }
            PopoverSide::Left => {
                Vec2::new(popover.min.x - half_height, popover.min.y + self.offset)
            }
            PopoverSide::Right => {
                Vec2::new(popover.max.x + half_height, popover.min.y + self.offset)
            }
        }
    }

    fn rotation(&self) -> Rot2 {
        match self.edge {
            PopoverSide::Top => Rot2::IDENTITY,
            PopoverSide::Right => Rot2::FRAC_PI_2,
            PopoverSide::Bottom => Rot2::PI,
            PopoverSide::Left => Rot2::FRAC_PI_2.inverse(),
        }
    }
}

type AnchorQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static ComputedNode,
        &'static UiGlobalTransform,
        Option<&'static ComputedUiTargetCamera>,
    ),
    Without<Popover>,
>;

type ChildTransformQuery<'w, 's> = Query<'w, 's, &'static mut UiGlobalTransform, Without<Popover>>;

type ArrowQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static PopoverArrow,
        &'static mut PopoverArrowPosition,
        &'static mut Node,
        &'static mut UiTransform,
        &'static mut UiGlobalTransform,
        &'static ComputedNode,
    ),
    Without<Popover>,
>;

pub(crate) fn position_popover(
    mut q_popover: Query<(
        Entity,
        &mut Node,
        &mut UiTransform,
        &mut UiGlobalTransform,
        &ComputedNode,
        &ComputedUiRenderTargetInfo,
        &Popover,
        Option<&PopoverAnchor>,
        Option<&ChildOf>,
        Option<&ComputedUiTargetCamera>,
    )>,
    mut qs_transform: ParamSet<(AnchorQuery, ChildTransformQuery, ArrowQuery)>,
    q_children: Query<&Children>,
) {
    for (
        popover_entity,
        mut node,
        mut transform,
        mut ui_global_transform,
        computed_node,
        computed_target,
        popover,
        anchor,
        parent,
        target_camera,
    ) in q_popover.iter_mut()
    {
        // A rectangle which represents the area of the window.
        let window_rect = Rect {
            min: Vec2::ZERO,
            max: computed_target.logical_size(),
        }
        .inflate(-popover.window_margin);

        // Compute the anchor rectangle.
        let q_anchor = qs_transform.p0();
        let target_camera = target_camera.and_then(ComputedUiTargetCamera::get);
        let anchor_rect = match anchor.copied().unwrap_or_default() {
            PopoverAnchor::Parent => {
                parent.and_then(|parent| anchor_rect(&q_anchor, parent.parent(), target_camera))
            }
            PopoverAnchor::Entity(entity) => anchor_rect(&q_anchor, entity, target_camera),
            PopoverAnchor::Point(point) => Some(Rect::from_center_size(point, Vec2::ZERO)),
        };
        let Some(anchor_rect) = anchor_rect else {
            continue;
        };
        let own_matrix = Mat2::from(transform.rotation) * Mat2::from_diagonal(transform.scale);
        let frame_matrix = if own_matrix.determinant() == 0.0 {
            Mat2::ZERO
        } else {
            ui_global_transform.affine().matrix2 * own_matrix.inverse()
        };

        let mut best_occluded = f32::MAX;
        let mut best_rect = Rect::default();
        let mut best_side = PopoverSide::default();

        // Loop through all the potential positions and find a good one.
        for position in &popover.positions {
            let popover_size = computed_node.size() * computed_node.inverse_scale_factor;
            let mut rect = Rect::default();

            let target_width = popover_size.x;
            let target_height = popover_size.y;

            // Position along main axis.
            match position.side {
                PopoverSide::Top => {
                    rect.max.y = anchor_rect.min.y - position.gap;
                    rect.min.y = rect.max.y - popover_size.y;
                }

                PopoverSide::Bottom => {
                    rect.min.y = anchor_rect.max.y + position.gap;
                    rect.max.y = rect.min.y + popover_size.y;
                }

                PopoverSide::Left => {
                    rect.max.x = anchor_rect.min.x - position.gap;
                    rect.min.x = rect.max.x - popover_size.x;
                }

                PopoverSide::Right => {
                    rect.min.x = anchor_rect.max.x + position.gap;
                    rect.max.x = rect.min.x + popover_size.x;
                }
            }

            // Position along secondary axis.
            match position.align {
                PopoverAlign::Start => match position.side {
                    PopoverSide::Top | PopoverSide::Bottom => {
                        rect.min.x = anchor_rect.min.x;
                        rect.max.x = rect.min.x + target_width;
                    }

                    PopoverSide::Left | PopoverSide::Right => {
                        rect.min.y = anchor_rect.min.y;
                        rect.max.y = rect.min.y + target_height;
                    }
                },

                PopoverAlign::End => match position.side {
                    PopoverSide::Top | PopoverSide::Bottom => {
                        rect.max.x = anchor_rect.max.x;
                        rect.min.x = rect.max.x - target_width;
                    }

                    PopoverSide::Left | PopoverSide::Right => {
                        rect.max.y = anchor_rect.max.y;
                        rect.min.y = rect.max.y - target_height;
                    }
                },

                PopoverAlign::Center => match position.side {
                    PopoverSide::Top | PopoverSide::Bottom => {
                        rect.min.x = anchor_rect.min.x + (anchor_rect.width() - target_width) * 0.5;
                        rect.max.x = rect.min.x + target_width;
                    }

                    PopoverSide::Left | PopoverSide::Right => {
                        rect.min.y =
                            anchor_rect.min.y + (anchor_rect.height() - target_height) * 0.5;
                        rect.max.y = rect.min.y + target_height;
                    }
                },
            }

            // Clip to window and see how much of the popover element is occluded. We can calculate
            // how much was clipped by intersecting the rectangle against the window bounds, and
            // then subtracting the area from the area of the unclipped rectangle.
            let clipped_rect = rect.intersect(window_rect);
            let occlusion = rect.area() - clipped_rect.area();

            // Find the position that has the least occlusion.
            if occlusion < best_occluded {
                best_occluded = occlusion;
                best_rect = rect;
                best_side = position.side;
            }
        }

        // Update node properties, but only if they are different from before (to avoid setting
        // change detection bit).
        if best_occluded < f32::MAX {
            let best_center = 0.5 * (best_rect.min + best_rect.max);
            let current_center =
                ui_global_transform.translation * computed_node.inverse_scale_factor;
            let physical_translation =
                (best_center - current_center) * computed_target.scale_factor();
            if frame_matrix.determinant() == 0.0 {
                continue;
            }
            let resolved_translation = transform.translation.resolve(
                &ValContext::new(
                    computed_target.scale_factor(),
                    computed_target.physical_size().as_vec2(),
                    computed_node.em_size,
                    computed_node.rem_size,
                ),
                computed_node.size(),
            );
            let logical_translation = (resolved_translation
                + frame_matrix.inverse() * physical_translation)
                / computed_target.scale_factor();
            let ui_translation = Val2::px(logical_translation.x, logical_translation.y);
            if transform.translation != ui_translation {
                transform.translation = ui_translation;
            }
            if node.position_type != PositionType::Absolute {
                node.position_type = PositionType::Absolute;
            }

            if physical_translation != Vec2::ZERO {
                let mut affine = ui_global_transform.affine();
                affine.translation += physical_translation;
                *ui_global_transform = affine.into();

                if let Ok(children) = q_children.get(popover_entity) {
                    for child in children.iter() {
                        transform_ui_children_recursive(
                            *child,
                            Affine2::from_translation(physical_translation),
                            &q_children,
                            &mut qs_transform.p1(),
                        );
                    }
                }
            }

            if let Ok(children) = q_children.get(popover_entity) {
                for child in children.iter() {
                    position_arrow(
                        *child,
                        best_rect,
                        anchor_rect,
                        best_side,
                        ui_global_transform.affine(),
                        computed_target,
                        &q_children,
                        &mut qs_transform,
                    );
                }
            }
        }
    }
}

fn anchor_rect(
    q_anchor: &AnchorQuery,
    entity: Entity,
    target_camera: Option<Entity>,
) -> Option<Rect> {
    let (anchor_node, anchor_transform, anchor_camera) = q_anchor.get(entity).ok()?;
    if anchor_camera.and_then(ComputedUiTargetCamera::get) != target_camera {
        return None;
    }
    // Absolute positioning starts inside the border.
    Some(anchor_node.logical_rect(anchor_transform, anchor_node.padding_box()))
}

fn position_arrow(
    entity: Entity,
    popover_rect: Rect,
    anchor_rect: Rect,
    side: PopoverSide,
    popover_transform: Affine2,
    computed_target: &ComputedUiRenderTargetInfo,
    q_children: &Query<&Children>,
    qs_transform: &mut ParamSet<(AnchorQuery, ChildTransformQuery, ArrowQuery)>,
) {
    let mut q_arrow = qs_transform.p2();
    let Ok((
        arrow,
        mut arrow_position,
        mut node,
        mut transform,
        mut ui_global_transform,
        computed_node,
    )) = q_arrow.get_mut(entity)
    else {
        return;
    };
    let popover_matrix = popover_transform.matrix2;
    if popover_matrix.determinant() == 0.0 {
        return;
    }

    let arrow_size =
        computed_node.size() * computed_node.inverse_scale_factor * transform.scale.abs();
    let position = PopoverArrowPosition::compute(
        popover_rect,
        anchor_rect,
        side,
        arrow.corner_margin,
        arrow_size.x,
    );
    arrow_position.set_if_neq(position);
    if node.position_type != PositionType::Absolute {
        node.position_type = PositionType::Absolute;
    }

    let scale_factor = computed_target.scale_factor();
    let target = popover_transform.transform_point2(
        (position.center(popover_rect, arrow_size.y) - popover_rect.center()) * scale_factor,
    );
    let rotation = position.rotation();
    let current = ui_global_transform.affine();
    let resolved_translation = transform.translation.resolve(
        &ValContext::new(
            scale_factor,
            computed_target.physical_size().as_vec2(),
            computed_node.em_size,
            computed_node.rem_size,
        ),
        computed_node.size(),
    );
    let logical_translation = (resolved_translation
        + popover_matrix.inverse() * (target - current.translation))
        / scale_factor;
    transform.set_if_neq(UiTransform {
        translation: Val2::px(logical_translation.x, logical_translation.y),
        rotation,
        ..*transform
    });

    let matrix = if position.points_at_anchor {
        popover_matrix * Mat2::from(rotation) * Mat2::from_diagonal(transform.scale)
    } else {
        Mat2::ZERO
    };
    let updated = Affine2::from_mat2_translation(matrix, target);
    if updated == current {
        return;
    }
    if !position.points_at_anchor {
        transform.set_changed();
    }
    *ui_global_transform = updated.into();

    let delta = if current.matrix2.determinant() == 0.0 {
        Affine2::from_translation(updated.translation - current.translation)
    } else {
        updated * current.inverse()
    };
    if let Ok(children) = q_children.get(entity) {
        for child in children.iter() {
            transform_ui_children_recursive(*child, delta, q_children, &mut qs_transform.p1());
        }
    }
}

fn transform_ui_children_recursive(
    entity: Entity,
    delta: Affine2,
    q_children: &Query<&Children>,
    q_transform: &mut ChildTransformQuery,
) {
    let Ok(mut ui_global_transform) = q_transform.get_mut(entity) else {
        return;
    };

    *ui_global_transform = (delta * ui_global_transform.affine()).into();

    if let Ok(children) = q_children.get(entity) {
        for child in children.iter() {
            transform_ui_children_recursive(*child, delta, q_children, q_transform);
        }
    }
}

/// Plugin that adds systems for the [`Popover`] component.
pub struct PopoverPlugin;

impl Plugin for PopoverPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            position_popover
                .ambiguous_with(UiSystems::Stack)
                .after(UiSystems::Layout)
                .before(UiSystems::Clipping)
                .before(update_scrollbar_thumb),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::{TaskPoolPlugin, Update};
    use bevy_asset::{AssetApp, AssetPlugin};
    use bevy_image::{Image, TextureAtlasLayout};
    use bevy_math::UVec2;
    use bevy_picking::{InteractionPlugin, PickingPlugin};
    use bevy_reflect::structs::GetField;
    use bevy_text::TextPlugin;
    use bevy_time::{Real, Time};
    use bevy_ui::{px, UiPlugin};

    #[test]
    fn moving_popover_translates_scaled_child() {
        let mut app = App::new();
        app.add_systems(Update, position_popover);

        let anchor_center = Vec2::new(50.0, 10.0);
        let anchor_size = Vec2::new(100.0, 20.0);
        let popover_size = Vec2::new(100.0, 40.0);

        let anchor = app
            .world_mut()
            .spawn((
                ComputedNode {
                    size: anchor_size,
                    ..Default::default()
                },
                UiGlobalTransform::from_translation(anchor_center),
            ))
            .id();
        // The popover and its child start on top of the anchor.
        let popover = app
            .world_mut()
            .spawn((
                Popover {
                    positions: vec![PopoverPlacement {
                        side: PopoverSide::Bottom,
                        align: PopoverAlign::Center,
                        gap: 0.0,
                    }],
                    window_margin: 0.0,
                },
                Node::default(),
                ComputedNode {
                    size: popover_size,
                    ..Default::default()
                },
                ComputedUiRenderTargetInfo::default(),
                UiGlobalTransform::from_translation(anchor_center),
                ChildOf(anchor),
            ))
            .id();
        let child = app
            .world_mut()
            .spawn((
                UiGlobalTransform::from(Affine2::from_scale_angle_translation(
                    Vec2::splat(0.5),
                    0.0,
                    anchor_center,
                )),
                ChildOf(popover),
            ))
            .id();

        app.update();

        // Directly below the anchor, centered on it.
        let expected_center =
            anchor_center + Vec2::new(0.0, (anchor_size.y + popover_size.y) / 2.0);
        let world = app.world();
        assert_eq!(
            world.get::<UiGlobalTransform>(popover).unwrap().translation,
            expected_center
        );
        assert_eq!(
            world.get::<UiGlobalTransform>(child).unwrap().translation,
            expected_center
        );
    }

    const WINDOW: Vec2 = Vec2::new(800.0, 600.0);
    const ANCHOR_SIZE: Vec2 = Vec2::new(40.0, 20.0);
    const POPOVER_SIZE: Vec2 = Vec2::new(120.0, 40.0);
    const GAP: f32 = 8.0;

    fn target_info() -> ComputedUiRenderTargetInfo {
        scaled_target_info(1.0)
    }

    fn scaled_target_info(scale: f32) -> ComputedUiRenderTargetInfo {
        let mut info = ComputedUiRenderTargetInfo::default();
        *info.get_field_mut::<UVec2>("physical_size").unwrap() = (WINDOW * scale).as_uvec2();
        *info.get_field_mut::<f32>("scale_factor").unwrap() = scale;
        info
    }

    fn target_camera(camera: Entity) -> ComputedUiTargetCamera {
        let mut target = ComputedUiTargetCamera::default();
        *target.get_field_mut::<Option<Entity>>("camera").unwrap() = Some(camera);
        target
    }

    fn placement(side: PopoverSide, align: PopoverAlign) -> PopoverPlacement {
        PopoverPlacement {
            side,
            align,
            gap: GAP,
        }
    }

    fn spawn_anchor(app: &mut App, center: Vec2) -> Entity {
        app.world_mut()
            .spawn((
                ComputedNode {
                    size: ANCHOR_SIZE,
                    ..Default::default()
                },
                UiGlobalTransform::from_translation(center),
            ))
            .id()
    }

    fn spawn_popover(app: &mut App, side: PopoverSide, anchor: PopoverAnchor) -> Entity {
        app.world_mut()
            .spawn((
                Popover {
                    positions: vec![placement(side, PopoverAlign::Center)],
                    window_margin: 0.0,
                },
                anchor,
                Node::default(),
                ComputedNode {
                    size: POPOVER_SIZE,
                    ..Default::default()
                },
                target_info(),
                UiGlobalTransform::default(),
            ))
            .id()
    }

    fn center(app: &App, entity: Entity) -> Vec2 {
        app.world()
            .get::<UiGlobalTransform>(entity)
            .unwrap()
            .translation
    }

    #[test]
    fn popover_anchored_to_a_point_has_no_parent() {
        let mut app = App::new();
        app.add_systems(Update, position_popover);
        let point = Vec2::new(200.0, 100.0);
        let popover = spawn_popover(&mut app, PopoverSide::Bottom, PopoverAnchor::Point(point));
        app.update();
        assert_eq!(
            center(&app, popover),
            point + Vec2::new(0.0, GAP + POPOVER_SIZE.y * 0.5)
        );
    }

    #[test]
    fn point_anchor_is_in_logical_pixels_at_a_scale_factor_of_two() {
        let mut app = App::new();
        app.add_systems(Update, position_popover);
        let point = Vec2::new(200.0, 100.0);
        let popover = app
            .world_mut()
            .spawn((
                Popover {
                    positions: vec![placement(PopoverSide::Bottom, PopoverAlign::Center)],
                    window_margin: 0.0,
                },
                PopoverAnchor::Point(point),
                Node::default(),
                ComputedNode {
                    size: POPOVER_SIZE * 2.0,
                    inverse_scale_factor: 0.5,
                    ..Default::default()
                },
                scaled_target_info(2.0),
                UiGlobalTransform::default(),
            ))
            .id();
        app.update();
        let logical = point + Vec2::new(0.0, GAP + POPOVER_SIZE.y * 0.5);
        assert_eq!(center(&app, popover), logical * 2.0);
        assert_eq!(
            app.world().get::<UiTransform>(popover).unwrap().translation,
            Val2::px(logical.x, logical.y)
        );
    }

    #[test]
    fn popover_clears_a_scaled_or_rotated_anchor() {
        for (scale, angle, half_height) in [
            (2.0, 0.0, ANCHOR_SIZE.y),
            (1.0, core::f32::consts::FRAC_PI_2, ANCHOR_SIZE.x * 0.5),
        ] {
            let mut app = App::new();
            app.add_systems(Update, position_popover);
            let anchor_center = Vec2::new(200.0, 100.0);
            let anchor = spawn_anchor(&mut app, anchor_center);
            app.world_mut()
                .entity_mut(anchor)
                .insert(UiGlobalTransform::from(
                    Affine2::from_scale_angle_translation(Vec2::splat(scale), angle, anchor_center),
                ));
            let popover =
                spawn_popover(&mut app, PopoverSide::Bottom, PopoverAnchor::Entity(anchor));
            app.update();
            let expected = anchor_center + Vec2::new(0.0, half_height + GAP + POPOVER_SIZE.y * 0.5);
            assert!(center(&app, popover).abs_diff_eq(expected, 1e-3));
        }
    }

    #[test]
    fn popover_anchored_to_another_entity() {
        let mut app = App::new();
        app.add_systems(Update, position_popover);
        let anchor_center = Vec2::new(300.0, 200.0);
        let anchor = spawn_anchor(&mut app, anchor_center);
        let popover = spawn_popover(&mut app, PopoverSide::Right, PopoverAnchor::Entity(anchor));
        app.update();
        let expected_x = anchor_center.x + ANCHOR_SIZE.x * 0.5 + GAP + POPOVER_SIZE.x * 0.5;
        assert_eq!(
            center(&app, popover),
            Vec2::new(expected_x, anchor_center.y)
        );
    }

    #[test]
    fn popover_is_left_in_place_when_its_anchor_targets_another_camera() {
        let mut app = App::new();
        app.add_systems(Update, position_popover);
        let own_camera = app.world_mut().spawn_empty().id();
        let other_camera = app.world_mut().spawn_empty().id();
        let anchor = spawn_anchor(&mut app, Vec2::new(300.0, 200.0));
        app.world_mut()
            .entity_mut(anchor)
            .insert(target_camera(other_camera));
        let popover = spawn_popover(&mut app, PopoverSide::Right, PopoverAnchor::Entity(anchor));
        app.world_mut()
            .entity_mut(popover)
            .insert(target_camera(own_camera));
        app.update();
        assert_eq!(center(&app, popover), Vec2::ZERO);
        assert_eq!(
            app.world().get::<UiTransform>(popover).unwrap().translation,
            Val2::default()
        );

        app.world_mut()
            .entity_mut(anchor)
            .insert(target_camera(own_camera));
        app.update();
        assert_ne!(center(&app, popover), Vec2::ZERO);
    }

    #[test]
    fn popover_stays_where_it_was_when_its_anchor_is_despawned() {
        let mut app = App::new();
        app.add_systems(Update, position_popover);
        let anchor = spawn_anchor(&mut app, Vec2::new(300.0, 200.0));
        let popover = spawn_popover(&mut app, PopoverSide::Right, PopoverAnchor::Entity(anchor));
        app.update();
        let placed = center(&app, popover);
        let translation = app.world().get::<UiTransform>(popover).unwrap().translation;

        app.world_mut().entity_mut(anchor).despawn();
        app.update();
        assert_eq!(center(&app, popover), placed);
        assert_eq!(
            app.world().get::<UiTransform>(popover).unwrap().translation,
            translation
        );
    }

    #[test]
    fn popover_is_placed_only_when_its_anchor_has_the_same_target_camera() {
        let mut app = App::new();
        app.add_systems(Update, position_popover);
        let camera = app.world_mut().spawn_empty().id();
        let other_camera = app.world_mut().spawn_empty().id();
        for (anchor_camera, popover_camera, placed) in [
            (None, None, true),
            (Some(camera), Some(camera), true),
            (Some(camera), None, false),
            (None, Some(camera), false),
            (Some(camera), Some(other_camera), false),
        ] {
            let anchor = spawn_anchor(&mut app, Vec2::new(300.0, 200.0));
            if let Some(anchor_camera) = anchor_camera {
                app.world_mut()
                    .entity_mut(anchor)
                    .insert(target_camera(anchor_camera));
            }
            let popover =
                spawn_popover(&mut app, PopoverSide::Right, PopoverAnchor::Entity(anchor));
            if let Some(popover_camera) = popover_camera {
                app.world_mut()
                    .entity_mut(popover)
                    .insert(target_camera(popover_camera));
            }
            app.update();
            assert_eq!(
                center(&app, popover) != Vec2::ZERO,
                placed,
                "anchor camera {anchor_camera:?}, popover camera {popover_camera:?}"
            );
        }
    }

    fn spawn_parented_popover(app: &mut App, anchor: PopoverAnchor, frame: Affine2) -> Entity {
        let parent = app
            .world_mut()
            .spawn((
                ComputedNode {
                    size: Vec2::new(50.0, 50.0),
                    ..Default::default()
                },
                UiGlobalTransform::from(Affine2::from_scale_angle_translation(
                    Vec2::splat(2.0),
                    0.0,
                    Vec2::new(100.0, 400.0),
                )),
            ))
            .id();
        app.world_mut()
            .spawn((
                Popover {
                    positions: vec![placement(PopoverSide::Right, PopoverAlign::Center)],
                    window_margin: 0.0,
                },
                anchor,
                Node::default(),
                ComputedNode {
                    size: POPOVER_SIZE,
                    ..Default::default()
                },
                target_info(),
                UiGlobalTransform::from(frame),
                ChildOf(parent),
            ))
            .id()
    }

    #[test]
    fn popover_under_an_offset_scaled_parent_lands_on_its_anchor() {
        let mut app = App::new();
        app.add_systems(Update, position_popover);
        let anchor_center = Vec2::new(300.0, 200.0);
        let anchor = spawn_anchor(&mut app, anchor_center);
        let start = Vec2::new(120.0, 420.0);
        let anchor = PopoverAnchor::Entity(anchor);
        let fixed = spawn_parented_popover(&mut app, anchor, Affine2::from_translation(start));
        let inherited = spawn_parented_popover(
            &mut app,
            anchor,
            Affine2::from_scale_angle_translation(Vec2::splat(2.0), 0.0, start),
        );
        app.update();

        let expected = Vec2::new(
            anchor_center.x + ANCHOR_SIZE.x * 0.5 + GAP + POPOVER_SIZE.x * 0.5,
            anchor_center.y,
        );
        assert_placed_in_frame(&app, fixed, expected, start, 1.0);
        assert_placed_in_frame(&app, inherited, expected, start, 2.0);
    }

    #[test]
    fn fixed_popover_under_an_offset_scaled_parent_lands_on_its_point() {
        let mut app = App::new();
        app.add_systems(Update, position_popover);
        let point = Vec2::new(300.0, 200.0);
        let start = Vec2::new(120.0, 420.0);
        let popover = spawn_parented_popover(
            &mut app,
            PopoverAnchor::Point(point),
            Affine2::from_translation(start),
        );
        app.update();

        let expected = point + Vec2::new(GAP + POPOVER_SIZE.x * 0.5, 0.0);
        assert_placed_in_frame(&app, popover, expected, start, 1.0);
    }

    #[test]
    fn fixed_popover_does_not_inherit_the_scale_of_the_parent_it_is_anchored_to() {
        let mut app = App::new();
        app.add_systems(Update, position_popover);
        let start = Vec2::new(120.0, 420.0);
        let popover = spawn_parented_popover(
            &mut app,
            PopoverAnchor::Parent,
            Affine2::from_translation(start),
        );
        app.update();

        let expected = Vec2::new(100.0 + 50.0 + GAP + POPOVER_SIZE.x * 0.5, 400.0);
        assert_placed_in_frame(&app, popover, expected, start, 1.0);
    }

    fn assert_placed_in_frame(
        app: &App,
        popover: Entity,
        expected: Vec2,
        start: Vec2,
        frame_scale: f32,
    ) {
        assert_eq!(center(app, popover), expected);
        let local = (expected - start) / frame_scale;
        assert_eq!(
            app.world().get::<UiTransform>(popover).unwrap().translation,
            Val2::px(local.x, local.y)
        );
    }

    const MARGIN: f32 = 10.0;
    const ARROW_SIZES: [Vec2; 2] = [Vec2::new(12.0, 6.0), Vec2::new(20.0, 9.0)];

    struct ArrowTest {
        app: App,
        scale: f32,
        popover: Entity,
        arrow: Entity,
        arrow_child: Entity,
    }

    impl ArrowTest {
        fn new(anchor_center: Vec2, positions: Vec<PopoverPlacement>) -> Self {
            Self::build(anchor_center, ANCHOR_SIZE, ARROW_SIZES[0], 1.0, positions)
        }

        fn build(
            anchor_center: Vec2,
            anchor_size: Vec2,
            arrow_size: Vec2,
            scale: f32,
            positions: Vec<PopoverPlacement>,
        ) -> Self {
            let mut app = App::new();
            app.add_systems(Update, position_popover);
            let world = app.world_mut();
            let start = anchor_center * scale;
            let anchor = world
                .spawn((
                    ComputedNode {
                        size: anchor_size * scale,
                        inverse_scale_factor: scale.recip(),
                        ..Default::default()
                    },
                    UiGlobalTransform::from_translation(start),
                ))
                .id();
            let popover = world
                .spawn((
                    Popover {
                        positions,
                        window_margin: 0.0,
                    },
                    Node::default(),
                    ComputedNode {
                        size: POPOVER_SIZE * scale,
                        inverse_scale_factor: scale.recip(),
                        ..Default::default()
                    },
                    scaled_target_info(scale),
                    UiGlobalTransform::from_translation(start),
                    ChildOf(anchor),
                ))
                .id();
            let arrow = world
                .spawn((
                    PopoverArrow {
                        corner_margin: MARGIN,
                    },
                    Node::default(),
                    ComputedNode {
                        size: arrow_size * scale,
                        inverse_scale_factor: scale.recip(),
                        ..Default::default()
                    },
                    UiGlobalTransform::from_translation(start),
                    ChildOf(popover),
                ))
                .id();
            let arrow_child = world
                .spawn((
                    UiGlobalTransform::from_translation(start + Vec2::new(0.0, -5.0)),
                    ChildOf(arrow),
                ))
                .id();
            app.update();
            Self {
                app,
                scale,
                popover,
                arrow,
                arrow_child,
            }
        }

        fn is_hidden(&self) -> bool {
            self.global(self.arrow).matrix2 == Mat2::ZERO
                && self.global(self.arrow_child).matrix2 == Mat2::ZERO
        }

        fn position(&self) -> PopoverArrowPosition {
            *self
                .app
                .world()
                .get::<PopoverArrowPosition>(self.arrow)
                .unwrap()
        }

        fn global(&self, entity: Entity) -> Affine2 {
            self.app
                .world()
                .get::<UiGlobalTransform>(entity)
                .unwrap()
                .affine()
        }

        fn popover_rect(&self) -> Rect {
            Rect::from_center_size(
                self.global(self.popover).translation / self.scale,
                POPOVER_SIZE,
            )
        }

        fn assert_arrow_at(&self, expected_point: Vec2, expected_rotation: Rot2) {
            let arrow = self.global(self.arrow);
            assert!(arrow
                .translation
                .abs_diff_eq(expected_point * self.scale, 1e-3));
            assert!(arrow
                .matrix2
                .abs_diff_eq(Mat2::from(expected_rotation), 1e-5));
            let offset_from_arrow = arrow.inverse() * self.global(self.arrow_child);
            assert!(offset_from_arrow
                .translation
                .abs_diff_eq(Vec2::new(0.0, -5.0), 1e-4));
        }
    }

    #[test]
    fn arrow_sits_outside_each_edge_with_its_base_on_the_edge() {
        let anchor_center = WINDOW * 0.5;
        let anchor = Rect::from_center_size(anchor_center, ANCHOR_SIZE);
        for arrow_size in ARROW_SIZES {
            let half_height = arrow_size.y * 0.5;
            let cases = [
                (
                    PopoverSide::Top,
                    Vec2::new(anchor_center.x, anchor.min.y - GAP + half_height),
                    Rot2::PI,
                ),
                (
                    PopoverSide::Bottom,
                    Vec2::new(anchor_center.x, anchor.max.y + GAP - half_height),
                    Rot2::IDENTITY,
                ),
                (
                    PopoverSide::Left,
                    Vec2::new(anchor.min.x - GAP + half_height, anchor_center.y),
                    Rot2::FRAC_PI_2,
                ),
                (
                    PopoverSide::Right,
                    Vec2::new(anchor.max.x + GAP - half_height, anchor_center.y),
                    Rot2::FRAC_PI_2.inverse(),
                ),
            ];
            for (side, expected_center, expected_rotation) in cases {
                let test = ArrowTest::build(
                    anchor_center,
                    ANCHOR_SIZE,
                    arrow_size,
                    1.0,
                    vec![placement(side, PopoverAlign::Center)],
                );
                let position = test.position();
                assert_eq!(position.edge, side.mirror());
                let length = match side {
                    PopoverSide::Top | PopoverSide::Bottom => POPOVER_SIZE.x,
                    PopoverSide::Left | PopoverSide::Right => POPOVER_SIZE.y,
                };
                assert_eq!(position.offset, length * 0.5);
                test.assert_arrow_at(expected_center, expected_rotation);
            }
        }
    }

    #[test]
    fn arrow_keeps_its_sides_clear_of_the_corners() {
        let anchor_center = WINDOW * 0.5;
        let anchor_size = Vec2::new(30.0, 30.0);
        let anchor = Rect::from_center_size(anchor_center, anchor_size);
        for arrow_size in ARROW_SIZES {
            let half_width = arrow_size.x * 0.5;
            let half_height = arrow_size.y * 0.5;

            let test = ArrowTest::build(
                anchor_center,
                anchor_size,
                arrow_size,
                1.0,
                vec![placement(PopoverSide::Bottom, PopoverAlign::Start)],
            );
            assert_eq!(test.popover_rect().min.x, anchor.min.x);
            assert_eq!(test.position().offset, MARGIN + half_width);
            assert!(test.position().points_at_anchor);
            test.assert_arrow_at(
                Vec2::new(
                    anchor.min.x + MARGIN + half_width,
                    anchor.max.y + GAP - half_height,
                ),
                Rot2::IDENTITY,
            );

            let test = ArrowTest::build(
                anchor_center,
                anchor_size,
                arrow_size,
                1.0,
                vec![placement(PopoverSide::Right, PopoverAlign::End)],
            );
            assert_eq!(test.popover_rect().max.y, anchor.max.y);
            assert_eq!(test.position().offset, POPOVER_SIZE.y - MARGIN - half_width);
            assert!(test.position().points_at_anchor);
            test.assert_arrow_at(
                Vec2::new(
                    anchor.max.x + GAP - half_height,
                    anchor.max.y - MARGIN - half_width,
                ),
                Rot2::FRAC_PI_2.inverse(),
            );
        }
    }

    #[test]
    fn arrow_follows_a_flipped_popover() {
        let anchor_center = Vec2::new(WINDOW.x * 0.5, 30.0);
        let test = ArrowTest::new(
            anchor_center,
            vec![
                placement(PopoverSide::Top, PopoverAlign::Center),
                placement(PopoverSide::Bottom, PopoverAlign::Center),
            ],
        );
        let position = test.position();
        assert_eq!(position.edge, PopoverSide::Top);
        let anchor_bottom = anchor_center.y + ANCHOR_SIZE.y * 0.5;
        test.assert_arrow_at(
            Vec2::new(
                anchor_center.x,
                anchor_bottom + GAP - ARROW_SIZES[0].y * 0.5,
            ),
            Rot2::IDENTITY,
        );
    }

    #[test]
    fn arrow_keeps_clear_of_the_corner_while_it_still_points_at_the_anchor() {
        let test = ArrowTest::build(
            Vec2::new(9.0, 300.0),
            Vec2::new(14.0, 8.0),
            Vec2::ZERO,
            1.0,
            vec![
                placement(PopoverSide::Bottom, PopoverAlign::Center),
                placement(PopoverSide::Bottom, PopoverAlign::Start),
            ],
        );
        assert_eq!(test.popover_rect().min.x, 2.0);
        let position = test.position();
        assert_eq!(position.offset, MARGIN);
        assert!(position.points_at_anchor);
        test.assert_arrow_at(Vec2::new(2.0 + MARGIN, 304.0 + GAP), Rot2::IDENTITY);
        assert!(!test.is_hidden());
    }

    #[test]
    fn arrow_is_hidden_when_a_start_aligned_anchor_is_narrower_than_the_corner_margin() {
        let test = ArrowTest::build(
            Vec2::new(6.0, 300.0),
            Vec2::new(8.0, 8.0),
            Vec2::ZERO,
            1.0,
            vec![
                placement(PopoverSide::Bottom, PopoverAlign::Center),
                placement(PopoverSide::Bottom, PopoverAlign::Start),
            ],
        );
        assert_eq!(test.popover_rect().min.x, 2.0);
        assert!(!test.position().points_at_anchor);
        assert!(test.is_hidden());
    }

    #[test]
    fn arrow_is_hidden_when_an_end_aligned_anchor_is_narrower_than_the_corner_margin() {
        let test = ArrowTest::build(
            Vec2::new(WINDOW.x - 6.0, 6.0),
            Vec2::new(8.0, 8.0),
            Vec2::ZERO,
            1.0,
            vec![
                placement(PopoverSide::Top, PopoverAlign::Center),
                placement(PopoverSide::Top, PopoverAlign::End),
                placement(PopoverSide::Bottom, PopoverAlign::End),
            ],
        );
        assert_eq!(test.popover_rect().max.x, WINDOW.x - 2.0);
        assert_eq!(test.position().edge, PopoverSide::Top);
        assert!(!test.position().points_at_anchor);
        assert!(test.is_hidden());
    }

    #[test]
    fn hidden_arrow_shows_again_when_the_popover_is_centered_on_its_anchor() {
        let mut test = ArrowTest::build(
            Vec2::new(6.0, 300.0),
            Vec2::new(8.0, 8.0),
            Vec2::ZERO,
            1.0,
            vec![placement(PopoverSide::Bottom, PopoverAlign::Start)],
        );
        assert!(test.is_hidden());
        test.app
            .world_mut()
            .get_mut::<Popover>(test.popover)
            .unwrap()
            .positions = vec![placement(PopoverSide::Bottom, PopoverAlign::Center)];
        test.app.update();
        assert!(test.position().points_at_anchor);
        assert!(!test.is_hidden());
    }

    #[test]
    fn arrow_hides_and_shows_in_the_frame_its_anchor_is_resized() {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            TextPlugin,
            PickingPlugin,
            InteractionPlugin,
            UiPlugin,
            PopoverPlugin,
        ));
        app.init_asset::<Image>()
            .init_asset::<TextureAtlasLayout>()
            .init_resource::<Time<Real>>();
        let world = app.world_mut();
        let anchor = world
            .spawn(Node {
                position_type: PositionType::Absolute,
                left: px(100),
                top: px(300),
                width: px(40),
                height: px(8),
                ..Default::default()
            })
            .id();
        let popover = world
            .spawn((
                Node {
                    width: px(120),
                    height: px(40),
                    ..Default::default()
                },
                Popover {
                    positions: vec![placement(PopoverSide::Bottom, PopoverAlign::Start)],
                    window_margin: 0.0,
                },
                ChildOf(anchor),
            ))
            .id();
        let arrow = world
            .spawn((
                Node {
                    width: px(12),
                    height: px(6),
                    ..Default::default()
                },
                PopoverArrow {
                    corner_margin: MARGIN,
                },
                ChildOf(popover),
            ))
            .id();
        let arrow_child = world
            .spawn((
                Node {
                    width: px(4),
                    height: px(4),
                    ..Default::default()
                },
                ChildOf(arrow),
            ))
            .id();
        let global = |app: &App, entity| {
            app.world()
                .get::<UiGlobalTransform>(entity)
                .unwrap()
                .affine()
        };
        let set_anchor_width = |app: &mut App, width| {
            app.world_mut().get_mut::<Node>(anchor).unwrap().width = px(width);
        };

        app.update();
        let shown_arrow = global(&app, arrow);
        let shown_child = global(&app, arrow_child);
        assert_ne!(shown_arrow.matrix2, Mat2::ZERO);
        assert_ne!(shown_child.matrix2, Mat2::ZERO);

        set_anchor_width(&mut app, 8.0);
        app.update();
        assert!(
            !app.world()
                .get::<PopoverArrowPosition>(arrow)
                .unwrap()
                .points_at_anchor
        );
        assert_eq!(global(&app, arrow).matrix2, Mat2::ZERO);
        assert_eq!(global(&app, arrow_child).matrix2, Mat2::ZERO);
        app.update();
        assert_eq!(global(&app, arrow).matrix2, Mat2::ZERO);
        assert_eq!(global(&app, arrow_child).matrix2, Mat2::ZERO);

        set_anchor_width(&mut app, 40.0);
        app.update();
        assert!(
            app.world()
                .get::<PopoverArrowPosition>(arrow)
                .unwrap()
                .points_at_anchor
        );
        assert_eq!(global(&app, arrow), shown_arrow);
        assert_eq!(global(&app, arrow_child), shown_child);
    }

    #[test]
    fn arrow_with_zero_scale_keeps_finite_transforms() {
        let mut test = ArrowTest::new(
            WINDOW * 0.5,
            vec![placement(PopoverSide::Bottom, PopoverAlign::Center)],
        );
        let start = test.global(test.arrow).translation;
        let world = test.app.world_mut();
        world.get_mut::<UiTransform>(test.arrow).unwrap().scale = Vec2::ZERO;
        world.entity_mut(test.arrow).insert(UiGlobalTransform::from(
            Affine2::from_mat2_translation(Mat2::ZERO, start + Vec2::new(30.0, 0.0)),
        ));
        world
            .entity_mut(test.arrow_child)
            .insert(UiGlobalTransform::from(Affine2::from_mat2_translation(
                Mat2::ZERO,
                start + Vec2::new(30.0, 0.0),
            )));
        test.app.update();

        let arrow = test.global(test.arrow);
        assert!(arrow.is_finite());
        assert_ne!(arrow.translation, start + Vec2::new(30.0, 0.0));
        assert_eq!(test.global(test.arrow_child), arrow);
    }

    #[test]
    fn arrow_is_placed_in_physical_pixels_at_a_scale_factor_of_two() {
        let anchor_center = WINDOW * 0.5;
        let arrow_size = ARROW_SIZES[1];
        let test = ArrowTest::build(
            anchor_center,
            ANCHOR_SIZE,
            arrow_size,
            2.0,
            vec![placement(PopoverSide::Left, PopoverAlign::Center)],
        );
        let anchor_left = anchor_center.x - ANCHOR_SIZE.x * 0.5;
        let arrow_center = Vec2::new(anchor_left - GAP + arrow_size.y * 0.5, anchor_center.y);
        assert_eq!(test.position().edge, PopoverSide::Right);
        assert_eq!(test.position().offset, POPOVER_SIZE.y * 0.5);
        test.assert_arrow_at(arrow_center, Rot2::FRAC_PI_2);
        let arrow_transform = test.app.world().get::<UiTransform>(test.arrow).unwrap();
        let arrow_start = test.global(test.popover).translation;
        let expected = (arrow_center * 2.0 - arrow_start) / 2.0;
        assert_eq!(
            arrow_transform.translation,
            Val2::px(expected.x, expected.y)
        );
    }

    #[test]
    fn arrow_stays_on_the_edge_of_a_rotated_and_scaled_popover() {
        let arrow_size = ARROW_SIZES[1];
        let mut test = ArrowTest::build(
            WINDOW * 0.5,
            ANCHOR_SIZE,
            arrow_size,
            1.0,
            vec![placement(PopoverSide::Bottom, PopoverAlign::Center)],
        );
        let center = test.global(test.popover).translation;
        let popover_matrix = Mat2::from(Rot2::FRAC_PI_2) * Mat2::from_diagonal(Vec2::splat(0.5));
        let world = test.app.world_mut();
        let mut transform = world.get_mut::<UiTransform>(test.popover).unwrap();
        transform.rotation = Rot2::FRAC_PI_2;
        transform.scale = Vec2::splat(0.5);
        world
            .entity_mut(test.popover)
            .insert(UiGlobalTransform::from(Affine2::from_mat2_translation(
                popover_matrix,
                center,
            )));
        test.app.update();

        let center_to_arrow = Vec2::new(0.0, -(POPOVER_SIZE.y + arrow_size.y) * 0.5);
        let arrow = test.global(test.arrow);
        assert!(arrow
            .translation
            .abs_diff_eq(center + popover_matrix * center_to_arrow, 1e-3));
        assert!(arrow.matrix2.abs_diff_eq(popover_matrix, 1e-5));
    }

    #[test]
    fn arrow_is_positioned_absolutely_and_ignores_picking() {
        let test = ArrowTest::new(
            WINDOW * 0.5,
            vec![placement(PopoverSide::Bottom, PopoverAlign::Center)],
        );
        let arrow = test.app.world().entity(test.arrow);
        assert_eq!(
            arrow.get::<Node>().unwrap().position_type,
            PositionType::Absolute
        );
        assert_eq!(arrow.get::<Pickable>(), Some(&Pickable::IGNORE));
    }

    #[test]
    fn arrow_centers_on_a_popover_too_small_for_its_margins() {
        let anchor = Rect::from_center_size(Vec2::ZERO, Vec2::new(4.0, 4.0));
        let popover = Rect::from_corners(Vec2::new(100.0, 10.0), Vec2::new(116.0, 30.0));
        let position =
            PopoverArrowPosition::compute(popover, anchor, PopoverSide::Bottom, MARGIN, 0.0);
        assert_eq!(position.offset, 8.0);

        let popover = Rect::from_corners(Vec2::new(100.0, 10.0), Vec2::new(140.0, 30.0));
        let position =
            PopoverArrowPosition::compute(popover, anchor, PopoverSide::Bottom, MARGIN, 0.0);
        assert_eq!(position.offset, MARGIN);
        let position =
            PopoverArrowPosition::compute(popover, anchor, PopoverSide::Bottom, MARGIN, 24.0);
        assert_eq!(position.offset, 20.0);
    }
}
