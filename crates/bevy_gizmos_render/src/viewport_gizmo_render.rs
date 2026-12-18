//! Viewport orientation gizmo (corner axis widget).
//!
//! For each camera marked with [`ViewportGizmo`], spawns a retained [`Gizmo`]
//! that reuses a shared [`GizmoAsset`] (same axis colors as the transform gizmo)
//! and keeps it pinned in the view's top-right corner.

use bevy_app::{App, Plugin, PostUpdate, Startup, TransformGizmoRenderStep, Update};
use bevy_asset::{Assets, Handle};
use bevy_camera::{visibility::RenderLayers, Camera, Projection};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::{With, Without},
    resource::Resource,
    schedule::IntoScheduleConfigs,
    system::{Commands, Query, Res, ResMut},
};
use bevy_gizmos::{
    config::GizmoLineConfig,
    retained::Gizmo,
    transform_gizmo::{COLOR_X, COLOR_Y, COLOR_Z},
    viewport_gizmo::ViewportGizmo,
    GizmoAsset,
};
use bevy_math::{ops, Quat, Vec2, Vec3};
use bevy_transform::{
    components::{GlobalTransform, Transform},
    systems::propagate_transforms_for,
    TransformSystems,
};

/// First private layer reserved for per-camera viewport orientation gizmos.
/// Layers 15–16 are used by the transform-gizmo overlay path.
const VIEWPORT_GIZMO_LAYER_BASE: usize = 20;

/// NDC-style offset within the view frustum (right / up as fractions of half extents).
const AXIS_INDICATOR_NDC: Vec2 = Vec2::new(0.85, 0.80);

/// Distance in front of the camera used for perspective placement.
const AXIS_INDICATOR_DEPTH: f32 = 0.5;

/// Fraction of half-frustum height used as the indicator scale.
const AXIS_INDICATOR_SIZE_FACTOR: f32 = 0.07;

/// Spawns and syncs a top-right orientation gizmo for each [`ViewportGizmo`] camera.
pub struct ViewportGizmoRenderPlugin;

impl Plugin for ViewportGizmoRenderPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ViewportGizmoLayerAllocator>()
            .add_systems(Startup, init_viewport_gizmo_asset)
            .add_systems(
                Update,
                (
                    spawn_viewport_gizmos_for_new_cameras,
                    cleanup_orphaned_viewport_gizmos,
                ),
            )
            .add_systems(
                PostUpdate,
                (
                    sync_viewport_gizmos,
                    propagate_transforms_for::<With<ViewportGizmoIndicator>>.ambiguous_with_all(),
                )
                    .chain()
                    .after(TransformSystems::Propagate)
                    .after(bevy_render::camera::camera_system)
                    .before(TransformGizmoRenderStep),
            );
    }
}

#[derive(Resource)]
struct ViewportGizmoAsset(Handle<GizmoAsset>);

/// Allocates a unique [`RenderLayers`] bit per viewport orientation gizmo.
#[derive(Resource)]
struct ViewportGizmoLayerAllocator {
    next: usize,
}

impl Default for ViewportGizmoLayerAllocator {
    fn default() -> Self {
        Self {
            next: VIEWPORT_GIZMO_LAYER_BASE,
        }
    }
}

impl ViewportGizmoLayerAllocator {
    fn next_layer(&mut self) -> usize {
        let layer = self.next;
        self.next += 1;
        layer
    }
}

/// Retained axis indicator belonging to a view camera.
#[derive(Component)]
struct ViewportGizmoIndicator {
    view_camera: Entity,
    layer: usize,
}

/// Marks that a view camera already has its orientation gizmo spawned.
#[derive(Component)]
struct ViewportGizmoSpawned {
    indicator: Entity,
}

fn init_viewport_gizmo_asset(mut commands: Commands, mut assets: ResMut<Assets<GizmoAsset>>) {
    let mut asset = GizmoAsset::default();
    asset.line(Vec3::ZERO, Vec3::X, COLOR_X);
    asset.line(Vec3::ZERO, Vec3::Y, COLOR_Y);
    asset.line(Vec3::ZERO, Vec3::Z, COLOR_Z);
    commands.insert_resource(ViewportGizmoAsset(assets.add(asset)));
}

