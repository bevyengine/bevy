//! Contact shadows implemented via screenspace raymarching.

use crate::{Bluenoise, ExtractedDirectionalLight, MAX_DIRECTIONAL_LIGHTS};
use bevy_app::{App, Plugin};
use bevy_asset::{embedded_asset, load_embedded_asset, AssetServer};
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
    query::{Has, QueryItem, With},
    reflect::ReflectComponent,
    resource::Resource,
    schedule::IntoScheduleConfigs,
    system::{Commands, Query, Res, ResMut},
};
use bevy_log::warn_once;
use bevy_math::{
    IVec2, Mat4, UVec2, UVec4, Vec2, Vec2Swizzles, Vec3, Vec3Swizzles, Vec4, Vec4Swizzles,
};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_render::{
    diagnostic::RecordDiagnostics,
    extract_component::{ExtractComponent, ExtractComponentPlugin},
    globals::{GlobalsBuffer, GlobalsUniform},
    render_asset::RenderAssets,
    render_resource::{
        binding_types::{texture_2d_array, texture_depth_2d, texture_storage_2d, uniform_buffer},
        BindGroup, BindGroupLayoutDescriptor, CachedComputePipelineId, ComputePassDescriptor,
        ComputePipelineDescriptor, DynamicBindGroupEntries, DynamicBindGroupLayoutEntries,
        DynamicUniformBuffer, PipelineCache, ShaderStages, ShaderType, StorageTextureAccess,
        TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
    },
    renderer::{RenderAdapter, RenderContext, RenderDevice, RenderQueue, ViewQuery},
    sync_component::SyncComponent,
    texture::{CachedTexture, GpuImage, TextureCache},
    view::{ExtractedView, Msaa, ViewUniform, ViewUniformOffset, ViewUniforms},
    GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems,
};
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
    /// Whether to compute contact shadows for the first directional light that has them enabled in a
    /// compute pass, instead of in the main pass. Defaults to `false`.
    ///
    /// This is faster, because pixels on the same screen space line towards the light share their
    /// depth buffer samples.
    ///
    /// Requires [`Msaa::Off`], a perspective projection, and compute shader support. Without these,
    /// this setting has no effect. Contact shadows of all other lights, and those on surfaces that
    /// aren't in the depth prepass (such as transparent and transmissive materials), are always
    /// computed in the main pass.
    pub compute: bool,
}

impl ContactShadows {
    /// Whether the main pass samples a [`ViewContactShadowsMask`].
    ///
    /// `pipeline` is `None` if the device doesn't support the compute pass.
    pub(crate) fn uses_mask(
        &self,
        msaa: Msaa,
        pipeline: Option<&Res<ContactShadowsPipeline>>,
    ) -> bool {
        self.compute && msaa == Msaa::Off && pipeline.is_some()
    }
}

impl Default for ContactShadows {
    fn default() -> Self {
        Self {
            linear_steps: 16,
            thickness: 0.1,
            length: 0.3,
            compute: false,
        }
    }
}

