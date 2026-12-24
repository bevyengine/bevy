//! Screen space reflections implemented via raymarching.

use core::ops::Range;

mod approximate;
mod depth_pyramid;

pub use approximate::ViewScreenSpaceReflectionsApproximateTextures;
pub use depth_pyramid::ViewScreenSpaceReflectionsDepthPyramid;

use bevy_app::{App, Plugin};
use bevy_asset::{embedded_asset, load_embedded_asset, AssetServer, Handle};
use bevy_core_pipeline::{
    color_history::ViewColorHistory,
    core_3d::{
        main_opaque_pass_3d, main_transparent_pass_3d, prepare_prepass_textures,
        DEPTH_PREPASS_TEXTURE_SUPPORTED,
    },
    prepass::{DeferredPrepass, DepthPrepass, ViewPrepassTextures},
    schedule::{Core3d, Core3dSystems},
    FullscreenShader,
};
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::{QueryItem, With},
    reflect::ReflectComponent,
    resource::Resource,
    schedule::IntoScheduleConfigs as _,
    system::{lifetimeless::Read, Commands, Query, Res, ResMut},
};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_render::{
    diagnostic::RecordDiagnostics,
    extract_component::{ExtractComponent, ExtractComponentPlugin},
    render_asset::RenderAssets,
    render_resource::{
        binding_types, AddressMode, BindGroup, BindGroupEntries, BindGroupLayoutDescriptor,
        BindGroupLayoutEntries, CachedRenderPipelineId, ColorTargetState, ColorWrites,
        DownlevelFlags, DynamicUniformBuffer, Extent3d, FilterMode, FragmentState, Operations,
        PipelineCache, RenderPassColorAttachment, RenderPassDescriptor, RenderPipeline,
        RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor, ShaderStages,
        ShaderType, SpecializedRenderPipeline, SpecializedRenderPipelines, TextureDescriptor,
        TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView,
        TextureViewDescriptor, TextureViewDimension,
    },
    renderer::{RenderAdapter, RenderContext, RenderDevice, RenderQueue, ViewQuery},
    sync_component::SyncComponent,
    texture::{CachedTexture, FallbackImage, FallbackImageZero, GpuImage, TextureCache},
    view::{ExtractedView, ViewTarget},
    GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems,
};
use bevy_shader::{load_shader_library, Shader};
use bevy_utils::{once, prelude::default};
use tracing::info;

use self::{
    approximate::{
        init_ssr_approximate_pipelines, prepare_ssr_approximate_textures, SsrApproximatePipelines,
        SSR_REFLECTION_FORMAT,
    },
    depth_pyramid::{
        init_ssr_depth_pyramid_pipelines, prepare_ssr_depth_pyramids, SsrDepthPyramidPipelines,
    },
};
use crate::{
    atmosphere::render_sky, binding_arrays_are_usable, main_transmissive_pass_3d, Bluenoise,
    MeshPipelineSystems, MeshPipelineViewLayoutKey, MeshPipelineViewLayouts, MeshViewBindGroup,
    ViewKeyCache,
};

/// Enables screen-space reflections for a camera.
///
/// Screen-space reflections are currently only supported with deferred rendering.
pub struct ScreenSpaceReflectionsPlugin;

/// Add this component to a camera to enable *screen-space reflections* (SSR).
///
/// Screen-space reflections currently require deferred rendering in order to
/// appear. Therefore, they also need the [`DepthPrepass`] and [`DeferredPrepass`]
/// components, which are inserted automatically,
/// but deferred rendering itself is not automatically enabled.
///
/// Enable the `bluenoise_texture` feature to improve the quality of noise on rough reflections.
///
/// As with all screen-space techniques, SSR can only reflect objects on screen.
/// When objects leave the camera, they will disappear from reflections.
/// An alternative that doesn't suffer from this problem is the combination of
/// a [`LightProbe`](bevy_light::LightProbe) and [`EnvironmentMapLight`](bevy_light::EnvironmentMapLight).
/// The advantage of SSR is that it can reflect all objects, not just static ones.
///
/// SSR is an approximation technique and produces artifacts in some situations.
/// Hand-tuning the settings in this component will likely be useful.
///
/// Screen-space reflections are presently unsupported on WebGL 2 because of a
/// bug whereby Naga doesn't generate correct GLSL when sampling depth buffers,
/// which is required for screen-space raymarching.
#[derive(Clone, Component, Reflect)]
#[reflect(Component, Default, Clone)]
#[require(DepthPrepass, DeferredPrepass)]
#[doc(alias = "Ssr")]
pub struct ScreenSpaceReflections {
    /// The perceptual roughness range over which SSR begins to fade in.
    ///
    /// The first value is the roughness at which SSR begins to appear; the
    /// second value is the roughness at which SSR is fully active.
    pub min_perceptual_roughness: Range<f32>,

    /// The perceptual roughness range over which SSR begins to fade out.
    ///
    /// The first value is the roughness at which SSR begins to fade out; the
    /// second value is the roughness at which SSR is no longer active.
    pub max_perceptual_roughness: Range<f32>,

    /// When marching the depth buffer, we only have 2.5D information and don't
    /// know how thick surfaces are. We shall assume that the depth buffer
    /// fragments are cuboids with a constant thickness defined by this
    /// parameter.
    pub thickness: f32,

