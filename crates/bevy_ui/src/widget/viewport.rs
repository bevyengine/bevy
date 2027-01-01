use crate::{ComputedNode, Node, VisualBox};
#[cfg(feature = "bevy_picking")]
use crate::{ComputedUiTargetCamera, UiGlobalTransform};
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
    system::{Commands, Local, Res},
};
use bevy_image::{Image, ToExtents};
use bevy_log::warn_once;
use bevy_math::UVec2;
#[cfg(feature = "bevy_picking")]
use bevy_picking::{
    events::PointerState,
    hover::HoverMap,
    pointer::{Location, PointerAction, PointerId, PointerInput, PointerLocation},
};
use bevy_reflect::Reflect;
#[cfg(feature = "bevy_picking")]
use bevy_time::{Real, Time};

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
            visual_box: VisualBox::PaddingBox,
        }
    }
}

#[cfg(feature = "bevy_picking")]
/// Handles viewport picking logic.
///
/// Viewport entities that are being hovered or dragged will have all pointer inputs sent to them.
/// Hovering is known one frame after the input that caused it, so the inputs of a pointer that is
/// on no viewport are kept for a frame.
pub fn viewport_picking(
    mut commands: Commands,
    mut viewport_query: Query<(
        Entity,
        &mut ViewportNode,
        &PointerId,
        &mut PointerLocation,
        &ComputedNode,
        &UiGlobalTransform,
        &ComputedUiTargetCamera,
    )>,
    camera_query: Query<(&Camera, &RenderTarget)>,
    hover_map: Res<HoverMap>,
    pointer_state: Res<PointerState>,
    mut pointer_inputs: MessageReader<PointerInput>,
    mut waiting_inputs: Local<Vec<PointerInput>>,
    time: Res<Time<Real>>,
) {
    use bevy_camera::NormalizedRenderTarget;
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

    let mut inputs = core::mem::take(&mut *waiting_inputs);
    for input in pointer_inputs.read() {
        if !viewport_picks.values().any(|id| *id == input.pointer_id) {
            waiting_inputs.push(input.clone());
        }
        inputs.push(input.clone());
    }

    for (
        viewport_entity,
        mut viewport,
        &viewport_pointer_id,
        mut viewport_pointer_location,
        computed_node,
        global_transform,
        ui_target_camera,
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
        let Some(target_size) = camera.logical_target_size() else {
            continue;
        };

        let visual_box = match viewport.visual_box {
            VisualBox::ContentBox => computed_node.content_box(),
            VisualBox::PaddingBox => computed_node.padding_box(),
            VisualBox::BorderBox => computed_node.border_box(),
        };

        let Some((ui_camera, _)) = ui_target_camera
            .get()
            .and_then(|entity| camera_query.get(entity).ok())
        else {
            continue;
        };

        let Some(target @ NormalizedRenderTarget::Image(_)) = render_target.normalize(None) else {
            continue;
        };

        let window_to_node = global_transform.inverse();
        let node_to_target = target_size / visual_box.size();
        let scale_factor = ui_camera.target_scaling_factor().unwrap_or(1.);

        for input in inputs
            .iter()
            .filter(|input| &input.pointer_id == pick_pointer_id)
        {
            let mut pointer_pos = input.location.position * scale_factor;
            if let Some(ui_viewport) = ui_camera.physical_viewport_rect() {
                pointer_pos -= ui_viewport.min.as_vec2();
            }
            let position =
                (window_to_node.transform_point2(pointer_pos) - visual_box.min) * node_to_target;
            let action = match input.action {
                PointerAction::Move { delta } => PointerAction::Move {
                    delta: window_to_node.transform_vector2(delta * scale_factor) * node_to_target,
                },
                action => action,
            };

            let location = Location {
                position,
                target: target.clone(),
            };
            viewport_pointer_location.location = Some(location.clone());

            commands.write_message(PointerInput {
                location,
                pointer_id: viewport_pointer_id,
                action,
                timestamp: time.elapsed(),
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
        .size()
        .as_uvec2()
        .max(UVec2::ONE);
        let Some(image_handle) = render_target.as_image() else {
            continue;
        };
        if let Some(mut image) = images.get_mut(image_handle) {
            if image.size() != size {
                image.resize(size.to_extents());
            }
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

    #[cfg(feature = "bevy_picking")]
    mod picking {
        use super::*;
        use crate::{picking_backend::UiPickingPlugin, stack::ui_stack_system, UiStack};
        use bevy_app::{App, First, PostUpdate, PreUpdate};
        use bevy_camera::{
            visibility::InheritedVisibility, ImageRenderTarget, RenderTargetInfo, Viewport,
        };
        use bevy_ecs::{query::With, resource::Resource, schedule::IntoScheduleConfigs};
        use bevy_input::{
            mouse::{MouseButton, MouseButtonInput},
            touch::{TouchInput, TouchPhase},
            ButtonState,
        };
        use bevy_picking::{
            input::PointerInputPlugin, InteractionPlugin, PickingPlugin, PickingSystems,
        };
        use bevy_window::{PrimaryWindow, RawCursorMoved, Window, WindowEvent};

        const SCALE: f32 = 2.0;

        #[derive(Debug, PartialEq)]
        enum Action {
            Move(f32, f32),
            Press,
            Release,
        }

        #[derive(Resource, Default)]
        struct Received(Vec<PointerInput>);

        fn camera(size: UVec2) -> Camera {
            let mut camera = Camera::default();
            camera.computed.target_info = Some(RenderTargetInfo {
                physical_size: size,
                scale_factor: SCALE,
            });
            camera
        }

        /// An app with two viewports side by side, each 100 by 100 logical pixels.
        fn app() -> (App, [Entity; 2]) {
            let mut app = App::new();
            app.add_plugins((
                PickingPlugin,
                PointerInputPlugin,
                InteractionPlugin,
                UiPickingPlugin,
            ))
            .init_resource::<UiStack>()
            .init_resource::<Received>()
            .init_resource::<Time<Real>>()
            .add_message::<WindowEvent>()
            .add_message::<TouchInput>()
            .add_systems(First, viewport_picking.in_set(PickingSystems::PostInput))
            .add_systems(
                PreUpdate,
                |mut inputs: MessageReader<PointerInput>, mut received: ResMut<Received>| {
                    received.0.extend(inputs.read().cloned());
                },
            )
            .add_systems(PostUpdate, ui_stack_system);
            let mut window = Window::default();
            window.resolution.set_scale_factor_override(Some(SCALE));
            app.world_mut().spawn((window, PrimaryWindow));
            let ui_camera = app.world_mut().spawn(camera(UVec2::new(400, 200))).id();
            let viewports = [100.0, 300.0].map(|x| {
                let target = ImageRenderTarget {
                    handle: Handle::default(),
                    scale_factor: SCALE,
                };
                let camera = app
                    .world_mut()
                    .spawn((camera(UVec2::new(200, 100)), RenderTarget::Image(target)))
                    .id();
                app.world_mut()
                    .spawn((
                        ViewportNode::new(camera),
                        ComputedNode {
                            size: Vec2::splat(200.0),
                            ..Default::default()
                        },
                        UiGlobalTransform::from_xy(x, 100.0),
                        InheritedVisibility::VISIBLE,
                        ComputedUiTargetCamera {
                            camera: Some(ui_camera),
                        },
                    ))
                    .id()
            });
            app.update();
            (app, viewports)
        }

        fn window(app: &mut App) -> Entity {
            let world = app.world_mut();
            world
                .query_filtered::<Entity, With<Window>>()
                .single(world)
                .unwrap()
        }

        fn move_mouse(app: &mut App, position: Vec2) {
            let event = WindowEvent::CursorMoved(RawCursorMoved {
                window: window(app),
                physical_position: (position * SCALE).as_dvec2(),
            });
            app.world_mut().write_message(event);
        }

        fn press_mouse(app: &mut App) {
            let event = WindowEvent::MouseButtonInput(MouseButtonInput {
                button: MouseButton::Left,
                state: ButtonState::Pressed,
                window: window(app),
                timestamp: Default::default(),
            });
            app.world_mut().write_message(event);
        }

        fn touch(app: &mut App, id: u64, phase: TouchPhase, position: Vec2) {
            let event = WindowEvent::TouchInput(TouchInput {
                phase,
                position,
                window: window(app),
                force: None,
                id,
                timestamp: Default::default(),
            });
            app.world_mut().write_message(event);
        }

        fn received(app: &App, viewport: Entity) -> Vec<(Action, Vec2)> {
            let id = app.world().get::<PointerId>(viewport).unwrap();
            app.world()
                .resource::<Received>()
                .0
                .iter()
                .filter(|input| input.pointer_id == *id)
                .map(|input| {
                    let action = match input.action {
                        PointerAction::Move { delta } => {
                            let delta = delta.round();
                            Action::Move(delta.x, delta.y)
                        }
                        PointerAction::Press(_) => Action::Press,
                        PointerAction::Release(_) => Action::Release,
                        action => panic!("{action:?}"),
                    };
                    (action, input.location.position.round())
                })
                .collect()
        }

        #[test]
        fn a_viewport_receives_a_touch_from_press_to_release() {
            let (mut app, [viewport, _]) = app();
            touch(&mut app, 1, TouchPhase::Started, Vec2::new(20.0, 40.0));
            app.update();
            touch(&mut app, 1, TouchPhase::Moved, Vec2::new(30.0, 40.0));
            app.update();
            touch(&mut app, 1, TouchPhase::Ended, Vec2::new(30.0, 40.0));
            app.update();
            app.update();
            assert_eq!(
                received(&app, viewport),
                [
                    (Action::Press, Vec2::new(20.0, 20.0)),
                    (Action::Move(10.0, 0.0), Vec2::new(30.0, 20.0)),
                    (Action::Release, Vec2::new(30.0, 20.0)),
                ]
            );
        }

        #[test]
        fn two_viewports_receive_a_touch_each() {
            let (mut app, viewports) = app();
            for (id, x) in [(1, 20.0), (2, 120.0)] {
                touch(&mut app, id, TouchPhase::Started, Vec2::new(x, 40.0));
                app.update();
            }
            for (id, x) in [(1, 30.0), (2, 130.0)] {
                touch(&mut app, id, TouchPhase::Moved, Vec2::new(x, 40.0));
            }
            app.update();
            for viewport in viewports {
                assert_eq!(
                    received(&app, viewport),
                    [
                        (Action::Press, Vec2::new(20.0, 20.0)),
                        (Action::Move(10.0, 0.0), Vec2::new(30.0, 20.0)),
                    ]
                );
            }
        }

        #[test]
        fn a_viewport_receives_a_press_from_the_frame_the_mouse_enters() {
            let (mut app, [viewport, _]) = app();
            move_mouse(&mut app, Vec2::new(20.0, 40.0));
            press_mouse(&mut app);
            app.update();
            app.update();
            app.update();
            assert_eq!(
                received(&app, viewport),
                [
                    (Action::Move(20.0, 20.0), Vec2::new(20.0, 20.0)),
                    (Action::Press, Vec2::new(20.0, 20.0)),
                ]
            );
        }

        #[test]
        fn a_drag_into_another_viewport_reaches_both() {
            let (mut app, viewports) = app();
            move_mouse(&mut app, Vec2::new(20.0, 40.0));
            press_mouse(&mut app);
            for x in [40.0, 120.0, 130.0] {
                app.update();
                move_mouse(&mut app, Vec2::new(x, 40.0));
            }
            app.update();
            app.update();
            for (viewport, x) in viewports.into_iter().zip([130.0, 30.0]) {
                assert_eq!(
                    received(&app, viewport).last(),
                    Some(&(Action::Move(10.0, 0.0), Vec2::new(x, 20.0)))
                );
            }
        }

        #[test]
        fn a_viewport_is_picked_in_the_render_target_of_its_camera() {
            let (mut app, [viewport, _]) = app();
            let camera = app.world().get::<ViewportNode>(viewport).unwrap().camera;
            let mut camera = app.world_mut().entity_mut(camera.unwrap());
            camera.get_mut::<Camera>().unwrap().viewport = Some(Viewport {
                physical_position: UVec2::new(100, 0),
                physical_size: UVec2::new(100, 100),
                ..Default::default()
            });
            let target = camera.get::<RenderTarget>().unwrap().normalize(None);
            move_mouse(&mut app, Vec2::new(20.0, 40.0));
            app.update();
            app.update();
            assert_eq!(
                received(&app, viewport),
                [(Action::Move(20.0, 20.0), Vec2::new(20.0, 20.0))]
            );
            let location = app.world().get::<PointerLocation>(viewport).unwrap();
            assert_eq!(location.location().map(|l| l.target.clone()), target);
        }
    }
}
