//! Prepares the settings, textures and bind groups of screen-space reflections
//! for each view.

use bevy_core_pipeline::prepass::ViewPrepassTextures;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::{Has, With},
    resource::Resource,
    system::{Commands, Query, Res, ResMut},
};
use bevy_render::{
    render_resource::{
        BindGroup, BindGroupEntries, DynamicUniformBuffer, Extent3d, PipelineCache,
        TextureDescriptor, TextureDimension, TextureFormat, TextureUsages, TextureView,
        TextureViewDescriptor,
    },
    renderer::{RenderDevice, RenderQueue},
    texture::{CachedTexture, TextureCache},
    view::ExtractedView,
};
use bevy_utils::prelude::default;

use super::{
    pipeline::{
        SsrDepthPyramidPipelines, SsrReflectionPyramidPipeline, SsrTilePipelines,
        SSR_REFLECTION_PYRAMID_FORMAT, SSR_TRACE_TEXTURE_FORMAT,
    },
    ScreenSpaceReflectionsPipeline, ScreenSpaceReflectionsUniform,
};

/// A GPU buffer that stores the screen space reflection settings for each view.
#[derive(Resource, Default, Deref, DerefMut)]
pub struct ScreenSpaceReflectionsBuffer(pub DynamicUniformBuffer<ScreenSpaceReflectionsUniform>);

/// A component that stores the offset within the
/// [`ScreenSpaceReflectionsBuffer`] for each view.
#[derive(Component, Default, Deref, DerefMut)]
pub struct ViewScreenSpaceReflectionsUniformOffset(u32);

/// The output of the trace pass, for views that trace at reduced resolution or
/// in [`ScreenSpaceReflectionsMode::Approximate`].
///
/// [`ScreenSpaceReflectionsMode::Approximate`]: super::ScreenSpaceReflectionsMode::Approximate
#[derive(Component, Deref, DerefMut)]
pub struct ViewScreenSpaceReflectionsTraceTexture(pub CachedTexture);

/// The hierarchical depth buffer that screen space reflections are traced
/// through, for a view with [`ScreenSpaceReflections::use_depth_pyramid`]
/// enabled.
///
/// Each texel holds the nearest depth (the largest value, as Bevy uses reversed
/// Z) of the full-resolution pixels it covers. Mip 0 is at half resolution,
/// since rays read the depth prepass itself at full resolution.
///
/// This isn't `ViewDepthPyramid`. That one is for occlusion culling: it
/// holds the furthest depths, is only built for views with occlusion culling,
/// and rounds its size down to a power of two.
///
/// [`ScreenSpaceReflections::use_depth_pyramid`]: super::ScreenSpaceReflections::use_depth_pyramid
#[derive(Component)]
pub struct ViewScreenSpaceReflectionsDepthPyramid {
    pub(super) pyramid: SsrPyramid,
    /// One bind group per mip level, which produces that level from the
    /// previous one (or, for the first, from the depth prepass).
    pub(super) bind_groups: Vec<BindGroup>,
}

/// The textures that [`ScreenSpaceReflectionsMode::Approximate`] blurs
/// reflections with, for a view.
///
/// The trace pass writes mip level 0 of the reflection and distance pyramids,
/// at the trace resolution. Each further mip level is a downsampled blur of the
/// previous one.
///
/// [`ScreenSpaceReflectionsMode::Approximate`]: super::ScreenSpaceReflectionsMode::Approximate
#[derive(Component)]
pub struct ViewScreenSpaceReflectionsBlurTextures {
    /// The hit color, premultiplied by the hit fraction, with that fraction in
    /// alpha.
    pub(super) reflection: SsrPyramid,
    /// The distance to the contact point of the hit object (R), the fraction of
    /// rays traced (G), the log2 of the blur width (B) and the surface depth
    /// (A). See `reflection_pyramid.wesl` for how each is premultiplied.
    pub(super) distance: SsrPyramid,
    /// One bind group per mip level after the first, which downsamples the
    /// previous one.
    pub(super) bind_groups: Vec<BindGroup>,
    /// How far the blur reaches into each tile of the trace texture, squared;
    /// see `tiles.wesl`.
    pub(super) tile_reach: TextureView,
    /// The bind groups that compute the maximum reach per tile, then dilate it
    /// along rows and then columns.
    pub(super) tile_bind_groups: [BindGroup; 3],
    /// The size of the tile textures.
    pub(super) tile_count: Extent3d,
    /// The output of the blur pass, at the trace resolution; see
    /// `SsrBlurOutput` in `blur.wesl`.
    pub(super) blur: [TextureView; 4],
    /// The output of the wide blur pass, at half the trace resolution; see
    /// `SsrBlurWideOutput` in `blur.wesl`.
    pub(super) blur_wide: [TextureView; 2],
    /// The same for the far blur pass, at a quarter of the trace resolution.
    pub(super) blur_far: [TextureView; 2],
}

