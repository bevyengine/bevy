//! Contact shadows implemented via screenspace raymarching.

use crate::{Bluenoise, ExtractedDirectionalLight, LinearSampler, MAX_DIRECTIONAL_LIGHTS};
use bevy_app::{App, Plugin};
use bevy_asset::{embedded_asset, load_embedded_asset, AssetServer, Handle};
use bevy_camera::{visibility::RenderLayers, Camera3d, MainPassResolutionOverride};
use bevy_core_pipeline::{
    core_3d::prepare_prepass_textures,
    prepass::ViewPrepassTextures,
    schedule::{Core3d, Core3dSystems},
};
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::{QueryItem, With},
    reflect::ReflectComponent,
    resource::Resource,
    schedule::IntoScheduleConfigs,
    system::{Commands, Query, Res, ResMut},
};
use bevy_log::warn_once;
use bevy_math::{IVec2, UVec2, UVec4, Vec2, Vec2Swizzles, Vec3, Vec3Swizzles, Vec4, Vec4Swizzles};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_render::{
    diagnostic::RecordDiagnostics,
    extract_component::{ExtractComponent, ExtractComponentPlugin},
    globals::{GlobalsBuffer, GlobalsUniform},
    render_asset::RenderAssets,
    render_resource::{
        binding_types::{
            sampler, texture_2d, texture_2d_array, texture_depth_2d, texture_storage_2d,
            uniform_buffer,
        },
        BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries,
        CachedComputePipelineId, ComputePassDescriptor, ComputePipelineDescriptor,
        DynamicBindGroupEntries, DynamicBindGroupLayoutEntries, DynamicUniformBuffer,
        PipelineCache, SamplerBindingType, ShaderStages, ShaderType, StorageTextureAccess,
        TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
    },
    renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
    sync_component::SyncComponent,
    texture::{CachedTexture, GpuImage, TextureCache},
    view::{ExtractedView, Msaa, ViewUniform, ViewUniformOffset, ViewUniforms},
    GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems,
};
use bevy_shader::{Shader, ShaderDefVal};
use bevy_utils::default;

/// Enables contact shadows for a camera.
pub struct ContactShadowsPlugin;

/// Add this component to a camera to enable contact shadows.
///
/// Contact shadows are a screen-space technique that adds small-scale shadows
/// in areas where traditional shadow maps may lack detail, such as where
/// objects touch the ground.
///
/// This can be used in forward or deferred rendering, but the depth prepass is required.
#[derive(Clone, Copy, Component, Reflect)]
#[reflect(Component, Default, Clone)]
#[require(bevy_core_pipeline::prepass::DepthPrepass)]
pub struct ContactShadows {
    /// The number of steps to be taken at regular intervals to find an initial
    /// intersection.
    pub linear_steps: u32,
    /// When marching the depth buffer, we only have 2.5D information and don't
    /// know how thick surfaces are. We shall assume that the depth buffer
    /// fragments are cuboids with a constant thickness defined by this
    /// parameter.
    pub thickness: f32,
    /// The length of the contact shadow ray in world space.
    pub length: f32,
    pub method: ContactShadowsMethod,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
#[reflect(Default, Clone, PartialEq)]
pub enum ContactShadowsMethod {
    #[default]
    MainPass,
    Compute,
    ComputeHalfResolution,
    ComputeQuarterResolution,
}

impl ContactShadowsMethod {
    fn scale(self) -> u32 {
        match self {
            Self::MainPass | Self::Compute => 1,
            Self::ComputeHalfResolution => 2,
            Self::ComputeQuarterResolution => 4,
        }
    }
}

impl ContactShadows {
    pub(crate) fn uses_mask(
        &self,
        msaa: Msaa,
        pipeline: Option<&Res<ContactShadowsPipeline>>,
    ) -> bool {
        self.method != ContactShadowsMethod::MainPass && msaa == Msaa::Off && pipeline.is_some()
    }
}

impl Default for ContactShadows {
    fn default() -> Self {
        Self {
            linear_steps: 16,
            thickness: 0.1,
            length: 0.3,
            method: ContactShadowsMethod::MainPass,
        }
    }
}

/// A version of [`ContactShadows`] for upload to the GPU.
#[derive(Clone, Copy, ShaderType)]
pub struct ContactShadowsUniform {
    pub linear_steps: u32,
    pub thickness: f32,
    pub length: f32,
    pub mask_light: u32,
}

impl Default for ContactShadowsUniform {
    fn default() -> Self {
        ContactShadows::default().into()
    }
}

impl From<ContactShadows> for ContactShadowsUniform {
    fn from(settings: ContactShadows) -> Self {
        Self {
            linear_steps: settings.linear_steps,
            thickness: settings.thickness,
            length: settings.length,
            mask_light: u32::MAX,
        }
    }
}

impl SyncComponent<RenderApp> for ContactShadows {
    type Target = (
        Self,
        ViewContactShadowsUniformOffset,
        ViewContactShadowsMask,
        ViewContactShadowsLines,
        ViewContactShadowsBindGroup,
    );
}

impl ExtractComponent<RenderApp> for ContactShadows {
    type QueryData = &'static ContactShadows;
    type QueryFilter = ();
    type Out = Self;

