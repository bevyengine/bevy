//! Fog volumes that dim the light reaching surfaces, see
//! [`FogVolume::surface_shadows`].

use bevy_camera::{
    primitives::{Aabb, Sphere},
    visibility::InheritedVisibility,
};
use bevy_ecs::{
    resource::Resource,
    system::{Query, Res, ResMut},
    world::{FromWorld, World},
};
use bevy_light::FogVolume;
use bevy_log::warn_once;
use bevy_math::{ops, Affine3A, Mat4, Vec3, Vec3A};
use bevy_render::{
    render_resource::{BindingResource, ShaderType, StorageBuffer},
    renderer::{RenderDevice, RenderQueue},
    Extract,
};
use bevy_shape::HalfSpace;
use bevy_transform::components::GlobalTransform;

use crate::{ExtractedPointLight, ExtractedRectLight, GlobalClusterableObjectMeta};

/// How many fog volumes can dim the light that reaches surfaces at once.
///
/// This must be kept in sync with `MAX_FOG_VOLUME_SHADOWS` in
/// `mesh_view_types.wesl`.
pub const MAX_FOG_VOLUME_SHADOWS: usize = 64;

const UNIT_CUBE: Aabb = Aabb {
    center: Vec3A::ZERO,
    half_extents: Vec3A::splat(0.5),
};

#[derive(Clone, Copy, Default, ShaderType)]
pub struct GpuFogVolumeShadow {
    local_from_world: Mat4,
    /// The volume's bounds in world space, to skip it at little cost where a
    /// light's path to a surface is far from it.
    world_min: Vec3,
    extinction: f32,
    world_max: Vec3,
}

/// The fog volumes that dim surfaces and the clustered lights that reach them,
/// in a single storage buffer: the fragment stage of mesh pipelines has few
/// storage buffers to spare (8 under WebGPU's default limits).
#[derive(ShaderType)]
pub struct GpuFogVolumeShadows {
    /// The bounds of all the volumes in world space, where a directional
    /// light's path to a surface is clipped.
    bounds_min: Vec3,
    volume_count: u32,
    bounds_max: Vec3,
    volumes: [GpuFogVolumeShadow; MAX_FOG_VOLUME_SHADOWS],
    /// For each clustered light, `volume_count.div_ceil(32)` words: bit `i` is
    /// set when the light can reach volume `i` (see `set_reached_volumes`).
    #[shader(size(runtime))]
    light_masks: Vec<u32>,
}

impl Default for GpuFogVolumeShadows {
    fn default() -> Self {
        Self {
            bounds_min: Vec3::ZERO,
            volume_count: 0,
            bounds_max: Vec3::ZERO,
            volumes: [GpuFogVolumeShadow::default(); MAX_FOG_VOLUME_SHADOWS],
            light_masks: Vec::new(),
        }
    }
}

#[derive(Resource)]
pub struct FogVolumeShadows {
    buffer: StorageBuffer<GpuFogVolumeShadows>,
    world_from_local: Vec<Affine3A>,
    supported: bool,
}

impl FromWorld for FogVolumeShadows {
    fn from_world(world: &mut World) -> Self {
        let limits = world.resource::<RenderDevice>().limits();
        let mut buffer = StorageBuffer::default();
        buffer.set_label(Some("fog_volume_shadows"));
        Self {
            buffer,
            world_from_local: Vec::new(),
            supported: limits.max_storage_buffers_per_shader_stage > 0,
        }
    }
}

impl FogVolumeShadows {
    pub fn enabled(&self) -> bool {
        self.supported && !self.world_from_local.is_empty()
    }

    pub fn binding(&self) -> Option<BindingResource<'_>> {
        if !self.enabled() {
            return None;
        }
        self.buffer.binding()
    }
}

pub fn extract_fog_volume_shadows(
    mut shadows: ResMut<FogVolumeShadows>,
    fog_volumes: Extract<Query<(&FogVolume, &GlobalTransform, &InheritedVisibility)>>,
) {
    let FogVolumeShadows {
        buffer,
        world_from_local,
        ..
    } = &mut *shadows;
    let gpu_volumes = buffer.get_mut();
    world_from_local.clear();

    for (fog_volume, transform, visibility) in &fog_volumes {
        if !visibility.get() {
            continue;
        }
        let transform = transform.affine();
        let Some(volume) = fog_volume_shadow(fog_volume, &transform) else {
            continue;
        };
        if world_from_local.len() == MAX_FOG_VOLUME_SHADOWS {
            warn_once!(
                "More than {MAX_FOG_VOLUME_SHADOWS} fog volumes have `surface_shadows`: \
                the others don't dim the light that reaches surfaces."
            );
            break;
        }
        gpu_volumes.volumes[world_from_local.len()] = volume;
        world_from_local.push(transform);
    }
    let volume_count = world_from_local.len();
    let (bounds_min, bounds_max) = overall_bounds(&gpu_volumes.volumes[..volume_count]);
    gpu_volumes.bounds_min = bounds_min;
    gpu_volumes.volume_count = volume_count as u32;
    gpu_volumes.bounds_max = bounds_max;
}

