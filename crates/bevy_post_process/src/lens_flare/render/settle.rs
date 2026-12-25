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

use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::Has,
    system::{Commands, Query, Res},
};
use bevy_image::ToExtents;
use bevy_math::UVec2;
use bevy_render::{
    camera::TemporalJitter,
    render_resource::{
        BindGroup, PipelineCache, TextureDescriptor, TextureDimension, TextureUsages, TextureView,
        TextureViewDescriptor,
    },
    renderer::RenderDevice,
};

use super::{
    kernels::ViewKernels, pipeline::LensFlarePipeline, textures::ViewTextures, ExtractedLensFlare,
    LAYER_FORMAT,
};

/// A view's averaged flare, kept from frame to frame.
#[derive(Component)]
pub struct ViewHistory {
    size: UVec2,
    /// This frame's average, which `settle.wesl` writes.
    pub(super) settled: TextureView,
    /// Last frame's. The two swap each frame.
    previous: TextureView,
    pub(super) input: BindGroup,
    pub(super) output: BindGroup,
}

pub(super) fn prepare_history(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<LensFlarePipeline>,
    views: Query<(
        Entity,
        &ExtractedLensFlare,
        &ViewKernels,
        &ViewTextures,
        Has<TemporalJitter>,
        Option<&ViewHistory>,
    )>,
) {
    for (entity, extracted, kernels, textures, jittered, history) in &views {
        if !jittered || !extracted.settings.is_on() {
            if history.is_some() {
                commands.entity(entity).remove::<ViewHistory>();
            }
            continue;
        }
        let size = kernels.glare.key.region;
        let (settled, previous) = match history {
            Some(last) if last.size == size => (last.previous.clone(), last.settled.clone()),
            _ => (
                history_texture(size, &render_device),
                history_texture(size, &render_device),
            ),
        };
        let current = &textures.flare.default_view;
        commands.entity(entity).insert(ViewHistory {
            size,
            input: pipeline.settle_input(&render_device, &pipeline_cache, current, &previous),
            output: pipeline.output(&render_device, &pipeline_cache, &settled),
            settled,
            previous,
        });
    }
}

fn history_texture(size: UVec2, render_device: &RenderDevice) -> TextureView {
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
}
