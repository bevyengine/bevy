//! Provides shadow cascade configuration and construction helpers.

use bevy_camera::{visibility::RenderLayers, Camera, Projection};
use bevy_ecs::{entity::EntityHashMap, prelude::*};
use bevy_math::{ops, Mat4, Vec3A, Vec4};
use bevy_reflect::prelude::*;
use bevy_transform::components::GlobalTransform;

use crate::{DirectionalLight, DirectionalLightShadowMap};

/// Controls how cascaded shadow mapping works.
/// Prefer using [`CascadeShadowConfigBuilder`] to construct an instance.
///
/// ```
/// # use bevy_light::CascadeShadowConfig;
/// # use bevy_light::CascadeShadowConfigBuilder;
/// # use bevy_utils::default;
/// #
/// let config: CascadeShadowConfig = CascadeShadowConfigBuilder {
///   maximum_distance: 100.0,
///   ..default()
/// }.into();
/// ```
#[derive(Component, Clone, Debug, Reflect)]
#[reflect(Component, Default, Debug, Clone)]
pub struct CascadeShadowConfig {
    /// The (positive) distance to the far boundary of each cascade.
    pub bounds: Vec<f32>,
    /// The proportion of overlap each cascade has with the previous cascade.
    pub overlap_proportion: f32,
    /// The (positive) distance to the near boundary of the first cascade.
    pub minimum_distance: f32,
}

impl Default for CascadeShadowConfig {
    fn default() -> Self {
        CascadeShadowConfigBuilder::default().into()
    }
}

fn calculate_cascade_bounds(
    num_cascades: usize,
    nearest_bound: f32,
    shadow_maximum_distance: f32,
) -> Vec<f32> {
    if num_cascades == 1 {
        return vec![shadow_maximum_distance];
    }
    let base = ops::powf(
        shadow_maximum_distance / nearest_bound,
        1.0 / (num_cascades - 1) as f32,
    );
    (0..num_cascades)
        .map(|i| nearest_bound * ops::powf(base, i as f32))
        .collect()
}

/// Builder for [`CascadeShadowConfig`].
#[derive(Clone)]
pub struct CascadeShadowConfigBuilder {
    /// The number of shadow cascades.
    /// More cascades increases shadow quality by mitigating perspective aliasing - a phenomenon where areas
    /// nearer the camera are covered by fewer shadow map texels than areas further from the camera, causing
    /// blocky looking shadows.
    ///
    /// This does come at the cost increased rendering overhead, however this overhead is still less
    /// than if you were to use fewer cascades and much larger shadow map textures to achieve the
    /// same quality level.
    ///
    /// In case rendered geometry covers a relatively narrow and static depth relative to camera, it may
    /// make more sense to use fewer cascades and a higher resolution shadow map texture as perspective aliasing
    /// is not as much an issue. Be sure to adjust `minimum_distance` and `maximum_distance` appropriately.
    pub num_cascades: usize,
    /// The minimum shadow distance, which can help improve the texel resolution of the first cascade.
    /// Areas nearer to the camera than this will likely receive no shadows.
    ///
    /// NOTE: Due to implementation details, this usually does not impact shadow quality as much as
    /// `first_cascade_far_bound` and `maximum_distance`. At many view frustum field-of-views, the
    /// texel resolution of the first cascade is dominated by the width / height of the view frustum plane
    /// at `first_cascade_far_bound` rather than the depth of the frustum from `minimum_distance` to
    /// `first_cascade_far_bound`.
    pub minimum_distance: f32,
    /// The maximum shadow distance.
    /// Areas further from the camera than this will likely receive no shadows.
    pub maximum_distance: f32,
    /// Sets the far bound of the first cascade, relative to the view origin.
    /// In-between cascades will be exponentially spaced relative to the maximum shadow distance.
    /// NOTE: This is ignored if there is only one cascade, the maximum distance takes precedence.
    pub first_cascade_far_bound: f32,
    /// Sets the overlap proportion between cascades.
    /// The overlap is used to make the transition from one cascade's shadow map to the next
    /// less abrupt by blending between both shadow maps.
    pub overlap_proportion: f32,
}