/// The bounds in world space of all of `volumes`.
fn overall_bounds(volumes: &[GpuFogVolumeShadow]) -> (Vec3, Vec3) {
    volumes.iter().fold(
        (Vec3::INFINITY, Vec3::NEG_INFINITY),
        |(bounds_min, bounds_max), volume| {
            (
                bounds_min.min(volume.world_min),
                bounds_max.max(volume.world_max),
            )
        },
    )
}

fn fog_volume_shadow(
    fog_volume: &FogVolume,
    world_from_local: &Affine3A,
) -> Option<GpuFogVolumeShadow> {
    let extinction = fog_volume.surface_shadows
        * fog_volume.density_factor
        * (fog_volume.absorption + fog_volume.scattering);
    let is_flat = world_from_local.matrix3.determinant() == 0.0;
    if extinction <= 0.0 || is_flat || fog_volume.density_texture.is_some() {
        return None;
    }
    let axes = &world_from_local.matrix3;
    let half_size = 0.5 * (axes.x_axis.abs() + axes.y_axis.abs() + axes.z_axis.abs());
    Some(GpuFogVolumeShadow {
        local_from_world: world_from_local.inverse().into(),
        world_min: (world_from_local.translation - half_size).into(),
        extinction,
        world_max: (world_from_local.translation + half_size).into(),
    })
}

pub fn prepare_fog_volume_shadows(
    mut shadows: ResMut<FogVolumeShadows>,
    clusterable_objects: Res<GlobalClusterableObjectMeta>,
    point_lights: Query<&ExtractedPointLight>,
    rect_lights: Query<&ExtractedRectLight>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
) {
    if !shadows.enabled() {
        return;
    }
    let FogVolumeShadows {
        buffer,
        world_from_local,
        ..
    } = &mut *shadows;

    let words_per_light = world_from_local.len().div_ceil(32);
    let light_count = clusterable_objects.gpu_clustered_lights.len();
    let masks = &mut buffer.get_mut().light_masks;
    masks.clear();
    masks.resize((light_count * words_per_light).max(1), 0);

    for (&entity, &light_index) in &clusterable_objects.entity_to_index {
        let first_word = light_index * words_per_light;
        let mask = &mut masks[first_word..first_word + words_per_light];
        if let Ok(light) = point_lights.get(entity) {
            let range = Sphere {
                center: light.transform.translation_vec3a(),
                radius: light.range,
            };
            match light.spot_light_angles {
                Some((_, outer_angle)) => {
                    let cone = spot_light_cone(&light.transform, outer_angle);
                    set_reached_volumes(&range, &cone, world_from_local, mask);
                }
                None => set_reached_volumes(&range, &[], world_from_local, mask),
            }
        } else if let Ok(light) = rect_lights.get(entity) {
            // Lit surfaces are within its range of its middle, and the segment
            // from one to the light ends on the rectangle.
            let range = Sphere {
                center: light.transform.translation_vec3a(),
                radius: light.range.max(0.5 * ops::hypot(light.width, light.height)),
            };
            let front = half_space_through(
                light.transform.translation(),
                light.transform.forward().into(),
            );
            set_reached_volumes(&range, &[front], world_from_local, mask);
        }
    }

    buffer.write_buffer(&render_device, &render_queue);
}

/// Sets the bit of each fog volume that a light can reach: within its range
/// and inside each of `bounds`, the half-spaces that hold where it shines.
fn set_reached_volumes(
    range: &Sphere,
    bounds: &[HalfSpace],
    world_from_local: &[Affine3A],
    mask: &mut [u32],
) {
    for (volume_index, world_from_local) in world_from_local.iter().enumerate() {
        let center = world_from_local.translation.extend(1.0);
        let is_reached = range.intersects_obb(&UNIT_CUBE, world_from_local)
            && bounds.iter().all(|half_space| {
                let extent =
                    UNIT_CUBE.relative_radius(&half_space.normal(), &world_from_local.matrix3);
                half_space.normal_d().dot(center) + extent > 0.0
            });
        if is_reached {
            mask[volume_index / 32] |= 1 << (volume_index % 32);
        }
    }
}

/// The half-spaces that hold a spot light's cone: in front of the light, and
/// inside four planes that touch the cone along its sides.
fn spot_light_cone(transform: &GlobalTransform, outer_angle: f32) -> [HalfSpace; 5] {
    let apex = transform.translation();
    let forward = Vec3::from(transform.forward());
    let (sin, cos) = ops::sin_cos(outer_angle);
    let (side, other_side) = forward.any_orthonormal_pair();
    [
        forward,
        forward * sin - side * cos,
        forward * sin + side * cos,
        forward * sin - other_side * cos,
        forward * sin + other_side * cos,
    ]
    .map(|normal| half_space_through(apex, normal))
}

