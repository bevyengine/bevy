//! Averages the flare over frames, on cameras whose image is jittered for temporal antialiasing.
//!
//! The flare is made before the antialiasing, and the sub-pixel jitter catches a different share of
//! each small light every frame. A flare is proportional to its light, so whole rays and glows would
//! flicker with it.
//!
//! It is cheap because it runs on the flare before it is stretched over the screen: 480 x 270
//! texels on the default grid, for both 1080p and 4K. Each texel takes two reads and a write, and
//! the history takes 2 MB. The ghosts are already part of the flare, so they add nothing. Cameras
//! without jitter skip it.

use bevy_anti_alias::taa::TemporalAntiAliasing;
use bevy_asset::{load_embedded_asset, AssetServer};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::Has,
    resource::Resource,
    system::{Commands, Query, Res},
};
use bevy_image::ToExtents;
use bevy_math::UVec2;
use bevy_render::{
    camera::TemporalJitter,
    render_resource::{
        binding_types::{texture_2d, texture_storage_2d, uniform_buffer},
        BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries,
        CachedComputePipelineId, ComputePipeline, ComputePipelineDescriptor, PipelineCache,
        ShaderStages, StorageTextureAccess, TextureDescriptor, TextureDimension, TextureSampleType,
        TextureUsages, TextureView, TextureViewDescriptor, UniformBuffer,
    },
    renderer::{RenderDevice, RenderQueue},
};
use bevy_utils::default;

use super::{
    kernels::ViewKernels, pipeline::ViewPipelines, textures::ViewTextures, ExtractedLensFlare,
    LAYER_FORMAT,
};

/// This frame's weight in the average: that of Bevy's TAA.
const WEIGHT: f32 = 0.1;

/// A view's averaged flare, kept from frame to frame.
#[derive(Component)]
pub struct ViewHistory {
    size: UVec2,
    /// This frame's average, then last frame's. They swap each frame.
    flare: [TextureView; 2],
    /// Frames averaged before this one.
    frames: u32,
    /// This frame's weight.
    weight: UniformBuffer<f32>,
    bind_group: Option<BindGroup>,
}

impl ViewHistory {
    fn new(size: UVec2, render_device: &RenderDevice) -> Self {
        let flare = [(); 2].map(|_| {
            render_device
                .create_texture(&TextureDescriptor {
                    label: Some("lens_flare_history"),
                    size: size.to_extents(),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: LAYER_FORMAT,
                    usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&TextureViewDescriptor::default())
        });
        Self {
            size,
            flare,
            frames: 0,
            weight: UniformBuffer::default(),
            bind_group: None,
        }
    }

    /// The pass that averages this frame's flare, once it has compiled.
    pub(super) fn pass<'a>(
        &'a self,
        pipeline: &SettlePipeline,
        pipeline_cache: &'a PipelineCache,
    ) -> Option<(&'a ComputePipeline, &'a BindGroup)> {
        let settle = pipeline_cache.get_compute_pipeline(pipeline.settle)?;
        Some((settle, self.bind_group.as_ref()?))
    }

    /// The average that [`Self::pass`] writes.
    pub(super) fn settled(&self) -> &TextureView {
        &self.flare[0]
    }
}

#[derive(Resource)]
pub struct SettlePipeline {
    layout: BindGroupLayoutDescriptor,
    settle: CachedComputePipelineId,
}

pub(super) fn init_settle_pipeline(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    asset_server: Res<AssetServer>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "lens_flare_settle_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_storage_2d(LAYER_FORMAT, StorageTextureAccess::WriteOnly),
                uniform_buffer::<f32>(false),
            ),
        ),
    );
    let settle = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("lens_flare_settle".into()),
        layout: vec![layout.clone()],
        shader: load_embedded_asset!(asset_server.as_ref(), "settle.wesl"),
        entry_point: Some("settle".into()),
        ..default()
    });
    commands.insert_resource(SettlePipeline { layout, settle });
}

pub(super) fn prepare_history(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<SettlePipeline>,
    mut views: Query<(
        Entity,
        &ExtractedLensFlare,
        &ViewKernels,
        &ViewTextures,
        Option<&ViewPipelines>,
        Has<TemporalJitter>,
        Option<&TemporalAntiAliasing>,
        Option<&mut ViewHistory>,
    )>,
) {
    for (entity, extracted, kernels, textures, pipelines, jittered, taa, history) in &mut views {
        if !jittered || !extracted.settings.is_on() {
            if history.is_some() {
                commands.entity(entity).remove::<ViewHistory>();
            }
            continue;
        }
        let update = |history: &mut ViewHistory| {
            // The camera cut to another view, or the last frame had no flare to average.
            let restart = taa.is_some_and(|taa| taa.reset)
                || pipelines.is_none_or(|p| p.glare(&pipeline_cache).is_none())
                || pipeline_cache
                    .get_compute_pipeline(pipeline.settle)
                    .is_none();
            history.flare.swap(0, 1);
            history.weight.set(frame_weight(history.frames, restart));
            history.frames = if restart {
                0
            } else {
                history.frames.saturating_add(1)
            };
            history.weight.write_buffer(&render_device, &render_queue);
            history.bind_group = Some(render_device.create_bind_group(
                "lens_flare_settle_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.layout),
                &BindGroupEntries::sequential((
                    &textures.flare.default_view,
                    &history.flare[1],
                    &history.flare[0],
                    &history.weight,
                )),
            ));
        };
        let size = kernels.glare.key.region;
        if let Some(mut history) = history
            && history.size == size
        {
            update(&mut history);
        } else {
            let mut history = ViewHistory::new(size, &render_device);
            update(&mut history);
            commands.entity(entity).insert(history);
        }
    }
}

/// This frame's weight in an average that has `frames` frames already. The first few frames weigh
/// the same, so the average settles without the first one lingering in it.
fn frame_weight(frames: u32, restart: bool) -> f32 {
    if restart {
        1.0
    } else {
        WEIGHT.max(1.0 / (frames as f32 + 1.0))
    }
}
