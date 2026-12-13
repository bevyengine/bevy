use alloc::{borrow::Cow, boxed::Box, format};
use core::marker::PhantomData;

use bevy_app::App;
use bevy_asset::{Handle, LoadContext};
use bevy_ecs::prelude::*;
use bevy_gltf::{
    extensions::{ErasedGltfExtensionHandler, GltfExtensionHandler, GltfExtensionHandlers},
    gltf, GltfAssetLabel, GltfMaterial,
};

use crate::{ExtendedMaterial, Material, MaterialExtension, MeshMaterial3d, StandardMaterial};

/// Registers a [`GltfExtensionHandler`] on the [`App`].
///
/// Requires [`bevy_gltf::GltfPlugin`] to have already been added to the app.
pub fn register_gltf_extension_handler(app: &mut App, handler: impl GltfExtensionHandler) {
    #[cfg(target_family = "wasm")]
    bevy_tasks::block_on(async {
        app.world_mut()
            .resource_mut::<GltfExtensionHandlers>()
            .0
            .write()
            .await
            .push(Box::new(handler));
    });

    #[cfg(not(target_family = "wasm"))]
    app.world_mut()
        .resource_mut::<GltfExtensionHandlers>()
        .0
        .write_blocking()
        .push(Box::new(handler));
}

pub(crate) fn add_gltf(app: &mut App) {
    register_gltf_extension_handler(
        app,
        GltfMaterialHandler::new("std", |_, _, material| {
            standard_material_from_gltf_material(material)
        }),
    );
}

/// Converts a [`GltfMaterial`] to a [`StandardMaterial`]
pub fn standard_material_from_gltf_material(material: &GltfMaterial) -> StandardMaterial {
    StandardMaterial {
        base_color: material.base_color,
        base_color_channel: material.base_color_channel.clone(),
        base_color_texture: material.base_color_texture.clone(),
        emissive: material.emissive,
        emissive_channel: material.emissive_channel.clone(),
        emissive_texture: material.emissive_texture.clone(),
        perceptual_roughness: material.perceptual_roughness,
        metallic: material.metallic,
        metallic_roughness_channel: material.metallic_roughness_channel.clone(),
        metallic_roughness_texture: material.metallic_roughness_texture.clone(),
        reflectance: material.reflectance,
        specular_tint: material.specular_tint,
        specular_transmission: material.specular_transmission,
        #[cfg(feature = "pbr_transmission_textures")]
        specular_transmission_channel: material.specular_transmission_channel.clone(),
        #[cfg(feature = "pbr_transmission_textures")]
        specular_transmission_texture: material.specular_transmission_texture.clone(),
        thickness: material.thickness,
        #[cfg(feature = "pbr_transmission_textures")]
        thickness_channel: material.thickness_channel.clone(),
        #[cfg(feature = "pbr_transmission_textures")]
        thickness_texture: material.thickness_texture.clone(),
        ior: material.ior,
        dispersion: material.dispersion,
        attenuation_distance: material.attenuation_distance,
        attenuation_color: material.attenuation_color,
        normal_map_channel: material.normal_map_channel.clone(),
        normal_map_texture: material.normal_map_texture.clone(),
        occlusion_channel: material.occlusion_channel.clone(),
        occlusion_texture: material.occlusion_texture.clone(),
        #[cfg(feature = "pbr_specular_textures")]
        specular_channel: material.specular_channel.clone(),
        #[cfg(feature = "pbr_specular_textures")]
        specular_texture: material.specular_texture.clone(),
        #[cfg(feature = "pbr_specular_textures")]
        specular_tint_channel: material.specular_tint_channel.clone(),
        #[cfg(feature = "pbr_specular_textures")]
        specular_tint_texture: material.specular_tint_texture.clone(),
        clearcoat: material.clearcoat,
        #[cfg(feature = "pbr_multi_layer_material_textures")]
        clearcoat_channel: material.clearcoat_channel.clone(),
        #[cfg(feature = "pbr_multi_layer_material_textures")]
        clearcoat_texture: material.clearcoat_texture.clone(),
        clearcoat_perceptual_roughness: material.clearcoat_perceptual_roughness,
        #[cfg(feature = "pbr_multi_layer_material_textures")]
        clearcoat_roughness_channel: material.clearcoat_roughness_channel.clone(),
        #[cfg(feature = "pbr_multi_layer_material_textures")]
        clearcoat_roughness_texture: material.clearcoat_roughness_texture.clone(),
        #[cfg(feature = "pbr_multi_layer_material_textures")]
        clearcoat_normal_channel: material.clearcoat_normal_channel.clone(),
        #[cfg(feature = "pbr_multi_layer_material_textures")]
        clearcoat_normal_texture: material.clearcoat_normal_texture.clone(),
        anisotropy_strength: material.anisotropy_strength,
        anisotropy_rotation: material.anisotropy_rotation,
        #[cfg(feature = "pbr_anisotropy_texture")]
        anisotropy_channel: material.anisotropy_channel.clone(),
        #[cfg(feature = "pbr_anisotropy_texture")]
        anisotropy_texture: material.anisotropy_texture.clone(),
        double_sided: material.double_sided,
        cull_mode: material.cull_mode,
        unlit: material.unlit,
        alpha_mode: material.alpha_mode,
        uv_transform: material.uv_transform,
        ..Default::default()
    }
}

