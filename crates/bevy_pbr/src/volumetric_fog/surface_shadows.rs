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
use bevy_math::{Affine3A, Mat4, Vec3A};
use bevy_render::{
    render_resource::{BindingResource, ShaderType, StorageBuffer},
    renderer::{RenderDevice, RenderQueue},
    Extract,
};
use bevy_transform::components::GlobalTransform;

use crate::{ExtractedPointLight, GlobalClusterableObjectMeta};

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
    extinction: f32,
}

/// The fog volumes that dim surfaces and the clustered lights that reach them,
/// in a single storage buffer: the fragment stage of mesh pipelines has few
/// storage buffers to spare (8 under WebGPU's default limits).
#[derive(ShaderType)]
pub struct GpuFogVolumeShadows {
    volume_count: u32,
    volumes: [GpuFogVolumeShadow; MAX_FOG_VOLUME_SHADOWS],
    /// For each clustered light, `volume_count.div_ceil(32)` words: bit `i` is
    /// set when the light's range reaches volume `i`.
    #[shader(size(runtime))]
    light_masks: Vec<u32>,
}

impl Default for GpuFogVolumeShadows {
    fn default() -> Self {
        Self {
            volume_count: 0,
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
    gpu_volumes.volume_count = world_from_local.len() as u32;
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
    Some(GpuFogVolumeShadow {
        local_from_world: world_from_local.inverse().into(),
        extinction,
    })
}

pub fn prepare_fog_volume_shadows(
    mut shadows: ResMut<FogVolumeShadows>,
    clusterable_objects: Res<GlobalClusterableObjectMeta>,
    point_lights: Query<&ExtractedPointLight>,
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
        let Ok(light) = point_lights.get(entity) else {
            continue;
        };
        let light_range = Sphere {
            center: light.transform.translation_vec3a(),
            radius: light.range,
        };
        let first_word = light_index * words_per_light;
        set_reached_volumes(
            &light_range,
            world_from_local,
            &mut masks[first_word..first_word + words_per_light],
        );
    }

    buffer.write_buffer(&render_device, &render_queue);
}

fn set_reached_volumes(light_range: &Sphere, world_from_local: &[Affine3A], mask: &mut [u32]) {
    for (volume_index, world_from_local) in world_from_local.iter().enumerate() {
        if light_range.intersects_obb(&UNIT_CUBE, world_from_local) {
            mask[volume_index / 32] |= 1 << (volume_index % 32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_math::{Quat, Vec3};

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
        set_reached_volumes(&lamp, &rooms, &mut mask);
        assert_eq!(mask, [1, 1 << 1]);
    }
}