/// The half-space on the side of `normal` of the plane through `point`.
fn half_space_through(point: Vec3, normal: Vec3) -> HalfSpace {
    HalfSpace::new(normal.extend(-normal.dot(point)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_math::Quat;
    use bevy_transform::components::Transform;

    fn smoke(surface_shadows: f32) -> FogVolume {
        FogVolume {
            density_factor: 0.5,
            absorption: 0.2,
            scattering: 0.4,
            surface_shadows,
            ..Default::default()
        }
    }

    #[test]
    fn surface_shadows_scale_the_extinction() {
        let extinction = |surface_shadows| {
            fog_volume_shadow(&smoke(surface_shadows), &Affine3A::IDENTITY)
                .map(|volume| volume.extinction)
        };
        assert_eq!(extinction(0.0), None);
        assert!((extinction(0.5).unwrap() - 0.15).abs() < 1e-6);
        assert!((extinction(1.0).unwrap() - 0.3).abs() < 1e-6);
    }

    #[test]
    fn volumes_carry_their_bounds_in_world_space() {
        // 4 x 2 x 2 m, turned a quarter around y, its middle at (10, 1, 0).
        let world_from_local = Affine3A::from_scale_rotation_translation(
            Vec3::new(4.0, 2.0, 2.0),
            Quat::from_rotation_y(core::f32::consts::FRAC_PI_2),
            Vec3::new(10.0, 1.0, 0.0),
        );
        let volume = fog_volume_shadow(&smoke(1.0), &world_from_local).unwrap();
        let (min, max) = (volume.world_min, volume.world_max);
        assert!(min.abs_diff_eq(Vec3::new(9.0, 0.0, -2.0), 1e-5));
        assert!(max.abs_diff_eq(Vec3::new(11.0, 2.0, 2.0), 1e-5));
    }

    #[test]
    fn the_overall_bounds_hold_every_volume() {
        let volume_at = |x| {
            let world_from_local = Affine3A::from_translation(Vec3::new(x, 0.0, 0.0));
            fog_volume_shadow(&smoke(1.0), &world_from_local).unwrap()
        };
        let (min, max) = overall_bounds(&[volume_at(-3.0), volume_at(5.0)]);
        assert_eq!(min, Vec3::new(-3.5, -0.5, -0.5));
        assert_eq!(max, Vec3::new(5.5, 0.5, 0.5));
    }

    #[test]
    fn flat_volumes_are_skipped() {
        let flat = Affine3A::from_scale(Vec3::new(4.0, 0.0, 4.0));
        assert!(fog_volume_shadow(&smoke(1.0), &flat).is_none());
    }

    #[test]
    fn lights_only_reach_volumes_within_their_range() {
        let room = |x| {
            Affine3A::from_scale_rotation_translation(
                Vec3::new(4.0, 3.0, 4.0),
                Quat::from_rotation_y(0.5),
                Vec3::new(x, 0.0, 0.0),
            )
        };
        let mut rooms = vec![room(100.0); 34];
        rooms[0] = room(0.0);
        rooms[33] = room(6.0);

        let lamp = Sphere {
            center: Vec3A::ZERO,
            radius: 5.0,
        };
        let mut mask = [0; 2];
        set_reached_volumes(&lamp, &[], &rooms, &mut mask);
        assert_eq!(mask, [1, 1 << 1]);
    }

    fn box_at(x: f32, y: f32) -> Affine3A {
        Affine3A::from_scale_rotation_translation(
            Vec3::splat(2.0),
            Quat::IDENTITY,
            Vec3::new(x, y, 0.0),
        )
    }

    #[test]
    fn spot_lights_only_reach_volumes_in_their_cone() {
        // 6 m up, shining down, 30° from its axis to its edge: it lights the
        // ground within 3.46 m of the point below it.
        let transform = GlobalTransform::from(
            Transform::from_xyz(0.0, 6.0, 0.0).looking_at(Vec3::ZERO, Vec3::Z),
        );
        let range = Sphere {
            center: Vec3A::new(0.0, 6.0, 0.0),
            radius: 15.0,
        };
        let cone = spot_light_cone(&transform, 30f32.to_radians());
        let volumes = [
            box_at(0.0, 1.0), // below the light
            box_at(4.0, 1.0), // from 3 m off its axis, on the ground
            box_at(8.0, 1.0), // in range, out of the cone
            box_at(0.0, 6.0), // around the light
            box_at(0.0, 9.0), // above the light
        ];
        let mut mask = [0];
        set_reached_volumes(&range, &cone, &volumes, &mut mask);
        assert_eq!(mask, [0b01011]);
    }

    #[test]
    fn rect_lights_only_reach_volumes_in_front_of_them() {
        // On a ceiling 3 m up, facing down.
        let panel = Vec3::new(0.0, 3.0, 0.0);
        let range = Sphere {
            center: panel.into(),
            radius: 10.0,
        };
        let front = half_space_through(panel, Vec3::NEG_Y);
        let volumes = [
            box_at(0.0, 1.0), // below the panel
            box_at(0.0, 3.5), // through the ceiling
            box_at(0.0, 5.0), // above the ceiling
        ];
        let mut mask = [0];
        set_reached_volumes(&range, &[front], &volumes, &mut mask);
        assert_eq!(mask, [0b011]);
    }
}
