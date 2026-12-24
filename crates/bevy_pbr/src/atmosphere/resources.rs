use crate::{
    ExtractedAtmosphere, ExtractedDirectionalLight, GpuLights, GpuScatteringMedium, LightMeta,
    LinearSampler, ScatteringMediumSampler,
};
use bevy_asset::{load_embedded_asset, AssetId, Handle};
use bevy_camera::{Camera, Camera3d};
use bevy_color::ColorToComponents;
use bevy_core_pipeline::FullscreenShader;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    error::BevyError,
    query::With,
    resource::Resource,
    system::{Commands, Query, Res, ResMut},
    world::{FromWorld, World},
};
use bevy_image::ToExtents;
use bevy_light::atmosphere::ScatteringMedium;
use bevy_math::{Affine3A, Mat4, Vec3, Vec3A};
use bevy_platform::hash::FixedHasher;
use bevy_render::{
    extract_component::ComponentUniforms,
    render_asset::RenderAssets,
    render_resource::{binding_types::*, *},
    renderer::{RenderDevice, RenderQueue},
    texture::{CachedTexture, TextureCache},
    view::{ExtractedView, Msaa, ViewDepthStencilTexture, ViewUniform, ViewUniforms},
};
use bevy_shader::Shader;
use bevy_utils::default;
use core::hash::{BuildHasher, Hash, Hasher};

use super::GpuAtmosphereSettings;

#[derive(Resource)]
pub(crate) struct AtmosphereBindGroupLayouts {
    pub transmittance_lut: BindGroupLayoutDescriptor,
    pub multiscattering_lut: BindGroupLayoutDescriptor,
    pub sky_view_lut: BindGroupLayoutDescriptor,
    pub aerial_view_lut: BindGroupLayoutDescriptor,
}

#[derive(Resource)]
pub(crate) struct RenderSkyBindGroupLayouts {
    pub render_sky: BindGroupLayoutDescriptor,
    pub render_sky_msaa: BindGroupLayoutDescriptor,
    pub fullscreen_shader: FullscreenShader,
    pub fragment_shader: Handle<Shader>,
}

impl AtmosphereBindGroupLayouts {
    pub fn new() -> Self {
        let transmittance_lut = BindGroupLayoutDescriptor::new(
            "transmittance_lut_bind_group_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::COMPUTE,
                (
                    (0, uniform_buffer::<GpuAtmosphere>(true)),
                    (1, uniform_buffer::<GpuAtmosphereSettings>(true)),
                    // scattering medium luts and sampler
                    (5, texture_2d(TextureSampleType::default())),
                    (6, texture_2d(TextureSampleType::default())),
                    (7, sampler(SamplerBindingType::Filtering)),
                    // transmittance lut storage texture
                    (
                        13,
                        texture_storage_2d(
                            TextureFormat::Rgba16Float,
                            StorageTextureAccess::WriteOnly,
                        ),
                    ),
                ),
            ),
        );

        let multiscattering_lut = BindGroupLayoutDescriptor::new(
            "multiscattering_lut_bind_group_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::COMPUTE,
                (
                    (0, uniform_buffer::<GpuAtmosphere>(true)),
                    (1, uniform_buffer::<GpuAtmosphereSettings>(true)),
                    // scattering medium luts and sampler
                    (5, texture_2d(TextureSampleType::default())),
                    (6, texture_2d(TextureSampleType::default())),
                    (7, sampler(SamplerBindingType::Filtering)),
                    // atmosphere luts and sampler
                    (8, texture_2d(TextureSampleType::default())), // transmittance
                    (12, sampler(SamplerBindingType::Filtering)),
                    // multiscattering lut storage texture
                    (
                        13,
                        texture_storage_2d(
                            TextureFormat::Rgba16Float,
                            StorageTextureAccess::WriteOnly,
                        ),
                    ),
                ),
            ),
        );

        let sky_view_lut = BindGroupLayoutDescriptor::new(
            "sky_view_lut_bind_group_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::COMPUTE,
                (
                    (0, uniform_buffer::<GpuAtmosphere>(true)),
                    (1, uniform_buffer::<GpuAtmosphereSettings>(true)),
                    (2, uniform_buffer::<AtmosphereTransform>(true)),
                    (3, uniform_buffer::<ViewUniform>(true)),
                    (4, uniform_buffer::<GpuLights>(true)),
                    // scattering medium luts and sampler
                    (5, texture_2d(TextureSampleType::default())),
                    (6, texture_2d(TextureSampleType::default())),
                    (7, sampler(SamplerBindingType::Filtering)),
                    // atmosphere luts and sampler
                    (8, texture_2d(TextureSampleType::default())), // transmittance
                    (9, texture_2d(TextureSampleType::default())), // multiscattering
                    (12, sampler(SamplerBindingType::Filtering)),
                    // sky view lut storage texture
                    (
                        13,
                        texture_storage_2d(
                            TextureFormat::Rgba16Float,
                            StorageTextureAccess::WriteOnly,
                        ),
                    ),
                ),
            ),
        );

        let aerial_view_lut = BindGroupLayoutDescriptor::new(
            "aerial_view_lut_bind_group_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::COMPUTE,
                (
                    (0, uniform_buffer::<GpuAtmosphere>(true)),
                    (1, uniform_buffer::<GpuAtmosphereSettings>(true)),
                    (3, uniform_buffer::<ViewUniform>(true)),
                    (4, uniform_buffer::<GpuLights>(true)),
                    // scattering medium luts and sampler
                    (5, texture_2d(TextureSampleType::default())),
                    (6, texture_2d(TextureSampleType::default())),
                    (7, sampler(SamplerBindingType::Filtering)),
                    // atmosphere luts and sampler
                    (8, texture_2d(TextureSampleType::default())), // transmittance
                    (9, texture_2d(TextureSampleType::default())), // multiscattering
                    (12, sampler(SamplerBindingType::Filtering)),
                    // eerial view lut storage texture
                    (
                        13,
                        texture_storage_3d(
                            TextureFormat::Rgba16Float,
                            StorageTextureAccess::WriteOnly,
                        ),
                    ),
                ),
            ),
        );

        Self {
            transmittance_lut,
            multiscattering_lut,
            sky_view_lut,
            aerial_view_lut,
        }
    }
}

