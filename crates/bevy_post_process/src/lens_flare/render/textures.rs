//! The textures that the passes share.

use bevy_camera::MainPassResolutionOverride;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::Has,
    system::{Commands, Local, Query, Res, ResMut},
};
use bevy_image::ToExtents;
use bevy_math::{UVec2, Vec4Swizzles as _};
use bevy_render::{
    camera::TemporalJitter,
    render_resource::{TextureDescriptor, TextureDimension, TextureUsages},
    renderer::RenderDevice,
    texture::{CachedTexture, TextureCache},
    view::ExtractedView,
};

use super::{kernels::ViewKernels, ExtractedLensFlare, LAYER_FORMAT};

#[derive(Component)]
pub struct ViewTextures {
    pub(super) downsampled_columns: Option<CachedTexture>,
    pub(super) flare: CachedTexture,
    pub(super) history: Option<History>,
}

pub(super) struct History {
    pub averaged: CachedTexture,
    pub previous: CachedTexture,
}

pub(super) fn prepare_textures(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    mut is_odd_frame: Local<bool>,
    mut texture_cache: ResMut<TextureCache>,
    views: Query<(
        Entity,
        &ExtractedView,
        &ExtractedLensFlare,
        &ViewKernels,
        Has<TemporalJitter>,
        Option<&MainPassResolutionOverride>,
    )>,
) {
    *is_odd_frame = !*is_odd_frame;
    for (entity, view, extracted, kernels, jittered, resolution) in &views {
        if !extracted.settings.is_on() {
            continue;
        }
        let mut texture = |label, size: UVec2| {
            texture_cache.get(
                &render_device,
                TextureDescriptor {
                    label: Some(label),
                    size: size.to_extents(),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: LAYER_FORMAT,
                    usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
            )
        };
        let region = kernels.glare.key.region;
        let screen = view.main_pass_viewport(resolution).zw().max(UVec2::ONE);
        let downsampled_columns = downsampled_columns_size(region, screen)
            .map(|size| texture("lens_flare_downsampled_columns", size));
        let flare = texture("lens_flare", region);
        // The flare is made from the jittered image, so the flares of small lights flicker unless it
        // is averaged over frames. This is cheap, because it runs at the resolution of the flare.
        let history = jittered.then(|| {
            let first = texture("lens_flare_history_1", region);
            let second = texture("lens_flare_history_2", region);
            let (averaged, previous) = if *is_odd_frame {
                (first, second)
            } else {
                (second, first)
            };
            History { averaged, previous }
        });
        commands.entity(entity).insert(ViewTextures {
            downsampled_columns,
            flare,
            history,
        });
    }
}

/// Large cells are downsampled vertically and then horizontally, because a single pass is slower
/// for the largest ones.
fn downsampled_columns_size(region: UVec2, source: UVec2) -> Option<UVec2> {
    let cell = source.as_vec2() / region.as_vec2();
    // Not 4, because rounding the region can make cells slightly larger.
    (cell.max_element() > 4.05).then_some(UVec2::new(source.x, region.y))
}
