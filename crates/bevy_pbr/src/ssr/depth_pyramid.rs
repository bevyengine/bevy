//! The hierarchical depth buffer (Hi-Z) that screen space reflections are traced
//! through.
//!
//! This isn't the depth pyramid that occlusion culling uses, because that one
//! holds the *farthest* depth of each block of pixels, at a power-of-two size.
//! Skipping empty space takes the nearest.

use bevy_asset::{load_embedded_asset, AssetServer};
use bevy_core_pipeline::prepass::ViewPrepassTextures;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::Has,
    resource::Resource,
    system::{Commands, Query, Res, ResMut},
};
use bevy_render::{
    diagnostic::RecordDiagnostics,
    render_resource::{
        binding_types, BindGroup, BindGroupEntries, BindGroupLayoutDescriptor,
        BindGroupLayoutEntries, CachedComputePipelineId, ComputePassDescriptor, ComputePipeline,
        ComputePipelineDescriptor, Extent3d, PipelineCache, ShaderStages, StorageTextureAccess,
        TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
        TextureView, TextureViewDescriptor,
    },
    renderer::{RenderContext, RenderDevice},
    texture::TextureCache,
};
use bevy_utils::prelude::default;

use super::{ScreenSpaceReflectionsPipeline, ScreenSpaceReflectionsUniform};

/// The pipelines that build [`ViewScreenSpaceReflectionsDepthPyramid`].
#[derive(Resource)]
pub struct SsrDepthPyramidPipelines {
    copy_layout: BindGroupLayoutDescriptor,
    downsample_layout: BindGroupLayoutDescriptor,
    copy: CachedComputePipelineId,
    downsample: CachedComputePipelineId,
}

impl SsrDepthPyramidPipelines {
    /// The pipelines for level 0 and for the levels after it, once compiled.
    pub(super) fn get<'a>(
        &self,
        pipeline_cache: &'a PipelineCache,
    ) -> Option<[&'a ComputePipeline; 2]> {
        Some([
            pipeline_cache.get_compute_pipeline(self.copy)?,
            pipeline_cache.get_compute_pipeline(self.downsample)?,
        ])
    }
}

/// The hierarchical depth buffer that screen space reflections are traced
/// through, for a view with
/// [`use_depth_pyramid`](super::ScreenSpaceReflections::use_depth_pyramid)
/// enabled.
///
/// Each texel holds the nearest depth (the largest value, as Bevy uses reversed
/// Z) of the full-resolution pixels it covers. Mip 0 is a copy of the depth
/// prepass.
#[derive(Component)]
pub struct ViewScreenSpaceReflectionsDepthPyramid {
    /// A view of every mip level.
    pub(super) all_mips: TextureView,
    /// One bind group per mip level, which produces that level from the previous
    /// one (or, for level 0, from the depth prepass), and the level's size.
    levels: Vec<(BindGroup, Extent3d)>,
}

impl ViewScreenSpaceReflectionsDepthPyramid {
    /// Builds the pyramid from this frame's depth prepass.
    pub(super) fn build(&self, ctx: &mut RenderContext, [copy, downsample]: [&ComputePipeline; 2]) {
        let diagnostics = ctx.diagnostic_recorder();
        let diagnostics = diagnostics.as_deref();

        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor {
                label: Some("ssr_depth_pyramid"),
                timestamp_writes: None,
            });
        let pass_span = diagnostics.pass_span(&mut pass, "ssr_depth_pyramid");
        for (mip, (bind_group, size)) in self.levels.iter().enumerate() {
            pass.set_pipeline(if mip == 0 { copy } else { downsample });
            pass.set_bind_group(0, bind_group, &[]);
            pass.dispatch_workgroups(size.width.div_ceil(8), size.height.div_ceil(8), 1);
        }
        pass_span.end(&mut pass);
    }
}