    fn extract_component(settings: QueryItem<'_, '_, Self::QueryData>) -> Option<Self::Out> {
        Some(*settings)
    }
}

/// A GPU buffer that stores the contact shadow settings for each view.
#[derive(Resource, Default)]
pub struct ContactShadowsBuffer(pub DynamicUniformBuffer<ContactShadowsUniform>);

impl Plugin for ContactShadowsPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "contact_shadows.wesl");
        embedded_asset!(app, "contact_shadows_low_resolution.wesl");

        app.register_type::<ContactShadows>()
            .add_plugins(ExtractComponentPlugin::<ContactShadows>::default());

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };

        render_app
            .init_gpu_resource::<ContactShadowsBuffer>()
            .init_gpu_resource::<ContactShadowsLinesBuffer>()
            .add_systems(RenderStartup, init_contact_shadows_pipeline)
            .add_systems(
                Render,
                (
                    (
                        prepare_contact_shadows_mask.after(prepare_prepass_textures),
                        prepare_contact_shadows_settings,
                    )
                        .chain()
                        .in_set(RenderSystems::PrepareResources),
                    prepare_contact_shadows_bind_groups.in_set(RenderSystems::PrepareBindGroups),
                ),
            )
            .add_systems(
                Core3d,
                contact_shadows
                    .after(Core3dSystems::Prepass)
                    .before(Core3dSystems::MainPass),
            );
    }
}

fn prepare_contact_shadows_settings(
    mut commands: Commands,
    views: Query<(Entity, &ContactShadows, Option<&ViewContactShadowsLines>), With<ExtractedView>>,
    mut contact_shadows_buffer: ResMut<ContactShadowsBuffer>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
) {
    let Some(mut writer) =
        contact_shadows_buffer
            .0
            .get_writer(views.iter().len(), &render_device, &render_queue)
    else {
        return;
    };
    for (entity, settings, lines) in &views {
        let mut uniform = ContactShadowsUniform::from(*settings);
        if let Some(lines) = lines {
            uniform.mask_light = lines.light_index;
        }
        let offset = writer.write(&uniform);
        commands
            .entity(entity)
            .insert(ViewContactShadowsUniformOffset(offset));
    }
}

/// A component that stores the offset within the [`ContactShadowsBuffer`] for
/// each view.
#[derive(Component, Default, Deref, DerefMut)]
pub struct ViewContactShadowsUniformOffset(pub u32);

#[derive(Component)]
pub struct ViewContactShadowsMask {
    pub texture: CachedTexture,
    low_resolution: Option<LowResolutionTextures>,
}

struct LowResolutionTextures {
    depth: CachedTexture,
    unblurred_mask: CachedTexture,
}

#[derive(Component)]
pub struct ViewContactShadowsLines {
    light_index: u32,
    dispatches: Vec<LinesDispatch>,
}

struct LinesDispatch {
    lines_offset: u32,
    workgroups: UVec2,
}

#[derive(Component)]
pub struct ViewContactShadowsBindGroup {
    march: BindGroup,
    low_resolution: Option<LowResolutionBindGroups>,
}

