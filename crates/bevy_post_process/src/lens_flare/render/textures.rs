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

use super::{
    kernels::{ViewKernels, BLUR_GRID_DIVISORS},
    ExtractedLensFlare, LAYER_FORMAT,
};
use crate::lens_flare::Fireflies;

#[derive(Component)]
pub struct ViewTextures {
    pub(super) clamped: Option<CachedTexture>,
    pub(super) downsampled_columns: Option<CachedTexture>,
    pub(super) ghosts: Option<GhostTextures>,
    pub(super) flare: CachedTexture,
    pub(super) history: Option<History>,
}

pub(super) struct History {
    pub averaged: CachedTexture,
    pub previous: CachedTexture,
}

pub(super) struct GhostTextures {
    pub downsampled_image: CachedTexture,
    pub blur_layers: CachedTexture,
    pub ghosts: CachedTexture,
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
        let mut layers = |label, size: UVec2, layers| {
            texture_cache.get(
                &render_device,
                TextureDescriptor {
                    label: Some(label),
                    size: size.extend(layers).to_extents(),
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
        let half = (screen + 1) / 2;
        let clamped = (extracted.settings.fireflies == Fireflies::Clamp)
            .then(|| layers("lens_flare_clamped", half, 1));
        let source = if clamped.is_some() { half } else { screen };
        let downsampled_columns = downsampled_columns_size(region, source)
            .map(|size| layers("lens_flare_downsampled_columns", size, 1));
        let flare = layers("lens_flare", region, 1);
        let ghosts = kernels.visible_ghosts().map(|ghosts| GhostTextures {
            downsampled_image: layers("lens_flare_downsampled", region, 1),
            blur_layers: layers(
                "lens_flare_blurs",
                // The whole grid, or light blurred past the edges of the image would be cut off.
                UVec2::splat(ghosts.setup.n / BLUR_GRID_DIVISORS[0]),
                ghosts.traced.radii.len() as u32,
            ),
            ghosts: layers("lens_flare_ghosts", ghosts.setup.region, 1),
        });
        // The flare is made from the jittered image, so the flares of small lights flicker unless it
        // is averaged over frames. This is cheap, because it runs at the resolution of the flare.
        let history = jittered.then(|| {
            let first = layers("lens_flare_history_1", region, 1);
            let second = layers("lens_flare_history_2", region, 1);
            let (averaged, previous) = if *is_odd_frame {
                (first, second)
            } else {
                (second, first)
            };
            History { averaged, previous }
        });
        commands.entity(entity).insert(ViewTextures {
            clamped,
            downsampled_columns,
            ghosts,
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
