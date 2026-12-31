use super::{
    allocator::{RetainedBindingArray, SlotAllocator},
    instances::{InstanceState, MAX_MESH_SLAB_COUNT},
    StandardMaterialAssets,
};
use bevy_asset::AssetId;
use bevy_color::{ColorToComponents, LinearRgba};
use bevy_image::Image;
use bevy_material::AlphaMode;
use bevy_math::{Mat2, Vec2, Vec3};
use bevy_pbr::StandardMaterial;
use bevy_platform::collections::{HashMap, HashSet};
use bevy_render::{
    impl_atomic_pod,
    render_asset::{ExtractedAssets, RenderAssets},
    render_resource::{
        AtomicPod, AtomicSparseBufferVec, BufferUsages, Sampler, TextureView, WgpuLimits,
    },
    texture::GpuImage,
};
use bevy_utils::once;
use bytemuck::{Pod, Zeroable};
use core::num::NonZeroU32;
use tracing::{info_span, warn};

pub const MAX_TEXTURE_COUNT: NonZeroU32 = NonZeroU32::new(5_000).unwrap();

/// The number of texture and sampler slots that fit the device's binding array limits, capped at
/// [`MAX_TEXTURE_COUNT`].
///
/// Each texture slot has its own sampler, so the sampler limit caps both arrays. The mesh slab
/// arrays in the same bind group use part of the non-sampler element limit.
pub fn texture_capacity(limits: &WgpuLimits) -> NonZeroU32 {
    let texture_limit = limits
        .max_binding_array_elements_per_shader_stage
        .saturating_sub(2 * MAX_MESH_SLAB_COUNT.get());
    let capacity = MAX_TEXTURE_COUNT
        .get()
        .min(limits.max_binding_array_sampler_elements_per_shader_stage)
        .min(texture_limit);
    NonZeroU32::new(capacity).unwrap_or(NonZeroU32::MIN)
}
const TEXTURE_MAP_NONE: u32 = u32::MAX;

const MATERIAL_FLAG_DOUBLE_SIDED: u32 = 1 << 0;
const MATERIAL_FLAG_FLIP_NORMAL_MAP_Y: u32 = 1 << 1;

/// The four textures a [`StandardMaterial`] can reference, in [`GpuMaterial`] field order.
type MaterialTextures = [Option<AssetId<Image>>; 4];

#[derive(Clone, Copy, Default, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct GpuMaterial {
    normal_map_texture_id: u32,
    base_color_texture_id: u32,
    emissive_texture_id: u32,
    metallic_roughness_texture_id: u32,
    base_color: Vec3,
    perceptual_roughness: f32,
    emissive: Vec3,
    metallic: f32,
    ior: f32,
    flags: u32,
    uv_translation: Vec2,
    uv_transform: Mat2,
    alpha: f32,
    alpha_cutoff: f32,
    normal_map_scale: f32,
    _padding: f32,
}

impl_atomic_pod!(GpuMaterial, GpuMaterialBlob);

/// Stable material and texture slots, plus the retry state for assets that aren't ready yet.
pub struct AssetState {
    pub textures: RetainedBindingArray<AssetId<Image>, (TextureView, Sampler)>,
    pub materials: AtomicSparseBufferVec<GpuMaterial>,
    pub material_slots: SlotAllocator<AssetId<StandardMaterial>>,
    material_textures: HashMap<AssetId<StandardMaterial>, MaterialTextures>,
    pub emissive_materials: HashSet<AssetId<StandardMaterial>>,
    pub non_opaque_materials: HashSet<AssetId<StandardMaterial>>,
    /// Materials to retry because at least one required texture is not on the GPU yet.
    unresolved_materials: HashSet<AssetId<StandardMaterial>>,
    /// Bound images whose replacement GPU data has not landed yet.
    pending_texture_updates: HashSet<AssetId<Image>>,
    /// Length of the texture and sampler binding arrays, at most [`MAX_TEXTURE_COUNT`].
    texture_capacity: NonZeroU32,
}

impl AssetState {
    pub fn new(texture_capacity: NonZeroU32) -> Self {
        Self {
            textures: RetainedBindingArray::new(),
            materials: AtomicSparseBufferVec::new(BufferUsages::STORAGE, "solari_materials".into()),
            material_slots: SlotAllocator::new(),
            material_textures: HashMap::default(),
            emissive_materials: HashSet::default(),
            non_opaque_materials: HashSet::default(),
            unresolved_materials: HashSet::default(),
            pending_texture_updates: HashSet::default(),
            texture_capacity,
        }
    }

