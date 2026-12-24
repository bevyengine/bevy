//! The textures and compute passes of [`ScreenSpaceReflectionsMode::Approximate`].
//! See `lobe.wesl` for how it works.
//!
//! [`ScreenSpaceReflectionsMode::Approximate`]: super::ScreenSpaceReflectionsMode::Approximate

use bevy_asset::{load_embedded_asset, AssetServer};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    resource::Resource,
    system::{Commands, Query, Res, ResMut},
};
use bevy_render::{
    diagnostic::RecordDiagnostics,
    render_resource::{
        binding_types, BindGroup, BindGroupEntries, BindGroupLayoutDescriptor,
        BindGroupLayoutEntries, CachedComputePipelineId, ComputePassDescriptor, ComputePipeline,
        ComputePipelineDescriptor, Extent3d, PipelineCache, SamplerBindingType, ShaderStages,
        StorageTextureAccess, TextureDescriptor, TextureDimension, TextureFormat,
        TextureSampleType, TextureUsages, TextureView, TextureViewDescriptor,
    },
    renderer::{RenderContext, RenderDevice},
    texture::TextureCache,
};
use bevy_utils::prelude::default;

use super::{
    ScreenSpaceReflectionsPipeline, ScreenSpaceReflectionsUniform,
    ViewScreenSpaceReflectionsTraceTexture,
};

/// The format of the pyramids and of the blurred reflections.
pub(super) const SSR_REFLECTION_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

/// The most mip levels that the pyramids have; `MAX_PYRAMID_LEVELS` in `lobe.wesl`.
/// Blurring wider than the last level allows makes little difference.
const REFLECTION_PYRAMID_MIPS: u32 = 8;

/// The side of a tile of
/// [`ViewScreenSpaceReflectionsApproximateTextures::tile_reach`], in texels of the
/// trace texture; `TILE_SIZE` in `tiles.wesl` and `lobe.wesl`.
const TILE_SIZE: u32 = 16;

/// The compute pipelines of approximate mode.
#[derive(Resource)]
pub struct SsrApproximatePipelines {
    pyramid_layout: BindGroupLayoutDescriptor,
    pyramid: CachedComputePipelineId,
    tile_layout: BindGroupLayoutDescriptor,
    /// One for each of
    /// [`ViewScreenSpaceReflectionsApproximateTextures::tile_bind_groups`].
    tiles: [CachedComputePipelineId; 3],
}

/// [`SsrApproximatePipelines`], once compiled.
pub(super) struct SsrApproximateComputePipelines<'a> {
    pyramid: &'a ComputePipeline,
    tiles: [&'a ComputePipeline; 3],
}

impl SsrApproximatePipelines {
    /// The pipelines, once compiled.
    pub(super) fn get<'a>(
        &self,
        pipeline_cache: &'a PipelineCache,
    ) -> Option<SsrApproximateComputePipelines<'a>> {
        let [max, dilate_x, dilate_y] = self.tiles;
        Some(SsrApproximateComputePipelines {
            pyramid: pipeline_cache.get_compute_pipeline(self.pyramid)?,
            tiles: [
                pipeline_cache.get_compute_pipeline(max)?,
                pipeline_cache.get_compute_pipeline(dilate_x)?,
                pipeline_cache.get_compute_pipeline(dilate_y)?,
            ],
        })
    }
}

/// The textures that rough reflections are blurred with, for a view whose
/// [`mode`](super::ScreenSpaceReflections::mode) is
/// [`ScreenSpaceReflectionsMode::Approximate`](super::ScreenSpaceReflectionsMode::Approximate).
#[derive(Component)]
pub struct ViewScreenSpaceReflectionsApproximateTextures {
    /// The color each ray found.
    pub(super) reflection: SsrPyramid,
    /// Where on screen each ray went; see `reflection_pyramid.wesl`.
    pub(super) distance: SsrPyramid,
    /// One bind group per mip level after the first, which produces that level of
    /// both pyramids from the previous one, and the level's size.
    levels: Vec<(BindGroup, Extent3d)>,
    /// How far the blur of the hits reaches into each tile of the trace texture;
    /// see `tiles.wesl`.
    pub(super) tile_reach: TextureView,
    /// The bind groups that find the widest reach in each tile, then spread it to
    /// the tiles around, along rows and then columns.
    tile_bind_groups: [BindGroup; 3],
    /// How many tiles there are.
    tile_count: Extent3d,
    /// The widest part of the blur, at half the trace texture's resolution; see
    /// `BlurWideOutput` in `blur.wesl`.
    pub(super) blur_wide: [TextureView; 2],
    /// The blurred reflections, at the trace texture's resolution; see
    /// `BlurOutput` in `blur.wesl`.
    pub(super) blur: [TextureView; 3],
}