pub(super) fn init_ssr_depth_pyramid_pipelines(
    mut commands: Commands,
    ssr_pipeline: Res<ScreenSpaceReflectionsPipeline>,
    pipeline_cache: Res<PipelineCache>,
    asset_server: Res<AssetServer>,
) {
    if !ssr_pipeline.compute_supported {
        return;
    }

    let destination = || {
        binding_types::texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly)
    };
    let copy_layout = BindGroupLayoutDescriptor::new(
        "SSR depth pyramid copy bind group layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (binding_types::texture_depth_2d(), destination()),
        ),
    );
    let downsample_layout = BindGroupLayoutDescriptor::new(
        "SSR depth pyramid downsample bind group layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                binding_types::texture_2d(TextureSampleType::Float { filterable: false }),
                destination(),
            ),
        ),
    );

    let shader = load_embedded_asset!(asset_server.as_ref(), "depth_pyramid.wesl");
    let copy = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("SSR depth pyramid copy pipeline".into()),
        layout: vec![copy_layout.clone()],
        shader: shader.clone(),
        shader_defs: vec!["COPY_DEPTH".into()],
        ..default()
    });
    let downsample = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("SSR depth pyramid downsample pipeline".into()),
        layout: vec![downsample_layout.clone()],
        shader,
        ..default()
    });

    commands.insert_resource(SsrDepthPyramidPipelines {
        copy_layout,
        downsample_layout,
        copy,
        downsample,
    });
}

/// Creates the depth pyramid of each view that uses one.
pub(super) fn prepare_ssr_depth_pyramids(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    pipelines: Option<Res<SsrDepthPyramidPipelines>>,
    mut texture_cache: ResMut<TextureCache>,
    views: Query<(
        Entity,
        &ScreenSpaceReflectionsUniform,
        Option<&ViewPrepassTextures>,
        Has<ViewScreenSpaceReflectionsDepthPyramid>,
    )>,
) {
    let Some(pipelines) = pipelines else {
        return;
    };

    for (entity, ssr_uniform, prepass_textures, has_depth_pyramid) in &views {
        let depth = prepass_textures
            .filter(|_| ssr_uniform.depth_pyramid_max_steps > 0)
            .and_then(|textures| Some((textures.depth.as_ref()?, textures.depth_only_view()?)));
        let Some((depth, depth_view)) = depth else {
            if has_depth_pyramid {
                commands
                    .entity(entity)
                    .remove::<ViewScreenSpaceReflectionsDepthPyramid>();
            }
            continue;
        };

        // The pyramid covers the whole depth texture, which can be larger than
        // the view's viewport.
        let size = depth.texture.texture.size();
        let mip_level_count = size.width.max(size.height).max(1).ilog2() + 1;
        let texture = texture_cache.get(
            &render_device,
            TextureDescriptor {
                label: Some("ssr_depth_pyramid"),
                size,
                mip_level_count,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R32Float,
                usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
        );
        let mip_views: Vec<TextureView> = (0..mip_level_count)
            .map(|mip| {
                texture.texture.create_view(&TextureViewDescriptor {
                    label: Some("ssr_depth_pyramid_mip"),
                    base_mip_level: mip,
                    mip_level_count: Some(1),
                    ..default()
                })
            })
            .collect();

        let copy_layout = pipeline_cache.get_bind_group_layout(&pipelines.copy_layout);
        let downsample_layout = pipeline_cache.get_bind_group_layout(&pipelines.downsample_layout);
        let levels = mip_views
            .iter()
            .enumerate()
            .map(|(mip, destination)| {
                let bind_group = if mip == 0 {
                    render_device.create_bind_group(
                        "ssr_depth_pyramid_copy_bind_group",
                        &copy_layout,
                        &BindGroupEntries::sequential((depth_view, destination)),
                    )
                } else {
                    render_device.create_bind_group(
                        "ssr_depth_pyramid_downsample_bind_group",
                        &downsample_layout,
                        &BindGroupEntries::sequential((&mip_views[mip - 1], destination)),
                    )
                };
                let level_size = size.mip_level_size(mip as u32, TextureDimension::D2);
                (bind_group, level_size)
            })
            .collect();

        commands
            .entity(entity)
            .insert(ViewScreenSpaceReflectionsDepthPyramid {
                all_mips: texture.default_view,
                levels,
            });
    }
}