/// A texture with a view of each mip level.
pub(super) struct SsrPyramid {
    /// A view of every mip level.
    pub(super) all_mips: TextureView,
    /// A view of each mip level.
    pub(super) mip_views: Vec<TextureView>,
    /// The size of each mip level.
    pub(super) mip_sizes: Vec<Extent3d>,
}

impl SsrPyramid {
    /// Creates a pyramid with as many mip levels as its size allows, up to
    /// `max_mip_count`.
    fn new(
        render_device: &RenderDevice,
        texture_cache: &mut TextureCache,
        max_mip_count: u32,
        descriptor: TextureDescriptor<'static>,
    ) -> Self {
        let TextureDescriptor {
            label,
            size,
            dimension,
            ..
        } = descriptor;
        let mip_level_count = size.max_mips(dimension).min(max_mip_count);
        let texture = texture_cache.get(
            render_device,
            TextureDescriptor {
                mip_level_count,
                ..descriptor
            },
        );
        let mip_views = (0..mip_level_count)
            .map(|mip| {
                texture.texture.create_view(&TextureViewDescriptor {
                    label,
                    base_mip_level: mip,
                    mip_level_count: Some(1),
                    ..default()
                })
            })
            .collect();
        Self {
            all_mips: texture.default_view,
            mip_views,
            mip_sizes: (0..mip_level_count)
                .map(|mip| size.mip_level_size(mip, dimension))
                .collect(),
        }
    }
}

/// The size of a tile, in texels of the trace texture. Must match
/// `SSR_TILE_SIZE` in `common.wesl`.
const SSR_TILE_SIZE: u32 = 16;

/// The maximum number of mip levels in the reflection and distance pyramids.
/// Must match `SSR_MAX_PYRAMID_LEVELS` in `common.wesl`.
const SSR_REFLECTION_PYRAMID_MIPS: u32 = 8;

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