impl FromWorld for RenderSkyBindGroupLayouts {
    fn from_world(world: &mut World) -> Self {
        let render_sky = BindGroupLayoutDescriptor::new(
            "render_sky_bind_group_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                (
                    (0, uniform_buffer::<GpuAtmosphere>(true)),
                    (1, uniform_buffer::<GpuAtmosphereSettings>(true)),
                    (2, uniform_buffer::<AtmosphereTransform>(true)),
                    (3, uniform_buffer::<ViewUniform>(true)),
                    (4, uniform_buffer::<GpuLights>(true)),
                    // scattering medium luts and sampler
                    (5, texture_2d(TextureSampleType::default())),
                    (6, texture_2d(TextureSampleType::default())),
                    (7, sampler(SamplerBindingType::Filtering)),
                    // atmosphere luts and sampler
                    (8, texture_2d(TextureSampleType::default())), // transmittance
                    (9, texture_2d(TextureSampleType::default())), // multiscattering
                    (10, texture_2d(TextureSampleType::default())), // sky view
                    (11, texture_3d(TextureSampleType::default())), // aerial view
                    (12, sampler(SamplerBindingType::Filtering)),
                    // view depth texture
                    (13, texture_2d(TextureSampleType::Depth)),
                ),
            ),
        );

        let render_sky_msaa = BindGroupLayoutDescriptor::new(
            "render_sky_msaa_bind_group_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                (
                    (0, uniform_buffer::<GpuAtmosphere>(true)),
                    (1, uniform_buffer::<GpuAtmosphereSettings>(true)),
                    (2, uniform_buffer::<AtmosphereTransform>(true)),
                    (3, uniform_buffer::<ViewUniform>(true)),
                    (4, uniform_buffer::<GpuLights>(true)),
                    // scattering medium luts and sampler
                    (5, texture_2d(TextureSampleType::default())),
                    (6, texture_2d(TextureSampleType::default())),
                    (7, sampler(SamplerBindingType::Filtering)),
                    // atmosphere luts and sampler
                    (8, texture_2d(TextureSampleType::default())), // transmittance
                    (9, texture_2d(TextureSampleType::default())), // multiscattering
                    (10, texture_2d(TextureSampleType::default())), // sky view
                    (11, texture_3d(TextureSampleType::default())), // aerial view
                    (12, sampler(SamplerBindingType::Filtering)),
                    // view depth texture
                    (13, texture_2d_multisampled(TextureSampleType::Depth)),
                ),
            ),
        );

        Self {
            render_sky,
            render_sky_msaa,
            fullscreen_shader: world.resource::<FullscreenShader>().clone(),
            fragment_shader: load_embedded_asset!(world, "render_sky.wesl"),
        }
    }
}

#[derive(Resource)]
pub(crate) struct AtmosphereLutPipelines {
    pub transmittance_lut: CachedComputePipelineId,
    pub multiscattering_lut: CachedComputePipelineId,
    pub sky_view_lut: CachedComputePipelineId,
    pub aerial_view_lut: CachedComputePipelineId,
}

impl FromWorld for AtmosphereLutPipelines {
    fn from_world(world: &mut World) -> Self {
        let pipeline_cache = world.resource::<PipelineCache>();
        let layouts = world.resource::<AtmosphereBindGroupLayouts>();

        let transmittance_lut = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("transmittance_lut_pipeline".into()),
            layout: vec![layouts.transmittance_lut.clone()],
            shader: load_embedded_asset!(world, "transmittance_lut.wesl"),
            ..default()
        });

        let multiscattering_lut =
            pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
                label: Some("multi_scattering_lut_pipeline".into()),
                layout: vec![layouts.multiscattering_lut.clone()],
                shader: load_embedded_asset!(world, "multiscattering_lut.wesl"),
                ..default()
            });

        let sky_view_lut = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("sky_view_lut_pipeline".into()),
            layout: vec![layouts.sky_view_lut.clone()],
            shader: load_embedded_asset!(world, "sky_view_lut.wesl"),
            ..default()
        });

        let aerial_view_lut = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("aerial_view_lut_pipeline".into()),
            layout: vec![layouts.aerial_view_lut.clone()],
            shader: load_embedded_asset!(world, "aerial_view_lut.wesl"),
            ..default()
        });

        Self {
            transmittance_lut,
            multiscattering_lut,
            sky_view_lut,
            aerial_view_lut,
        }
    }
}

