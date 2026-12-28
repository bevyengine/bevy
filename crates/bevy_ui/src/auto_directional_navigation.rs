//! An automatic directional navigation system, powered by the [`AutoDirectionalNavigation`]
//! component.
//!
//! Unlike the navigation system provided by `bevy_input_focus`, the automatic directional
//! navigation system does not require specifying navigation edges. Just simply add the
//! [`AutoDirectionalNavigation`] component to your entities, and the system will automatically
//! calculate the navigation edges between entities based on screen position.
//!
//! [`AutoDirectionalNavigator`] replaces the manual directional navigation system
//! provided by the [`DirectionalNavigation`] system parameter from `bevy_input_focus`. The
//! [`AutoDirectionalNavigator`] will first navigate using manual override edges defined in the
//! [`DirectionalNavigationMap`](bevy_input_focus::directional_navigation::DirectionalNavigationMap).
//! If no manual overrides are defined, automatic navigation will occur between entities based on
//! screen position.
//!
//! If any resulting navigation behavior is undesired, [`AutoNavigationConfig`] can be tweaked or
//! manual overrides can be specified using the
//! [`DirectionalNavigationMap`](bevy_input_focus::directional_navigation::DirectionalNavigationMap).

use crate::{ComputedNode, ComputedUiTargetCamera, UiGlobalTransform};
use bevy_camera::visibility::InheritedVisibility;
use bevy_ecs::{prelude::*, system::SystemParam};
use bevy_math::{ops, CompassOctant, Dir2, Vec2};
use bevy_window::Window;

use bevy_input_focus::{
    directional_navigation::{
        AutoNavigationConfig, DirectionalNavigation, DirectionalNavigationError, FocusableArea,
    },
    navigator::find_best_candidate,
    AutoFocus, FocusCause, Focusable,
};

use bevy_reflect::{prelude::*, Reflect};

/// Marker component to enable automatic directional navigation to and from the entity.
///
/// Simply add this component to your UI entities so that the navigation algorithm will
/// consider this entity in its calculations:
///
/// ```rust
/// # use bevy_ecs::prelude::*;
/// # use bevy_ui::auto_directional_navigation::AutoDirectionalNavigation;
/// fn spawn_auto_nav_button(mut commands: Commands) {
///     commands.spawn((
///         // ... Button, Node, etc. ...
///         AutoDirectionalNavigation::default(), // That's it!
///     ));
/// }
/// ```
///
/// # Multi-Layer UIs and Z-Index
///
/// **Important**: Automatic navigation is currently **z-index agnostic** and treats
/// all entities with `AutoDirectionalNavigation` as a flat set, regardless of which UI layer
/// or z-index they belong to. This means navigation may jump between different layers (e.g.,
/// from a background menu to an overlay popup).
///
/// **Workarounds** for multi-layer UIs:
///
/// 1. **Per-layer manual edge generation**: Query entities by layer and call
///    [`auto_generate_navigation_edges()`](bevy_input_focus::directional_navigation::auto_generate_navigation_edges)
///    separately for each layer:
///    ```rust,ignore
///    for layer in &layers {
///        let nodes: Vec<FocusableArea> = query_layer(layer).collect();
///        auto_generate_navigation_edges(&mut nav_map, &nodes, &config);
///    }
///    ```
///
/// 2. **Manual cross-layer navigation**: Use
///    [`DirectionalNavigationMap::add_edge()`](bevy_input_focus::directional_navigation::DirectionalNavigationMap::add_edge)
///    to define explicit connections between layers (e.g., "Back" button to main menu).
///
/// 3. **Remove component when layer is hidden**: Dynamically add/remove
///    [`AutoDirectionalNavigation`] based on which layers are currently active.
///
/// See issue [#21679](https://github.com/bevyengine/bevy/issues/21679) for planned
/// improvements to layer-aware automatic navigation.
///
/// # Opting Out
///
/// To disable automatic navigation for specific entities:
///
/// - **Remove the component**: Simply don't add [`AutoDirectionalNavigation`] to entities
///   that should only use manual navigation edges.
/// - **Dynamically toggle**: Remove/insert the component at runtime to enable/disable
///   automatic navigation as needed.
///
/// Manual edges defined via [`DirectionalNavigationMap`](bevy_input_focus::directional_navigation::DirectionalNavigationMap)
/// will override any automatically calculated edges.
///
/// # Additional Requirements
///
/// Entities must also have:
/// - [`Focusable`] - automatically added as a required component
/// - [`ComputedNode`] - for size information
/// - [`UiGlobalTransform`] - for position information
///
/// These are automatically added by `bevy_ui` when you spawn UI entities.
///
/// # Custom UI Systems
///
/// For custom UI frameworks, you can call
/// [`auto_generate_navigation_edges`](bevy_input_focus::directional_navigation::auto_generate_navigation_edges)
/// directly in your own system instead of using this component.
#[derive(Component, Default, Debug, Clone, Copy, PartialEq, Reflect)]
#[require(Focusable)]
#[reflect(Component, Default, Debug, PartialEq, Clone)]
pub struct AutoDirectionalNavigation {
    /// Whether to also consider `TabIndex` for navigation order hints.
    /// Currently unused but reserved for future functionality.
    pub respect_tab_order: bool,
}

