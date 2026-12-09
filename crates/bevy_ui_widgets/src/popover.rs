//! Framework for positioning of popups, tooltips, and other popover UI elements.

use bevy_app::{App, Plugin, PostUpdate};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    hierarchy::{ChildOf, Children},
    query::Without,
    reflect::ReflectComponent,
    schedule::IntoScheduleConfigs,
    system::{ParamSet, Query},
    template::FromTemplate,
};
use bevy_math::{Affine2, Mat2, Rect, Vec2};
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

/// What a [`Popover`] is positioned against. Without this component it is positioned against its
/// parent. With an entity or a point it may have any parent, as long as that parent is not rotated.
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
    mut qs_transform: ParamSet<(AnchorQuery, Query<&mut UiGlobalTransform, Without<Popover>>)>,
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
                        translate_ui_children_recursive(
                            *child,
                            physical_translation,
                            &q_children,
                            &mut qs_transform.p1(),
                        );
                    }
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
    // Computed node size includes the border, but since absolute positioning doesn't
    // include border we need to remove it from the calculations.
    let anchor_size =
        anchor_node.size() - anchor_node.border.min_inset - anchor_node.border.max_inset;
    Some(scale_rect(
        Rect::from_center_size(anchor_transform.translation, anchor_size),
        anchor_node.inverse_scale_factor,
    ))
}

fn translate_ui_children_recursive(
    entity: Entity,
    translation: Vec2,
    q_children: &Query<&Children>,
    q_transform: &mut Query<&mut UiGlobalTransform, Without<Popover>>,
) {
    let Ok(mut ui_global_transform) = q_transform.get_mut(entity) else {
        return;
    };

    *ui_global_transform =
        (Affine2::from_translation(translation) * ui_global_transform.affine()).into();

    if let Ok(children) = q_children.get(entity) {
        for child in children.iter() {
            translate_ui_children_recursive(*child, translation, q_children, q_transform);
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

#[inline]
fn scale_rect(rect: Rect, factor: f32) -> Rect {
    Rect {
        min: rect.min * factor,
        max: rect.max * factor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::Update;
    use bevy_math::UVec2;
    use bevy_reflect::structs::GetField;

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

        let expected = Vec2::new(100.0 + 25.0 + GAP + POPOVER_SIZE.x * 0.5, 400.0);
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
}