#[derive(Component)]
pub(crate) struct RenderSkyPipelineId(pub CachedRenderPipelineId);

#[derive(Copy, Clone, Hash, PartialEq, Eq)]
pub(crate) struct RenderSkyPipelineKey {
    pub msaa_samples: u32,
    pub dual_source_blending: bool,
}

impl SpecializedRenderPipeline for RenderSkyBindGroupLayouts {
    type Key = RenderSkyPipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        let mut shader_defs = Vec::new();

        if key.msaa_samples > 1 {
            shader_defs.push("MULTISAMPLED".into());
        }
        if key.dual_source_blending {
            shader_defs.push("DUAL_SOURCE_BLENDING".into());
        }

        let dst_factor = if key.dual_source_blending {
            BlendFactor::Src1
        } else {
            BlendFactor::SrcAlpha
        };

        RenderPipelineDescriptor {
            label: Some(format!("render_sky_pipeline_{}", key.msaa_samples).into()),
            layout: vec![if key.msaa_samples == 1 {
                self.render_sky.clone()
            } else {
                self.render_sky_msaa.clone()
            }],
            vertex: self.fullscreen_shader.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.fragment_shader.clone(),
                shader_defs,
                targets: vec![Some(ColorTargetState {
                    format: TextureFormat::Rgba16Float,
                    blend: Some(BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor,
                            operation: BlendOperation::Add,
                        },
                        alpha: BlendComponent {
                            src_factor: BlendFactor::Zero,
                            dst_factor: BlendFactor::One,
                            operation: BlendOperation::Add,
                        },
                    }),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            multisample: MultisampleState {
                count: key.msaa_samples,
                ..default()
            },
            ..default()
        }
    }
}

pub(super) fn queue_render_sky_pipelines(
    views: Query<(Entity, &Msaa), (With<Camera>, With<ExtractedAtmosphere>)>,
    pipeline_cache: Res<PipelineCache>,
    layouts: Res<RenderSkyBindGroupLayouts>,
    mut specializer: ResMut<SpecializedRenderPipelines<RenderSkyBindGroupLayouts>>,
    render_device: Res<RenderDevice>,
    mut commands: Commands,
) {
    for (entity, msaa) in &views {
        let id = specializer.specialize(
            &pipeline_cache,
            &layouts,
            RenderSkyPipelineKey {
                msaa_samples: msaa.samples(),
                dual_source_blending: render_device
                    .features()
                    .contains(WgpuFeatures::DUAL_SOURCE_BLENDING),
            },
        );
        commands.entity(entity).insert(RenderSkyPipelineId(id));
    }
}

#[derive(Component)]
#[require(AtmosphereLutCache)]
pub struct AtmosphereTextures {
    pub transmittance_lut: CachedTexture,
    pub multiscattering_lut: CachedTexture,
    pub sky_view_lut: CachedTexture,
    pub aerial_view_lut: CachedTexture,
}

/// Hashes the inputs of the sky-view and aerial-view LUTs, one hash per LUT.
///
/// The inputs shared by both LUTs are hashed once, then each LUT adds its own.
pub(crate) fn atmosphere_lut_keys(
    atmosphere: &ExtractedAtmosphere,
    settings: &GpuAtmosphereSettings,
    view: &ExtractedView,
    medium: Option<(TextureViewId, TextureViewId)>,
    lights: &[DirectionalLightKey],
    sky_view_lut: TextureId,
    aerial_view_lut: TextureId,
) -> (u64, u64) {
    let mut hasher = FixedHasher.build_hasher();

    // Inputs shared by both LUTs. They also cover the contents of the
    // transmittance and multiscattering LUTs, which are recomputed every frame.
    atmosphere.inner_radius.to_bits().hash(&mut hasher);
    atmosphere.outer_radius.to_bits().hash(&mut hasher);
    vec3_bits(atmosphere.ground_albedo).hash(&mut hasher);
    mat4_bits(atmosphere.world_to_atmosphere).hash(&mut hasher);
    settings.transmittance_lut_size.hash(&mut hasher);
    settings.transmittance_lut_samples.hash(&mut hasher);
    settings.multiscattering_lut_size.hash(&mut hasher);
    settings.multiscattering_lut_dirs.hash(&mut hasher);
    settings.multiscattering_lut_samples.hash(&mut hasher);
    vec3_bits(view.world_from_view.translation()).hash(&mut hasher);
    medium.hash(&mut hasher);
    lights.hash(&mut hasher);

    // The aerial-view LUT is in view space, so it also depends on the view
    // matrices. The subpixel shift from `TemporalJitter` is left out on
    // purpose: it is far below the LUT resolution.
    let mut aerial_hasher = hasher.clone();
    settings.aerial_view_lut_size.hash(&mut aerial_hasher);
    settings.aerial_view_lut_samples.hash(&mut aerial_hasher);
    settings
        .aerial_view_lut_max_distance
        .to_bits()
        .hash(&mut aerial_hasher);
    mat4_bits(view.world_from_view.to_matrix()).hash(&mut aerial_hasher);
    mat4_bits(view.clip_from_view).hash(&mut aerial_hasher);
    aerial_view_lut.hash(&mut aerial_hasher);

    settings.sky_view_lut_size.hash(&mut hasher);
    settings.sky_view_lut_samples.hash(&mut hasher);
    sky_view_lut.hash(&mut hasher);

    (hasher.finish(), aerial_hasher.finish())
}