    /// The number of steps to be taken at regular intervals to find an initial
    /// intersection. Must not be zero.
    ///
    /// Higher values result in higher-quality reflections, because the
    /// raymarching shader is less likely to miss objects. However, they take
    /// more GPU time.
    pub linear_steps: u32,

    /// Exponent to be applied in the linear part of the march.
    ///
    /// A value of 1.0 will result in equidistant steps, and higher values will
    /// compress the earlier steps, and expand the later ones. This might be
    /// desirable in order to get more detail close to objects.
    ///
    /// For optimal performance, this should be a small unsigned integer, such
    /// as 1 or 2.
    pub linear_march_exponent: f32,

    /// The range over which SSR begins to fade out at the edges of the screen,
    /// in terms of a percentage of the screen dimensions.
    ///
    /// The first value is the percentage from the edge at which SSR is no
    /// longer active; the second value is the percentage at which SSR is fully
    /// active.
    pub edge_fadeout: Range<f32>,

    /// Number of steps in a bisection (binary search) to perform once the
    /// linear search has found an intersection. Helps narrow down the hit,
    /// increasing the chance of the secant method finding an accurate hit
    /// point.
    pub bisection_steps: u32,

    /// Approximate the root position using the secant method—by solving for
    /// line-line intersection between the ray approach rate and the surface
    /// gradient.
    pub use_secant: bool,

    /// Skip the empty space along each ray with a hierarchical depth buffer
    /// (Hi-Z) before the linear march.
    ///
    /// With [`Self::linear_steps`] alone, a long ray samples the depth buffer far
    /// apart, and can step over thin objects. The hierarchical depth buffer finds
    /// where a ray may pass behind something, so that the linear march only
    /// samples there.
    ///
    /// This requires compute shaders, and is ignored where they aren't supported.
    pub use_depth_pyramid: bool,

    /// The resolution at which reflection rays are traced.
    ///
    /// At reduced resolutions, one ray is traced per block of pixels, and the
    /// result is upsampled to full resolution with a depth-aware filter. This
    /// costs less, at the expense of detail in the reflections.
    pub resolution: ScreenSpaceReflectionsResolution,

    /// How reflections on rough surfaces are found.
    pub mode: ScreenSpaceReflectionsMode,
}

/// How [`ScreenSpaceReflections`] finds reflections on rough surfaces.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug, Reflect)]
#[reflect(Default, Clone, PartialEq, Hash, Debug)]
pub enum ScreenSpaceReflectionsMode {
    /// Trace only the mirror reflection, and blur it by how rough the surface is and
    /// how far the ray traveled.
    ///
    /// This has no noise, but it can't find objects that lie off the mirror
    /// reflection, and it can blur together the reflections of neighboring objects.
    ///
    /// This requires compute shaders. Where they aren't supported,
    /// [`Self::Stochastic`] is used instead.
    #[default]
    Approximate,
    /// Trace rays in random directions, in proportion to how likely the surface is to
    /// reflect light from each.
    ///
    /// This finds everything on screen that a rough surface reflects, but it's noisy,
    /// and relies on temporal antialiasing to smooth the noise out.
    Stochastic,
}

/// The resolution at which [`ScreenSpaceReflections`] traces rays.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug, Reflect)]
#[reflect(Default, Clone, PartialEq, Hash, Debug)]
pub enum ScreenSpaceReflectionsResolution {
    /// Trace one ray per pixel.
    Full,
    /// Trace one ray per 2×2 block of pixels.
    #[default]
    Half,
    /// Trace one ray per 4×4 block of pixels.
    Quarter,
}

impl ScreenSpaceReflectionsResolution {
    /// The width and height, in pixels, of the block that each ray covers.
    fn scale(self) -> u32 {
        match self {
            Self::Full => 1,
            Self::Half => 2,
            Self::Quarter => 4,
        }
    }
}

/// A version of [`ScreenSpaceReflections`] for upload to the GPU.
///
/// For more information on these fields, see the corresponding documentation in
/// [`ScreenSpaceReflections`].
#[derive(Clone, Copy, Component, ShaderType)]
pub struct ScreenSpaceReflectionsUniform {
    min_perceptual_roughness: f32,
    min_perceptual_roughness_fully_active: f32,
    max_perceptual_roughness_starts_to_fade: f32,
    max_perceptual_roughness: f32,
    edge_fadeout_fully_active: f32,
    edge_fadeout_no_longer_active: f32,
    thickness: f32,
    linear_steps: u32,
    linear_march_exponent: f32,
    bisection_steps: u32,
    /// A boolean converted to a `u32`.
    use_secant: u32,
    /// Zero if the depth pyramid is disabled.
    depth_pyramid_max_steps: u32,
    /// [`ScreenSpaceReflectionsResolution::scale`].
    resolution_scale: u32,
    /// Whether [`ScreenSpaceReflections::mode`] is
    /// [`ScreenSpaceReflectionsMode::Approximate`], converted to a `u32`.
    approximate: u32,
}

/// The maximum number of steps each ray takes through the depth pyramid.
///
/// The linear march finishes a ray that runs out, so this only limits how much
/// of the ray the pyramid skips.
const DEPTH_PYRAMID_MAX_STEPS: u32 = 48;

/// Identifies which screen space reflections render pipeline a view needs.
#[derive(Component, Deref, DerefMut)]
pub struct ScreenSpaceReflectionsPipelineId(pub CachedRenderPipelineId);