/// A version of [`ContactShadows`] for upload to the GPU.
#[derive(Clone, Copy, ShaderType)]
pub struct ContactShadowsUniform {
    pub linear_steps: u32,
    pub thickness: f32,
    pub length: f32,
    /// The index of the directional light whose contact shadows are in the
    /// [`ViewContactShadowsMask`], or `u32::MAX` if there is none.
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
            uniform.mask_light = lines.light;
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

/// The contact shadows of a single directional light for a view, written by the compute pass.
///
/// 0.0 is fully shadowed, and 1.0 is fully lit.
#[derive(Component)]
pub struct ViewContactShadowsMask {
    /// This has the same size as the depth prepass texture.
    pub texture: CachedTexture,
}

/// The compute dispatches needed to cover a view.
#[derive(Component)]
pub struct ViewContactShadowsLines {
    /// The index of the light in the view's [`GpuLights::directional_lights`](crate::GpuLights).
    light: u32,
    /// The dynamic offset into [`ContactShadowsLinesBuffer`] and the workgroup count of each dispatch.
    dispatches: Vec<(u32, UVec2)>,
}

/// The bind group of the contact shadows compute pass for a view.
#[derive(Component)]
pub struct ViewContactShadowsBindGroup(BindGroup);

/// The number of pixels along a line that each workgroup covers. Must match `contact_shadows.wesl`.
const STRETCH: i32 = 128;

/// The distance between adjacent lines, in pixels. Must match `contact_shadows.wesl`.
const LINE_SPACING: f32 = 1.0 - 1.0 / 1024.0;

/// The lines covered by a single dispatch. Must match `ContactShadowsLines` in
/// `contact_shadows.wesl`.
///
/// The lines of a dispatch all share the screen axis they are closest to, and the direction along it
/// that leads towards the light. A view needs up to four dispatches, one for each combination.
#[derive(Clone, Copy, ShaderType, Default, Debug)]
struct ContactShadowsLines {
    light_clip: Vec4,
    light_pixel: Vec3,
    major_axis: u32,
    direction: i32,
    first_line: i32,
    first_stretch: i32,
}

#[derive(Resource, Default)]
struct ContactShadowsLinesBuffer(DynamicUniformBuffer<ContactShadowsLines>);

/// Clips a convex polygon to the half plane where `signed_distance` isn't negative.
fn clip_polygon(polygon: &[Vec2], signed_distance: impl Fn(Vec2) -> f32) -> Vec<Vec2> {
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

/// Computes the dispatches that cover a viewport, along with their workgroup counts in x and y.
///
/// `light_clip` is the clip space position of a light at infinity.
fn lines_towards(light_clip: Vec4, viewport: UVec4) -> Vec<(ContactShadowsLines, UVec2)> {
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
            // The unnormalized direction from a pixel to the light.
            let to_light =
                |pixel: Vec2| (light - pixel * light_pixel.z) * Vec2::new(direction as f32, 1.0);
            // Clip the viewport to where the light is less than 45 degrees off the axis.
            let mut area = corners.map(along_line).to_vec();
            for side in [1.0, -1.0] {
                area = clip_polygon(&area, |pixel| {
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
            // Lines are numbered by where they cross one end of a stretch. Pixels elsewhere in the
            // stretch can be up to `margin` away from that.
            let slope = area
                .iter()
                .map(|&p| {
                    let to_light = to_light(p);
                    to_light.y.abs() / to_light.x.max(1e-20)
                })
                .fold(0.0, f32::max)
                .min(1.0);
            let margin = slope * STRETCH as f32 + 1.0;
            let first = IVec2::new(
                min.x.floor() as i32,
                ((min.y - margin) / LINE_SPACING).floor() as i32,
            );
            let last = IVec2::new(
                max.x.ceil() as i32 - 1,
                ((max.y + margin) / LINE_SPACING).ceil() as i32,
            );
            let first_stretch = first.x.div_euclid(STRETCH);
            let last_stretch = last.x.div_euclid(STRETCH);
            dispatches.push((
                ContactShadowsLines {
                    light_clip,
                    light_pixel,
                    major_axis,
                    direction,
                    first_line: first.y,
                    first_stretch,
                },
                IVec2::new(last.y - first.y + 1, last_stretch - first_stretch + 1).as_uvec2(),
            ));
        }
    }
    dispatches
}

/// The pipeline of the contact shadows compute pass.
///
/// This resource only exists if the device supports the compute pass.
#[derive(Resource)]
pub struct ContactShadowsPipeline {
    layout: BindGroupLayoutDescriptor,
    pipeline: CachedComputePipelineId,
    format: TextureFormat,
}

fn init_contact_shadows_pipeline(
    mut commands: Commands,
    render_adapter: Res<RenderAdapter>,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    asset_server: Res<AssetServer>,
) {
    let limits = render_device.limits();
    if limits.max_compute_invocations_per_workgroup < STRETCH as u32
        || limits.max_storage_textures_per_shader_stage < 1
    {
        return;
    }

    let mut shader_defs = Vec::new();
    let format = if render_adapter
        .get_texture_format_features(TextureFormat::R16Float)
        .allowed_usages
        .contains(TextureUsages::STORAGE_BINDING)
    {
        shader_defs.push("USE_R16FLOAT".into());
        TextureFormat::R16Float
    } else {
        TextureFormat::R32Float
    };

    let mut entries = DynamicBindGroupLayoutEntries::sequential(
        ShaderStages::COMPUTE,
        (
            texture_depth_2d(),
            texture_storage_2d(format, StorageTextureAccess::WriteOnly),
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
        // The shader initializes all of the workgroup memory it reads.
        zero_initialize_workgroup_memory: false,
        ..default()
    });
    commands.insert_resource(ContactShadowsPipeline {
        layout,
        pipeline,
        format,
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
            Has<ViewContactShadowsMask>,
        ),
        With<Camera3d>,
    >,
    lights: Query<(Entity, &ExtractedDirectionalLight, &RenderLayers)>,
) {
    lines_buffer.0.clear();
    if !views
        .iter()
        .any(|(_, settings, .., had_mask)| settings.compute || had_mask)
    {
        return;
    }

    let mut lights: Vec<_> = lights.iter().collect();
    lights.sort_by_key(|(entity, light, _)| light.sort_key(*entity));

    for (entity, settings, view, msaa, resolution_override, layers, prepass_textures, had_mask) in
        &views
    {
        if settings.compute && *msaa != Msaa::Off {
            warn_once!("`ContactShadows::compute` has no effect, as it requires `Msaa::Off`");
        }
        if settings.compute && pipeline.is_none() {
            warn_once!("`ContactShadows::compute` has no effect, as the GPU doesn't support it");
        }

        let is_orthographic = view.clip_from_view.w_axis.w == 1.0;
        let is_enabled = settings.uses_mask(*msaa, pipeline.as_ref())
            && settings.linear_steps > 0
            && !is_orthographic;
        let pipeline = pipeline.as_ref().filter(|pipeline| {
            is_enabled
                && pipeline_cache
                    .get_compute_pipeline(pipeline.pipeline)
                    .is_some()
        });
        let depth = prepass_textures.and_then(|textures| textures.depth.as_ref());
        let layers = layers.unwrap_or_default();
        let light = lights
            .iter()
            .filter(|(_, _, light_layers)| light_layers.intersects(layers))
            .take(MAX_DIRECTIONAL_LIGHTS)
            .enumerate()
            .find(|(_, (_, light, _))| light.contact_shadows_enabled);
        let (Some(pipeline), Some(depth), Some((index, (_, light, _)))) = (pipeline, depth, light)
        else {
            if had_mask {
                commands.entity(entity).remove::<(
                    ViewContactShadowsMask,
                    ViewContactShadowsLines,
                    ViewContactShadowsBindGroup,
                )>();
            }
            continue;
        };

        let texture = texture_cache.get(
            &render_device,
            TextureDescriptor {
                label: Some("contact_shadows_mask"),
                size: depth.texture.texture.size(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: pipeline.format,
                usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
        );

        let clip_from_world: Mat4 = view
            .clip_from_world
            .unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
        let light_clip = clip_from_world * Vec3::from(light.transform.back()).extend(0.0);
        let dispatches = lines_towards(light_clip, view.main_pass_viewport(resolution_override))
            .into_iter()
            .map(|(lines, workgroups)| (lines_buffer.0.push(&lines), workgroups))
            .collect();
        commands.entity(entity).insert((
            ViewContactShadowsMask { texture },
            ViewContactShadowsLines {
                light: index as u32,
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
    views: Query<(Entity, &ViewContactShadowsMask, &ViewPrepassTextures)>,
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
    for (entity, mask, prepass_textures) in &views {
        let Some(depth) = prepass_textures.depth_only_view() else {
            continue;
        };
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
        commands.entity(entity).insert(ViewContactShadowsBindGroup(
            render_device.create_bind_group(
                "contact_shadows_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.layout),
                &entries,
            ),
        ));
    }
}

fn contact_shadows(
    view: ViewQuery<(
        &ViewContactShadowsLines,
        &ViewContactShadowsBindGroup,
        &ViewUniformOffset,
        &ViewContactShadowsUniformOffset,
    )>,
    pipeline: Option<Res<ContactShadowsPipeline>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (lines, bind_group, view_offset, settings_offset) = view.into_inner();
    let Some(pipeline) =
        pipeline.and_then(|pipeline| pipeline_cache.get_compute_pipeline(pipeline.pipeline))
    else {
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
        pass.set_pipeline(pipeline);
        for (offset, workgroups) in &lines.dispatches {
            pass.set_bind_group(
                0,
                &bind_group.0,
                &[view_offset.offset, **settings_offset, *offset],
            );
            pass.dispatch_workgroups(workgroups.x, workgroups.y, 1);
        }
    }
    time_span.end(ctx.command_encoder());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asserts that `march_lines` in `contact_shadows.wesl` visits every pixel of the viewport.
    ///
    /// This duplicates how the shader lays out lines, so it must be kept in sync.
    fn check_coverage(light_clip: Vec4, viewport: UVec4, line_offset: f32) {
        let (origin, size) = (viewport.xy().as_ivec2(), viewport.zw().as_ivec2());
        let mut visits = vec![0; (size.x * size.y) as usize];
        for (lines, workgroups) in lines_towards(light_clip, viewport) {
            let swap = |v: Vec2| if lines.major_axis == 1 { v.yx() } else { v };
            let light = swap(lines.light_pixel.xy()).extend(lines.light_pixel.z);
            let direction = lines.direction as f32;
            for group_y in 0..workgroups.y as i32 {
                for group_x in 0..workgroups.x as i32 {
                    let stretch = (lines.first_stretch + group_y) * STRETCH;
                    let from_start = (light.z > 0.0) == (lines.direction > 0);
                    let outer = Vec2::new(
                        (if from_start {
                            stretch
                        } else {
                            stretch + STRETCH - 1
                        }) as f32
                            + 0.5,
                        ((lines.first_line + group_x) as f32 + line_offset) * LINE_SPACING,
                    );
                    let to_light = light.xy() - outer * light.z;
                    let slope = to_light.y / to_light.x;
                    let slack = 16.0 * light.z.abs();
                    if to_light.y.abs() > to_light.x.abs() + slack || to_light.x * direction <= 0.0
                    {
                        continue;
                    }
                    for index in 0..STRETCH {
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
    fn lines_cover_the_viewport() {
        for viewport in [
            UVec4::new(0, 0, 321, 201),
            UVec4::new(130, 77, 200, 321),
            // Large coordinates have less floating point precision.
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
                    if x == 0.0 && w == 0.0 {
                        continue;
                    }
                    // Keep the light at the same position on screen for either sign of `w`.
                    let scale = if w.abs() == 1.0 { w } else { 1.0 };
                    for line_offset in [0.0, 0.5, 0.999] {
                        check_coverage(
                            Vec4::new(x * scale, y * scale, 0.0, w),
                            viewport,
                            line_offset,
                        );
                    }
                }
            }
        }
    }
}