/// A system parameter for combining manual and auto navigation between focusable entities in a directional way.
/// This wraps the [`DirectionalNavigation`] system parameter provided by `bevy_input_focus` and
/// augments it with auto directional navigation.
/// To use, the [`DirectionalNavigationPlugin`](bevy_input_focus::directional_navigation::DirectionalNavigationPlugin)
/// must be added to the app.
#[derive(SystemParam, Debug)]
pub struct AutoDirectionalNavigator<'w, 's> {
    /// A system parameter for the manual directional navigation system provided by `bevy_input_focus`
    pub manual_directional_navigation: DirectionalNavigation<'w, 's>,
    /// Configuration for the automated portion of the navigation algorithm.
    pub config: Res<'w, AutoNavigationConfig>,
    /// The entities which can possibly be navigated to automatically.
    navigable_entities_query: Query<
        'w,
        's,
        (
            Entity,
            &'static ComputedUiTargetCamera,
            &'static ComputedNode,
            &'static UiGlobalTransform,
            &'static InheritedVisibility,
            Has<AutoFocus>,
        ),
        (With<AutoDirectionalNavigation>, With<Focusable>),
    >,
    /// A query used to get the target camera and the [`FocusableArea`] for a given entity to be used in automatic navigation.
    camera_and_focusable_area_query: Query<
        'w,
        's,
        (
            Entity,
            &'static ComputedUiTargetCamera,
            &'static ComputedNode,
            &'static UiGlobalTransform,
        ),
        With<AutoDirectionalNavigation>,
    >,
    focusable_query: Query<'w, 's, (), (With<Focusable>, Without<Window>)>,
}

impl<'w, 's> AutoDirectionalNavigator<'w, 's> {
    /// Returns the current input focus
    pub fn input_focus(&mut self) -> Option<Entity> {
        self.manual_directional_navigation.focus.get()
    }

    /// Tries to find the neighbor in a given direction from the given entity. Assumes the entity is valid.
    ///
    /// Returns a neighbor if successful.
    /// Returns None if there is no neighbor in the requested direction.
    pub fn navigate(
        &mut self,
        direction: CompassOctant,
    ) -> Result<Entity, DirectionalNavigationError> {
        if let Some(current_focus) = self.input_focus() {
            // Respect manual edges first
            match self.manual_directional_navigation.navigate(direction) {
                Ok(new_focus) => {
                    self.manual_directional_navigation
                        .focus
                        .set(new_focus, FocusCause::Navigated);
                    Ok(new_focus)
                }
                Err(DirectionalNavigationError::NoNeighborInDirection { .. }) => {
                    let next_focus = if let Some((target_camera, origin)) =
                        self.entity_to_camera_and_focusable_area(current_focus)
                    {
                        find_best_candidate(
                            &origin,
                            direction,
                            &self.get_navigable_nodes(target_camera),
                            &self.config,
                        )
                    } else if !self.focusable_query.contains(current_focus) {
                        self.find_fallback_focus(direction)
                    } else {
                        None
                    };

                    if let Some(new_focus) = next_focus {
                        self.manual_directional_navigation
                            .focus
                            .set(new_focus, FocusCause::Navigated);
                        Ok(new_focus)
                    } else {
                        Err(DirectionalNavigationError::NoNeighborInDirection {
                            current_focus,
                            direction,
                        })
                    }
                }
                err => err,
            }
        } else if let Some(new_focus) = self.find_fallback_focus(direction) {
            self.manual_directional_navigation
                .focus
                .set(new_focus, FocusCause::Navigated);
            Ok(new_focus)
        } else {
            Err(DirectionalNavigationError::NoFocus)
        }
    }

