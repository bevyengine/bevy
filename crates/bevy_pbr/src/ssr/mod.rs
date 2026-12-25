//! Screen space reflections implemented via raymarching.

use core::ops::Range;

use bevy_app::{App, Plugin};
use bevy_asset::embedded_asset;
use bevy_camera::TonemappingPass;
use bevy_core_pipeline::{
    core_3d::{
        main_opaque_pass_3d, main_transparent_pass_3d, prepare_prepass_textures,
        DEPTH_PREPASS_TEXTURE_SUPPORTED,
    },
    prepass::{DeferredPrepass, DepthPrepass},
    schedule::{Core3d, Core3dSystems},
};
use bevy_ecs::{
    component::Component, query::QueryItem, reflect::ReflectComponent,
    schedule::IntoScheduleConfigs as _, system::lifetimeless::Read,
};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_render::{
    extract_component::{ExtractComponent, ExtractComponentPlugin},
    render_resource::{ShaderType, SpecializedRenderPipelines},
    renderer::RenderDevice,
    sync_component::SyncComponent,
    GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems,
};
use bevy_shader::load_shader_library;
use bevy_utils::once;
use tracing::{info, warn};

use crate::{atmosphere::render_sky, main_transmissive_pass_3d, MeshPipelineSystems};

mod node;
mod pipeline;
mod prepare;

pub use node::screen_space_reflections;
pub use pipeline::{
    prepare_ssr_pipelines, ScreenSpaceReflectionsPipeline, ScreenSpaceReflectionsPipelineId,
    ScreenSpaceReflectionsPipelineKey,
};
pub use prepare::{
    prepare_ssr_settings, ScreenSpaceReflectionsBuffer, ViewScreenSpaceReflectionsUniformOffset,
};

