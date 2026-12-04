#[cfg(feature = "bevy_picking")]
use crate::UiGlobalTransform;
use crate::{ComputedNode, Node, VisualBox};
use bevy_asset::Assets;
#[cfg(feature = "bevy_picking")]
use bevy_camera::Camera;
use bevy_camera::RenderTarget;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    prelude::FromTemplate,
    query::{Changed, Or},
    reflect::ReflectComponent,
    system::{Query, ResMut},
};
#[cfg(feature = "bevy_picking")]
use bevy_ecs::{
    entity::EntityHashMap,
    message::MessageReader,
    system::{Commands, Res},
};
use bevy_image::{Image, ToExtents};
use bevy_log::warn_once;
use bevy_math::UVec2;
#[cfg(feature = "bevy_picking")]
use bevy_picking::{
    events::PointerState,
    hover::HoverMap,
    pointer::{Location, PointerId, PointerInput, PointerLocation},
};
use bevy_reflect::Reflect;

/// Component used to render a [`RenderTarget`]  to a node.
///
/// # See Also
///
/// [`update_viewport_render_target_size`]
#[derive(Component, Debug, Clone, Copy, Reflect, FromTemplate)]
#[reflect(Component, Debug)]
#[require(Node)]
#[cfg_attr(
    feature = "bevy_picking",
    require(PointerId::Custom(uuid::Uuid::new_v4()))
)]
pub struct ViewportNode {
    /// The entity representing the [`Camera`] associated with this viewport.
    ///
    /// Note: Removing the [`ViewportNode`] component will not despawn this
    /// entity.
    ///
    /// Note: Despawning the camera entity will leave a viewport node with an
    /// invalid camera. It will automatically be set to none when
    /// [`update_viewport_render_target_size`] runs next.
    #[template(built_in)]
    pub camera: Option<Entity>,
    /// Which region of the UI node the viewport should be drawn within.
    pub visual_box: VisualBox,
}

impl ViewportNode {
    /// Creates a new [`ViewportNode`] with a given `camera`.
    #[inline]
    pub const fn new(camera: Entity) -> Self {
        Self {
            camera: Some(camera),
            visual_box: VisualBox::BorderBox,
        }
    }
}

impl Default for ViewportNode {
    fn default() -> Self {
        Self {
            camera: Default::default(),
            visual_box: VisualBox::BorderBox,
        }
    }
}

#[cfg(feature = "bevy_picking")]
/// Handles viewport picking logic.
///
/// Viewport entities that are being hovered or dragged will have all pointer inputs sent to them.
pub fn viewport_picking(
    mut commands: Commands,
    mut viewport_query: Query<(
        Entity,
        &mut ViewportNode,
        &PointerId,
        &mut PointerLocation,
        &ComputedNode,
        &UiGlobalTransform,
    )>,
    camera_query: Query<(&Camera, &RenderTarget)>,
    hover_map: Res<HoverMap>,
    pointer_state: Res<PointerState>,
    mut pointer_inputs: MessageReader<PointerInput>,
) {
    use bevy_camera::NormalizedRenderTarget;
    use bevy_math::Rect;
    // Handle hovered entities.
    let mut viewport_picks: EntityHashMap<PointerId> = hover_map
        .iter()
        .flat_map(|(hover_pointer_id, hits)| {
            hits.iter()
                .filter(|(entity, _)| viewport_query.contains(**entity))
                .map(|(entity, _)| (*entity, *hover_pointer_id))
        })
        .collect();

    // Handle dragged entities, which need to be considered for dragging in and out of viewports.
    for ((pointer_id, _), pointer_state) in pointer_state.pointer_buttons.iter() {
        for &target in pointer_state
            .dragging
            .keys()
            .filter(|&entity| viewport_query.contains(*entity))
        {
            viewport_picks.insert(target, *pointer_id);
        }
    }

    for (
        viewport_entity,
        mut viewport,
        &viewport_pointer_id,
        mut viewport_pointer_location,
        computed_node,
        global_transform,
    ) in &mut viewport_query
    {
        let Some(pick_pointer_id) = viewport_picks.get(&viewport_entity) else {
            // Lift the viewport pointer if it's not being used.
            viewport_pointer_location.location = None;
            continue;
        };
        let Some(camera_entity) = viewport.camera else {
            continue;
        };
        let Ok((camera, render_target)) = camera_query.get(camera_entity) else {
            viewport.camera = None;
            continue;
        };
        let Some(cam_viewport_size) = camera.logical_viewport_size() else {
            continue;
        };

        let visual_box = match viewport.visual_box {
            VisualBox::ContentBox => computed_node.content_box(),
            VisualBox::PaddingBox => computed_node.padding_box(),
            VisualBox::BorderBox => computed_node.border_box(),
        };
        // Create a `Rect` in *physical* coordinates relative to the node's GlobalTransform
        let node_rect = Rect {
            min: global_transform.translation.trunc() + visual_box.min,
            max: global_transform.translation.trunc() + visual_box.max,
        };
        // Location::position uses *logical* coordinates
        let top_left = node_rect.min * computed_node.inverse_scale_factor();
        let logical_size = visual_box.size() * computed_node.inverse_scale_factor();

        let Some(target) = render_target.as_image() else {
            continue;
        };

        for input in pointer_inputs
            .read()
            .filter(|input| &input.pointer_id == pick_pointer_id)
        {
            let local_position = (input.location.position - top_left) / logical_size;
            let position = local_position * cam_viewport_size;

            let location = Location {
                position,
                target: NormalizedRenderTarget::Image(target.clone().into()),
            };
            viewport_pointer_location.location = Some(location.clone());

            commands.write_message(PointerInput {
                location,
                pointer_id: viewport_pointer_id,
                action: input.action,
            });
        }
    }
}