struct LowResolutionBindGroups {
    downsample: BindGroup,
    blur: BindGroup,
}

const MASK_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;

const LOW_RESOLUTION_DEPTH_FORMAT: TextureFormat = TextureFormat::R32Float;

const PIXELS_PER_WORKGROUP: u32 = 128;

const LINE_SPACING: f32 = 1.0 - 1.0 / 1024.0;

const DIAGONAL_SLACK: u32 = 1;

const LOW_RESOLUTION_WORKGROUP_SIZE: u32 = 8;

#[derive(Clone, Copy, ShaderType, Default, Debug)]
struct ContactShadowsLines {
    light_clip: Vec4,
    light_pixel: Vec3,
    major_axis: u32,
    direction: i32,
    first_line: i32,
    first_stretch: i32,
    line_spacing: f32,
}

#[derive(Resource, Default)]
struct ContactShadowsLinesBuffer(DynamicUniformBuffer<ContactShadowsLines>);

fn clip_convex_polygon(polygon: &[Vec2], signed_distance: impl Fn(Vec2) -> f32) -> Vec<Vec2> {
    let mut clipped = Vec::with_capacity(polygon.len() + 1);
    for (i, &a) in polygon.iter().enumerate() {
        let b = polygon[(i + 1) % polygon.len()];
        let (distance_a, distance_b) = (signed_distance(a), signed_distance(b));
        if distance_a >= 0.0 {
            clipped.push(a);
        }
        if (distance_a >= 0.0) != (distance_b >= 0.0) {
            clipped.push(a.lerp(b, distance_a / (distance_a - distance_b)));
        }
    }
    clipped
}

fn has_direction_on_screen(light_clip: Vec4) -> bool {
    light_clip.xyw() != Vec3::ZERO
}

fn dispatches_covering_viewport(
    light_clip: Vec4,
    viewport: UVec4,
) -> Vec<(ContactShadowsLines, UVec2)> {
    let origin = viewport.xy().as_vec2();
    let size = viewport.zw().as_vec2();
    let light_pixel = ((light_clip.xy() * Vec2::new(0.5, -0.5) + 0.5 * light_clip.w) * size
        + origin * light_clip.w)
        .extend(light_clip.w);
    let corners = [
        origin,
        origin + Vec2::new(size.x, 0.0),
        origin + size,
        origin + Vec2::new(0.0, size.y),
    ];
    let mut dispatches = Vec::new();
    for major_axis in 0..2 {
        let along_line = |v: Vec2| if major_axis == 0 { v } else { v.yx() };
        let light = along_line(light_pixel.xy());
        for direction in [1, -1] {
            let to_light =
                |pixel: Vec2| (light - pixel * light_pixel.z) * Vec2::new(direction as f32, 1.0);
            let mut area = corners.map(along_line).to_vec();
            for side in [1.0, -1.0] {
                area = clip_convex_polygon(&area, |pixel| {
                    let to_light = to_light(pixel);
                    to_light.x + side * to_light.y
                });
            }
            let Some((min, max)) = area
                .iter()
                .map(|&p| (p, p))
                .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
            else {
                continue;
            };
            if (max - min).min_element() <= 0.0 {
                continue;
            }
            let margin = (PIXELS_PER_WORKGROUP - 1 + DIAGONAL_SLACK) as f32;
            let first = IVec2::new(
                min.x.floor() as i32,
                ((min.y - margin) / LINE_SPACING).floor() as i32,
            );
            let last = IVec2::new(
                max.x.ceil() as i32 - 1,
                ((max.y + margin) / LINE_SPACING).ceil() as i32,
            );
            let first_stretch = first.x.div_euclid(PIXELS_PER_WORKGROUP as i32);
            let last_stretch = last.x.div_euclid(PIXELS_PER_WORKGROUP as i32);
            dispatches.push((
                ContactShadowsLines {
                    light_clip,
                    light_pixel,
                    major_axis,
                    direction,
                    first_line: first.y,
                    first_stretch,
                    line_spacing: LINE_SPACING,
                },
                IVec2::new(last.y - first.y + 1, last_stretch - first_stretch + 1).as_uvec2(),
            ));
        }
    }
    dispatches
}

