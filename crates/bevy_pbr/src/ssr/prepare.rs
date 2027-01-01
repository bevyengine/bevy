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
        BindGroup, BindGroupEntries, DynamicBindGroupEntries, DynamicUniformBuffer, Extent3d,
        PipelineCache, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
        TextureView, TextureViewDescriptor,
    },
    renderer::{RenderDevice, RenderQueue},
    texture::{CachedTexture, TextureCache},
    view::ExtractedView,
};
use bevy_utils::prelude::default;

use super::{
    pipeline::{
        SsrDepthPyramidPipelines, SsrReflectionPyramidPipelines, SsrTilePipelines,
        SSR_BLUR_TEXTURE_FORMAT, SSR_TILE_TEXTURE_FORMAT, SSR_TRACE_TEXTURE_FORMAT,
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

#[derive(Component, Deref, DerefMut)]
pub struct ViewScreenSpaceReflectionsTraceTexture(pub CachedTexture);

/// `ViewDepthPyramid` can't be used here, because it holds the furthest depths, and rounds
/// its size down to a power of two.
#[derive(Component)]
pub struct ViewScreenSpaceReflectionsDepthPyramid {
    pub(super) pyramid: SsrPyramid,
    pub(super) bind_groups: [BindGroup; 2],
}

#[derive(Component)]
pub struct ViewScreenSpaceReflectionsBlurTextures {
    /// See `reflection_pyramid.wesl` for the channels.
    pub(super) reflection: SsrPyramid,
    pub(super) distance: SsrPyramid,
    pub(super) bind_groups: Vec<BindGroup>,
    pub(super) tile_reach: TextureView,
    pub(super) tile_bind_groups: [BindGroup; 2],
    pub(super) tile_count: Extent3d,
    /// See `SsrBlurOutput` in `blur.wesl`.
    pub(super) blur: [TextureView; 4],
    /// See `SsrBlurWideOutput` in `blur.wesl`.
    pub(super) blur_wide: [TextureView; 2],
    pub(super) blur_far: [TextureView; 2],
}

pub(super) struct SsrPyramid {
    pub(super) all_mips: TextureView,
    pub(super) mip_views: Vec<TextureView>,
    pub(super) mip_sizes: Vec<Extent3d>,
}

impl SsrPyramid {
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
        // Must match `ssr_pyramid_levels` in `common.wesl`.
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

/// In texels of the trace texture. Must match `SSR_TILE_SIZE` in `common.wesl`.
const SSR_TILE_SIZE: u32 = 16;

/// 2 dispatches of 4 levels each.
const SSR_DEPTH_PYRAMID_MIPS: u32 = 8;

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

        // Every level must be exactly half the size of the previous one, because
        // `hiz_find_candidate` finds cells by shifting pixel coordinates.
        let last_mip_size = div_ceil(depth.texture.texture.size(), 1 << SSR_DEPTH_PYRAMID_MIPS);
        let first_mip_size = |length| length << (SSR_DEPTH_PYRAMID_MIPS - 1);
        let size = Extent3d {
            width: first_mip_size(last_mip_size.width),
            height: first_mip_size(last_mip_size.height),
            depth_or_array_layers: 1,
        };
        let pyramid = SsrPyramid::new(
            &render_device,
            &mut texture_cache,
            SSR_DEPTH_PYRAMID_MIPS,
            texture_descriptor(
                "ssr_depth_pyramid",
                size,
                TextureFormat::R32Float,
                TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
            ),
        );

        let mips = &pyramid.mip_views;
        let bind_groups = [
            render_device.create_bind_group(
                "ssr_depth_pyramid_first_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipelines.first_layout),
                &BindGroupEntries::sequential((depth_view, &mips[0], &mips[1], &mips[2], &mips[3])),
            ),
            render_device.create_bind_group(
                "ssr_depth_pyramid_downsample_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipelines.downsample_layout),
                &BindGroupEntries::sequential((&mips[3], &mips[4], &mips[5], &mips[6], &mips[7])),
            ),
        ];

        commands
            .entity(entity)
            .insert(ViewScreenSpaceReflectionsDepthPyramid {
                pyramid,
                bind_groups,
            });
    }
}

pub(super) fn prepare_ssr_trace_textures(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    ssr_pipeline: Res<ScreenSpaceReflectionsPipeline>,
    pyramid_pipelines: Res<SsrReflectionPyramidPipelines>,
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
        let scale = ssr_uniform.trace_block_size;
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
                &pyramid_pipelines,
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

fn create_blur_textures(
    render_device: &RenderDevice,
    pipeline_cache: &PipelineCache,
    ssr_pipeline: &ScreenSpaceReflectionsPipeline,
    pyramid_pipelines: &SsrReflectionPyramidPipelines,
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
                SSR_BLUR_TEXTURE_FORMAT,
                TextureUsages::RENDER_ATTACHMENT
                    | TextureUsages::STORAGE_BINDING
                    | TextureUsages::TEXTURE_BINDING,
            ),
        )
    });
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
                SSR_TILE_TEXTURE_FORMAT,
                TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
            )
        });

    let first_layout = pipeline_cache.get_bind_group_layout(&pyramid_pipelines.first_layout);
    let downsample_layout = pipeline_cache.get_bind_group_layout(&pyramid_pipelines.layout);
    let bind_groups = reflection
        .mip_views
        .windows(2)
        .zip(distance.mip_views.windows(2))
        .enumerate()
        .map(|(index, (reflection_mips, distance_mips))| {
            let entries = DynamicBindGroupEntries::sequential((
                &reflection_mips[0],
                &reflection_mips[1],
                &distance_mips[0],
                &distance_mips[1],
                &ssr_pipeline.color_sampler,
            ));
            if index == 0 {
                render_device.create_bind_group(
                    "ssr_reflection_pyramid_first_bind_group",
                    &first_layout,
                    &entries.extend_sequential((&tile_max,)),
                )
            } else {
                render_device.create_bind_group(
                    "ssr_reflection_pyramid_bind_group",
                    &downsample_layout,
                    &entries,
                )
            }
        })
        .collect();

    let tile_layout = pipeline_cache.get_bind_group_layout(&tile_pipelines.layout);
    let tile_bind_groups =
        [(&tile_max, &tile_rows), (&tile_rows, &tile_reach)].map(|(source, destination)| {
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
            SSR_BLUR_TEXTURE_FORMAT,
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
    // These divisors must match `SSR_BLUR_SCALE` in `blur.wesl`.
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

fn div_ceil(size: Extent3d, divisor: u32) -> Extent3d {
    Extent3d {
        width: size.width.div_ceil(divisor),
        height: size.height.div_ceil(divisor),
        depth_or_array_layers: 1,
    }
}