/// Creates the depth pyramid texture and its bind groups for each view that
/// uses [`ScreenSpaceReflections::use_depth_pyramid`].
///
/// [`ScreenSpaceReflections::use_depth_pyramid`]: super::ScreenSpaceReflections::use_depth_pyramid
pub(super) fn prepare_ssr_depth_pyramids(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    pipelines: Res<SsrDepthPyramidPipelines>,
    mut texture_cache: ResMut<TextureCache>,
    views: Query<(
        Entity,
        &ScreenSpaceReflectionsUniform,
        Option<&ViewPrepassTextures>,
        Has<ViewScreenSpaceReflectionsDepthPyramid>,
    )>,
) {
    for (entity, ssr_uniform, prepass_textures, has_depth_pyramid) in &views {
        let depth = prepass_textures
            .filter(|_| ssr_uniform.depth_pyramid_max_steps > 0)
            .and_then(|prepass_textures| {
                Some((
                    prepass_textures.depth.as_ref()?,
                    prepass_textures.depth_only_view()?,
                ))
            });
        let Some((depth, depth_view)) = depth else {
            if has_depth_pyramid {
                commands
                    .entity(entity)
                    .remove::<ViewScreenSpaceReflectionsDepthPyramid>();
            }
            continue;
        };

        // The pyramid covers the whole depth texture, which can be larger than
        // the view's viewport. It starts at half that size, because rays read
        // the depth texture itself at full resolution.
        let size = Extent3d {
            depth_or_array_layers: 1,
            ..depth
                .texture
                .texture
                .size()
                .mip_level_size(1, TextureDimension::D2)
        };
        let pyramid = SsrPyramid::new(
            &render_device,
            &mut texture_cache,
            u32::MAX,
            texture_descriptor(
                "ssr_depth_pyramid",
                size,
                TextureFormat::R32Float,
                TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
            ),
        );

        let mip_views = &pyramid.mip_views;
        let first_bind_group = render_device.create_bind_group(
            "ssr_depth_pyramid_first_bind_group",
            &pipeline_cache.get_bind_group_layout(&pipelines.first_layout),
            &BindGroupEntries::sequential((depth_view, &mip_views[0])),
        );
        let downsample_layout = pipeline_cache.get_bind_group_layout(&pipelines.downsample_layout);
        let downsample_bind_groups = mip_views.windows(2).map(|mips| {
            render_device.create_bind_group(
                "ssr_depth_pyramid_downsample_bind_group",
                &downsample_layout,
                &BindGroupEntries::sequential((&mips[0], &mips[1])),
            )
        });
        let bind_groups = core::iter::once(first_bind_group)
            .chain(downsample_bind_groups)
            .collect();

        commands
            .entity(entity)
            .insert(ViewScreenSpaceReflectionsDepthPyramid {
                pyramid,
                bind_groups,
            });
    }
}

/// Creates the trace texture, and in approximate mode the blur textures, for
/// each view that has a separate trace pass.
pub(super) fn prepare_ssr_trace_textures(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    ssr_pipeline: Res<ScreenSpaceReflectionsPipeline>,
    pyramid_pipeline: Res<SsrReflectionPyramidPipeline>,
    tile_pipelines: Res<SsrTilePipelines>,
    mut texture_cache: ResMut<TextureCache>,
    views: Query<(
        Entity,
        &ScreenSpaceReflectionsUniform,
        Option<&ViewPrepassTextures>,
        Has<ViewScreenSpaceReflectionsTraceTexture>,
    )>,
) {
    for (entity, ssr_uniform, prepass_textures, has_trace_texture) in &views {
        let scale = ssr_uniform.resolution_scale;
        let approximate = ssr_uniform.approximate != 0;
        let depth = prepass_textures
            .filter(|_| scale > 1 || approximate)
            .and_then(|prepass_textures| prepass_textures.depth.as_ref());
        let Some(depth) = depth else {
            if has_trace_texture {
                commands.entity(entity).remove::<(
                    ViewScreenSpaceReflectionsTraceTexture,
                    ViewScreenSpaceReflectionsBlurTextures,
                )>();
            }
            continue;
        };

        // Like the depth texture, this covers the whole render target, which
        // can be larger than the view's viewport.
        let size = div_ceil(depth.texture.texture.size(), scale);
        let texture = texture_cache.get(
            &render_device,
            texture_descriptor(
                "ssr_trace_texture",
                size,
                SSR_TRACE_TEXTURE_FORMAT,
                TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            ),
        );
        commands
            .entity(entity)
            .insert(ViewScreenSpaceReflectionsTraceTexture(texture));

        if approximate {
            commands.entity(entity).insert(create_blur_textures(
                &render_device,
                &pipeline_cache,
                &ssr_pipeline,
                &pyramid_pipeline,
                &tile_pipelines,
                &mut texture_cache,
                size,
            ));
        } else {
            commands
                .entity(entity)
                .remove::<ViewScreenSpaceReflectionsBlurTextures>();
        }
    }
}