/// A [`GltfExtensionHandler`] that builds a custom [`Material`] `M` for each glTF material
/// and attaches [`MeshMaterial3d<M>`](MeshMaterial3d) to spawned mesh primitives.
///
/// Each glTF material is converted once and stored as a labeled sub-asset under
/// `{material_label}/{label_suffix}`, so primitives sharing a glTF material automatically
/// share the same [`Handle<M>`] (preserving batching and instancing).
///
/// To replace [`StandardMaterial`] with an [`ExtendedMaterial<StandardMaterial, E>`](ExtendedMaterial),
/// disable `PbrPlugin::gltf_enable_standard_materials` and register [`gltf_extended_material_handler`]
/// via [`register_gltf_extension_handler`].
pub struct GltfMaterialHandler<M: Material, F> {
    label_suffix: Cow<'static, str>,
    build: F,
    _marker: PhantomData<fn() -> M>,
}

impl<M: Material, F: Clone> Clone for GltfMaterialHandler<M, F> {
    fn clone(&self) -> Self {
        Self {
            label_suffix: self.label_suffix.clone(),
            build: self.build.clone(),
            _marker: PhantomData,
        }
    }
}

impl<M: Material, F> GltfMaterialHandler<M, F>
where
    F: Fn(&mut LoadContext<'_>, Option<&gltf::Material>, &GltfMaterial) -> M
        + Clone
        + Send
        + Sync
        + 'static,
{
    /// Creates a handler that builds material `M` for every glTF material (and the glTF
    /// default material, where `gltf_material` is `None`).
    ///
    /// `label_suffix` is appended to each glTF material's asset label (`{label}/{label_suffix}`)
    /// and must be unique among registered [`GltfMaterialHandler`]s.
    pub fn new(label_suffix: impl Into<Cow<'static, str>>, build: F) -> Self {
        Self {
            label_suffix: label_suffix.into(),
            build,
            _marker: PhantomData,
        }
    }
}

/// Creates a [`GltfMaterialHandler`] that converts every glTF material into an
/// [`ExtendedMaterial<StandardMaterial, E>`](ExtendedMaterial), using
/// [`standard_material_from_gltf_material`] for `base` and `build_extension` for `extension`.
pub fn gltf_extended_material_handler<E, F>(
    label_suffix: impl Into<Cow<'static, str>>,
    build_extension: F,
) -> GltfMaterialHandler<
    ExtendedMaterial<StandardMaterial, E>,
    impl Fn(
            &mut LoadContext<'_>,
            Option<&gltf::Material>,
            &GltfMaterial,
        ) -> ExtendedMaterial<StandardMaterial, E>
        + Clone
        + Send
        + Sync
        + 'static,
>
where
    E: MaterialExtension,
    F: Fn(&mut LoadContext<'_>, Option<&gltf::Material>, &GltfMaterial) -> E
        + Clone
        + Send
        + Sync
        + 'static,
{
    GltfMaterialHandler::new(label_suffix, move |load_context, gltf_mat, mat| {
        ExtendedMaterial {
            base: standard_material_from_gltf_material(mat),
            extension: build_extension(load_context, gltf_mat, mat),
        }
    })
}

impl<M: Material, F> GltfExtensionHandler for GltfMaterialHandler<M, F>
where
    F: Fn(&mut LoadContext<'_>, Option<&gltf::Material>, &GltfMaterial) -> M
        + Clone
        + Send
        + Sync
        + 'static,
{
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> {
        Box::new(self.clone())
    }

    fn on_root(
        &mut self,
        load_context: &mut LoadContext<'_>,
        _gltf: &gltf::Gltf,
        _settings: &bevy_gltf::GltfLoaderSettings,
    ) {
        let label = format!("{}/{}", GltfAssetLabel::DefaultMaterial, self.label_suffix);
        let material = (self.build)(load_context, None, &GltfMaterial::default());
        load_context.add_labeled_asset(label, material);
    }

    fn on_material(
        &mut self,
        load_context: &mut LoadContext<'_>,
        gltf_material: &gltf::Material,
        _material: Handle<GltfMaterial>,
        material_asset: &GltfMaterial,
        material_label: &str,
    ) {
        let label = format!("{material_label}/{}", self.label_suffix);
        let material = (self.build)(load_context, Some(gltf_material), material_asset);
        load_context.add_labeled_asset(label, material);
    }

    fn on_spawn_mesh_and_material(
        &mut self,
        load_context: &mut LoadContext<'_>,
        _primitive: &gltf::Primitive,
        _mesh: &gltf::Mesh,
        _material: &gltf::Material,
        entity: &mut EntityWorldMut,
        material_label: &str,
    ) {
        let label = format!("{material_label}/{}", self.label_suffix);
        let handle = load_context.get_label_handle::<M>(label);
        entity.insert(MeshMaterial3d(handle));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_asset::Asset;
    use bevy_reflect::Reflect;
    use bevy_render::render_resource::AsBindGroup;

    #[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
    struct TestExtension {
        #[uniform(100)]
        tint: f32,
    }

    impl MaterialExtension for TestExtension {}

    #[test]
    fn register_gltf_extension_handler_appends_handler() {
        let mut app = App::new();
        app.init_resource::<GltfExtensionHandlers>();

        let handler =
            gltf_extended_material_handler("test_ext", |_, _, _| TestExtension { tint: 0.5 });
        let _cloned = GltfExtensionHandler::dyn_clone(&handler);
        register_gltf_extension_handler(&mut app, handler);

        let count = app
            .world()
            .resource::<GltfExtensionHandlers>()
            .0
            .read_blocking()
            .len();
        assert_eq!(count, 1);
    }
}