    fn find_fallback_focus(&self, direction: CompassOctant) -> Option<Entity> {
        let dir = Dir2::from(direction).as_vec2() * Vec2::new(1.0, -1.0);

        self.navigable_entities_query
            .iter()
            .filter_map(
                |(
                    entity,
                    computed_target_camera,
                    computed,
                    transform,
                    inherited_visibility,
                    has_auto_focus,
                )| {
                    if computed.is_empty()
                        || !inherited_visibility.get()
                        || computed_target_camera.get().is_none()
                    {
                        return None;
                    }
                    let position = transform.affine().translation * computed.inverse_scale_factor();
                    if !position.is_finite() {
                        return None;
                    }
                    Some((entity, has_auto_focus, position.dot(dir), position))
                },
            )
            .max_by(
                |&(a_entity, a_auto, a_proj, a_pos), &(b_entity, b_auto, b_proj, b_pos)| {
                    a_auto
                        .cmp(&b_auto)
                        .then_with(|| a_proj.total_cmp(&b_proj))
                        .then_with(|| b_pos.y.total_cmp(&a_pos.y))
                        .then_with(|| b_pos.x.total_cmp(&a_pos.x))
                        .then_with(|| b_entity.cmp(&a_entity))
                },
            )
            .map(|(entity, ..)| entity)
    }

    /// Returns a vec of [`FocusableArea`] representing nodes that are eligible to be automatically navigated to.
    /// The camera of any navigable nodes will equal the desired `target_camera`.
    fn get_navigable_nodes(&self, target_camera: Entity) -> Vec<FocusableArea> {
        self.navigable_entities_query
            .iter()
            .filter_map(
                |(entity, computed_target_camera, computed, transform, inherited_visibility, _)| {
                    // Skip hidden or zero-size nodes
                    if computed.is_empty() || !inherited_visibility.get() {
                        return None;
                    }
                    // Accept nodes that have the same target camera as the desired target camera
                    if let Some(tc) = computed_target_camera.get()
                        && tc == target_camera
                    {
                        let (scale, rotation, translation) = transform.to_scale_angle_translation();
                        let scaled_size = computed.size() * computed.inverse_scale_factor() * scale;
                        let rotated_size = get_rotated_bounds(scaled_size, rotation);
                        Some(FocusableArea {
                            entity,
                            position: translation * computed.inverse_scale_factor(),
                            size: rotated_size,
                        })
                    } else {
                        // The node either does not have a target camera or it is not the same as the desired one.
                        None
                    }
                },
            )
            .collect()
    }

    /// Gets the target camera and the [`FocusableArea`] of the provided entity, if it exists.
    ///
    /// Returns None if there was a [`QueryEntityError`](bevy_ecs::query::QueryEntityError) or
    /// if the entity does not have a target camera.
    fn entity_to_camera_and_focusable_area(
        &self,
        entity: Entity,
    ) -> Option<(Entity, FocusableArea)> {
        self.camera_and_focusable_area_query.get(entity).map_or(
            None,
            |(entity, computed_target_camera, computed, transform)| {
                if let Some(target_camera) = computed_target_camera.get() {
                    let (scale, rotation, translation) = transform.to_scale_angle_translation();
                    let scaled_size = computed.size() * computed.inverse_scale_factor() * scale;
                    let rotated_size = get_rotated_bounds(scaled_size, rotation);
                    Some((
                        target_camera,
                        FocusableArea {
                            entity,
                            position: translation * computed.inverse_scale_factor(),
                            size: rotated_size,
                        },
                    ))
                } else {
                    None
                }
            },
        )
    }
}

