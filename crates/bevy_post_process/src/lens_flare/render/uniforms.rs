//! What the shaders are told each frame.

use bevy_camera::MainPassResolutionOverride;
use bevy_ecs::{
    component::Component,
    system::{Query, Res},
};
use bevy_math::{UVec2, UVec4, Vec2, Vec4};
use bevy_render::{
    render_resource::{ShaderType, UniformBuffer},
    renderer::{RenderDevice, RenderQueue},
    view::ExtractedView,
};
use bevy_utils::default;

use super::{
    kernels::{ViewGhosts, ViewKernels, BLUR_SHRINKS},
    textures::ViewTextures,
    ExtractedLensFlare,
};
use crate::lens_flare::{
    lens::{Ghost, BIN_COUNT, MAX_GHOSTS},
    psf::blur_grid_size,
    Fireflies, LensFlare,
};

/// The most ghost blurs the shader has room for: every radius, each way round.
pub(super) const MAX_BLURS: usize = 2 * BIN_COUNT;

/// A view's uniforms.
#[derive(Component, Default)]
pub struct ViewUniforms {
    pub(super) glare: UniformBuffer<Params>,
    /// For the passes on the ghosts' grid.
    pub(super) ghosts: UniformBuffer<Params>,
}

/// `Params` in `lens_flare.wesl`.
#[derive(ShaderType, Clone, Default)]
pub(super) struct Params {
    region: UVec2,
    ghost_count: u32,
    intensity: f32,
    /// How [`Fireflies`] are treated.
    fireflies: u32,
    source_is_prepared: u32,
    /// The view's part of the screen texture, in pixels: its corner, then its size.
    view: UVec4,
    blurs: [BlurPlace; MAX_BLURS],
    ghosts: [GhostDraw; MAX_GHOSTS],
}

/// A ghost as the shader reads it, with everything it can work out per ghost done here.
#[derive(ShaderType, Clone, Copy, Default)]
struct GhostDraw {
    inverse_scale: Vec4,
    /// The first of the two blurs to read; the other is the next.
    layer: UVec4,
    /// How far from the first blur to the second.
    blend: Vec4,
    gain: Vec4,
}

impl GhostDraw {
    fn new(ghost: &Ghost, intensity: f32) -> Self {
        let (first, count) = (ghost.blurs.0 as f32, ghost.blurs.1 as f32);
        let layer = ghost
            .bin
            .floor()
            .clamp(Vec4::splat(first), Vec4::splat(first + count - 2.0));
        Self {
            // The fourth channel is unused, and its scale is 0.
            inverse_scale: ghost.scale.with_w(1.0).recip(),
            layer: layer.as_uvec4(),
            blend: (ghost.bin - layer).clamp(Vec4::ZERO, Vec4::ONE),
            gain: ghost.gain * intensity,
        }
    }
}

/// Where a blur is in its layer, for the ghosts to read it.
#[derive(ShaderType, Clone, Copy, Default)]
struct BlurPlace {
    /// Takes a position in the ghosts' grid's texels, from the image's center, to texture
    /// coordinates.
    #[shader(align(16))]
    offset: Vec2,
    scale: f32,
    /// How far from the image's center the blur has any light. Nothing past it is written.
    extent: Vec2,
}

impl BlurPlace {
    /// The blur's texel `i` holds the `n` grid's texel `i * n / size`, so their centers line up. The
    /// shader's `fft_rows_inverse_blur` puts the image's corner `border` texels in. A layer is the
    /// size of the largest blur grid, and a smaller blur fills only a corner of it.
    fn new(n: u32, size: u32, region: UVec2, radius: f32) -> Self {
        let layer = (n / BLUR_SHRINKS[0]) as f32;
        let texel = n as f32 / size as f32;
        let border = ((UVec2::splat(n) - region) / 2 * size / n).as_vec2();
        let center = region.as_vec2() * 0.5;
        let reach = radius + BLUR_FADE as f32 * texel;
        Self {
            offset: (border + 0.5 + (center - 0.5) / texel) / layer,
            scale: 1.0 / (texel * layer),
            // At most to the center of the layer's last texel. Past it is another blur's light, or
            // an earlier one's.
            extent: (center + reach).min(Vec2::splat(n as f32 * 0.5 - texel + 0.5)),
        }
    }
}

/// How far a blur's soft edge reaches past its radius, in texels of its own grid.
const BLUR_FADE: u32 = 4;

/// The rows of its own grid that a blur reaches past the image, above and below: its radius, its
/// soft edge, and two more for bilinear reads. Capped where the two margins meet, or share one row.
pub(super) fn blur_margin(n: u32, size: u32, region: UVec2, radius: f32) -> u32 {
    let margin = (radius * size as f32 / n as f32).ceil() as u32 + BLUR_FADE + 2;
    margin.min((size - blur_rows(n, size, region)).div_ceil(2))
}