impl CascadeShadowConfigBuilder {
    /// Returns the cascade config as specified by this builder.
    pub fn build(&self) -> CascadeShadowConfig {
        assert!(
            self.num_cascades > 0,
            "num_cascades must be positive, but was {}",
            self.num_cascades
        );
        assert!(
            self.minimum_distance >= 0.0,
            "minimum_distance must be non-negative, but was {}",
            self.minimum_distance
        );
        assert!(
            self.num_cascades == 1 || self.minimum_distance < self.first_cascade_far_bound,
            "minimum_distance must be less than first_cascade_far_bound, but was {}",
            self.minimum_distance
        );
        assert!(
            self.maximum_distance > self.minimum_distance,
            "maximum_distance must be greater than minimum_distance, but was {}",
            self.maximum_distance
        );
        assert!(
            (0.0..1.0).contains(&self.overlap_proportion),
            "overlap_proportion must be in [0.0, 1.0) but was {}",
            self.overlap_proportion
        );
        CascadeShadowConfig {
            bounds: calculate_cascade_bounds(
                self.num_cascades,
                self.first_cascade_far_bound,
                self.maximum_distance,
            ),
            overlap_proportion: self.overlap_proportion,
            minimum_distance: self.minimum_distance,
        }
    }
}

impl Default for CascadeShadowConfigBuilder {
    fn default() -> Self {
        // The defaults are chosen to be similar to be Unity, Unreal, and Godot.
        // Unity: first cascade far bound = 10.05, maximum distance = 150.0
        // Unreal Engine 5: maximum distance = 200.0
        // Godot: first cascade far bound = 10.0, maximum distance = 100.0
        Self {
            // Currently only support one cascade in WebGL 2.
            num_cascades: if cfg!(all(
                feature = "webgl",
                target_family = "wasm",
                not(feature = "webgpu")
            )) {
                1
            } else {
                4
            },
            minimum_distance: 0.1,
            maximum_distance: 150.0,
            first_cascade_far_bound: 10.0,
            overlap_proportion: 0.2,
        }
    }
}

impl From<CascadeShadowConfigBuilder> for CascadeShadowConfig {
    fn from(builder: CascadeShadowConfigBuilder) -> Self {
        builder.build()
    }
}

/// A [`DirectionalLight`]'s per-view list of [`Cascade`]s.
///
/// Only views whose [`RenderLayers`] intersect the light's [`RenderLayers`] are included.
#[derive(Component, Clone, Debug, Default, Reflect)]
#[reflect(Component, Debug, Default, Clone)]
pub struct Cascades {
    /// Map from a view to the configuration of each of its [`Cascade`]s.
    ///
    /// Views that do not share any [`RenderLayers`] with the light are absent, so indexing
    /// this map by an arbitrary camera entity may panic.
    pub cascades: EntityHashMap<Vec<Cascade>>,
}

/// A single cascade of a view's shadow map cascade. Several of these are
/// used to cover most of the view to ensure most geometry gets shadows, with
/// some overlap for blending at cascade transitions. Farther away cascades
/// are larger and have a lower effective shadowmap texel per world unit
/// resolution. All cascades have the same pixel dimensions however.
#[derive(Clone, Debug, Default, Reflect)]
#[reflect(Clone, Default)]
pub struct Cascade {
    /// The transform of the light, i.e. the view to world matrix.
    pub world_from_cascade: Mat4,
    /// The orthographic projection for this cascade.
    pub clip_from_cascade: Mat4,
    /// The view-projection matrix for this cascade, converting world space into light clip space.
    /// Importantly, this is derived and stored separately from `view_transform` and `projection` to
    /// ensure shadow stability.
    pub clip_from_world: Mat4,
    /// Size of each shadow map texel in world units.
    pub texel_size: f32,
}