/// Identifies the pipeline that traces reflections, for views that trace them in
/// a separate pass.
#[derive(Component, Deref, DerefMut)]
pub struct ScreenSpaceReflectionsTracePipelineId(pub CachedRenderPipelineId);

/// Identifies the pipelines that blur reflections, first the widest part and then
/// the rest, for views whose [`ScreenSpaceReflections::mode`] is
/// [`ScreenSpaceReflectionsMode::Approximate`].
#[derive(Component, Deref, DerefMut)]
pub struct ScreenSpaceReflectionsBlurPipelineIds(pub [CachedRenderPipelineId; 2]);

/// The texture that reflections are traced to, for views that trace them in a
/// separate pass.
#[derive(Component, Deref, DerefMut)]
pub struct ViewScreenSpaceReflectionsTraceTexture(pub CachedTexture);

/// The format of [`ViewScreenSpaceReflectionsTraceTexture`]; see `trace.wesl`.
const SSR_TRACE_TEXTURE_FORMAT: TextureFormat = TextureFormat::Rgba32Uint;

/// Information relating to the render pipeline for the screen space reflections
/// shader.
#[derive(Resource)]
pub struct ScreenSpaceReflectionsPipeline {
    mesh_view_layouts: MeshPipelineViewLayouts,
    color_sampler: Sampler,
    depth_linear_sampler: Sampler,
    depth_nearest_sampler: Sampler,
    bind_group_layouts: SsrBindGroupLayouts,
    binding_arrays_are_usable: bool,
    /// Whether the passes that need compute shaders can run.
    compute_supported: bool,
    fullscreen_shader: FullscreenShader,
    fragment_shader: Handle<Shader>,
    trace_shader: Handle<Shader>,
    blur_shader: Handle<Shader>,
}

/// The layouts of the bind group of each kind of SSR pass.
///
/// They number their bindings alike, but each holds only what its pass reads:
/// devices may allow a shader no more than 16 textures, and the view bind group
/// takes up most of those.
struct SsrBindGroupLayouts {
    /// Traces rays, in a pass of its own or in the one that composites them.
    trace: BindGroupLayoutDescriptor,
    /// Upsamples and composites the rays of the trace pass.
    upsample: BindGroupLayoutDescriptor,
    /// Blurs the widest part of the reflections, in approximate mode.
    blur_wide: BindGroupLayoutDescriptor,
    /// Blurs the rest.
    blur: BindGroupLayoutDescriptor,
    /// Upsamples and composites the blurred reflections.
    approximate: BindGroupLayoutDescriptor,
}

/// A GPU buffer that stores the screen space reflection settings for each view.
#[derive(Resource, Default, Deref, DerefMut)]
pub struct ScreenSpaceReflectionsBuffer(pub DynamicUniformBuffer<ScreenSpaceReflectionsUniform>);

/// A component that stores the offset within the
/// [`ScreenSpaceReflectionsBuffer`] for each view.
#[derive(Component, Default, Deref, DerefMut)]
pub struct ViewScreenSpaceReflectionsUniformOffset(u32);

/// Identifies a specific configuration of the SSR pipeline shader.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScreenSpaceReflectionsPipelineKey {
    mesh_pipeline_view_key: MeshPipelineViewLayoutKey,
    target_format: TextureFormat,
    use_depth_pyramid: bool,
    /// Whether reflections are traced by a separate pass.
    separate_trace: bool,
    /// Whether the mode is [`ScreenSpaceReflectionsMode::Approximate`].
    approximate: bool,
    /// [`ViewColorHistory::tonemapped`], if the view has one.
    history_tonemapped: bool,
    /// Which of the passes this pipeline is for.
    pass: ScreenSpaceReflectionsPass,
}

/// The passes that a [`ScreenSpaceReflectionsPipelineKey`] can be for.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScreenSpaceReflectionsPass {
    /// Traces reflections, at reduced resolution or in approximate mode.
    Trace,
    /// Blurs the widest part of the reflections, in approximate mode.
    BlurWide,
    /// Blurs the rest of the reflections, in approximate mode.
    Blur,
    /// Composites the reflections, tracing them if no other pass did.
    Composite,
}

impl Plugin for ScreenSpaceReflectionsPlugin {
    fn build(&self, app: &mut App) {
        load_shader_library!(app, "raymarch.wesl");
        load_shader_library!(app, "common.wesl");
        load_shader_library!(app, "upsample.wesl");
        load_shader_library!(app, "lobe.wesl");
        load_shader_library!(app, "approximate.wesl");
        embedded_asset!(app, "trace.wesl");
        embedded_asset!(app, "blur.wesl");
        embedded_asset!(app, "reflection_pyramid.wesl");
        embedded_asset!(app, "tiles.wesl");
        embedded_asset!(app, "depth_pyramid.wesl");

        app.add_plugins(ExtractComponentPlugin::<ScreenSpaceReflections>::default());

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };

        render_app
            .init_gpu_resource::<ScreenSpaceReflectionsBuffer>()
            .init_gpu_resource::<SpecializedRenderPipelines<ScreenSpaceReflectionsPipeline>>()
            .add_systems(
                RenderStartup,
                (
                    init_screen_space_reflections_pipeline.after(MeshPipelineSystems),
                    (
                        init_ssr_depth_pyramid_pipelines,
                        init_ssr_approximate_pipelines,
                    ),
                )
                    .chain(),
            )
            .add_systems(
                Render,
                prepare_ssr_pipelines
                    .in_set(RenderSystems::Prepare)
                    // Which history the view has decides the pipelines.
                    .after(RenderSystems::PrepareResourcesFlush),
            )
            .add_systems(
                Render,
                (
                    (
                        prepare_ssr_settings,
                        prepare_ssr_trace_textures.after(prepare_prepass_textures),
                    )
                        .in_set(RenderSystems::PrepareResources),
                    (prepare_ssr_depth_pyramids, prepare_ssr_approximate_textures)
                        .in_set(RenderSystems::PrepareBindGroups),
                ),
            )
            .add_systems(
                Core3d,
                screen_space_reflections
                    // Reflect what the forward pass draws as well.
                    .after(main_opaque_pass_3d)
                    .before(render_sky)
                    .before(main_transmissive_pass_3d)
                    .before(main_transparent_pass_3d)
                    .in_set(Core3dSystems::MainPass),
            );
    }
}

impl Default for ScreenSpaceReflections {
    // Reasonable default values.
    //
    // These are from
    // <https://gist.github.com/h3r2tic/9c8356bdaefbe80b1a22ae0aaee192db?permalink_comment_id=4552149#gistcomment-4552149>.
    fn default() -> Self {
        Self {
            min_perceptual_roughness: 0.0..0.0,
            max_perceptual_roughness: 0.55..0.6,
            linear_steps: 10,
            bisection_steps: 5,
            use_secant: true,
            thickness: 0.25,
            linear_march_exponent: 1.0,
            edge_fadeout: 0.0..0.0,
            use_depth_pyramid: true,
            resolution: ScreenSpaceReflectionsResolution::Half,
            mode: ScreenSpaceReflectionsMode::Approximate,
        }
    }
}