/// Util used to get the resulting bounds of a UI entity after applying its rotation.
///
/// This is necessary to apply because navigation should only use the final screen position
/// of an entity in automatic navigation calculations. These bounds are used as the entity's size in
/// [`FocusableArea`].
fn get_rotated_bounds(size: Vec2, rotation: f32) -> Vec2 {
    if rotation == 0.0 {
        return size;
    }
    let cos_r = ops::cos(rotation).abs();
    let sin_r = ops::sin(rotation).abs();
    Vec2::new(
        size.x * cos_r + size.y * sin_r,
        size.x * sin_r + size.y * cos_r,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::App;
    use bevy_ecs::system::RunSystemOnce;
    use bevy_input_focus::{
        directional_navigation::DirectionalNavigationPlugin, AcquireFocus, FocusGained, InputFocus,
        InputFocusPlugin,
    };
    use bevy_window::PrimaryWindow;

    fn setup_nav_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((InputFocusPlugin, DirectionalNavigationPlugin));
        let camera = app.world_mut().spawn_empty().id();
        (app, camera)
    }

    fn spawn_nav_node(world: &mut World, camera: Entity, position: Vec2) -> Entity {
        world
            .spawn((
                AutoDirectionalNavigation::default(),
                ComputedUiTargetCamera {
                    camera: Some(camera),
                },
                ComputedNode {
                    size: Vec2::splat(50.0),
                    ..Default::default()
                },
                UiGlobalTransform::from_translation(position),
                InheritedVisibility::VISIBLE,
            ))
            .id()
    }

    fn navigate_once(
        world: &mut World,
        direction: CompassOctant,
    ) -> Result<Entity, DirectionalNavigationError> {
        world
            .run_system_once(move |mut navigator: AutoDirectionalNavigator| {
                navigator.navigate(direction)
            })
            .unwrap()
    }

    #[test]
    fn auto_directional_navigation_is_focusable_without_tab_index() {
        let mut app = App::new();
        app.add_plugins(InputFocusPlugin);
        let window = app.world_mut().spawn(Window::default()).id();
        let directional = app
            .world_mut()
            .spawn(AutoDirectionalNavigation::default())
            .id();

        assert!(app.world().entity(directional).contains::<Focusable>());
        app.world_mut().trigger(AcquireFocus {
            focused_entity: directional,
            window,
        });

        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(directional)
        );
    }

    #[test]
    fn navigate_without_focus_picks_farthest_in_direction() {
        let (mut app, camera) = setup_nav_app();
        let world = app.world_mut();
        let bottom_right = spawn_nav_node(world, camera, Vec2::new(200.0, 200.0));
        let bottom_left = spawn_nav_node(world, camera, Vec2::new(100.0, 200.0));
        let top_right = spawn_nav_node(world, camera, Vec2::new(200.0, 100.0));
        let top_left = spawn_nav_node(world, camera, Vec2::new(100.0, 100.0));

        let cases = [
            (CompassOctant::North, top_left),
            (CompassOctant::NorthEast, top_right),
            (CompassOctant::East, top_right),
            (CompassOctant::SouthEast, bottom_right),
            (CompassOctant::South, bottom_left),
            (CompassOctant::SouthWest, bottom_left),
            (CompassOctant::West, top_left),
            (CompassOctant::NorthWest, top_left),
        ];

        for (direction, expected) in cases {
            world.resource_mut::<InputFocus>().clear();
            let result = navigate_once(world, direction);
            assert_eq!(result, Ok(expected), "direction {direction:?}");
            assert_eq!(
                world.resource::<InputFocus>().get(),
                Some(expected),
                "focus after {direction:?}"
            );
        }
    }

    #[test]
    fn navigate_without_focus_prefers_autofocus() {
        let (mut app, camera) = setup_nav_app();
        let world = app.world_mut();
        let _farther_regular = spawn_nav_node(world, camera, Vec2::new(500.0, 100.0));
        let auto_west = spawn_nav_node(world, camera, Vec2::new(100.0, 100.0));
        world.entity_mut(auto_west).insert(AutoFocus);

        world.resource_mut::<InputFocus>().clear();
        assert_eq!(navigate_once(world, CompassOctant::East), Ok(auto_west));

        let auto_east = spawn_nav_node(world, camera, Vec2::new(200.0, 100.0));
        world.entity_mut(auto_east).insert(AutoFocus);

        world.resource_mut::<InputFocus>().clear();
        assert_eq!(navigate_once(world, CompassOctant::East), Ok(auto_east));

        world.resource_mut::<InputFocus>().clear();
        assert_eq!(navigate_once(world, CompassOctant::West), Ok(auto_west));
    }

    #[test]
    fn navigate_without_focus_skips_ineligible_nodes() {
        let (mut app, camera) = setup_nav_app();
        let world = app.world_mut();

        let hidden_auto = spawn_nav_node(world, camera, Vec2::new(400.0, 100.0));
        world
            .entity_mut(hidden_auto)
            .insert((AutoFocus, InheritedVisibility::HIDDEN));

        world.spawn((
            AutoDirectionalNavigation::default(),
            ComputedUiTargetCamera {
                camera: Some(camera),
            },
            ComputedNode::DEFAULT,
            UiGlobalTransform::from_translation(Vec2::new(500.0, 100.0)),
            InheritedVisibility::VISIBLE,
        ));

        world.spawn((
            AutoDirectionalNavigation::default(),
            ComputedUiTargetCamera::default(),
            ComputedNode {
                size: Vec2::splat(50.0),
                ..Default::default()
            },
            UiGlobalTransform::from_translation(Vec2::new(600.0, 100.0)),
            InheritedVisibility::VISIBLE,
        ));

        spawn_nav_node(world, camera, Vec2::NAN);

        let valid = spawn_nav_node(world, camera, Vec2::new(100.0, 100.0));

        world.resource_mut::<InputFocus>().clear();
        assert_eq!(navigate_once(world, CompassOctant::East), Ok(valid));
    }

    #[test]
    fn navigate_without_focus_returns_no_focus_when_no_candidates() {
        let (mut app, camera) = setup_nav_app();
        assert_eq!(
            navigate_once(app.world_mut(), CompassOctant::East),
            Err(DirectionalNavigationError::NoFocus)
        );
        assert_eq!(app.world().resource::<InputFocus>().get(), None);

        let hidden = spawn_nav_node(app.world_mut(), camera, Vec2::new(100.0, 100.0));
        app.world_mut()
            .entity_mut(hidden)
            .insert(InheritedVisibility::HIDDEN);
        assert_eq!(
            navigate_once(app.world_mut(), CompassOctant::East),
            Err(DirectionalNavigationError::NoFocus)
        );
        assert_eq!(app.world().resource::<InputFocus>().get(), None);
    }

    #[test]
    fn navigate_continues_normally_after_focus_recovery() {
        #[derive(Resource, Default)]
        struct ObservedCauses(Vec<(Entity, FocusCause)>);

        let (mut app, camera) = setup_nav_app();
        app.init_resource::<ObservedCauses>();
        app.add_observer(
            |event: On<FocusGained>, mut observed: ResMut<ObservedCauses>| {
                observed.0.push((event.entity, event.cause));
            },
        );

        let left = spawn_nav_node(app.world_mut(), camera, Vec2::new(100.0, 100.0));
        let right = spawn_nav_node(app.world_mut(), camera, Vec2::new(200.0, 100.0));

        assert_eq!(
            navigate_once(app.world_mut(), CompassOctant::West),
            Ok(left)
        );
        app.update();

        assert_eq!(
            app.world().resource::<ObservedCauses>().0,
            vec![(left, FocusCause::Navigated)]
        );

        assert_eq!(
            navigate_once(app.world_mut(), CompassOctant::East),
            Ok(right)
        );
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(right));
    }

    #[test]
    fn navigate_recovers_focus_from_non_focusable_current_focus() {
        let (mut app, camera) = setup_nav_app();
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        let west = spawn_nav_node(app.world_mut(), camera, Vec2::new(100.0, 100.0));
        let east = spawn_nav_node(app.world_mut(), camera, Vec2::new(200.0, 100.0));

        app.update();
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(window));

        assert_eq!(
            navigate_once(app.world_mut(), CompassOctant::East),
            Ok(east)
        );
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(east));

        let manual_only = app.world_mut().spawn(Focusable).id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(manual_only, FocusCause::Navigated);
        assert_eq!(
            navigate_once(app.world_mut(), CompassOctant::East),
            Err(DirectionalNavigationError::NoNeighborInDirection {
                current_focus: manual_only,
                direction: CompassOctant::East,
            })
        );
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(manual_only)
        );

        app.world_mut().entity_mut(manual_only).despawn();
        assert_eq!(
            navigate_once(app.world_mut(), CompassOctant::West),
            Ok(west)
        );
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(west));
    }
}