/// The image region's rows in a blur's grid.
pub(super) fn blur_rows(n: u32, size: u32, region: UVec2) -> u32 {
    (region.y * size).div_ceil(n)
}

pub(super) fn prepare_uniforms(
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    mut views: Query<(
        &ExtractedView,
        &ExtractedLensFlare,
        &ViewKernels,
        &ViewTextures,
        Option<&MainPassResolutionOverride>,
        &mut ViewUniforms,
    )>,
) {
    for (view, extracted, kernels, textures, resolution, mut uniforms) in &mut views {
        let settings = &extracted.settings;
        if !settings.is_on() {
            continue;
        }
        let glare = glare_params(
            settings,
            kernels,
            textures,
            view.main_pass_viewport(resolution),
        );
        uniforms.glare.set(glare);
        uniforms.glare.write_buffer(&render_device, &render_queue);
        if let Some(ghosts) = kernels.visible_ghosts() {
            uniforms.ghosts.set(ghost_params(settings, ghosts));
            uniforms.ghosts.write_buffer(&render_device, &render_queue);
        }
    }
}

/// `view` is the image's part of the screen texture when the flare is made. An upscaler that runs
/// later leaves it smaller than the viewport.
fn glare_params(
    settings: &LensFlare,
    kernels: &ViewKernels,
    textures: &ViewTextures,
    view: UVec4,
) -> Params {
    let key = &kernels.glare.key;
    Params {
        region: key.region,
        intensity: key.share(settings.intensity),
        // As the constants in the shader.
        fireflies: match settings.fireflies {
            Fireflies::Off => 0,
            Fireflies::Clamp => 1,
            Fireflies::Bloom => 2,
        },
        source_is_prepared: (textures.clamped.is_some() || textures.columns.is_some()) as u32,
        view,
        ..default()
    }
}

fn ghost_params(settings: &LensFlare, ghosts: &ViewGhosts) -> Params {
    let key = &ghosts.disks_key;
    let mut params = Params {
        region: key.region,
        ghost_count: ghosts.ghosts.len().min(MAX_GHOSTS) as u32,
        // They read the image that the glare's first pass shrank.
        source_is_prepared: 1,
        ..default()
    };
    for (place, &(radius, _)) in params.blurs.iter_mut().zip(&key.radii) {
        let size = blur_grid_size(radius, key.n as usize) as u32;
        *place = BlurPlace::new(key.n, size, key.region, radius);
    }
    for (draw, ghost) in params.ghosts.iter_mut().zip(&ghosts.ghosts) {
        // Their brightness is applied here, so that changing it needs no new kernels.
        *draw = GhostDraw::new(ghost, settings.ghost_intensity);
    }
    params
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shader reads a position in the image from the blur's texel that holds it, on every
    /// blur grid.
    #[test]
    fn blurs_line_up_with_the_image() {
        let (n, region) = (512, UVec2::new(240, 135));
        for size in BLUR_SHRINKS.map(|shrink| n / shrink) {
            let place = BlurPlace::new(n, size, region, 30.0);
            let layer = (n / BLUR_SHRINKS[0]) as f32;
            let border = ((UVec2::splat(n) - region) / 2 * size / n).as_vec2();
            for texel in [UVec2::ZERO, UVec2::new(16, 8)] {
                // The center of this texel of the blur holds the full grid's texel `full`.
                let full = (texel * (n / size)).as_vec2() + 0.5;
                let position = full - region.as_vec2() * 0.5;
                let read = (position * place.scale + place.offset) * layer;
                let expected = border + texel.as_vec2() + 0.5;
                assert!((read - expected).abs().max_element() < 1e-3, "{size}");
            }
            // The widest blur is read only within its grid.
            let place = BlurPlace::new(n, size, region, 500.0);
            for edge in [-place.extent, place.extent] {
                let read = (edge * place.scale + place.offset) * layer;
                assert!(
                    read.min_element() >= 0.5 && read.max_element() <= size as f32 - 0.5 + 1e-3
                );
            }
        }
    }

    /// A blur's rows, with its margins, fit in its grid, but for the row that both margins can share.
    #[test]
    fn blur_margins_fit_the_grid() {
        for region in [
            UVec2::new(240, 135),
            UVec2::new(256, 256),
            UVec2::new(90, 256),
        ] {
            for size in BLUR_SHRINKS.map(|shrink| 512 / shrink) {
                for radius in [0.5, 20.0, 500.0] {
                    let margin = blur_margin(512, size, region, radius);
                    assert!(blur_rows(512, size, region) + 2 * margin <= size + 1);
                }
            }
        }
    }
}