/// The values of a directional light that the LUT shaders read.
#[derive(Clone, Copy, Hash)]
pub(crate) struct DirectionalLightKey {
    direction: [u32; 3],
    color: [u32; 4],
    illuminance: u32,
}

impl DirectionalLightKey {
    pub fn new(light: &ExtractedDirectionalLight) -> Self {
        Self {
            direction: vec3_bits(*light.transform.back()),
            color: light.color.to_f32_array().map(f32::to_bits),
            illuminance: light.illuminance.to_bits(),
        }
    }
}

/// The hashes of the inputs the sky-view and aerial-view LUTs were last
/// computed with.
#[derive(Component, Default)]
pub(crate) struct AtmosphereLutCache {
    sky_view: Option<u64>,
    aerial_view: Option<u64>,
}

impl AtmosphereLutCache {
    pub fn sky_view_needs_update(&self, key: u64) -> bool {
        self.sky_view != Some(key)
    }

    pub fn aerial_view_needs_update(&self, key: u64) -> bool {
        self.aerial_view != Some(key)
    }

    pub fn set_sky_view(&mut self, key: u64) {
        self.sky_view = Some(key);
    }

    pub fn set_aerial_view(&mut self, key: u64) {
        self.aerial_view = Some(key);
    }
}

fn vec3_bits(value: Vec3) -> [u32; 3] {
    value.to_array().map(f32::to_bits)
}

fn mat4_bits(value: Mat4) -> [u32; 16] {
    value.to_cols_array().map(f32::to_bits)
}