/// Updates the size of the associated render target for viewports when the node size changes.
pub fn update_viewport_render_target_size(
    mut viewport_query: Query<
        (&mut ViewportNode, &ComputedNode),
        Or<(Changed<ComputedNode>, Changed<ViewportNode>)>,
    >,
    camera_query: Query<&RenderTarget>,
    mut images: ResMut<Assets<Image>>,
) {
    for (mut viewport, computed_node) in &mut viewport_query {
        let Some(camera) = viewport.camera else {
            continue;
        };
        let Ok(render_target) = camera_query.get(camera) else {
            viewport.camera = None;
            continue;
        };
        let size = match viewport.visual_box {
            VisualBox::ContentBox => computed_node.content_box(),
            VisualBox::PaddingBox => computed_node.padding_box(),
            VisualBox::BorderBox => computed_node.border_box(),
        }
        .size();

        let Some(image_handle) = render_target.as_image() else {
            continue;
        };
        let size = size.as_uvec2().max(UVec2::ONE).to_extents();
        if let Some(mut image) = images.get_mut(image_handle) {
            image.resize(size);
        } else {
            warn_once!(
                "Skipping ViewportNode render target resize for camera {camera:?}: image {:?} is missing from Assets<Image>.",
                image_handle.id()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_asset::Handle;
    use bevy_ecs::{system::RunSystemOnce, world::World};
    use bevy_math::Vec2;

    fn setup_viewport(size: Vec2) -> (World, Entity, Handle<Image>) {
        let mut world = World::new();
        #[cfg(feature = "bevy_picking")]
        world.init_resource::<bevy_picking::pointer::PointerMap>();
        let mut images = Assets::<Image>::default();
        let image = images.add(Image::default());
        world.insert_resource(images);
        let camera = world.spawn(RenderTarget::from(image.clone())).id();
        let viewport = world
            .spawn((
                ViewportNode::new(camera),
                ComputedNode {
                    size,
                    ..Default::default()
                },
            ))
            .id();
        (world, viewport, image)
    }

    #[test]
    fn viewport_resize_skips_removed_images() {
        let (mut world, viewport, image) = setup_viewport(Vec2::new(64., 32.));
        world.resource_mut::<Assets<Image>>().remove(&image);

        world
            .run_system_once(update_viewport_render_target_size)
            .unwrap();

        assert!(world
            .get::<ViewportNode>(viewport)
            .unwrap()
            .camera
            .is_some());
    }

    #[test]
    fn viewport_resize_uses_node_size() {
        for (size, expected) in [
            (Vec2::new(64., 32.), UVec2::new(64, 32)),
            (Vec2::ZERO, UVec2::ONE),
        ] {
            let (mut world, _, image) = setup_viewport(size);

            world
                .run_system_once(update_viewport_render_target_size)
                .unwrap();

            assert_eq!(
                world
                    .resource::<Assets<Image>>()
                    .get(&image)
                    .unwrap()
                    .size(),
                expected
            );
        }
    }
}