use pipeline::{
    init_screen_space_reflections_pipeline, init_ssr_depth_pyramid_pipelines,
    init_ssr_reflection_pyramid_pipeline, init_ssr_tile_pipelines,
    ScreenSpaceReflectionsBlurPipelineIds, ScreenSpaceReflectionsPass,
    ScreenSpaceReflectionsTracePipelineId,
};
use prepare::{
    prepare_ssr_depth_pyramids, prepare_ssr_trace_textures, ViewScreenSpaceReflectionsBlurTextures,
    ViewScreenSpaceReflectionsDepthPyramid, ViewScreenSpaceReflectionsTraceTexture,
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
/// They also need colors that aren't tonemapped or clamped yet, so this inserts
/// [`TonemappingPass`]. Cameras that share a render target ignore that component,
/// and cameras without tonemapping don't need the pass, so add
/// [`Hdr`](bevy_camera::Hdr) to those instead.
///
/// Enable the `bluenoise_texture` feature to improve the quality of noise on rough
/// reflections in [`ScreenSpaceReflectionsMode::Stochastic`].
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
/// Screen-space reflections are unsupported on WebGL 2, which has no compute
/// shaders or storage textures.
#[derive(Clone, Component, Reflect)]
#[reflect(Component, Default, Clone)]
#[require(DepthPrepass, DeferredPrepass, TonemappingPass)]
#[doc(alias = "Ssr")]
pub struct ScreenSpaceReflections {
    /// The perceptual roughness range, from 0.0 to 1.0, over which SSR fades
    /// in.
    ///
    /// SSR is off below the first value and fully active above the second. The
    /// default, `0.0..0.0`, includes the smoothest surfaces.
    pub min_perceptual_roughness: Range<f32>,

    /// The perceptual roughness range, from 0.0 to 1.0, over which SSR fades
    /// out.
    ///
    /// SSR is fully active below the first value and off above the second.
    /// Surfaces above it aren't traced, so lowering this reduces GPU time.
    ///
    /// [`ScreenSpaceReflectionsMode::Stochastic`] is noisy above a roughness of
    /// 0.1. Without temporal antialiasing, keep this range below that.
    pub max_perceptual_roughness: Range<f32>,

    /// The assumed thickness of every surface in the depth buffer, in meters.
    ///
    /// The depth buffer only stores the front of each surface. A ray that
    /// passes behind a surface by less than this distance hits it; by more, it
    /// misses.
    ///
    /// If this is too small, rays slip behind large objects near their base,
    /// such as under a car. If it's too large, small objects leave smeared
    /// reflections.
    pub thickness: f32,

    /// The number of steps used to find an initial intersection, which is at
    /// least 2.
    ///
    /// Higher values miss fewer objects but take more GPU time. With
    /// [`Self::use_depth_pyramid`], this only applies to the rays that the
    /// depth pyramid can't resolve, so it has less effect.
    pub linear_steps: u32,

    /// Exponent to be applied in the linear part of the march.
    ///
    /// A value of 1.0 will result in equidistant steps, and higher values will
    /// compress the earlier steps, and expand the later ones. This might be
    /// desirable in order to get more detail close to objects.
    ///
    /// For optimal performance, this should be a small unsigned integer, such
    /// as 1 or 2. Like [`Self::linear_steps`], this has less effect with
    /// [`Self::use_depth_pyramid`].
    pub linear_march_exponent: f32,

    /// The distance from the edges of the viewport over which SSR fades out, as
    /// a fraction of the viewport's size, from 0.0 to 0.5.
    ///
    /// SSR is off closer to an edge than the first value, and fully active
    /// further than the second. The default, `0.0..0.0`, disables the fade.
    pub edge_fadeout: Range<f32>,

    /// Number of steps in a bisection (binary search) to perform once the
    /// linear search has found an intersection.
    ///
    /// Each step halves the interval that contains the hit, and samples the
    /// depth buffer again. With both [`Self::use_depth_pyramid`] and
    /// [`Self::use_secant`], the short segments that the depth pyramid leaves take
    /// at most 2 steps, since the secant method is accurate there.
    pub bisection_steps: u32,

    /// Whether to refine the hit with one step of the secant method after the
    /// bisection, by intersecting the ray with the slope of the surface.
    ///
    /// This samples the depth buffer once more.
    pub use_secant: bool,

    /// Whether to skip empty space along each ray with a hierarchical depth
    /// buffer (Hi-Z).
    ///
    /// Each frame, this builds a mip chain of the nearest depth in each block
    /// of pixels. Rays skip the blocks they pass in front of, and the linear
    /// march only tests the short segments where they may pass behind
    /// something.
    ///
    /// This improves quality rather than performance: the linear march alone
    /// can step over thin or distant objects, while this finds them at a
    /// similar GPU cost.
    pub use_depth_pyramid: bool,

    /// The resolution at which reflection rays are traced.
    ///
    /// Lower resolutions trace fewer rays, which reduces GPU time but loses
    /// detail. The result is upsampled with a depth-aware filter.
    pub resolution: ScreenSpaceReflectionsResolution,

    /// How to approximate the reflections of rough surfaces. This affects both
    /// quality and GPU time.
    pub mode: ScreenSpaceReflectionsMode,
}

/// How [`ScreenSpaceReflections`] finds reflections on rough surfaces.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug, Reflect)]
#[reflect(Default, Clone, PartialEq, Hash, Debug)]
pub enum ScreenSpaceReflectionsMode {
    /// Trace one mirror ray per texel, and blur the result by the surface's
    /// roughness and the distance to the hit.
    ///
    /// This is free of noise and works without temporal antialiasing, but it
    /// can take more GPU time than [`Self::Stochastic`]. It misses objects that
    /// only the edges of the GGX lobe would reach, and can blur neighboring
    /// objects together.
    ///
    /// With temporal antialiasing, it samples the previous frame, so
    /// reflections can contain other reflections. After a camera cut, set
    /// `TemporalAntiAliasing::reset`, or they briefly show the previous view.
    #[default]
    Approximate,
    /// Trace rays in random directions, importance sampled from the GGX lobe.
    ///
    /// This captures the whole lobe, but is noisy and relies on temporal
    /// antialiasing. At [`ScreenSpaceReflectionsResolution::Full`], clear coats
    /// keep the environment map's reflection.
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
    ///
    /// The edges of reflections are blockier than with [`Self::Half`], and
    /// objects thinner than a block can disappear from them.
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

/// The maximum number of steps each ray takes through the depth pyramid. A ray
/// that runs out is finished by the linear march, so this only limits how much
/// of the ray the pyramid skips.
const DEPTH_PYRAMID_SKIP_STEPS: u32 = 48;

impl Plugin for ScreenSpaceReflectionsPlugin {
    fn build(&self, app: &mut App) {
        load_shader_library!(app, "common.wesl");
        load_shader_library!(app, "lobe.wesl");
        load_shader_library!(app, "ray.wesl");
        load_shader_library!(app, "raymarch.wesl");
        load_shader_library!(app, "upsample.wesl");
        embedded_asset!(app, "trace.wesl");
        embedded_asset!(app, "blur.wesl");
        embedded_asset!(app, "depth_pyramid.wesl");
        embedded_asset!(app, "reflection_pyramid.wesl");
        embedded_asset!(app, "tiles.wesl");

        app.add_plugins(ExtractComponentPlugin::<ScreenSpaceReflections>::default());

        // The view bind group reads the settings even if the passes can't run.
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .init_gpu_resource::<ScreenSpaceReflectionsBuffer>()
                .add_systems(
                    Render,
                    prepare_ssr_settings.in_set(RenderSystems::PrepareResources),
                );
        }
    }

    fn finish(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        let device = render_app.world().resource::<RenderDevice>();
        if device.limits().max_storage_textures_per_shader_stage < 2 {
            warn!(
                "Screen space reflections are disabled. GPU lacks support: \
                Limits::max_storage_textures_per_shader_stage is less than 2."
            );
            return;
        }

        render_app
            .init_gpu_resource::<SpecializedRenderPipelines<ScreenSpaceReflectionsPipeline>>()
            .add_systems(
                RenderStartup,
                (
                    init_screen_space_reflections_pipeline.after(MeshPipelineSystems),
                    init_ssr_depth_pyramid_pipelines,
                    init_ssr_reflection_pyramid_pipeline,
                    init_ssr_tile_pipelines,
                ),
            )
            .add_systems(
                Render,
                (
                    prepare_ssr_pipelines
                        .in_set(RenderSystems::Prepare)
                        // Whether the view has a history decides the pipelines.
                        .after(RenderSystems::PrepareResourcesFlush),
                    (prepare_ssr_depth_pyramids, prepare_ssr_trace_textures)
                        .in_set(RenderSystems::PrepareResources)
                        .after(prepare_prepass_textures),
                ),
            )
            .add_systems(
                Core3d,
                screen_space_reflections
                    // Run after the forward pass, so that reflections include
                    // what it draws.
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
    // The raymarching values are from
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

impl SyncComponent<RenderApp> for ScreenSpaceReflections {
    type Target = (
        ScreenSpaceReflectionsUniform,
        ViewScreenSpaceReflectionsUniformOffset,
        ScreenSpaceReflectionsPipelineKey,
        ScreenSpaceReflectionsPipelineId,
        ViewScreenSpaceReflectionsDepthPyramid,
        ScreenSpaceReflectionsTracePipelineId,
        ViewScreenSpaceReflectionsTraceTexture,
        ViewScreenSpaceReflectionsBlurTextures,
        ScreenSpaceReflectionsBlurPipelineIds,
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
                DEPTH_PYRAMID_SKIP_STEPS
            } else {
                0
            },
            resolution_scale: settings.resolution.scale(),
            approximate: (settings.mode == ScreenSpaceReflectionsMode::Approximate) as u32,
        }
    }
}
