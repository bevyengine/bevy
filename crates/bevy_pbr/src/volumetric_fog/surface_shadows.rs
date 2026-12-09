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
use bevy_math::{Affine3A, Mat4, Vec3A};
use bevy_render::{
    render_resource::{BindingResource, ShaderType, StorageBuffer},
    renderer::{RenderDevice, RenderQueue},
    Extract,
};
use bevy_transform::components::GlobalTransform;

use crate::{ExtractedPointLight, GlobalClusterableObjectMeta};

const UNIT_CUBE: Aabb = Aabb {
    center: Vec3A::ZERO,
    half_extents: Vec3A::splat(0.5),
};

#[derive(Clone, Copy, ShaderType)]
pub struct GpuFogVolumeShadow {
    local_from_world: Mat4,
    extinction: f32,
}

#[derive(Resource)]
pub struct FogVolumeShadows {
    volumes: StorageBuffer<Vec<GpuFogVolumeShadow>>,
    world_from_local: Vec<Affine3A>,
    light_masks: StorageBuffer<Vec<u32>>,
    supported: bool,
}

impl FromWorld for FogVolumeShadows {
    fn from_world(world: &mut World) -> Self {
        let limits = world.resource::<RenderDevice>().limits();
        let mut volumes = StorageBuffer::default();
        volumes.set_label(Some("fog_volume_shadows"));
        let mut light_masks = StorageBuffer::default();
        light_masks.set_label(Some("fog_volume_light_masks"));
        Self {
            volumes,
            world_from_local: Vec::new(),
            light_masks,
            supported: limits.max_storage_buffers_per_shader_stage > 0,
        }
    }
}

impl FogVolumeShadows {
    pub fn enabled(&self) -> bool {
        self.supported && !self.world_from_local.is_empty()
    }

    pub fn bindings(&self) -> Option<(BindingResource<'_>, BindingResource<'_>)> {
        if !self.enabled() {
            return None;
        }
        Some((self.volumes.binding()?, self.light_masks.binding()?))
    }
}

pub fn extract_fog_volume_shadows(
    mut shadows: ResMut<FogVolumeShadows>,
    fog_volumes: Extract<Query<(&FogVolume, &GlobalTransform, &InheritedVisibility)>>,
) {
    let FogVolumeShadows {
        volumes,
        world_from_local,
        ..
    } = &mut *shadows;
    volumes.get_mut().clear();
    world_from_local.clear();

    for (fog_volume, transform, visibility) in &fog_volumes {
        if !visibility.get() {
            continue;
        }
        let transform = transform.affine();
        if let Some(volume) = fog_volume_shadow(fog_volume, &transform) {
            volumes.get_mut().push(volume);
            world_from_local.push(transform);
        }
    }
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
        volumes,
        world_from_local,
        light_masks,
        ..
    } = &mut *shadows;

    let words_per_light = world_from_local.len().div_ceil(32);
    let light_count = clusterable_objects.gpu_clustered_lights.len();
    let masks = light_masks.get_mut();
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

    volumes.write_buffer(&render_device, &render_queue);
    light_masks.write_buffer(&render_device, &render_queue);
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