/// A texture whose mip levels each blur the one before at half the size.
pub(super) struct SsrPyramid {
    /// A view of every mip level.
    pub(super) all_mips: TextureView,
    /// A view of each mip level.
    pub(super) mips: Vec<TextureView>,
}

impl ViewScreenSpaceReflectionsApproximateTextures {
    /// Builds the pyramids from their first levels, which the trace pass drew, and
    /// the tiles.
    pub(super) fn build(&self, ctx: &mut RenderContext, pipelines: SsrApproximateComputePipelines) {
        let diagnostics = ctx.diagnostic_recorder();
        let diagnostics = diagnostics.as_deref();

        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor {
                label: Some("ssr_reflection_pyramid"),
                timestamp_writes: None,
            });
        let pass_span = diagnostics.pass_span(&mut pass, "ssr_reflection_pyramid");
        pass.set_pipeline(pipelines.pyramid);
        for (bind_group, size) in &self.levels {
            pass.set_bind_group(0, bind_group, &[]);
            pass.dispatch_workgroups(size.width.div_ceil(8), size.height.div_ceil(8), 1);
        }
        let size = self.tile_count;
        for (pipeline, bind_group) in pipelines.tiles.into_iter().zip(&self.tile_bind_groups) {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.dispatch_workgroups(size.width.div_ceil(8), size.height.div_ceil(8), 1);
        }
        pass_span.end(&mut pass);
    }
}

pub(super) fn init_ssr_approximate_pipelines(
    mut commands: Commands,
    ssr_pipeline: Res<ScreenSpaceReflectionsPipeline>,
    pipeline_cache: Res<PipelineCache>,
    asset_server: Res<AssetServer>,
) {
    if !ssr_pipeline.compute_supported {
        return;
    }

    let source = binding_types::texture_2d(TextureSampleType::Float { filterable: true });
    let destination =
        binding_types::texture_storage_2d(SSR_REFLECTION_FORMAT, StorageTextureAccess::WriteOnly);
    let pyramid_layout = BindGroupLayoutDescriptor::new(
        "SSR reflection pyramid bind group layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                source,
                destination,
                source,
                destination,
                binding_types::sampler(SamplerBindingType::Filtering),
            ),
        ),
    );
    let pyramid = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("SSR reflection pyramid pipeline".into()),
        layout: vec![pyramid_layout.clone()],
        shader: load_embedded_asset!(asset_server.as_ref(), "reflection_pyramid.wesl"),
        ..default()
    });

    let tile_layout = BindGroupLayoutDescriptor::new(
        "SSR tile bind group layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                binding_types::texture_2d(TextureSampleType::Float { filterable: false }),
                binding_types::texture_storage_2d(
                    TextureFormat::R32Float,
                    StorageTextureAccess::WriteOnly,
                ),
            ),
        ),
    );
    let tile_shader = load_embedded_asset!(asset_server.as_ref(), "tiles.wesl");
    let tiles = ["tile_max", "tile_dilate_x", "tile_dilate_y"].map(|entry_point| {
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(format!("SSR {entry_point} pipeline").into()),
            layout: vec![tile_layout.clone()],
            shader: tile_shader.clone(),
            entry_point: Some(entry_point.into()),
            ..default()
        })
    });

    commands.insert_resource(SsrApproximatePipelines {
        pyramid_layout,
        pyramid,
        tile_layout,
        tiles,
    });
}