fn spawn_viewport_gizmos_for_new_cameras(
    mut commands: Commands,
    asset: Option<Res<ViewportGizmoAsset>>,
    mut layers: ResMut<ViewportGizmoLayerAllocator>,
    cameras: Query<
        (Entity, Option<&RenderLayers>),
        (With<ViewportGizmo>, Without<ViewportGizmoSpawned>),
    >,
) {
    let Some(asset) = asset else {
        return;
    };

    for (view_camera, existing_layers) in &cameras {
        let layer = layers.next_layer();
        let gizmo_layers = RenderLayers::layer(layer);

        let camera_layers = match existing_layers {
            Some(current) => current.union(&gizmo_layers),
            // Cameras without `RenderLayers` render layer 0 by default.
            None => RenderLayers::default().with(layer),
        };
        commands.entity(view_camera).insert(camera_layers);

        let indicator = commands
            .spawn((
                Gizmo {
                    handle: asset.0.clone(),
                    line_config: GizmoLineConfig {
                        width: 2.0,
                        ..Default::default()
                    },
                    depth_bias: -0.5,
                },
                Transform::default(),
                gizmo_layers,
                ViewportGizmoIndicator { view_camera, layer },
            ))
            .id();

        commands
            .entity(view_camera)
            .insert(ViewportGizmoSpawned { indicator });
    }
}

fn cleanup_orphaned_viewport_gizmos(
    mut commands: Commands,
    marked: Query<Entity, With<ViewportGizmo>>,
    spawned: Query<(Entity, &ViewportGizmoSpawned)>,
    indicators: Query<(Entity, &ViewportGizmoIndicator)>,
    layers: Query<&RenderLayers>,
) {
    // Drop indicators whose view camera lost `ViewportGizmo` or was despawned.
    for (entity, indicator) in &indicators {
        if marked.get(indicator.view_camera).is_ok() {
            continue;
        }

        if let Ok(current) = layers.get(indicator.view_camera) {
            commands
                .entity(indicator.view_camera)
                .insert(current.clone().without(indicator.layer));
        }
        if let Ok(mut entity_commands) = commands.get_entity(indicator.view_camera) {
            entity_commands.remove::<ViewportGizmoSpawned>();
        }
        commands.entity(entity).despawn();
    }

    // Drop spawn markers if the indicator entity disappeared.
    for (camera, state) in &spawned {
        if indicators.get(state.indicator).is_err() {
            commands.entity(camera).remove::<ViewportGizmoSpawned>();
        }
    }
}

fn sync_viewport_gizmos(
    cameras: Query<(&GlobalTransform, &Projection, &Camera), With<ViewportGizmo>>,
    mut indicators: Query<(&ViewportGizmoIndicator, &mut Transform)>,
) {
    for (indicator, mut transform) in &mut indicators {
        let Ok((cam_tf, projection, camera)) = cameras.get(indicator.view_camera) else {
            continue;
        };
        let Some(pose) = orientation_gizmo_pose(cam_tf, projection, camera) else {
            continue;
        };
        *transform = pose;
    }
}

fn orientation_gizmo_pose(
    cam_tf: &GlobalTransform,
    projection: &Projection,
    camera: &Camera,
) -> Option<Transform> {
    // Prefer the live viewport aspect (correct for `ViewportNode` / Image targets)
    // over the possibly stale value stored on the projection.
    let viewport_aspect = camera
        .logical_viewport_size()
        .filter(|size| size.y > f32::EPSILON)
        .map(|size| size.x / size.y);

    let (half_width, half_height) = match projection {
        Projection::Perspective(proj) => {
            let half_height = AXIS_INDICATOR_DEPTH * ops::tan(proj.fov * 0.5);
            let aspect = viewport_aspect.unwrap_or(proj.aspect_ratio);
            (half_height * aspect, half_height)
        }
        Projection::Orthographic(proj) => {
            let half_height = proj.area.height() * 0.5;
            let half_width = viewport_aspect
                .map(|aspect| half_height * aspect)
                .unwrap_or_else(|| proj.area.width() * 0.5);
            (half_width, half_height)
        }
        Projection::Custom(_) => return None,
    };

    let translation = cam_tf.translation()
        + cam_tf.forward().as_vec3() * AXIS_INDICATOR_DEPTH
        + cam_tf.right().as_vec3() * (AXIS_INDICATOR_NDC.x * half_width)
        + cam_tf.up().as_vec3() * (AXIS_INDICATOR_NDC.y * half_height);
    let scale = Vec3::splat(half_height * AXIS_INDICATOR_SIZE_FACTOR);

    Some(Transform {
        translation,
        rotation: Quat::IDENTITY,
        scale,
    })
}
