//! The images between the passes.

use bevy_camera::MainPassResolutionOverride;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    system::{Commands, Query, Res, ResMut},
};
use bevy_image::ToExtents;
use bevy_math::{UVec2, Vec4Swizzles as _};
use bevy_render::{
    render_resource::{TextureDescriptor, TextureDimension, TextureUsages},
    renderer::RenderDevice,
    texture::{CachedTexture, TextureCache},
    view::ExtractedView,
};

use super::{
    kernels::{ViewKernels, BLUR_SHRINKS},
    ExtractedLensFlare, LAYER_FORMAT,
};
use crate::lens_flare::Fireflies;

/// A view's images, each as an earlier pass leaves it for a later one.
#[derive(Component)]
pub struct ViewTextures {
    /// The image with its fireflies clamped, at half size, for [`Fireflies::Clamp`].
    pub(super) clamped: Option<CachedTexture>,
    /// The image averaged down each cell's height, for large cells (see [`shrunk_columns_size`]).
    pub(super) columns: Option<CachedTexture>,
    pub(super) ghosts: Option<GhostTextures>,
    /// The glare and ghosts together, at the size of the grid's image region.
    pub(crate) flare: CachedTexture,
}

pub(super) struct GhostTextures {
    /// The shrunk image that the glare is made from, which the ghosts are made from too.
    pub image: CachedTexture,
    /// The image blurred by each ghost blur radius. The blurs cover their whole grid: light a blur
    /// spreads past the image's edges is kept, so a ghost of the edge of the image fades out instead
    /// of ending in a hard line.
    pub blurs: CachedTexture,
    /// Every ghost.
    pub ghosts: CachedTexture,
}

pub(super) fn prepare_textures(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    mut texture_cache: ResMut<TextureCache>,
    views: Query<(
        Entity,
        &ExtractedView,
        &ExtractedLensFlare,
        &ViewKernels,
        Option<&MainPassResolutionOverride>,
    )>,
) {
    for (entity, view, extracted, kernels, resolution) in &views {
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
        let columns = shrunk_columns_size(region, source)
            .map(|size| layers("lens_flare_shrunk_columns", size, 1));
        let flare = layers("lens_flare", region, 1);
        let ghosts = kernels.visible_ghosts().map(|ghosts| GhostTextures {
            image: layers("lens_flare_shrunk", region, 1),
            blurs: layers(
                "lens_flare_blurs",
                UVec2::splat(ghosts.disks_key.n / BLUR_SHRINKS[0]),
                // With one layer, the default view would not be an array.
                (ghosts.disks_key.radii.len() as u32).max(2),
            ),
            ghosts: layers("lens_flare_ghosts", ghosts.disks_key.region, 1),
        });
        commands.entity(entity).insert(ViewTextures {
            clamped,
            columns,
            ghosts,
            flare,
        });
    }
}

/// How far a cell can be from a whole number of pixels, and be treated as whole. `cell_size` in the
/// shader rounds with this, when the remainder over the whole image is also small.
const CELL_TOLERANCE: f32 = 0.05;

/// When cells are more than 4 pixels across, the shrink runs in two steps (`shrink_columns`, then
/// `fft_rows_forward`), through a texture of this size: the source's width, the image region's
/// height. In one step each thread of the row pass would read a whole cell one tap after another,
/// which at 4K makes the 512 grid slower than the 1024 grid.
fn shrunk_columns_size(region: UVec2, source: UVec2) -> Option<UVec2> {
    let cell = source.as_vec2() / region.as_vec2();
    (cell.max_element() > 4.0 + CELL_TOLERANCE).then_some(UVec2::new(source.x, region.y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_cells_shrink_in_two_steps() {
        let region = UVec2::new(480, 270);
        // Cells of 4 pixels, exactly and nearly, then of 8.
        assert_eq!(shrunk_columns_size(region, UVec2::new(1920, 1080)), None);
        assert_eq!(shrunk_columns_size(region, UVec2::new(1930, 1080)), None);
        assert_eq!(
            shrunk_columns_size(region, UVec2::new(3840, 2160)),
            Some(UVec2::new(3840, 270))
        );
        // Rendering at half resolution for an upscaler halves the cells.
        assert_eq!(shrunk_columns_size(region, UVec2::new(960, 540)), None);
    }
}