    pub fn update_materials(
        &mut self,
        instances: &mut InstanceState,
        material_assets: &StandardMaterialAssets,
        texture_assets: &RenderAssets<GpuImage>,
    ) {
        let _span = info_span!("update_materials").entered();

        for material_id in &material_assets.removed {
            self.remove_material(*material_id, instances);
        }
        for material_id in &material_assets.changed {
            self.update_material(*material_id, instances, material_assets, texture_assets);
        }
    }

    /// Swaps in uploaded replacements and retries materials waiting on images.
    pub fn update_textures(
        &mut self,
        instances: &mut InstanceState,
        extracted_images: &ExtractedAssets<GpuImage>,
        texture_assets: &RenderAssets<GpuImage>,
        material_assets: &StandardMaterialAssets,
    ) {
        let _span = info_span!("update_textures").entered();

        let mut pending = core::mem::take(&mut self.pending_texture_updates);
        pending.extend(extracted_images.added.iter().copied());

        for image_id in pending {
            if !self.textures.contains(&image_id) {
                continue;
            }

            match texture_assets.get(image_id) {
                Some(image) => self.textures.replace(
                    &image_id,
                    (image.texture_view.clone(), image.sampler.clone()),
                ),
                None => {
                    self.pending_texture_updates.insert(image_id);
                }
            }
        }

        for material_id in core::mem::take(&mut self.unresolved_materials) {
            self.update_material(material_id, instances, material_assets, texture_assets);
        }
    }

    /// Resolves a material's textures and writes it into its stable slot.
    fn update_material(
        &mut self,
        material_id: AssetId<StandardMaterial>,
        instances: &mut InstanceState,
        material_assets: &StandardMaterialAssets,
        texture_assets: &RenderAssets<GpuImage>,
    ) {
        let Some(material) = material_assets.get(&material_id) else {
            self.remove_material(material_id, instances);
            return;
        };

        let was_resolved = self.material_slots.contains(&material_id);
        let handles = [
            &material.normal_map_texture,
            &material.base_color_texture,
            &material.emissive_texture,
            &material.metallic_roughness_texture,
        ];

        // Resolve first so a missing texture leaves no partially acquired slots
        let mut textures: MaterialTextures = [None; 4];
        for (slot, handle) in textures.iter_mut().zip(handles) {
            let Some(handle) = handle else { continue };
            let image_id = handle.id();
            if texture_assets.get(image_id).is_none() {
                self.defer_material(material_id, instances);
                return;
            }
            *slot = Some(image_id);
        }

        if self.new_texture_count(&textures) > self.textures.vacancies(self.texture_capacity.get())
        {
            // At the limit, release the old set once so a replacement can reuse those slots
            self.release_material_textures(material_id);
            self.material_textures.remove(&material_id);

            if self.new_texture_count(&textures)
                > self.textures.vacancies(self.texture_capacity.get())
            {
                once!(warn!(
                    "Solari scene needs more than {} textures. Materials past that limit will not \
                     be rendered.",
                    self.texture_capacity.get()
                ));
                self.defer_material(material_id, instances);
                return;
            }
        }

        let mut texture_ids = [TEXTURE_MAP_NONE; 4];
        for (texture_id, image_id) in texture_ids.iter_mut().zip(textures) {
            let Some(image_id) = image_id else { continue };
            let image = texture_assets.get(image_id).unwrap();
            if let Some(slot) = self
                .textures
                .acquire(image_id, self.texture_capacity.get(), || {
                    (image.texture_view.clone(), image.sampler.clone())
                })
            {
                *texture_id = slot;
            }
        }

        self.release_material_textures(material_id);
        self.material_textures.insert(material_id, textures);
        self.unresolved_materials.remove(&material_id);
        let slot = self.material_slots.get_or_allocate(material_id);

        let base_color = LinearRgba::from(material.base_color);

        let emissive = material.emissive.to_vec3();
        let is_emissive = emissive != Vec3::ZERO;

        let alpha_cutoff = match material.alpha_mode {
            AlphaMode::Mask(cutoff) => cutoff,
            // Without MSAA alpha to coverage is treated as a mask with a cutoff of 0.5
            AlphaMode::AlphaToCoverage => 0.5,
            AlphaMode::Opaque
            | AlphaMode::Blend
            | AlphaMode::Premultiplied
            | AlphaMode::Add
            | AlphaMode::Multiply => 0.0,
        };
        let is_opaque = match material.alpha_mode {
            AlphaMode::Opaque => true,
            AlphaMode::Mask(_) | AlphaMode::AlphaToCoverage => false,
            // TODO: Solari doesn't support transparency yet, so these are traced as opaque for now
            #[expect(clippy::match_same_arms, reason = "Transparency not yet supported")]
            AlphaMode::Blend | AlphaMode::Premultiplied | AlphaMode::Add | AlphaMode::Multiply => {
                true
            }
        };

        let mut flags = 0;
        if material.double_sided {
            flags |= MATERIAL_FLAG_DOUBLE_SIDED;
        }
        if material.flip_normal_map_y {
            flags |= MATERIAL_FLAG_FLIP_NORMAL_MAP_Y;
        }

        self.materials.grow_and_set(
            slot,
            GpuMaterial {
                normal_map_texture_id: texture_ids[0],
                base_color_texture_id: texture_ids[1],
                emissive_texture_id: texture_ids[2],
                metallic_roughness_texture_id: texture_ids[3],
                base_color: base_color.to_vec3(),
                perceptual_roughness: material.perceptual_roughness.clamp(0.0, 1.0),
                emissive,
                metallic: material.metallic.clamp(0.0, 1.0),
                ior: ior_from_reflectance(material.reflectance),
                flags,
                uv_translation: material.uv_transform.translation,
                uv_transform: material.uv_transform.matrix2,
                alpha: base_color.alpha,
                alpha_cutoff,
                normal_map_scale: material.normal_map_scale,
                _padding: 0.0,
            },
        );

        let was_emissive = if is_emissive {
            !self.emissive_materials.insert(material_id)
        } else {
            self.emissive_materials.remove(&material_id)
        };
        let was_opaque = if is_opaque {
            !self.non_opaque_materials.remove(&material_id)
        } else {
            self.non_opaque_materials.insert(material_id)
        };
        if !was_resolved || was_emissive != is_emissive || was_opaque != is_opaque {
            instances.invalidate_material(material_id);
        }
    }