fn low_resolution_size(viewport: UVec4, scale: u32) -> UVec2 {
    let start = viewport.xy() / scale;
    let end = (viewport.xy() + viewport.zw() + scale - 1) / scale;
    end - start
}

#[derive(Resource)]
pub struct ContactShadowsPipeline {
    layout: BindGroupLayoutDescriptor,
    pipeline: CachedComputePipelineId,
    half_resolution: LowResolutionPipelines,
    quarter_resolution: LowResolutionPipelines,
}

struct LowResolutionPipelines {
    downsample_layout: BindGroupLayoutDescriptor,
    downsample: CachedComputePipelineId,
    march_layout: BindGroupLayoutDescriptor,
    march: CachedComputePipelineId,
    blur_layout: BindGroupLayoutDescriptor,
    blur: CachedComputePipelineId,
}

impl LowResolutionPipelines {
    fn new(pipeline_cache: &PipelineCache, shader: Handle<Shader>, scale: u32) -> Self {
        let downsample_layout = BindGroupLayoutDescriptor::new(
            "contact_shadows_downsample_bind_group_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::COMPUTE,
                (
                    (0, uniform_buffer::<ViewUniform>(true)),
                    (1, texture_depth_2d()),
                    (
                        2,
                        texture_storage_2d(
                            LOW_RESOLUTION_DEPTH_FORMAT,
                            StorageTextureAccess::WriteOnly,
                        ),
                    ),
                ),
            ),
        );
        let march_layout = BindGroupLayoutDescriptor::new(
            "contact_shadows_low_resolution_bind_group_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::COMPUTE,
                (
                    (0, uniform_buffer::<ViewUniform>(true)),
                    (
                        3,
                        texture_2d(TextureSampleType::Float { filterable: false }),
                    ),
                    (
                        4,
                        texture_storage_2d(MASK_FORMAT, StorageTextureAccess::WriteOnly),
                    ),
                    (5, uniform_buffer::<ContactShadowsUniform>(true)),
                    (6, uniform_buffer::<ContactShadowsLines>(true)),
                ),
            ),
        );
        let blur_layout = BindGroupLayoutDescriptor::new(
            "contact_shadows_blur_bind_group_layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::COMPUTE,
                (
                    (0, uniform_buffer::<ViewUniform>(true)),
                    (
                        4,
                        texture_storage_2d(MASK_FORMAT, StorageTextureAccess::WriteOnly),
                    ),
                    (7, texture_2d(TextureSampleType::Float { filterable: true })),
                    (8, sampler(SamplerBindingType::Filtering)),
                ),
            ),
        );
        let pipeline = |label: &'static str, layout: &BindGroupLayoutDescriptor, entry_point| {
            pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
                label: Some(label.into()),
                layout: vec![layout.clone()],
                shader: shader.clone(),
                shader_defs: vec![
                    ShaderDefVal::UInt("CONTACT_SHADOWS_MASK_SCALE".into(), scale),
                    ShaderDefVal::UInt(
                        "CONTACT_SHADOWS_WORKGROUP_SIZE".into(),
                        LOW_RESOLUTION_WORKGROUP_SIZE,
                    ),
                ],
                entry_point: Some(entry_point),
                ..default()
            })
        };
        Self {
            downsample: pipeline(
                "contact_shadows_downsample_pipeline",
                &downsample_layout,
                "downsample_depth".into(),
            ),
            march: pipeline(
                "contact_shadows_low_resolution_pipeline",
                &march_layout,
                "march_rays".into(),
            ),
            blur: pipeline(
                "contact_shadows_blur_pipeline",
                &blur_layout,
                "blur_mask".into(),
            ),
            downsample_layout,
            march_layout,
            blur_layout,
        }
    }
}

impl ContactShadowsPipeline {
    fn low_resolution(&self, method: ContactShadowsMethod) -> Option<&LowResolutionPipelines> {
        match method {
            ContactShadowsMethod::MainPass | ContactShadowsMethod::Compute => None,
            ContactShadowsMethod::ComputeHalfResolution => Some(&self.half_resolution),
            ContactShadowsMethod::ComputeQuarterResolution => Some(&self.quarter_resolution),
        }
    }

