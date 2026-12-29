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

use crate::{ComputedNode, ComputedUiTargetCamera, DefaultUiCamera, UiGlobalTransform};
use bevy_ecs::{prelude::*, system::SystemParam};
use bevy_math::{ops, CompassOctant, Dir2, Vec2};
use bevy_window::Window;

use bevy_input_focus::{
    directional_navigation::{
        AutoNavigationConfig, DirectionalNavigation, DirectionalNavigationError, FocusableArea,
    },
    navigator::find_best_candidate,
    AutoFocus, FocusCause, FocusCheck, Focusable,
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
    /// Filters out entities which may not receive focus.
    focus_check: FocusCheck<'w, 's>,
    /// The entities which can possibly be navigated to automatically.
    navigable_entities_query: Query<
        'w,
        's,
        (
            Entity,
            &'static ComputedUiTargetCamera,
            &'static ComputedNode,
            &'static UiGlobalTransform,
            Has<AutoFocus>,
        ),
        With<AutoDirectionalNavigation>,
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
    /// The default camera that root UI nodes without an explicit target camera are rendered by.
    ///
    /// Used to prioritize which camera's UI receives focus when it has to be recovered from scratch.
    default_ui_camera: DefaultUiCamera<'w, 's>,
    windows: Query<'w, 's, (), With<Window>>,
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
            let hidden = self.focus_check.is_hidden(current_focus);
            // Respect manual edges first
            match self.manual_directional_navigation.navigate(direction) {
                Ok(new_focus) => {
                    self.manual_directional_navigation
                        .focus
                        .set(new_focus, FocusCause::Navigated);
                    Ok(new_focus)
                }
                // A blocked edge doesn't hold focus that can't be seen.
                Err(err)
                    if hidden
                        || matches!(
                            err,
                            DirectionalNavigationError::NoNeighborInDirection { .. }
                        ) =>
                {
                    let next_focus = if hidden || self.windows.contains(current_focus) {
                        self.find_fallback_focus(direction)
                    } else if let Some((target_camera, origin)) =
                        self.entity_to_camera_and_focusable_area(current_focus)
                    {
                        find_best_candidate(
                            &origin,
                            direction,
                            &self.get_navigable_nodes(target_camera),
                            &self.config,
                        )
                    } else if !self.focus_check.can_focus(current_focus) {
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

    /// Searches for an entity to focus when navigation has no usable current focus to start from.
    ///
    /// Entities rendered by the default UI camera are prioritized so focus is recovered into the
    /// main UI in split-screen setups. If the default UI camera has no eligible entities (or there
    /// is no default UI camera), entities rendered by any camera are considered.
    ///
    /// Within the chosen camera priority tier, [`AutoFocus`] entities take priority. Otherwise,
    /// the entity whose oriented bounds extend farthest in `direction` wins, with ties broken in
    /// reading order.
    fn find_fallback_focus(&self, direction: CompassOctant) -> Option<Entity> {
        let dir = Dir2::from(direction).as_vec2() * Vec2::new(1.0, -1.0);
        let default_camera = self.default_ui_camera.get();

        self.navigable_entities_query
            .iter()
            .filter_map(
                |(entity, computed_target_camera, computed, transform, has_auto_focus)| {
                    let camera = computed_target_camera.get()?;
                    if computed.is_empty() || !self.focus_check.can_focus(entity) {
                        return None;
                    }
                    let is_default_camera = default_camera == Some(camera);
                    let affine = transform.affine();
                    let inv_scale = computed.inverse_scale_factor();
                    let position = affine.translation * inv_scale;
                    let half_size = computed.size() * (inv_scale * 0.5);
                    let extent_x = (affine.matrix2.x_axis * half_size.x).dot(dir).abs();
                    let extent_y = (affine.matrix2.y_axis * half_size.y).dot(dir).abs();
                    let projection = position.dot(dir) + extent_x + extent_y;
                    if !position.is_finite() || !projection.is_finite() {
                        return None;
                    }
                    Some((
                        entity,
                        is_default_camera,
                        has_auto_focus,
                        projection,
                        position,
                    ))
                },
            )
            .max_by(
                |&(a_entity, a_default, a_auto, a_proj, a_pos),
                 &(b_entity, b_default, b_auto, b_proj, b_pos)| {
                    a_default
                        .cmp(&b_default)
                        .then_with(|| a_auto.cmp(&b_auto))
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
            .filter_map(|(entity, computed_target_camera, computed, transform, _)| {
                // Skip hidden or zero-size nodes
                if computed.is_empty() || !self.focus_check.can_focus(entity) {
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
            })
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
    use bevy_camera::{visibility::InheritedVisibility, Camera, RenderTarget};
    use bevy_ecs::system::RunSystemOnce;
    use bevy_input_focus::{
        directional_navigation::{DirectionalNavigationMap, DirectionalNavigationPlugin},
        AcquireFocus, FocusGained, InputFocus, InputFocusPlugin,
    };
    use bevy_math::Affine2;
    use bevy_window::{PrimaryWindow, WindowRef};

    use crate::IsDefaultUiCamera;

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

        world.spawn((
            AutoDirectionalNavigation::default(),
            ComputedUiTargetCamera {
                camera: Some(camera),
            },
            ComputedNode {
                size: Vec2::new(f32::INFINITY, 50.0),
                ..Default::default()
            },
            UiGlobalTransform::from_translation(Vec2::new(100.0, 100.0)),
            InheritedVisibility::VISIBLE,
        ));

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

    #[test]
    fn navigate_recovers_focus_from_hidden_manual_only_focus() {
        let (mut app, camera) = setup_nav_app();
        let east = spawn_nav_node(app.world_mut(), camera, Vec2::new(200.0, 100.0));
        let manual_only = app
            .world_mut()
            .spawn((Focusable, InheritedVisibility::VISIBLE))
            .id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(manual_only, FocusCause::Navigated);

        // While visible, navigating away from a manual-only node is left to the manual map.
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

        app.world_mut()
            .entity_mut(manual_only)
            .insert(InheritedVisibility::HIDDEN);
        assert_eq!(
            navigate_once(app.world_mut(), CompassOctant::East),
            Ok(east)
        );
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(east));
    }

    #[test]
    fn navigate_recovers_focus_from_hidden_auto_navigable_focus() {
        let (mut app, hidden_camera) = setup_nav_app();
        let visible_camera = app.world_mut().spawn_empty().id();
        let visible = spawn_nav_node(app.world_mut(), visible_camera, Vec2::new(100.0, 100.0));
        let hidden = spawn_nav_node(app.world_mut(), hidden_camera, Vec2::new(100.0, 100.0));
        app.world_mut()
            .entity_mut(hidden)
            .insert(InheritedVisibility::HIDDEN);
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(hidden, FocusCause::Navigated);

        assert_eq!(
            navigate_once(app.world_mut(), CompassOctant::East),
            Ok(visible)
        );
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(visible));
    }

    #[test]
    fn blocked_edge_does_not_hold_hidden_focus() {
        let (mut app, camera) = setup_nav_app();
        let visible = spawn_nav_node(app.world_mut(), camera, Vec2::new(100.0, 100.0));
        let hidden = spawn_nav_node(app.world_mut(), camera, Vec2::new(200.0, 100.0));
        app.world_mut()
            .entity_mut(hidden)
            .insert(InheritedVisibility::HIDDEN);
        app.world_mut()
            .resource_mut::<DirectionalNavigationMap>()
            .block_edge(hidden, CompassOctant::East);
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(hidden, FocusCause::Navigated);

        assert_eq!(
            navigate_once(app.world_mut(), CompassOctant::East),
            Ok(visible)
        );
    }

    #[test]
    fn navigate_without_focus_stays_on_default_ui_camera() {
        let (mut app, _) = setup_nav_app();
        let world = app.world_mut();
        let primary = world
            .spawn((
                Camera::default(),
                RenderTarget::Window(WindowRef::Primary),
                IsDefaultUiCamera,
            ))
            .id();
        let secondary = world
            .spawn((Camera::default(), RenderTarget::Window(WindowRef::Primary)))
            .id();
        let farther_on_secondary = spawn_nav_node(world, secondary, Vec2::new(500.0, 100.0));
        let on_primary = spawn_nav_node(world, primary, Vec2::new(100.0, 100.0));

        // An explicit IsDefaultUiCamera wins.
        world.resource_mut::<InputFocus>().clear();
        assert_eq!(navigate_once(world, CompassOctant::East), Ok(on_primary));

        // Without the marker, the camera with the highest order targeting the primary window is used.
        world.entity_mut(primary).remove::<IsDefaultUiCamera>();
        world.entity_mut(secondary).insert(Camera {
            order: 1,
            ..Default::default()
        });
        world.resource_mut::<InputFocus>().clear();
        assert_eq!(
            navigate_once(world, CompassOctant::East),
            Ok(farther_on_secondary)
        );

        // Without any camera, nodes rendered by any camera are eligible.
        world.entity_mut(primary).remove::<Camera>();
        world.entity_mut(secondary).remove::<Camera>();
        world.resource_mut::<InputFocus>().clear();
        assert_eq!(navigate_once(world, CompassOctant::West), Ok(on_primary));
    }

    #[test]
    fn navigate_without_focus_falls_back_when_default_camera_has_no_nodes() {
        let (mut app, _) = setup_nav_app();
        let world = app.world_mut();
        let primary = world
            .spawn((
                Camera::default(),
                RenderTarget::Window(WindowRef::Primary),
                IsDefaultUiCamera,
            ))
            .id();
        let secondary = world
            .spawn((Camera::default(), RenderTarget::Window(WindowRef::Primary)))
            .id();
        let on_primary = spawn_nav_node(world, primary, Vec2::new(100.0, 100.0));
        let auto_on_secondary = spawn_nav_node(world, secondary, Vec2::new(500.0, 100.0));
        world.entity_mut(auto_on_secondary).insert(AutoFocus);

        // The default UI camera wins over an AutoFocus node on another camera.
        world.resource_mut::<InputFocus>().clear();
        assert_eq!(navigate_once(world, CompassOctant::East), Ok(on_primary));

        // When the default UI camera has no eligible nodes, recover on the secondary camera.
        world
            .entity_mut(on_primary)
            .insert(InheritedVisibility::HIDDEN);
        world.resource_mut::<InputFocus>().clear();
        assert_eq!(
            navigate_once(world, CompassOctant::East),
            Ok(auto_on_secondary)
        );
    }

    #[test]
    fn navigate_without_focus_uses_node_bounds_farthest_corner() {
        let (mut app, camera) = setup_nav_app();
        let world = app.world_mut();

        // Small node centered at x=200 covers x in [175, 225].
        let _small = spawn_nav_node(world, camera, Vec2::new(200.0, 100.0));
        // Wide node centered at x=150 covers x in [50, 250].
        let wide = world
            .spawn((
                AutoDirectionalNavigation::default(),
                ComputedUiTargetCamera {
                    camera: Some(camera),
                },
                ComputedNode {
                    size: Vec2::new(200.0, 50.0),
                    ..Default::default()
                },
                UiGlobalTransform::from_translation(Vec2::new(150.0, 100.0)),
                InheritedVisibility::VISIBLE,
            ))
            .id();

        world.resource_mut::<InputFocus>().clear();
        assert_eq!(navigate_once(world, CompassOctant::East), Ok(wide));
        world.resource_mut::<InputFocus>().clear();
        assert_eq!(navigate_once(world, CompassOctant::West), Ok(wide));

        // Wide bar rotated 90 degrees centered at (150, 150) covers y in [50, 250].
        let rotated = world
            .spawn((
                AutoDirectionalNavigation::default(),
                ComputedUiTargetCamera {
                    camera: Some(camera),
                },
                ComputedNode {
                    size: Vec2::new(200.0, 20.0),
                    ..Default::default()
                },
                UiGlobalTransform::from(Affine2::from_angle_translation(
                    core::f32::consts::FRAC_PI_2,
                    Vec2::new(150.0, 150.0),
                )),
                InheritedVisibility::VISIBLE,
            ))
            .id();

        world.resource_mut::<InputFocus>().clear();
        assert_eq!(navigate_once(world, CompassOctant::South), Ok(rotated));
        world.resource_mut::<InputFocus>().clear();
        assert_eq!(navigate_once(world, CompassOctant::North), Ok(rotated));

        // Negatively scaled node centered at x=150 with effective width 300 covers x in [0, 300].
        let flipped = world
            .spawn((
                AutoDirectionalNavigation::default(),
                ComputedUiTargetCamera {
                    camera: Some(camera),
                },
                ComputedNode {
                    size: Vec2::new(200.0, 50.0),
                    ..Default::default()
                },
                UiGlobalTransform::from(Affine2::from_scale_angle_translation(
                    Vec2::new(-1.5, 1.0),
                    0.0,
                    Vec2::new(150.0, 100.0),
                )),
                InheritedVisibility::VISIBLE,
            ))
            .id();

        world.resource_mut::<InputFocus>().clear();
        assert_eq!(navigate_once(world, CompassOctant::East), Ok(flipped));
        world.resource_mut::<InputFocus>().clear();
        assert_eq!(navigate_once(world, CompassOctant::West), Ok(flipped));
    }
}