pub fn screen_space_reflections(
    view: ViewQuery<(
        &ViewTarget,
        &MeshViewBindGroup,
        &ScreenSpaceReflectionsPipelineId,
        Option<&ViewScreenSpaceReflectionsDepthPyramid>,
        Option<&ScreenSpaceReflectionsTracePipelineId>,
        Option<&ViewScreenSpaceReflectionsTraceTexture>,
        Option<&ScreenSpaceReflectionsBlurPipelineIds>,
        Option<&ViewScreenSpaceReflectionsApproximateTextures>,
        Option<&ViewColorHistory>,
    )>,
    pipeline_cache: Res<PipelineCache>,
    ssr_pipeline: Res<ScreenSpaceReflectionsPipeline>,
    depth_pyramid_pipelines: Option<Res<SsrDepthPyramidPipelines>>,
    approximate_pipelines: Option<Res<SsrApproximatePipelines>>,
    bluenoise: Res<Bluenoise>,
    render_images: Res<RenderAssets<GpuImage>>,
    fallback_image: Res<FallbackImage>,
    fallback_image_zero: Res<FallbackImageZero>,
    mut ctx: RenderContext,
) {
    let (
        view_target,
        view_bind_group,
        ssr_pipeline_id,
        depth_pyramid,
        trace_pipeline_id,
        trace_texture,
        blur_pipeline_ids,
        approximate_textures,
        history,
    ) = view.into_inner();

    // Grab the render pipelines.
    let Some(render_pipeline) = pipeline_cache.get_render_pipeline(**ssr_pipeline_id) else {
        return;
    };
    let trace = match trace_pipeline_id {
        Some(trace_pipeline_id) => {
            let (Some(trace_pipeline), Some(trace_texture)) = (
                pipeline_cache.get_render_pipeline(**trace_pipeline_id),
                trace_texture,
            ) else {
                return;
            };
            Some((trace_pipeline, &trace_texture.default_view))
        }
        None => None,
    };
    let approximate = match blur_pipeline_ids {
        Some(blur_pipeline_ids) => {
            let [blur_wide, blur] =
                blur_pipeline_ids.map(|id| pipeline_cache.get_render_pipeline(id));
            let (Some(blur_wide), Some(blur), Some(textures), Some(compute_pipelines)) = (
                blur_wide,
                blur,
                approximate_textures,
                approximate_pipelines
                    .as_ref()
                    .and_then(|pipelines| pipelines.get(&pipeline_cache)),
            ) else {
                return;
            };
            Some((textures, compute_pipelines, blur_wide, blur))
        }
        None => None,
    };

    // Get blue noise texture for SSR.
    let Some(stbn_texture) = render_images.get(&bluenoise.texture) else {
        return;
    };

    // Build the depth pyramid, if this view uses one.
    let mut depth_pyramid_view = &fallback_image.d2.texture_view;
    if let (Some(depth_pyramid), Some(pipelines)) = (depth_pyramid, &depth_pyramid_pipelines) {
        let Some(pipelines) = pipelines.get(&pipeline_cache) else {
            return;
        };
        depth_pyramid.build(&mut ctx, pipelines);
        depth_pyramid_view = &depth_pyramid.all_mips;
    }

    // Set up a standard pair of postprocessing textures. Once these are swapped,
    // the pass has to run, or the view is left with a texture nothing drew to.
    let postprocess = view_target.post_process_write();

    let stbn_view = stbn_texture.texture.create_view(&TextureViewDescriptor {
        label: Some("ssr_stbn_view"),
        dimension: Some(TextureViewDimension::D2Array),
        ..default()
    });

    let history_view = history
        .filter(|history| history.is_valid)
        .map_or(&fallback_image_zero.texture_view, |history| {
            &history.texture
        });

    let layouts = &ssr_pipeline.bind_group_layouts;
    let trace_bind_group = ctx.render_device().create_bind_group(
        "SSR trace bind group",
        &pipeline_cache.get_bind_group_layout(&layouts.trace),
        &BindGroupEntries::with_indices((
            (0, postprocess.source),
            (1, &ssr_pipeline.color_sampler),
            (2, &ssr_pipeline.depth_linear_sampler),
            (3, &ssr_pipeline.depth_nearest_sampler),
            (4, &stbn_view),
            (5, depth_pyramid_view),
            (13, history_view),
        )),
    );

    let ssr_bind_group = match (trace, approximate) {
        // Trace the reflections, blur them, and composite those.
        (
            Some((trace_pipeline, trace_view)),
            Some((textures, compute_pipelines, blur_wide_pipeline, blur_pipeline)),
        ) => {
            draw_ssr_pass(
                &mut ctx,
                "ssr_trace",
                trace_pipeline,
                view_bind_group,
                &trace_bind_group,
                &[
                    trace_view,
                    &textures.reflection.mips[0],
                    &textures.distance.mips[0],
                ],
            );
            textures.build(&mut ctx, compute_pipelines);

            let [wide_hit, wide_width] = &textures.blur_wide;
            let blur_wide_bind_group = ctx.render_device().create_bind_group(
                "SSR wide blur bind group",
                &pipeline_cache.get_bind_group_layout(&layouts.blur_wide),
                &BindGroupEntries::with_indices((
                    (1, &ssr_pipeline.color_sampler),
                    (6, trace_view),
                    (7, &textures.reflection.all_mips),
                    (8, &textures.distance.all_mips),
                    (12, &textures.tile_reach),
                )),
            );
            draw_ssr_pass(
                &mut ctx,
                "ssr_blur_wide",
                blur_wide_pipeline,
                view_bind_group,
                &blur_wide_bind_group,
                &[wide_hit, wide_width],
            );

            let [near, far, width] = &textures.blur;
            let blur_bind_group = ctx.render_device().create_bind_group(
                "SSR blur bind group",
                &pipeline_cache.get_bind_group_layout(&layouts.blur),
                &BindGroupEntries::with_indices((
                    (1, &ssr_pipeline.color_sampler),
                    (6, trace_view),
                    (7, &textures.reflection.all_mips),
                    (8, &textures.distance.all_mips),
                    (10, wide_hit),
                    (11, wide_width),
                    (12, &textures.tile_reach),
                )),
            );
            draw_ssr_pass(
                &mut ctx,
                "ssr_blur",
                blur_pipeline,
                view_bind_group,
                &blur_bind_group,
                &[near, far, width],
            );

            ctx.render_device().create_bind_group(
                "SSR approximate bind group",
                &pipeline_cache.get_bind_group_layout(&layouts.approximate),
                &BindGroupEntries::with_indices((
                    (0, postprocess.source),
                    (1, &ssr_pipeline.color_sampler),
                    (6, trace_view),
                    (9, near),
                    (10, far),
                    (11, width),
                    (12, &textures.tile_reach),
                    (13, history_view),
                )),
            )
        }
        // Trace the reflections, and composite those.
        (Some((trace_pipeline, trace_view)), None) => {
            draw_ssr_pass(
                &mut ctx,
                "ssr_trace",
                trace_pipeline,
                view_bind_group,
                &trace_bind_group,
                &[trace_view],
            );
            ctx.render_device().create_bind_group(
                "SSR upsample bind group",
                &pipeline_cache.get_bind_group_layout(&layouts.upsample),
                &BindGroupEntries::with_indices((
                    (0, postprocess.source),
                    (1, &ssr_pipeline.color_sampler),
                    (4, &stbn_view),
                    (6, trace_view),
                )),
            )
        }
        // Trace the reflections in the pass that composites them.
        (None, _) => trace_bind_group,
    };

    draw_ssr_pass(
        &mut ctx,
        "ssr",
        render_pipeline,
        view_bind_group,
        &ssr_bind_group,
        &[postprocess.destination],
    );
}

/// Draws a fullscreen pass of SSR to `targets`.
fn draw_ssr_pass(
    ctx: &mut RenderContext,
    label: &'static str,
    pipeline: &RenderPipeline,
    view_bind_group: &MeshViewBindGroup,
    ssr_bind_group: &BindGroup,
    targets: &[&TextureView],
) {
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    let color_attachments: Vec<_> = targets
        .iter()
        .map(|view| {
            Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations::default(),
            })
        })
        .collect();
    let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some(label),
        color_attachments: &color_attachments,
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let pass_span = diagnostics.pass_span(&mut render_pass, label);

    render_pass.set_render_pipeline(pipeline);
    render_pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
    render_pass.set_bind_group(1, &view_bind_group.binding_array, &[]);
    render_pass.set_bind_group(2, ssr_bind_group, &[]);
    render_pass.draw(0..3, 0..1);

    pass_span.end(&mut render_pass);
}

