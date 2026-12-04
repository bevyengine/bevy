use bevy_camera::{
    primitives::Frustum, visibility::ViewVisibility, Camera, CameraProjection,
    ComputedCameraValues, PerspectiveProjection, Viewport,
};
use bevy_ecs::{entity::Entity, system::RunSystemOnce, world::World};
use bevy_math::{UVec2, Vec3};
use bevy_transform::components::GlobalTransform;

use super::{
    assign::{assign_objects_to_clusters, calculate_cluster_factors, cluster_far_z},
    ClusterConfig, ClusterFarZMode, ClusterZConfig, ClusterableObjects, Clusters,
    GlobalClusterSettings,
};
use crate::SpotLight;

fn test_cluster_tiling(config: ClusterConfig, screen_size: UVec2) -> Clusters {
    let dims = config.dimensions_for_screen_size(screen_size);

    // note: near & far do not affect tiling
    let mut clusters = Clusters::default();
    clusters.update(screen_size, dims);

    // check we cover the screen
    assert!(clusters.tile_size.x * clusters.dimensions.x >= screen_size.x);
    assert!(clusters.tile_size.y * clusters.dimensions.y >= screen_size.y);
    // check a smaller number of clusters would not cover the screen
    assert!(clusters.tile_size.x * (clusters.dimensions.x - 1) < screen_size.x);
    assert!(clusters.tile_size.y * (clusters.dimensions.y - 1) < screen_size.y);
    // check a smaller tile size would not cover the screen
    assert!((clusters.tile_size.x - 1) * clusters.dimensions.x < screen_size.x);
    assert!((clusters.tile_size.y - 1) * clusters.dimensions.y < screen_size.y);
    // check we don't have more clusters than pixels
    assert!(clusters.dimensions.x <= screen_size.x);
    assert!(clusters.dimensions.y <= screen_size.y);

    clusters
}

#[test]
// check tiling for small screen sizes
fn test_default_cluster_setup_small_screensizes() {
    for x in 1..100 {
        for y in 1..100 {
            let screen_size = UVec2::new(x, y);
            let clusters = test_cluster_tiling(ClusterConfig::default(), screen_size);
            assert!(clusters.dimensions.x * clusters.dimensions.y * clusters.dimensions.z <= 4096);
        }
    }
}

#[test]
// check tiling for long thin screen sizes
fn test_default_cluster_setup_small_x() {
    for x in 1..10 {
        for y in 1..5000 {
            let screen_size = UVec2::new(x, y);
            let clusters = test_cluster_tiling(ClusterConfig::default(), screen_size);
            assert!(clusters.dimensions.x * clusters.dimensions.y * clusters.dimensions.z <= 4096);

            let screen_size = UVec2::new(y, x);
            let clusters = test_cluster_tiling(ClusterConfig::default(), screen_size);
            assert!(clusters.dimensions.x * clusters.dimensions.y * clusters.dimensions.z <= 4096);
        }
    }
}

fn assert_finite_cluster_factors(near: f32, far: f32, is_orthographic: bool) {
    for z_slices in [1.0, 24.0] {
        let far = cluster_far_z(near, far, is_orthographic);
        assert!(far > near, "near {near}, far {far}");
        let factors = calculate_cluster_factors(near, far, z_slices, is_orthographic);
        assert!(
            factors.is_finite(),
            "near {near}, far {far}, z_slices {z_slices}, is_orthographic {is_orthographic}: {factors}"
        );
    }
}

#[test]
// no clusterable object reaches past the first slice
fn test_cluster_factors_finite_when_far_less_than_near() {
    for near in [0.1, 5.0, 1000.0] {
        for far in [near, near * 0.5, 0.0, f32::NAN] {
            assert_finite_cluster_factors(near, far, false);
        }
    }
    for near in [-1000.0, -0.5, 0.0, 0.1, 5.0] {
        for far in [near, near - 1.0, f32::NAN] {
            assert_finite_cluster_factors(near, far, true);
        }
    }
}

#[test]
// fragments past the far plane use the last slice, so it must include lights there
fn test_spot_light_past_far_plane_is_clustered() {
    let mut world = World::new();
    world.insert_resource(GlobalClusterSettings {
        supports_storage_buffers: true,
        clustered_decals_are_usable: false,
        gpu_clustering: None,
        max_uniform_buffer_clusterable_objects: 256,
        view_cluster_bindings_max_indices: 16384,
    });
    let camera = world
        .spawn((
            Camera {
                viewport: Some(Viewport {
                    physical_size: UVec2::splat(64),
                    ..Default::default()
                }),
                computed: ComputedCameraValues {
                    clip_from_view: PerspectiveProjection {
                        aspect_ratio: 1.0,
                        ..Default::default()
                    }
                    .get_clip_from_view(),
                    ..Default::default()
                },
                ..Default::default()
            },
            GlobalTransform::IDENTITY,
            Frustum::default(),
            Clusters::default(),
            ClusterConfig::FixedZ {
                total: 64,
                z_slices: 4,
                z_config: ClusterZConfig {
                    first_slice_depth: 5.0,
                    far_z_mode: ClusterFarZMode::Constant(10.0),
                },
                dynamic_resizing: false,
            },
        ))
        .id();
    // Inside the far plane, so it caches the unextended last slice. Spawned
    // first so it's processed before the far light.
    let near_light = world
        .spawn((
            SpotLight {
                range: 4.0,
                ..Default::default()
            },
            GlobalTransform::from_translation(Vec3::new(0.0, 0.0, -5.0)),
            ViewVisibility::VISIBLE,
        ))
        .id();
    // Bounding sphere spans depths 20 to 40, but the cone points away from the
    // camera, so an unextended last slice (ending at 10) back-culls it.
    let far_light = world
        .spawn((
            SpotLight {
                range: 10.0,
                ..Default::default()
            },
            GlobalTransform::from_translation(Vec3::new(0.0, 0.0, -30.0)),
            ViewVisibility::VISIBLE,
        ))
        .id();

    world.run_system_once(assign_objects_to_clusters).unwrap();

    let clusters = world.get::<Clusters>(camera).unwrap();
    let ClusterableObjects::Cpu(objects) = &clusters.clusterable_objects else {
        panic!("expected CPU clustering");
    };
    let z_slices = clusters.dimensions.z as usize;
    let in_last_slice = |light: Entity| {
        objects
            .iter()
            .skip(z_slices - 1)
            .step_by(z_slices)
            .any(|o| o.clusterables.contains(&light))
    };
    assert!(in_last_slice(near_light));
    assert!(in_last_slice(far_light));
}