    fn new_texture_count(&self, textures: &MaterialTextures) -> u32 {
        let mut count = 0;
        for (index, image_id) in textures.iter().enumerate() {
            let Some(image_id) = image_id else { continue };
            let counted_already = textures[..index].contains(&Some(*image_id));
            if !counted_already && !self.textures.contains(image_id) {
                count += 1;
            }
        }
        count
    }

    fn defer_material(
        &mut self,
        material_id: AssetId<StandardMaterial>,
        instances: &mut InstanceState,
    ) {
        self.remove_material(material_id, instances);
        self.unresolved_materials.insert(material_id);
    }

    fn remove_material(
        &mut self,
        material_id: AssetId<StandardMaterial>,
        instances: &mut InstanceState,
    ) {
        self.unresolved_materials.remove(&material_id);
        if self.material_slots.remove(&material_id).is_none() {
            return;
        }

        self.release_material_textures(material_id);
        self.material_textures.remove(&material_id);
        self.emissive_materials.remove(&material_id);
        self.non_opaque_materials.remove(&material_id);
        instances.invalidate_material(material_id);
    }

    fn release_material_textures(&mut self, material_id: AssetId<StandardMaterial>) {
        let Some(textures) = self.material_textures.get(&material_id).copied() else {
            return;
        };
        for image_id in textures.into_iter().flatten() {
            self.textures.release(&image_id);
        }
    }
}

/// Index of refraction of a dielectric with the given [`StandardMaterial::reflectance`].
fn ior_from_reflectance(reflectance: f32) -> f32 {
    // F0 = 0.16 * reflectance^2
    let f0_sqrt = 0.4 * reflectance.clamp(0.0, 1.0);
    (1.0 + f0_sqrt) / (1.0 - f0_sqrt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ior_from_reflectance_matches_known_materials() {
        for (reflectance, ior) in [(0.0, 1.0), (0.5, 1.5), (1.0, 7.0 / 3.0)] {
            assert!((ior_from_reflectance(reflectance) - ior).abs() < 1e-5);
        }
    }

    #[test]
    fn texture_capacity_fits_device_limits() {
        let mut limits = WgpuLimits {
            max_binding_array_elements_per_shader_stage: 500_000,
            max_binding_array_sampler_elements_per_shader_stage: 1_024,
            ..WgpuLimits::default()
        };
        assert_eq!(texture_capacity(&limits).get(), 1_024);

        limits.max_binding_array_sampler_elements_per_shader_stage = 1_000_000;
        assert_eq!(texture_capacity(&limits), MAX_TEXTURE_COUNT);

        limits.max_binding_array_elements_per_shader_stage = 2 * MAX_MESH_SLAB_COUNT.get() + 300;
        assert_eq!(texture_capacity(&limits).get(), 300);

        limits.max_binding_array_elements_per_shader_stage = 0;
        assert_eq!(texture_capacity(&limits).get(), 1);
    }
}