pub fn init_screen_space_reflections_pipeline(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    render_adapter: Res<RenderAdapter>,
    mesh_view_layouts: Res<MeshPipelineViewLayouts>,
    fullscreen_shader: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
) {
    // Create the bind group layouts. The indices match across all of them.
    let color = binding_types::texture_2d(TextureSampleType::Float { filterable: true });
    let filtering = binding_types::sampler(SamplerBindingType::Filtering);
    let stbn = binding_types::texture_2d_array(TextureSampleType::Float { filterable: false });
    let trace = binding_types::texture_2d(TextureSampleType::Uint);
    let tile_reach = binding_types::texture_2d(TextureSampleType::Float { filterable: false });
    let bind_group_layouts = SsrBindGroupLayouts {
        trace: BindGroupLayoutDescriptor::new(
            "SSR trace bind group layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                (
                    (0, color),
                    (1, filtering),
                    (2, filtering),
                    (3, binding_types::sampler(SamplerBindingType::NonFiltering)),
                    (4, stbn),
                    // The depth pyramid.
                    (
                        5,
                        binding_types::texture_2d(TextureSampleType::Float { filterable: false }),
                    ),
                    // The last frame.
                    (13, color),
                ),
            ),
        ),
        upsample: BindGroupLayoutDescriptor::new(
            "SSR upsample bind group layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                ((0, color), (1, filtering), (4, stbn), (6, trace)),
            ),
        ),
        blur_wide: BindGroupLayoutDescriptor::new(
            "SSR wide blur bind group layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                (
                    (1, filtering),
                    (6, trace),
                    // The reflection and distance pyramids.
                    (7, color),
                    (8, color),
                    (12, tile_reach),
                ),
            ),
        ),
        blur: BindGroupLayoutDescriptor::new(
            "SSR blur bind group layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                (
                    (1, filtering),
                    (6, trace),
                    (7, color),
                    (8, color),
                    // What the wide blur found.
                    (10, color),
                    (11, color),
                    (12, tile_reach),
                ),
            ),
        ),
        approximate: BindGroupLayoutDescriptor::new(
            "SSR approximate bind group layout",
            &BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                (
                    (0, color),
                    (1, filtering),
                    (6, trace),
                    // What the blur found.
                    (9, color),
                    (10, color),
                    (11, color),
                    (12, tile_reach),
                    (13, color),
                ),
            ),
        ),
    };

    // Create the samplers we need.

    let color_sampler = render_device.create_sampler(&SamplerDescriptor {
        label: "SSR color sampler".into(),
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..default()
    });

    let depth_linear_sampler = render_device.create_sampler(&SamplerDescriptor {
        label: "SSR depth linear sampler".into(),
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..default()
    });

    let depth_nearest_sampler = render_device.create_sampler(&SamplerDescriptor {
        label: "SSR depth nearest sampler".into(),
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        mag_filter: FilterMode::Nearest,
        min_filter: FilterMode::Nearest,
        ..default()
    });

    commands.insert_resource(ScreenSpaceReflectionsPipeline {
        mesh_view_layouts: mesh_view_layouts.clone(),
        color_sampler,
        depth_linear_sampler,
        depth_nearest_sampler,
        bind_group_layouts,
        binding_arrays_are_usable: binding_arrays_are_usable(&render_device, &render_adapter),
        compute_supported: render_adapter
            .get_downlevel_capabilities()
            .flags
            .contains(DownlevelFlags::COMPUTE_SHADERS),
        fullscreen_shader: fullscreen_shader.clone(),
        // Even though ssr was loaded using load_shader_library, we can still access it like a
        // normal embedded asset (so we can use it as both a library or a kernel).
        fragment_shader: asset_server.load("embedded://bevy_pbr/ssr.wesl"),
        trace_shader: load_embedded_asset!(asset_server.as_ref(), "trace.wesl"),
        blur_shader: load_embedded_asset!(asset_server.as_ref(), "blur.wesl"),
    });
}

/// Sets up screen space reflection pipelines for each applicable view.
pub fn prepare_ssr_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    view_key_cache: Res<ViewKeyCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<ScreenSpaceReflectionsPipeline>>,
    ssr_pipeline: Res<ScreenSpaceReflectionsPipeline>,
    views: Query<
        (
            Entity,
            &ExtractedView,
            &ScreenSpaceReflectionsUniform,
            Option<&ViewColorHistory>,
        ),
        (With<DepthPrepass>, With<DeferredPrepass>),
    >,
) {
    for (entity, extracted_view, ssr_uniform, history) in &views {
        let Some(view_key) = view_key_cache.get(&extracted_view.retained_view_entity) else {
            continue;
        };
        // Build the pipeline.
        let approximate = ssr_uniform.approximate != 0 && ssr_pipeline.compute_supported;
        let key = ScreenSpaceReflectionsPipelineKey {
            mesh_pipeline_view_key: (*view_key).into(),
            target_format: extracted_view.target_format,
            use_depth_pyramid: ssr_uniform.depth_pyramid_max_steps > 0
                && ssr_pipeline.compute_supported,
            separate_trace: ssr_uniform.resolution_scale > 1 || approximate,
            approximate,
            history_tonemapped: history.is_some_and(|history| history.tonemapped),
            pass: ScreenSpaceReflectionsPass::Composite,
        };
        let pipeline_id = pipelines.specialize(&pipeline_cache, &ssr_pipeline, key);

        // Note which pipeline ID was used.
        let mut entity_commands = commands.entity(entity);
        entity_commands.insert(ScreenSpaceReflectionsPipelineId(pipeline_id));

        if key.separate_trace {
            let trace_pipeline_id = pipelines.specialize(
                &pipeline_cache,
                &ssr_pipeline,
                ScreenSpaceReflectionsPipelineKey {
                    pass: ScreenSpaceReflectionsPass::Trace,
                    ..key
                },
            );
            entity_commands.insert(ScreenSpaceReflectionsTracePipelineId(trace_pipeline_id));
        } else {
            entity_commands.remove::<ScreenSpaceReflectionsTracePipelineId>();
        }

        if key.approximate {
            let blur_pipeline_ids = [
                ScreenSpaceReflectionsPass::BlurWide,
                ScreenSpaceReflectionsPass::Blur,
            ]
            .map(|pass| {
                pipelines.specialize(
                    &pipeline_cache,
                    &ssr_pipeline,
                    ScreenSpaceReflectionsPipelineKey { pass, ..key },
                )
            });
            entity_commands.insert(ScreenSpaceReflectionsBlurPipelineIds(blur_pipeline_ids));
        } else {
            entity_commands.remove::<ScreenSpaceReflectionsBlurPipelineIds>();
        }
    }
}