pub(super) fn prepare_atmosphere_textures(
    views: Query<
        (Entity, &GpuAtmosphereSettings, Option<&AtmosphereTextures>),
        With<ExtractedAtmosphere>,
    >,
    render_device: Res<RenderDevice>,
    mut texture_cache: ResMut<TextureCache>,
    mut commands: Commands,
) {
    for (entity, lut_settings, textures) in &views {
        let transmittance_lut = texture_cache.get(
            &render_device,
            TextureDescriptor {
                label: Some("transmittance_lut"),
                size: lut_settings.transmittance_lut_size.to_extents(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba16Float,
                usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
        );

        let multiscattering_lut = texture_cache.get(
            &render_device,
            TextureDescriptor {
                label: Some("multiscattering_lut"),
                size: lut_settings.multiscattering_lut_size.to_extents(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba16Float,
                usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
        );

        // The sky-view and aerial-view LUTs are cached between frames, so they
        // cannot come from the transient `TextureCache` pool: it can hand the
        // same texture to another view.
        let sky_view_lut = persistent_lut(
            &render_device,
            textures.map(|textures| &textures.sky_view_lut),
            "sky_view_lut",
            lut_settings.sky_view_lut_size.to_extents(),
            TextureDimension::D2,
        );

        let aerial_view_lut = persistent_lut(
            &render_device,
            textures.map(|textures| &textures.aerial_view_lut),
            "aerial_view_lut",
            lut_settings.aerial_view_lut_size.to_extents(),
            TextureDimension::D3,
        );

        commands.entity(entity).insert(AtmosphereTextures {
            transmittance_lut,
            multiscattering_lut,
            sky_view_lut,
            aerial_view_lut,
        });
    }
}

/// Reuses `existing` if it has `size`, otherwise creates the texture.
fn persistent_lut(
    render_device: &RenderDevice,
    existing: Option<&CachedTexture>,
    label: &'static str,
    size: Extent3d,
    dimension: TextureDimension,
) -> CachedTexture {
    if let Some(existing) = existing
        && existing.texture.size() == size
    {
        return existing.clone();
    }

    let texture = render_device.create_texture(&TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension,
        format: TextureFormat::Rgba16Float,
        usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let default_view = texture.create_view(&TextureViewDescriptor::default());
    CachedTexture {
        texture,
        default_view,
    }
}

#[derive(Copy, Clone, Debug, thiserror::Error)]
#[error("ScatteringMedium missing with id {0:?}: make sure the asset was not removed.")]
struct ScatteringMediumMissingError(AssetId<ScatteringMedium>);

/// The shader-uniform representation of an Atmosphere.
#[derive(Clone, Component, ShaderType)]
pub struct GpuAtmosphere {
    //TODO: rename to Planet later?
    pub ground_albedo: Vec3,
    pub inner_radius: f32,
    pub outer_radius: f32,
    pub world_to_atmosphere: Mat4,
}

pub fn prepare_atmosphere_uniforms(
    mut commands: Commands,
    atmospheres: Query<(Entity, &ExtractedAtmosphere)>,
) -> Result<(), BevyError> {
    for (entity, atmosphere) in atmospheres {
        commands.entity(entity).insert(GpuAtmosphere {
            ground_albedo: atmosphere.ground_albedo,
            inner_radius: atmosphere.inner_radius,
            outer_radius: atmosphere.outer_radius,
            world_to_atmosphere: atmosphere.world_to_atmosphere,
        });
    }
    Ok(())
}

#[derive(Resource, Default)]
pub struct AtmosphereTransforms {
    uniforms: DynamicUniformBuffer<AtmosphereTransform>,
}

impl AtmosphereTransforms {
    #[inline]
    pub fn uniforms(&self) -> &DynamicUniformBuffer<AtmosphereTransform> {
        &self.uniforms
    }
}

/// Transforms between world space and atmosphere space.
///
/// Up is the local planet surface normal, so the horizon stays along the x-z
/// plane for horizon-detail parameterization. Back is chosen from a constant
/// world-horizontal direction such as `Vec3A::NEG_Z`, then projected orthogonal
/// to up. It may drift slightly from world-horizontal but stays camera-independent.
#[derive(ShaderType)]
pub struct AtmosphereTransform {
    world_from_atmosphere: Mat4,
    atmosphere_from_world: Mat4,
}

#[derive(Component)]
pub struct AtmosphereTransformsOffset {
    index: u32,
}

impl AtmosphereTransformsOffset {
    #[inline]
    pub fn index(&self) -> u32 {
        self.index
    }
}

pub(super) fn prepare_atmosphere_transforms(
    views: Query<
        (Entity, &ExtractedView, &GpuAtmosphere),
        (With<ExtractedAtmosphere>, With<Camera3d>),
    >,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    mut atmo_uniforms: ResMut<AtmosphereTransforms>,
    mut commands: Commands,
) {
    let atmo_count = views.iter().len();
    let Some(mut writer) =
        atmo_uniforms
            .uniforms
            .get_writer(atmo_count, &render_device, &render_queue)
    else {
        return;
    };

    for (entity, view, gpu_atmosphere) in &views {
        // Camera position in atmosphere space
        let cam_world = view.world_from_view.translation();
        let cam_pos = Vec3A::from(
            gpu_atmosphere
                .world_to_atmosphere
                .transform_point3(cam_world),
        );

        // Up is the local planet surface normal.
        let atmo_y = cam_pos.try_normalize().unwrap_or(Vec3A::Y);

        // World-horizontal reference for back, projected orthogonal to atmo_y.
        let world_ref = Vec3A::NEG_Z;
        let ref_horizontal = world_ref - atmo_y * atmo_y.dot(world_ref);
        let atmo_z = ref_horizontal.try_normalize().unwrap_or_else(|| {
            // `NEG_Z` is degenerate at the poles of a Z-up world.
            let fallback_ref = Vec3A::NEG_Y;
            (fallback_ref - atmo_y * atmo_y.dot(fallback_ref)).normalize()
        });
        let atmo_x = atmo_y.cross(atmo_z).normalize();

        let world_from_atmosphere = Mat4::from(Affine3A::from_cols(
            atmo_x,
            atmo_y,
            atmo_z,
            view.world_from_view.translation_vec3a(),
        ));
        // The shader only uses the upper-left 3x3 block, where transpose equals inverse for
        // orthonormal matrices and is cheaper than computing the full inverse.
        let atmosphere_from_world = world_from_atmosphere.transpose();

        commands.entity(entity).insert(AtmosphereTransformsOffset {
            index: writer.write(&AtmosphereTransform {
                world_from_atmosphere,
                atmosphere_from_world,
            }),
        });
    }
}

#[derive(Component)]
pub(crate) struct AtmosphereBindGroups {
    pub transmittance_lut: BindGroup,
    pub multiscattering_lut: BindGroup,
    pub sky_view_lut: BindGroup,
    pub aerial_view_lut: BindGroup,
    pub render_sky: BindGroup,
}

#[derive(Copy, Clone, Debug, thiserror::Error)]
enum AtmosphereBindGroupError {
    #[error("Failed to prepare atmosphere bind groups. Atmosphere uniform buffer missing")]
    Atmosphere,
    #[error(
        "Failed to prepare atmosphere bind groups. AtmosphereTransforms uniform buffer missing"
    )]
    Transforms,
    #[error("Failed to prepare atmosphere bind groups. AtmosphereSettings uniform buffer missing")]
    Settings,
    #[error("Failed to prepare atmosphere bind groups. View uniform buffer missing")]
    ViewUniforms,
    #[error("Failed to prepare atmosphere bind groups. Light uniform buffer missing")]
    LightUniforms,
}

pub(super) fn prepare_atmosphere_bind_groups(
    views: Query<
        (
            Entity,
            &ExtractedAtmosphere,
            &AtmosphereTextures,
            &ViewDepthStencilTexture,
            &Msaa,
        ),
        (With<Camera3d>, With<ExtractedAtmosphere>),
    >,
    render_device: Res<RenderDevice>,
    layouts: Res<AtmosphereBindGroupLayouts>,
    render_sky_layouts: Res<RenderSkyBindGroupLayouts>,
    atmosphere_sampler: Res<LinearSampler>,
    view_uniforms: Res<ViewUniforms>,
    lights_uniforms: Res<LightMeta>,
    atmosphere_transforms: Res<AtmosphereTransforms>,
    atmosphere_uniforms: Res<ComponentUniforms<GpuAtmosphere>>,
    settings_uniforms: Res<ComponentUniforms<GpuAtmosphereSettings>>,
    gpu_media: Res<RenderAssets<GpuScatteringMedium>>,
    medium_sampler: Res<ScatteringMediumSampler>,
    pipeline_cache: Res<PipelineCache>,
    mut commands: Commands,
) -> Result<(), BevyError> {
    if views.iter().len() == 0 {
        return Ok(());
    }

    let atmosphere_binding = atmosphere_uniforms
        .binding()
        .ok_or(AtmosphereBindGroupError::Atmosphere)?;

    let transforms_binding = atmosphere_transforms
        .uniforms()
        .binding()
        .ok_or(AtmosphereBindGroupError::Transforms)?;

    let settings_binding = settings_uniforms
        .binding()
        .ok_or(AtmosphereBindGroupError::Settings)?;

    let view_binding = view_uniforms
        .uniforms
        .binding()
        .ok_or(AtmosphereBindGroupError::ViewUniforms)?;

    let lights_binding = lights_uniforms
        .view_gpu_lights
        .binding()
        .ok_or(AtmosphereBindGroupError::LightUniforms)?;

    for (entity, atmosphere, textures, view_depth_texture, msaa) in &views {
        let Some(depth_view) = view_depth_texture
            .attachment
            .depth_stencil_views()
            .depth_only_view()
        else {
            continue;
        };
        let gpu_medium = gpu_media
            .get(atmosphere.medium)
            .ok_or(ScatteringMediumMissingError(atmosphere.medium))?;

        let transmittance_lut = render_device.create_bind_group(
            "transmittance_lut_bind_group",
            &pipeline_cache.get_bind_group_layout(&layouts.transmittance_lut),
            &BindGroupEntries::with_indices((
                // uniforms
                (0, atmosphere_binding.clone()),
                (1, settings_binding.clone()),
                // scattering medium luts and sampler
                (5, &gpu_medium.density_lut_view),
                (6, &gpu_medium.scattering_lut_view),
                (7, medium_sampler.sampler()),
                // transmittance lut storage texture
                (13, &textures.transmittance_lut.default_view),
            )),
        );

        let multiscattering_lut = render_device.create_bind_group(
            "multiscattering_lut_bind_group",
            &pipeline_cache.get_bind_group_layout(&layouts.multiscattering_lut),
            &BindGroupEntries::with_indices((
                // uniforms
                (0, atmosphere_binding.clone()),
                (1, settings_binding.clone()),
                // scattering medium luts and sampler
                (5, &gpu_medium.density_lut_view),
                (6, &gpu_medium.scattering_lut_view),
                (7, medium_sampler.sampler()),
                // atmosphere luts and sampler
                (8, &textures.transmittance_lut.default_view),
                (12, &atmosphere_sampler.0),
                // multiscattering lut storage texture
                (13, &textures.multiscattering_lut.default_view),
            )),
        );

        let sky_view_lut = render_device.create_bind_group(
            "sky_view_lut_bind_group",
            &pipeline_cache.get_bind_group_layout(&layouts.sky_view_lut),
            &BindGroupEntries::with_indices((
                // uniforms
                (0, atmosphere_binding.clone()),
                (1, settings_binding.clone()),
                (2, transforms_binding.clone()),
                (3, view_binding.clone()),
                (4, lights_binding.clone()),
                // scattering medium luts and sampler
                (5, &gpu_medium.density_lut_view),
                (6, &gpu_medium.scattering_lut_view),
                (7, medium_sampler.sampler()),
                // atmosphere luts and sampler
                (8, &textures.transmittance_lut.default_view),
                (9, &textures.multiscattering_lut.default_view),
                (12, &atmosphere_sampler.0),
                // sky view lut storage texture
                (13, &textures.sky_view_lut.default_view),
            )),
        );

        let aerial_view_lut = render_device.create_bind_group(
            "sky_view_lut_bind_group",
            &pipeline_cache.get_bind_group_layout(&layouts.aerial_view_lut),
            &BindGroupEntries::with_indices((
                // uniforms
                (0, atmosphere_binding.clone()),
                (1, settings_binding.clone()),
                (3, view_binding.clone()),
                (4, lights_binding.clone()),
                // scattering medium luts and sampler
                (5, &gpu_medium.density_lut_view),
                (6, &gpu_medium.scattering_lut_view),
                (7, medium_sampler.sampler()),
                // atmosphere luts and sampler
                (8, &textures.transmittance_lut.default_view),
                (9, &textures.multiscattering_lut.default_view),
                (12, &atmosphere_sampler.0),
                // aerial view lut storage texture
                (13, &textures.aerial_view_lut.default_view),
            )),
        );

        let render_sky = render_device.create_bind_group(
            "render_sky_bind_group",
            &pipeline_cache.get_bind_group_layout(if *msaa == Msaa::Off {
                &render_sky_layouts.render_sky
            } else {
                &render_sky_layouts.render_sky_msaa
            }),
            &BindGroupEntries::with_indices((
                // uniforms
                (0, atmosphere_binding.clone()),
                (1, settings_binding.clone()),
                (2, transforms_binding.clone()),
                (3, view_binding.clone()),
                (4, lights_binding.clone()),
                // scattering medium luts and sampler
                (5, &gpu_medium.density_lut_view),
                (6, &gpu_medium.scattering_lut_view),
                (7, medium_sampler.sampler()),
                // atmosphere luts and sampler
                (8, &textures.transmittance_lut.default_view),
                (9, &textures.multiscattering_lut.default_view),
                (10, &textures.sky_view_lut.default_view),
                (11, &textures.aerial_view_lut.default_view),
                (12, &atmosphere_sampler.0),
                // view depth texture
                (13, depth_view),
            )),
        );

        commands.entity(entity).insert(AtmosphereBindGroups {
            transmittance_lut,
            multiscattering_lut,
            sky_view_lut,
            aerial_view_lut,
            render_sky,
        });
    }

    Ok(())
}

#[derive(ShaderType)]
#[repr(C)]
pub(crate) struct AtmosphereData {
    pub atmosphere: GpuAtmosphere,
    pub settings: GpuAtmosphereSettings,
}

#[derive(Component)]
pub struct AtmosphereBuffer {
    pub(crate) buffer: StorageBuffer<AtmosphereData>,
}

pub(crate) fn prepare_atmosphere_buffers(
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut views: Query<
        (
            Entity,
            &GpuAtmosphere,
            &GpuAtmosphereSettings,
            Option<&mut AtmosphereBuffer>,
        ),
        With<ExtractedAtmosphere>,
    >,
    mut commands: Commands,
) {
    for (entity, atmosphere, settings, existing_buffer) in &mut views {
        let data = AtmosphereData {
            atmosphere: atmosphere.clone(),
            settings: settings.clone(),
        };
        if let Some(mut atmosphere_buffer) = existing_buffer {
            atmosphere_buffer.buffer.set(data);
            atmosphere_buffer.buffer.write_buffer(&device, &queue);
        } else {
            let mut buffer = StorageBuffer::from(data);
            buffer.write_buffer(&device, &queue);
            commands.entity(entity).insert(AtmosphereBuffer { buffer });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_math::{Quat, UVec4};
    use bevy_render::{
        sync_world::MainEntity,
        view::{ColorGrading, RetainedViewEntity},
    };
    use bevy_transform::components::{GlobalTransform, Transform};

    struct TestInputs {
        atmosphere: ExtractedAtmosphere,
        settings: GpuAtmosphereSettings,
        view: ExtractedView,
        medium: Option<(TextureViewId, TextureViewId)>,
        lights: Vec<DirectionalLightKey>,
        sky_view_lut: TextureId,
        aerial_view_lut: TextureId,
    }

    impl TestInputs {
        fn new() -> Self {
            Self {
                atmosphere: ExtractedAtmosphere {
                    inner_radius: 6_360_000.0,
                    outer_radius: 6_460_000.0,
                    ground_albedo: Vec3::splat(0.3),
                    medium: AssetId::default(),
                    world_to_atmosphere: Mat4::from_translation(Vec3::new(0.0, -6_360_000.0, 0.0)),
                },
                settings: GpuAtmosphereSettings::default(),
                view: ExtractedView {
                    retained_view_entity: RetainedViewEntity::new(
                        MainEntity::from(Entity::PLACEHOLDER),
                        None,
                        0,
                    ),
                    clip_from_view: Mat4::IDENTITY,
                    world_from_view: GlobalTransform::from_translation(Vec3::new(
                        10.0, 100.0, -5.0,
                    )),
                    clip_from_world: None,
                    target_format: TextureFormat::Rgba16Float,
                    viewport: UVec4::new(0, 0, 320, 180),
                    color_grading: ColorGrading::default(),
                    invert_culling: false,
                },
                medium: Some((TextureViewId::new(), TextureViewId::new())),
                lights: vec![DirectionalLightKey {
                    direction: [0, 0, 0],
                    color: [1, 1, 1, 1],
                    illuminance: 2,
                }],
                sky_view_lut: TextureId::new(),
                aerial_view_lut: TextureId::new(),
            }
        }

        fn keys(&self) -> (u64, u64) {
            atmosphere_lut_keys(
                &self.atmosphere,
                &self.settings,
                &self.view,
                self.medium,
                &self.lights,
                self.sky_view_lut,
                self.aerial_view_lut,
            )
        }

        fn with(&self, edit: impl FnOnce(&mut Self)) -> (u64, u64) {
            let mut copy = Self {
                atmosphere: self.atmosphere.clone(),
                settings: self.settings.clone(),
                view: ExtractedView {
                    retained_view_entity: self.view.retained_view_entity,
                    clip_from_view: self.view.clip_from_view,
                    world_from_view: self.view.world_from_view,
                    clip_from_world: self.view.clip_from_world,
                    target_format: self.view.target_format,
                    viewport: self.view.viewport,
                    color_grading: self.view.color_grading.clone(),
                    invert_culling: self.view.invert_culling,
                },
                medium: self.medium,
                lights: self.lights.clone(),
                sky_view_lut: self.sky_view_lut,
                aerial_view_lut: self.aerial_view_lut,
            };
            edit(&mut copy);
            copy.keys()
        }
    }

    #[test]
    fn lut_keys_change_only_with_their_inputs() {
        let inputs = TestInputs::new();
        let base = inputs.keys();
        assert_eq!(
            base,
            inputs.keys(),
            "identical inputs must give identical keys"
        );

        // Turning the camera changes the aerial-view key only.
        let turned = inputs.with(|i| {
            i.view.world_from_view = GlobalTransform::from(
                Transform::from_rotation(Quat::from_rotation_y(0.5))
                    .with_translation(i.view.world_from_view.translation()),
            );
        });
        assert_eq!(turned.0, base.0);
        assert_ne!(turned.1, base.1);

        // Changing the projection changes the aerial-view key only.
        let projected = inputs.with(|i| {
            i.view.clip_from_view = Mat4::from_scale(Vec3::splat(2.0));
        });
        assert_eq!(projected.0, base.0);
        assert_ne!(projected.1, base.1);

        // Moving the camera changes both keys.
        let moved = inputs.with(|i| {
            i.view.world_from_view =
                GlobalTransform::from_translation(Vec3::new(11.0, 100.0, -5.0));
        });
        assert_ne!(moved.0, base.0);
        assert_ne!(moved.1, base.1);

        // Changing a light changes both keys.
        let lit = inputs.with(|i| i.lights[0].direction = [1, 0, 0]);
        assert_ne!(lit.0, base.0);
        assert_ne!(lit.1, base.1);

        // A sky-view setting changes the sky-view key only.
        let sky_setting = inputs.with(|i| i.settings.sky_view_lut_samples += 1);
        assert_ne!(sky_setting.0, base.0);
        assert_eq!(sky_setting.1, base.1);

        // An aerial-view setting changes the aerial-view key only.
        let aerial_setting = inputs.with(|i| i.settings.aerial_view_lut_samples += 1);
        assert_eq!(aerial_setting.0, base.0);
        assert_ne!(aerial_setting.1, base.1);

        // A shared setting changes both keys.
        let shared_setting = inputs.with(|i| i.settings.transmittance_lut_samples += 1);
        assert_ne!(shared_setting.0, base.0);
        assert_ne!(shared_setting.1, base.1);

        // Changing the sky-view LUT texture changes the sky-view key only.
        let sky_tex = inputs.with(|i| i.sky_view_lut = TextureId::new());
        assert_ne!(sky_tex.0, base.0);
        assert_eq!(sky_tex.1, base.1);

        // Changing the aerial-view LUT texture changes the aerial-view key only.
        let aerial_tex = inputs.with(|i| i.aerial_view_lut = TextureId::new());
        assert_eq!(aerial_tex.0, base.0);
        assert_ne!(aerial_tex.1, base.1);

        // Changing the medium changes both keys.
        let medium = inputs.with(|i| i.medium = Some((TextureViewId::new(), TextureViewId::new())));
        assert_ne!(medium.0, base.0);
        assert_ne!(medium.1, base.1);
    }

    #[test]
    fn lut_cache_skips_unchanged_keys() {
        let inputs = TestInputs::new();
        let (sky_view, aerial_view) = inputs.keys();

        let mut cache = AtmosphereLutCache::default();
        assert!(cache.sky_view_needs_update(sky_view));
        assert!(cache.aerial_view_needs_update(aerial_view));

        cache.set_sky_view(sky_view);
        cache.set_aerial_view(aerial_view);
        assert!(!cache.sky_view_needs_update(sky_view));
        assert!(!cache.aerial_view_needs_update(aerial_view));

        // A changed input is not skipped.
        let (other_sky_view, other_aerial_view) = inputs.with(|i| {
            i.sky_view_lut = TextureId::new();
            i.aerial_view_lut = TextureId::new();
        });
        assert!(cache.sky_view_needs_update(other_sky_view));
        assert!(cache.aerial_view_needs_update(other_aerial_view));
    }
}