/// Sets up [`Cascades`] for all shadow mapped [`DirectionalLight`]s.
///
/// Cascades are rebuilt in `PostUpdate` from the current `RenderLayers`. A layer change applied
/// later in the same frame is not reflected here until the next frame; extraction tolerates the
/// missing entries.
pub fn build_directional_light_cascades(
    directional_light_shadow_map: Res<DirectionalLightShadowMap>,
    views: Query<(
        Entity,
        Ref<GlobalTransform>,
        Ref<Projection>,
        &Camera,
        Option<&RenderLayers>,
    )>,
    mut previous: Local<Vec<Entity>>,
    mut lights: Query<(
        Entity,
        Ref<GlobalTransform>,
        &DirectionalLight,
        Ref<CascadeShadowConfig>,
        &mut Cascades,
        Option<&RenderLayers>,
    )>,
) {
    let active_views = views
        .iter()
        .filter_map(|(entity, transform, projection, camera, layers)| {
            if camera.is_active {
                let dirty = transform.is_changed()
                    || projection.is_changed()
                    || matches!(*projection, Projection::Custom(_));
                Some((
                    entity,
                    projection.into_inner(),
                    transform.to_matrix(),
                    layers,
                    dirty,
                ))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();

    // A light absent from the last run may have missed input changes. Query reordering
    // only causes a conservative rebuild, since reuse requires the same entity in the same slot.
    let lights = lights.iter_mut();
    previous.resize(lights.len(), Entity::PLACEHOLDER);
    for ((id, transform, directional_light, cascades_config, mut cascades, light_layers), last) in
        lights.zip(previous.iter_mut())
    {
        let reentered = core::mem::replace(last, id) != id;
        let light_layers = light_layers.unwrap_or_default();
        if !directional_light.shadow_maps_enabled {
            if !cascades.cascades.is_empty() {
                cascades.cascades.clear();
            }
            continue;
        }
        let rebuild = reentered
            || transform.is_changed()
            || cascades_config.is_changed()
            || directional_light_shadow_map.is_changed()
            || cascades.is_changed();

        // It is very important to the numerical and thus visual stability of shadows that
        // `world_from_light` has orthogonal upper-left 3x3 and zero translation.
        // Even though only the direction (i.e. rotation) of the light matters, we don't constrain
        // users to not change any other aspects of the transform - there's no guarantee
        // `transform.to_matrix()` will give us a matrix with our desired properties.
        // Instead, we directly create a good matrix from just the rotation.
        let world_from_light = Mat4::from_quat(transform.rotation());
        // The transpose is the inverse for orthogonal matrices.
        let light_from_world = world_from_light.transpose();

        let mut matching_views = 0;
        for &(view_entity, projection, world_from_view, view_layers, view_changed) in &active_views
        {
            if !light_layers.intersects(view_layers.unwrap_or_default()) {
                continue;
            }

            matching_views += 1;
            if !rebuild && !view_changed && cascades.cascades.contains_key(&view_entity) {
                continue;
            }

            let light_view_from_camera = light_from_world * world_from_view;
            let overlap_factor = 1.0 - cascades_config.overlap_proportion;
            let view_cascades = cascades.cascades.entry(view_entity).or_default();
            view_cascades.clear();
            let mut near_bound = cascades_config.minimum_distance;
            for &far_bound in &cascades_config.bounds {
                // Negate bounds as -z is camera forward direction.
                let corners = projection.get_frustum_corners(-near_bound, -far_bound);
                view_cascades.push(calculate_cascade(
                    corners,
                    directional_light_shadow_map.size as f32,
                    world_from_light,
                    light_view_from_camera,
                ));
                near_bound = overlap_factor * far_bound;
            }
        }

        if matching_views != cascades.cascades.len() {
            cascades.cascades.retain(|&entity, _| {
                views.get(entity).is_ok_and(|(_, _, _, camera, layers)| {
                    camera.is_active && light_layers.intersects(layers.unwrap_or_default())
                })
            });
        }
    }
}

/// Returns a [`Cascade`] for the frustum defined by `frustum_corners`.
///
/// The corner vertices should be specified in the following order:
/// first the bottom right, top right, top left, bottom left for the near plane, then similar for the far plane.
///
/// See this [reference](https://developer.download.nvidia.com/SDK/10.5/opengl/src/cascaded_shadow_maps/doc/cascaded_shadow_maps.pdf) for more details.
fn calculate_cascade(
    frustum_corners: [Vec3A; 8],
    cascade_texture_size: f32,
    world_from_light: Mat4,
    light_from_camera: Mat4,
) -> Cascade {
    let mut min = Vec3A::splat(f32::MAX);
    let mut max = Vec3A::splat(f32::MIN);
    for corner_camera_view in frustum_corners {
        let corner_light_view = light_from_camera.transform_point3a(corner_camera_view);
        min = min.min(corner_light_view);
        max = max.max(corner_light_view);
    }

    // NOTE: Use the larger of the frustum slice far plane diagonal and body diagonal lengths as this
    //       will be the maximum possible projection size. Use the ceiling to get an integer which is
    //       very important for floating point stability later. It is also important that these are
    //       calculated using the original camera space corner positions for floating point precision
    //       as even though the lengths using corner_light_view above should be the same, precision can
    //       introduce small but significant differences.
    // NOTE: The size remains the same unless the view frustum or cascade configuration is modified.
    let body_diagonal = (frustum_corners[0] - frustum_corners[6]).length_squared();
    let far_plane_diagonal = (frustum_corners[4] - frustum_corners[6]).length_squared();
    let cascade_diameter = body_diagonal.max(far_plane_diagonal).sqrt().ceil();

    // NOTE: If we ensure that cascade_texture_size is a power of 2, then as we made cascade_diameter an
    //       integer, cascade_texel_size is then an integer multiple of a power of 2 and can be
    //       exactly represented in a floating point value.
    let cascade_texel_size = cascade_diameter / cascade_texture_size;
    // NOTE: For shadow stability it is very important that the near_plane_center is at integer
    //       multiples of the texel size to be exactly representable in a floating point value.
    let near_plane_center = Vec3A::new(
        (0.5 * (min.x + max.x) / cascade_texel_size).floor() * cascade_texel_size,
        (0.5 * (min.y + max.y) / cascade_texel_size).floor() * cascade_texel_size,
        // NOTE: max.z is the near plane for right-handed y-up
        max.z,
    );

    // It is critical for `cascade_from_world` to be stable. So rather than forming `world_from_cascade`
    // and inverting it, which risks instability due to numerical precision, we directly form
    // `cascade_from_world` as the reference material suggests.
    let world_from_light_transpose = world_from_light.transpose();
    let cascade_from_world = Mat4::from_cols(
        world_from_light_transpose.x_axis,
        world_from_light_transpose.y_axis,
        world_from_light_transpose.z_axis,
        (-near_plane_center).extend(1.0),
    );
    let world_from_cascade = Mat4::from_cols(
        world_from_light.x_axis,
        world_from_light.y_axis,
        world_from_light.z_axis,
        world_from_light * near_plane_center.extend(1.0),
    );

    // Right-handed orthographic projection, centered at `near_plane_center`.
    // NOTE: This is different from the reference material, as we use reverse Z.
    let r = (max.z - min.z).recip();
    let clip_from_cascade = Mat4::from_cols(
        Vec4::new(2.0 / cascade_diameter, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 / cascade_diameter, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, 0.0),
        Vec4::new(0.0, 0.0, 1.0, 1.0),
    );

    let clip_from_world = clip_from_cascade * cascade_from_world;
    Cascade {
        world_from_cascade,
        clip_from_cascade,
        clip_from_world,
        texel_size: cascade_texel_size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::{App, Update};
    use bevy_camera::{
        primitives::CascadesFrusta, visibility::ViewVisibility, PerspectiveProjection,
    };

    #[test]
    fn cascades_only_include_matching_render_layers() {
        let mut app = App::new();
        app.insert_resource(DirectionalLightShadowMap::default());
        app.add_systems(
            Update,
            (
                build_directional_light_cascades,
                crate::update_directional_light_frusta,
            )
                .chain(),
        );

        let camera_layer_1 = app
            .world_mut()
            .spawn((
                GlobalTransform::default(),
                Projection::Perspective(PerspectiveProjection::default()),
                Camera::default(),
                RenderLayers::layer(1),
            ))
            .id();
        let camera_layer_2 = app
            .world_mut()
            .spawn((
                GlobalTransform::default(),
                Projection::Perspective(PerspectiveProjection::default()),
                Camera::default(),
                RenderLayers::layer(2),
            ))
            .id();

        let light = app
            .world_mut()
            .spawn((
                GlobalTransform::default(),
                DirectionalLight {
                    shadow_maps_enabled: true,
                    ..Default::default()
                },
                CascadeShadowConfigBuilder::default().build(),
                Cascades::default(),
                CascadesFrusta::default(),
                ViewVisibility::VISIBLE,
                RenderLayers::layer(1),
            ))
            .id();

        app.update();

        let cascades = app.world().get::<Cascades>(light).unwrap();
        assert!(cascades.cascades.contains_key(&camera_layer_1));
        assert!(!cascades.cascades.contains_key(&camera_layer_2));

        let frusta = app.world().get::<CascadesFrusta>(light).unwrap();
        assert!(frusta.frusta.contains_key(&camera_layer_1));
        assert!(!frusta.frusta.contains_key(&camera_layer_2));
    }

    #[test]
    fn default_render_layers_build_cascades_and_frusta() {
        let mut app = App::new();
        app.insert_resource(DirectionalLightShadowMap::default());
        app.add_systems(
            Update,
            (
                build_directional_light_cascades,
                crate::update_directional_light_frusta,
            )
                .chain(),
        );

        let camera = app
            .world_mut()
            .spawn((
                GlobalTransform::default(),
                Projection::Perspective(PerspectiveProjection::default()),
                Camera::default(),
            ))
            .id();
        let light = app
            .world_mut()
            .spawn((
                GlobalTransform::default(),
                DirectionalLight {
                    shadow_maps_enabled: true,
                    ..Default::default()
                },
                CascadeShadowConfigBuilder::default().build(),
                Cascades::default(),
                CascadesFrusta::default(),
                ViewVisibility::VISIBLE,
            ))
            .id();

        app.update();

        assert!(app
            .world()
            .get::<Cascades>(light)
            .unwrap()
            .cascades
            .contains_key(&camera));
        assert!(app
            .world()
            .get::<CascadesFrusta>(light)
            .unwrap()
            .frusta
            .contains_key(&camera));
    }

    fn cascade_scene() -> (App, Entity, Entity) {
        let mut app = App::new();
        app.init_resource::<DirectionalLightShadowMap>();
        app.add_systems(
            Update,
            (
                build_directional_light_cascades,
                crate::update_directional_light_frusta,
            )
                .chain(),
        );
        let view = app
            .world_mut()
            .spawn((
                Camera::default(),
                Projection::default(),
                GlobalTransform::default(),
            ))
            .id();
        let light = app
            .world_mut()
            .spawn((
                DirectionalLight {
                    shadow_maps_enabled: true,
                    ..Default::default()
                },
                Cascades::default(),
                CascadesFrusta::default(),
                ViewVisibility::VISIBLE,
                CascadeShadowConfig::default(),
                GlobalTransform::default(),
            ))
            .id();
        app.update();
        (app, view, light)
    }

    #[test]
    fn stationary_cascades_do_not_change_until_an_input_changes() {
        let (mut app, camera, light) = cascade_scene();
        let versions = |app: &App| {
            let entity = app.world().entity(light);
            (
                entity.get_ref::<Cascades>().unwrap().last_changed(),
                entity.get_ref::<CascadesFrusta>().unwrap().last_changed(),
            )
        };
        let first = versions(&app);
        app.update();
        assert_eq!(first, versions(&app));
        let before = app.world().get::<Cascades>(light).unwrap().cascades[&camera][0].clone();
        app.world_mut()
            .entity_mut(camera)
            .insert(GlobalTransform::from_xyz(10.0, 0.0, 0.0));
        app.update();
        assert_ne!(first, versions(&app));
        let after = &app.world().get::<Cascades>(light).unwrap().cascades[&camera][0];
        assert_ne!(before.clip_from_world, after.clip_from_world);
        app.world_mut()
            .resource_mut::<DirectionalLightShadowMap>()
            .size *= 2;
        app.update();
        assert_eq!(
            app.world().get::<Cascades>(light).unwrap().cascades[&camera][0].texel_size,
            before.texel_size * 0.5
        );
    }

    #[test]
    fn cascade_cache_tracks_view_membership_and_shadow_toggle() {
        let (mut app, camera, light) = cascade_scene();
        let check = |app: &App, expected: &[Entity]| {
            let c = &app.world().get::<Cascades>(light).unwrap().cascades;
            let f = &app.world().get::<CascadesFrusta>(light).unwrap().frusta;
            assert_eq!((c.len(), f.len()), (expected.len(), expected.len()));
            for view in expected {
                assert!(c.contains_key(view) && f.contains_key(view));
            }
        };
        let second = app
            .world_mut()
            .spawn((
                Camera::default(),
                Projection::default(),
                GlobalTransform::default(),
            ))
            .id();
        app.update();
        check(&app, &[camera, second]);
        app.world_mut()
            .entity_mut(camera)
            .insert(RenderLayers::layer(2));
        app.update();
        check(&app, &[second]);
        app.world_mut().entity_mut(camera).remove::<RenderLayers>();
        app.world_mut().get_mut::<Camera>(second).unwrap().is_active = false;
        app.update();
        check(&app, &[camera]);
        app.world_mut()
            .get_mut::<DirectionalLight>(light)
            .unwrap()
            .shadow_maps_enabled = false;
        app.update();
        check(&app, &[]);
        app.world_mut()
            .get_mut::<DirectionalLight>(light)
            .unwrap()
            .shadow_maps_enabled = true;
        app.update();
        check(&app, &[camera]);
        app.world_mut().despawn(camera);
        app.update();
        check(&app, &[]);
    }

    #[test]
    fn reattached_light_uses_camera_changes_while_detached() {
        let (mut app, camera, light) = cascade_scene();
        let before =
            app.world().get::<Cascades>(light).unwrap().cascades[&camera][0].clip_from_world;
        app.world_mut()
            .entity_mut(light)
            .remove::<DirectionalLight>();
        app.world_mut()
            .entity_mut(camera)
            .insert(GlobalTransform::from_xyz(100.0, 0.0, 0.0));
        app.update();
        app.world_mut().entity_mut(light).insert(DirectionalLight {
            shadow_maps_enabled: true,
            ..Default::default()
        });
        app.update();
        assert_ne!(
            before,
            app.world().get::<Cascades>(light).unwrap().cascades[&camera][0].clip_from_world
        );
    }

    #[test]
    fn cached_data_is_refreshed_after_leaving_a_system_query() {
        use bevy_ecs::entity_disabling::Disabled;
        let (mut app, camera, light) = cascade_scene();
        let plane = |app: &App| {
            app.world().get::<CascadesFrusta>(light).unwrap().frusta[&camera][0]
                .0
                .half_spaces[0]
                .normal_d()
        };
        let initial = plane(&app);
        app.world_mut().entity_mut(light).insert(Disabled);
        app.world_mut()
            .entity_mut(camera)
            .insert(GlobalTransform::from_xyz(100.0, 0.0, 0.0));
        app.update();
        app.world_mut().entity_mut(light).remove::<Disabled>();
        app.update();
        let moved = plane(&app);
        assert_ne!(initial, moved);

        app.world_mut().entity_mut(light).insert(Camera::default());
        app.world_mut()
            .entity_mut(camera)
            .insert(GlobalTransform::default());
        app.update();
        app.world_mut().entity_mut(light).remove::<Camera>();
        app.update();
        assert_eq!(plane(&app), initial);
    }
}