/// Creates the texture that reflections are traced to, for each view that traces
/// them in a separate pass.
pub fn prepare_ssr_trace_textures(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    mut texture_cache: ResMut<TextureCache>,
    views: Query<(
        Entity,
        &ScreenSpaceReflectionsUniform,
        Option<&ViewPrepassTextures>,
    )>,
) {
    for (entity, ssr_uniform, prepass_textures) in &views {
        let scale = ssr_uniform.resolution_scale;
        let depth = prepass_textures
            .filter(|_| scale > 1 || ssr_uniform.approximate != 0)
            .and_then(|textures| textures.depth.as_ref());
        let Some(depth) = depth else {
            commands
                .entity(entity)
                .remove::<ViewScreenSpaceReflectionsTraceTexture>();
            continue;
        };

        // Like the depth texture, this covers the whole render target, which can
        // be larger than the view's viewport.
        let depth_size = depth.texture.texture.size();
        let texture = texture_cache.get(
            &render_device,
            TextureDescriptor {
                label: Some("ssr_trace_texture"),
                size: Extent3d {
                    width: depth_size.width.div_ceil(scale),
                    height: depth_size.height.div_ceil(scale),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: SSR_TRACE_TEXTURE_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
        );
        commands
            .entity(entity)
            .insert(ViewScreenSpaceReflectionsTraceTexture(texture));
    }
}

/// Gathers up screen space reflection settings for each applicable view and
/// writes them into a GPU buffer.
pub fn prepare_ssr_settings(
    mut commands: Commands,
    views: Query<(Entity, &ScreenSpaceReflectionsUniform), With<ExtractedView>>,
    mut ssr_settings_buffer: ResMut<ScreenSpaceReflectionsBuffer>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
) {
    let Some(mut writer) =
        ssr_settings_buffer.get_writer(views.iter().len(), &render_device, &render_queue)
    else {
        return;
    };

    for (view, ssr_uniform) in views.iter() {
        let uniform_offset = writer.write(ssr_uniform);
        commands
            .entity(view)
            .insert(ViewScreenSpaceReflectionsUniformOffset(uniform_offset));
    }
}

impl SyncComponent<RenderApp> for ScreenSpaceReflections {
    type Target = (
        ScreenSpaceReflectionsUniform,
        ViewScreenSpaceReflectionsUniformOffset,
        ScreenSpaceReflectionsPipelineId,
        ViewScreenSpaceReflectionsDepthPyramid,
        ScreenSpaceReflectionsTracePipelineId,
        ViewScreenSpaceReflectionsTraceTexture,
        ScreenSpaceReflectionsBlurPipelineIds,
        ViewScreenSpaceReflectionsApproximateTextures,
    );
}

impl ExtractComponent<RenderApp> for ScreenSpaceReflections {
    type QueryData = Read<ScreenSpaceReflections>;
    type QueryFilter = ();
    type Out = ScreenSpaceReflectionsUniform;

    fn extract_component(settings: QueryItem<'_, '_, Self::QueryData>) -> Option<Self::Out> {
        if !DEPTH_PREPASS_TEXTURE_SUPPORTED {
            once!(info!(
                "Disabling screen-space reflections on this platform because depth textures \
                aren't supported correctly"
            ));
            return None;
        }

        Some(settings.clone().into())
    }
}

impl SpecializedRenderPipeline for ScreenSpaceReflectionsPipeline {
    type Key = ScreenSpaceReflectionsPipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        let layout = self
            .mesh_view_layouts
            .get_view_layout(key.mesh_pipeline_view_key);
        let layout = vec![
            layout.main_layout,
            layout.binding_array_layout,
            match key.pass {
                ScreenSpaceReflectionsPass::BlurWide => &self.bind_group_layouts.blur_wide,
                ScreenSpaceReflectionsPass::Blur => &self.bind_group_layouts.blur,
                ScreenSpaceReflectionsPass::Composite if key.approximate => {
                    &self.bind_group_layouts.approximate
                }
                ScreenSpaceReflectionsPass::Composite if key.separate_trace => {
                    &self.bind_group_layouts.upsample
                }
                ScreenSpaceReflectionsPass::Trace | ScreenSpaceReflectionsPass::Composite => {
                    &self.bind_group_layouts.trace
                }
            }
            .clone(),
        ];

        let mut shader_defs = vec![
            "DEPTH_PREPASS".into(),
            "DEFERRED_PREPASS".into(),
            "SCREEN_SPACE_REFLECTIONS".into(),
            // The deferred lighting pass always handles clearcoats too.
            "STANDARD_MATERIAL_CLEARCOAT".into(),
        ];

        if key
            .mesh_pipeline_view_key
            .contains(MeshPipelineViewLayoutKey::ENVIRONMENT_MAP)
        {
            shader_defs.push("ENVIRONMENT_MAP".into());
        }

        if self.binding_arrays_are_usable {
            shader_defs.push("MULTIPLE_LIGHT_PROBES_IN_ARRAY".into());
        }

        if key
            .mesh_pipeline_view_key
            .contains(MeshPipelineViewLayoutKey::SCREEN_SPACE_AMBIENT_OCCLUSION)
        {
            shader_defs.push("SCREEN_SPACE_AMBIENT_OCCLUSION".into());
        }

        if key
            .mesh_pipeline_view_key
            .contains(MeshPipelineViewLayoutKey::ATMOSPHERE)
        {
            shader_defs.push("ATMOSPHERE".into());
        }

        if key.use_depth_pyramid {
            shader_defs.push("DEPTH_PYRAMID_RAYMARCH".into());
        }

        if key.separate_trace {
            shader_defs.push("SSR_SEPARATE_TRACE".into());
        }

        if key.approximate {
            shader_defs.push("SSR_APPROXIMATE".into());
        }

        if key.history_tonemapped {
            shader_defs.push("SSR_HISTORY_TONEMAPPED".into());
        }

        if key
            .mesh_pipeline_view_key
            .contains(MeshPipelineViewLayoutKey::MOTION_VECTOR_PREPASS)
        {
            shader_defs.push("MOTION_VECTOR_PREPASS".into());
        }

        if key.pass == ScreenSpaceReflectionsPass::BlurWide {
            shader_defs.push("SSR_BLUR_WIDE".into());
        }

        if cfg!(feature = "bluenoise_texture") {
            shader_defs.push("BLUE_NOISE_TEXTURE".into());
        }
        if cfg!(feature = "dfg_lut") {
            shader_defs.push("DFG_LUT".into());
        }
        if cfg!(feature = "area_light_luts") {
            shader_defs.push("AREA_LIGHT_LUTS".into());
        }

        #[cfg(not(target_family = "wasm"))]
        shader_defs.push("USE_DEPTH_SAMPLERS".into());

        let (label, shader, target_formats) = match key.pass {
            ScreenSpaceReflectionsPass::Trace => {
                let mut formats = vec![SSR_TRACE_TEXTURE_FORMAT];
                if key.approximate {
                    // The first levels of the reflection and distance pyramids.
                    formats.extend([SSR_REFLECTION_FORMAT; 2]);
                }
                ("SSR trace pipeline", &self.trace_shader, formats)
            }
            ScreenSpaceReflectionsPass::BlurWide => (
                "SSR wide blur pipeline",
                &self.blur_shader,
                vec![SSR_REFLECTION_FORMAT; 2],
            ),
            ScreenSpaceReflectionsPass::Blur => (
                "SSR blur pipeline",
                &self.blur_shader,
                vec![SSR_REFLECTION_FORMAT; 3],
            ),
            ScreenSpaceReflectionsPass::Composite => (
                "SSR pipeline",
                &self.fragment_shader,
                vec![key.target_format],
            ),
        };

        RenderPipelineDescriptor {
            label: Some(label.into()),
            layout,
            vertex: self.fullscreen_shader.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.clone(),
                shader_defs,
                targets: target_formats
                    .into_iter()
                    .map(|format| {
                        Some(ColorTargetState {
                            format,
                            blend: None,
                            write_mask: ColorWrites::ALL,
                        })
                    })
                    .collect(),
                ..default()
            }),
            ..default()
        }
    }
}

impl From<ScreenSpaceReflections> for ScreenSpaceReflectionsUniform {
    fn from(settings: ScreenSpaceReflections) -> Self {
        Self {
            min_perceptual_roughness: settings.min_perceptual_roughness.start,
            min_perceptual_roughness_fully_active: settings.min_perceptual_roughness.end,
            max_perceptual_roughness_starts_to_fade: settings.max_perceptual_roughness.start,
            max_perceptual_roughness: settings.max_perceptual_roughness.end,
            edge_fadeout_no_longer_active: settings.edge_fadeout.start,
            edge_fadeout_fully_active: settings.edge_fadeout.end,
            thickness: settings.thickness,
            linear_steps: settings.linear_steps,
            linear_march_exponent: settings.linear_march_exponent,
            bisection_steps: settings.bisection_steps,
            use_secant: settings.use_secant as u32,
            depth_pyramid_max_steps: if settings.use_depth_pyramid {
                DEPTH_PYRAMID_MAX_STEPS
            } else {
                0
            },
            resolution_scale: settings.resolution.scale(),
            approximate: (settings.mode == ScreenSpaceReflectionsMode::Approximate) as u32,
        }
    }
}