/// Creates the textures of each view that approximates reflections.
pub(super) fn prepare_ssr_approximate_textures(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    ssr_pipeline: Res<ScreenSpaceReflectionsPipeline>,
    pipelines: Option<Res<SsrApproximatePipelines>>,
    mut texture_cache: ResMut<TextureCache>,
    views: Query<(
        Entity,
        &ScreenSpaceReflectionsUniform,
        Option<&ViewScreenSpaceReflectionsTraceTexture>,
    )>,
) {
    let Some(pipelines) = pipelines else {
        return;
    };

    for (entity, ssr_uniform, trace_texture) in &views {
        let Some(trace_texture) = trace_texture.filter(|_| ssr_uniform.approximate != 0) else {
            commands
                .entity(entity)
                .remove::<ViewScreenSpaceReflectionsApproximateTextures>();
            continue;
        };
        let size = trace_texture.texture.size();

        let mut create_texture = |label, size: Extent3d, mip_level_count, extra_usage| {
            texture_cache.get(
                &render_device,
                TextureDescriptor {
                    label: Some(label),
                    size,
                    mip_level_count,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: SSR_REFLECTION_FORMAT,
                    usage: TextureUsages::RENDER_ATTACHMENT
                        | TextureUsages::TEXTURE_BINDING
                        | extra_usage,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
            )
        };

        let mip_level_count =
            REFLECTION_PYRAMID_MIPS.min(size.width.max(size.height).max(1).ilog2() + 1);
        let [reflection, distance] =
            ["ssr_reflection_pyramid", "ssr_distance_pyramid"].map(|label| {
                let pyramid =
                    create_texture(label, size, mip_level_count, TextureUsages::STORAGE_BINDING);
                SsrPyramid {
                    mips: (0..mip_level_count)
                        .map(|mip| {
                            pyramid.texture.create_view(&TextureViewDescriptor {
                                label: Some(label),
                                base_mip_level: mip,
                                mip_level_count: Some(1),
                                ..default()
                            })
                        })
                        .collect(),
                    all_mips: pyramid.default_view,
                }
            });
        let half_size = Extent3d {
            width: size.width.div_ceil(2),
            height: size.height.div_ceil(2),
            depth_or_array_layers: 1,
        };
        let blur_wide = ["ssr_blur_wide_hit", "ssr_blur_wide_width"]
            .map(|label| create_texture(label, half_size, 1, TextureUsages::empty()).default_view);
        let blur = ["ssr_blur_near", "ssr_blur_far", "ssr_blur_width"]
            .map(|label| create_texture(label, size, 1, TextureUsages::empty()).default_view);

        let pyramid_layout = pipeline_cache.get_bind_group_layout(&pipelines.pyramid_layout);
        let levels = (1..mip_level_count)
            .map(|mip| {
                let level = mip as usize;
                let bind_group = render_device.create_bind_group(
                    "ssr_reflection_pyramid_bind_group",
                    &pyramid_layout,
                    &BindGroupEntries::sequential((
                        &reflection.mips[level - 1],
                        &reflection.mips[level],
                        &distance.mips[level - 1],
                        &distance.mips[level],
                        &ssr_pipeline.color_sampler,
                    )),
                );
                (bind_group, size.mip_level_size(mip, TextureDimension::D2))
            })
            .collect();

        let tile_count = Extent3d {
            width: size.width.div_ceil(TILE_SIZE),
            height: size.height.div_ceil(TILE_SIZE),
            depth_or_array_layers: 1,
        };
        let [tile_max, tile_rows, tile_reach] = ["ssr_tile_max", "ssr_tile_rows", "ssr_tile_reach"]
            .map(|label| {
                texture_cache
                    .get(
                        &render_device,
                        TextureDescriptor {
                            label: Some(label),
                            size: tile_count,
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: TextureDimension::D2,
                            format: TextureFormat::R32Float,
                            usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                            texture_binding_view_dimension: None,
                        },
                    )
                    .default_view
            });
        let tile_layout = pipeline_cache.get_bind_group_layout(&pipelines.tile_layout);
        let tile_bind_groups = [
            (&distance.mips[0], &tile_max),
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

        commands
            .entity(entity)
            .insert(ViewScreenSpaceReflectionsApproximateTextures {
                reflection,
                distance,
                levels,
                tile_reach,
                tile_bind_groups,
                tile_count,
                blur_wide,
                blur,
            });
    }
}