    fn is_ready(&self, method: ContactShadowsMethod, pipeline_cache: &PipelineCache) -> bool {
        let is_ready = |id| pipeline_cache.get_compute_pipeline(id).is_some();
        match self.low_resolution(method) {
            Some(low_resolution) => {
                is_ready(low_resolution.downsample)
                    && is_ready(low_resolution.march)
                    && is_ready(low_resolution.blur)
            }
            None => is_ready(self.pipeline),
        }
    }
}

fn init_contact_shadows_pipeline(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    asset_server: Res<AssetServer>,
) {
    if render_device.limits().max_compute_invocations_per_workgroup < PIXELS_PER_WORKGROUP {
        return;
    }

    let mut shader_defs = vec![
        ShaderDefVal::Int(
            "CONTACT_SHADOWS_PIXELS_PER_WORKGROUP".into(),
            PIXELS_PER_WORKGROUP as i32,
        ),
        ShaderDefVal::Int(
            "CONTACT_SHADOWS_DIAGONAL_SLACK".into(),
            DIAGONAL_SLACK as i32,
        ),
    ];
    let mut entries = DynamicBindGroupLayoutEntries::sequential(
        ShaderStages::COMPUTE,
        (
            texture_depth_2d(),
            texture_storage_2d(MASK_FORMAT, StorageTextureAccess::WriteOnly),
            uniform_buffer::<ViewUniform>(true),
            uniform_buffer::<GlobalsUniform>(false),
            uniform_buffer::<ContactShadowsUniform>(true),
            uniform_buffer::<ContactShadowsLines>(true),
        ),
    );
    if cfg!(feature = "bluenoise_texture") {
        shader_defs.push("BLUE_NOISE_TEXTURE".into());
        entries = entries.extend_sequential((texture_2d_array(TextureSampleType::Float {
            filterable: false,
        }),));
    }
    let layout = BindGroupLayoutDescriptor::new("contact_shadows_bind_group_layout", &entries);
    let pipeline = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("contact_shadows_pipeline".into()),
        layout: vec![layout.clone()],
        shader: load_embedded_asset!(asset_server.as_ref(), "contact_shadows.wesl"),
        shader_defs,
        zero_initialize_workgroup_memory: false,
        ..default()
    });
    let low_resolution_shader =
        load_embedded_asset!(asset_server.as_ref(), "contact_shadows_low_resolution.wesl");
    let low_resolution =
        |scale| LowResolutionPipelines::new(&pipeline_cache, low_resolution_shader.clone(), scale);
    commands.insert_resource(ContactShadowsPipeline {
        layout,
        pipeline,
        half_resolution: low_resolution(ContactShadowsMethod::ComputeHalfResolution.scale()),
        quarter_resolution: low_resolution(ContactShadowsMethod::ComputeQuarterResolution.scale()),
    });
}