/// Creates the textures that approximate mode blurs a trace texture of the given
/// size with.
fn create_blur_textures(
    render_device: &RenderDevice,
    pipeline_cache: &PipelineCache,
    ssr_pipeline: &ScreenSpaceReflectionsPipeline,
    pyramid_pipeline: &SsrReflectionPyramidPipeline,
    tile_pipelines: &SsrTilePipelines,
    texture_cache: &mut TextureCache,
    trace_size: Extent3d,
) -> ViewScreenSpaceReflectionsBlurTextures {
    let [reflection, distance] = ["ssr_reflection_pyramid", "ssr_distance_pyramid"].map(|label| {
        SsrPyramid::new(
            render_device,
            texture_cache,
            SSR_REFLECTION_PYRAMID_MIPS,
            texture_descriptor(
                label,
                trace_size,
                SSR_REFLECTION_PYRAMID_FORMAT,
                TextureUsages::RENDER_ATTACHMENT
                    | TextureUsages::STORAGE_BINDING
                    | TextureUsages::TEXTURE_BINDING,
            ),
        )
    });
    let pyramid_layout = pipeline_cache.get_bind_group_layout(&pyramid_pipeline.layout);
    let bind_groups = reflection
        .mip_views
        .windows(2)
        .zip(distance.mip_views.windows(2))
        .map(|(reflection_mips, distance_mips)| {
            render_device.create_bind_group(
                "ssr_reflection_pyramid_bind_group",
                &pyramid_layout,
                &BindGroupEntries::sequential((
                    &reflection_mips[0],
                    &reflection_mips[1],
                    &distance_mips[0],
                    &distance_mips[1],
                    &ssr_pipeline.color_sampler,
                )),
            )
        })
        .collect();

    let mut create_view = |label, size, format, usage| {
        let descriptor = texture_descriptor(label, size, format, usage);
        texture_cache.get(render_device, descriptor).default_view
    };

    let tile_count = div_ceil(trace_size, SSR_TILE_SIZE);
    let [tile_max, tile_rows, tile_reach] = ["ssr_tile_max", "ssr_tile_rows", "ssr_tile_reach"]
        .map(|label| {
            create_view(
                label,
                tile_count,
                TextureFormat::R32Float,
                TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
            )
        });
    let tile_layout = pipeline_cache.get_bind_group_layout(&tile_pipelines.layout);
    let tile_bind_groups = [
        (&distance.mip_views[0], &tile_max),
        (&tile_max, &tile_rows),
        (&tile_rows, &tile_reach),
    ]
    .map(|(source, destination)| {
        render_device.create_bind_group(
            "ssr_tile_bind_group",
            &tile_layout,
            &BindGroupEntries::sequential((source, destination)),
        )
    });

    let mut create_blur_view = |label, size| {
        create_view(
            label,
            size,
            SSR_REFLECTION_PYRAMID_FORMAT,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        )
    };
    let blur = [
        "ssr_blur_near",
        "ssr_blur_all",
        "ssr_blur_width",
        "ssr_blur_environment",
    ]
    .map(|label| create_blur_view(label, trace_size));
    let wide_size = div_ceil(trace_size, 2);
    let blur_wide =
        ["ssr_blur_wide", "ssr_blur_wide_width"].map(|label| create_blur_view(label, wide_size));
    let far_size = div_ceil(trace_size, 4);
    let blur_far =
        ["ssr_blur_far", "ssr_blur_far_width"].map(|label| create_blur_view(label, far_size));

    ViewScreenSpaceReflectionsBlurTextures {
        reflection,
        distance,
        bind_groups,
        tile_reach,
        tile_bind_groups,
        tile_count,
        blur,
        blur_wide,
        blur_far,
    }
}

/// The descriptor of a 2D texture with one mip level.
fn texture_descriptor(
    label: &'static str,
    size: Extent3d,
    format: TextureFormat,
    usage: TextureUsages,
) -> TextureDescriptor<'static> {
    TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    }
}

/// Divides the size of a 2D texture, rounding up.
fn div_ceil(size: Extent3d, divisor: u32) -> Extent3d {
    Extent3d {
        width: size.width.div_ceil(divisor),
        height: size.height.div_ceil(divisor),
        depth_or_array_layers: 1,
    }
}