fn prepare_contact_shadows_mask(
    mut commands: Commands,
    pipeline: Option<Res<ContactShadowsPipeline>>,
    pipeline_cache: Res<PipelineCache>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    mut texture_cache: ResMut<TextureCache>,
    mut lines_buffer: ResMut<ContactShadowsLinesBuffer>,
    views: Query<
        (
            Entity,
            &ContactShadows,
            &ExtractedView,
            &Msaa,
            Option<&MainPassResolutionOverride>,
            Option<&RenderLayers>,
            Option<&ViewPrepassTextures>,
        ),
        With<Camera3d>,
    >,
    lights: Query<(Entity, &ExtractedDirectionalLight, &RenderLayers)>,
) {
    lines_buffer.0.clear();

    let mut lights: Vec<_> = lights.iter().collect();
    lights.sort_by_key(|(entity, light, _)| light.sort_key(*entity));

    for (entity, settings, view, msaa, resolution_override, layers, prepass_textures) in &views {
        let is_compute = settings.method != ContactShadowsMethod::MainPass;
        if is_compute && *msaa != Msaa::Off {
            warn_once!(
                "Contact shadows use the main pass, as the compute pass requires `Msaa::Off`"
            );
        }
        if is_compute && pipeline.is_none() {
            warn_once!(
                "Contact shadows use the main pass, as the GPU doesn't support the compute pass"
            );
        }

        let is_enabled = settings.uses_mask(*msaa, pipeline.as_ref()) && settings.linear_steps > 0;
        let pipeline = pipeline
            .as_ref()
            .filter(|pipeline| is_enabled && pipeline.is_ready(settings.method, &pipeline_cache));
        let depth = prepass_textures.and_then(|textures| textures.depth.as_ref());
        let layers = layers.unwrap_or_default();
        let light = lights
            .iter()
            .filter(|(_, _, light_layers)| light_layers.intersects(layers))
            .take(MAX_DIRECTIONAL_LIGHTS)
            .enumerate()
            .find(|(_, (_, light, _))| light.contact_shadows_enabled)
            .map(|(index, (_, light, _))| {
                let clip_from_world = view.clip_from_world.unwrap_or_else(|| {
                    view.clip_from_view * view.world_from_view.to_matrix().inverse()
                });
                let light_clip = clip_from_world * Vec3::from(light.transform.back()).extend(0.0);
                (index, light_clip)
            })
            .filter(|(_, light_clip)| has_direction_on_screen(*light_clip));
        let (Some(_), Some(depth), Some((index, light_clip))) = (pipeline, depth, light) else {
            commands.entity(entity).remove::<(
                ViewContactShadowsMask,
                ViewContactShadowsLines,
                ViewContactShadowsBindGroup,
            )>();
            continue;
        };

        let scale = settings.method.scale();
        let is_low_resolution = scale > 1;
        let mut size = depth.texture.texture.size();
        size.width = size.width.div_ceil(scale);
        size.height = size.height.div_ceil(scale);
        let mut create_texture = |label, format| {
            texture_cache.get(
                &render_device,
                TextureDescriptor {
                    label: Some(label),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
            )
        };
        let mask = ViewContactShadowsMask {
            texture: create_texture("contact_shadows_mask", MASK_FORMAT),
            low_resolution: is_low_resolution.then(|| LowResolutionTextures {
                depth: create_texture(
                    "contact_shadows_low_resolution_depth",
                    LOW_RESOLUTION_DEPTH_FORMAT,
                ),
                unblurred_mask: create_texture("contact_shadows_unblurred_mask", MASK_FORMAT),
            }),
        };

        let viewport = view.main_pass_viewport(resolution_override);
        let dispatches = if is_low_resolution {
            let lines = ContactShadowsLines {
                light_clip,
                ..default()
            };
            let workgroups = low_resolution_size(viewport, scale)
                .map(|size| size.div_ceil(LOW_RESOLUTION_WORKGROUP_SIZE));
            vec![(lines, workgroups)]
        } else {
            dispatches_covering_viewport(light_clip, viewport)
        };
        let dispatches = dispatches
            .into_iter()
            .map(|(lines, workgroups)| LinesDispatch {
                lines_offset: lines_buffer.0.push(&lines),
                workgroups,
            })
            .collect();
        commands.entity(entity).insert((
            mask,
            ViewContactShadowsLines {
                light_index: index as u32,
                dispatches,
            },
        ));
    }
    lines_buffer.0.write_buffer(&render_device, &render_queue);
}

fn prepare_contact_shadows_bind_groups(
    mut commands: Commands,
    pipeline: Option<Res<ContactShadowsPipeline>>,
    pipeline_cache: Res<PipelineCache>,
    render_device: Res<RenderDevice>,
    view_uniforms: Res<ViewUniforms>,
    globals: Res<GlobalsBuffer>,
    settings: Res<ContactShadowsBuffer>,
    lines: Res<ContactShadowsLinesBuffer>,
    blue_noise: Res<Bluenoise>,
    images: Res<RenderAssets<GpuImage>>,
    linear_sampler: Res<LinearSampler>,
    views: Query<(
        Entity,
        &ContactShadows,
        &ViewContactShadowsMask,
        &ViewPrepassTextures,
    )>,
) {
    let (Some(pipeline), Some(view), Some(globals), Some(settings), Some(lines)) = (
        pipeline,
        view_uniforms.uniforms.binding(),
        globals.buffer.binding(),
        settings.0.binding(),
        lines.0.binding(),
    ) else {
        return;
    };
    for (entity, contact_shadows, mask, prepass_textures) in &views {
        let Some(depth) = prepass_textures.depth_only_view() else {
            continue;
        };
        if let Some(textures) = &mask.low_resolution
            && let Some(pipelines) = pipeline.low_resolution(contact_shadows.method)
        {
            let downsample = render_device.create_bind_group(
                "contact_shadows_downsample_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipelines.downsample_layout),
                &BindGroupEntries::with_indices((
                    (0, view.clone()),
                    (1, depth),
                    (2, &textures.depth.default_view),
                )),
            );
            let march = render_device.create_bind_group(
                "contact_shadows_low_resolution_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipelines.march_layout),
                &BindGroupEntries::with_indices((
                    (0, view.clone()),
                    (3, &textures.depth.default_view),
                    (4, &textures.unblurred_mask.default_view),
                    (5, settings.clone()),
                    (6, lines.clone()),
                )),
            );
            let blur = render_device.create_bind_group(
                "contact_shadows_blur_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipelines.blur_layout),
                &BindGroupEntries::with_indices((
                    (0, view.clone()),
                    (4, &mask.texture.default_view),
                    (7, &textures.unblurred_mask.default_view),
                    (8, &linear_sampler.0),
                )),
            );
            commands.entity(entity).insert(ViewContactShadowsBindGroup {
                march,
                low_resolution: Some(LowResolutionBindGroups { downsample, blur }),
            });
            continue;
        }
        let mut entries = DynamicBindGroupEntries::sequential((
            depth,
            &mask.texture.default_view,
            view.clone(),
            globals.clone(),
            settings.clone(),
            lines.clone(),
        ));
        if cfg!(feature = "bluenoise_texture") {
            let Some(blue_noise) = images.get(&blue_noise.texture) else {
                continue;
            };
            entries = entries.extend_sequential((&blue_noise.texture_view,));
        }
        commands.entity(entity).insert(ViewContactShadowsBindGroup {
            march: render_device.create_bind_group(
                "contact_shadows_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.layout),
                &entries,
            ),
            low_resolution: None,
        });
    }
}

fn contact_shadows(
    view: ViewQuery<(
        &ContactShadows,
        &ViewContactShadowsLines,
        &ViewContactShadowsBindGroup,
        &ViewUniformOffset,
        &ViewContactShadowsUniformOffset,
    )>,
    pipeline: Option<Res<ContactShadowsPipeline>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (settings, lines, bind_group, view_offset, settings_offset) = view.into_inner();
    let Some(pipeline) = pipeline else {
        return;
    };
    let low_resolution = pipeline.low_resolution(settings.method);
    let march = low_resolution.map_or(pipeline.pipeline, |pipelines| pipelines.march);
    let Some(march) = pipeline_cache.get_compute_pipeline(march) else {
        return;
    };

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(ctx.command_encoder(), "contact_shadows");
    {
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor {
                label: Some("contact_shadows"),
                timestamp_writes: None,
            });
        if let Some(pipelines) = low_resolution
            && let Some(downsample) = pipeline_cache.get_compute_pipeline(pipelines.downsample)
            && let Some(bind_groups) = &bind_group.low_resolution
        {
            pass.set_pipeline(downsample);
            pass.set_bind_group(0, &bind_groups.downsample, &[view_offset.offset]);
            for LinesDispatch { workgroups, .. } in &lines.dispatches {
                pass.dispatch_workgroups(workgroups.x, workgroups.y, 1);
            }
        }
        pass.set_pipeline(march);
        for LinesDispatch {
            lines_offset,
            workgroups,
        } in &lines.dispatches
        {
            pass.set_bind_group(
                0,
                &bind_group.march,
                &[view_offset.offset, **settings_offset, *lines_offset],
            );
            pass.dispatch_workgroups(workgroups.x, workgroups.y, 1);
        }
        if let Some(pipelines) = low_resolution
            && let Some(blur) = pipeline_cache.get_compute_pipeline(pipelines.blur)
            && let Some(bind_groups) = &bind_group.low_resolution
        {
            pass.set_pipeline(blur);
            pass.set_bind_group(0, &bind_groups.blur, &[view_offset.offset]);
            for LinesDispatch { workgroups, .. } in &lines.dispatches {
                pass.dispatch_workgroups(workgroups.x, workgroups.y, 1);
            }
        }
    }
    time_span.end(ctx.command_encoder());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_coverage(light_clip: Vec4, viewport: UVec4, line_offset: f32) {
        let (origin, size) = (viewport.xy().as_ivec2(), viewport.zw().as_ivec2());
        let mut visits = vec![0; (size.x * size.y) as usize];
        for (lines, workgroups) in dispatches_covering_viewport(light_clip, viewport) {
            let swap = |v: Vec2| if lines.major_axis == 1 { v.yx() } else { v };
            let light = swap(lines.light_pixel.xy()).extend(lines.light_pixel.z);
            let direction = lines.direction as f32;
            for group_y in 0..workgroups.y as i32 {
                for group_x in 0..workgroups.x as i32 {
                    let stretch = (lines.first_stretch + group_y) * PIXELS_PER_WORKGROUP as i32;
                    let from_start = (light.z > 0.0) == (lines.direction > 0);
                    let outer = Vec2::new(
                        (if from_start {
                            stretch
                        } else {
                            stretch + PIXELS_PER_WORKGROUP as i32 - 1
                        }) as f32
                            + 0.5,
                        ((lines.first_line + group_x) as f32 + line_offset) * LINE_SPACING,
                    );
                    let to_light = light.xy() - outer * light.z;
                    let slope = to_light.y / to_light.x;
                    let slack = DIAGONAL_SLACK as f32 * light.z.abs();
                    if to_light.y.abs() > to_light.x.abs() + slack || to_light.x * direction <= 0.0
                    {
                        continue;
                    }
                    for index in 0..PIXELS_PER_WORKGROUP as i32 {
                        let major = (stretch + index) as f32 + 0.5;
                        let start = Vec2::new(major, outer.y + slope * (major - outer.x));
                        if (light.x - start.x * light.z) * direction < 0.0 {
                            continue;
                        }
                        let pixel = swap(start).floor().as_ivec2() - origin;
                        if pixel.cmpge(IVec2::ZERO).all() && pixel.cmplt(size).all() {
                            visits[(pixel.y * size.x + pixel.x) as usize] += 1;
                        }
                    }
                }
            }
        }
        for y in 0..size.y {
            for x in 0..size.x {
                assert!(
                    visits[(y * size.x + x) as usize] > 0,
                    "missed {x}, {y} with the light at {light_clip} in {viewport}"
                );
            }
        }
    }

    #[test]
    fn low_resolution_covers_odd_edges() {
        let viewport = UVec4::new(0, 0, 320, 200);
        assert_eq!(low_resolution_size(viewport, 2), UVec2::new(160, 100));
        assert_eq!(low_resolution_size(viewport, 4), UVec2::new(80, 50));
        let viewport = UVec4::new(131, 77, 200, 1);
        assert_eq!(low_resolution_size(viewport, 2), UVec2::new(101, 1));
        assert_eq!(low_resolution_size(viewport, 4), UVec2::new(51, 1));
    }

    #[test]
    fn lines_cover_the_viewport() {
        for viewport in [
            UVec4::new(0, 0, 321, 201),
            UVec4::new(130, 77, 200, 321),
            UVec4::new(3600, 1900, 240, 260),
        ] {
            for (x, y) in [
                (0.0, 0.0),
                (0.3, -0.7),
                (0.99, 0.99),
                (-1.5, 0.2),
                (3.0, 8.0),
                (-200.0, 1.0),
                (1e4, -1e4),
            ] {
                for w in [1.0_f32, -1.0, 1e-6, -1e-6, 0.0] {
                    let light_clip = Vec4::new(x, y, 0.0, w);
                    if !has_direction_on_screen(light_clip) {
                        continue;
                    }
                    for line_offset in [0.0, 0.5, 0.999] {
                        check_coverage(light_clip, viewport, line_offset);
                    }
                }
            }
        }
    }
}
