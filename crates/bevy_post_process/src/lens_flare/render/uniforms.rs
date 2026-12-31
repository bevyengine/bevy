//! Converts the settings and traced ghosts to the uniforms that the shaders read.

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
    kernels::{ViewGhosts, ViewKernels, BLUR_GRID_DIVISORS},
    textures::ViewTextures,
    ExtractedLensFlare,
};
use crate::lens_flare::{
    lens::{Ghost, MAX_GHOSTS, MAX_RADII_PER_ORIENTATION},
    psf::blur_grid_size,
    LensFlare,
};

const ORIENTATIONS: usize = 2;
pub(super) const MAX_BLURS: usize = ORIENTATIONS * MAX_RADII_PER_ORIENTATION;

#[derive(Component, Default)]
pub struct ViewUniforms {
    pub(super) glare: UniformBuffer<Params>,
    pub(super) ghosts: UniformBuffer<Params>,
}

/// This and the structs it contains must match those in `lens_flare.wesl`.
#[derive(ShaderType, Clone, Default)]
pub(super) struct Params {
    region: UVec2,
    ghost_count: u32,
    glare_share: f32,
    fireflies: u32,
    source_is_screen: u32,
    viewport: UVec4,
    blurs: [BlurPlace; MAX_BLURS],
    ghosts: [GhostDraw; MAX_GHOSTS],
}

#[derive(ShaderType, Clone, Copy, Default)]
struct GhostDraw {
    inverse_scale: Vec4,
    first_layer: UVec4,
    blend_to_next_layer: Vec4,
    gain: Vec4,
}

impl GhostDraw {
    fn new(ghost: &Ghost, intensity: f32) -> Self {
        let first_layer = ghost.radius_index.floor().clamp(
            Vec4::splat(ghost.radii.start as f32),
            Vec4::splat(ghost.radii.end as f32 - 2.0),
        );
        Self {
            inverse_scale: ghost.scale.recip(),
            first_layer: first_layer.as_uvec4(),
            blend_to_next_layer: (ghost.radius_index - first_layer).clamp(Vec4::ZERO, Vec4::ONE),
            gain: ghost.gain * intensity,
        }
    }
}

#[derive(ShaderType, Clone, Copy, Default)]
struct BlurPlace {
    #[shader(align(16))]
    uv_offset: Vec2,
    uv_scale: f32,
    half_extent: Vec2,
}

impl BlurPlace {
    fn new(n: u32, size: u32, region: UVec2, radius: f32) -> Self {
        let layer_size = (n / BLUR_GRID_DIVISORS[0]) as f32;
        let texel = n as f32 / size as f32;
        // Must match `fft_rows_inverse_blur` in `lens_flare.wesl`.
        let border = ((UVec2::splat(n) - region) / 2 * size / n).as_vec2();
        let center = region.as_vec2() * 0.5;
        let reach = radius + SOFT_EDGE as f32 * texel;
        Self {
            uv_offset: (border + 0.5 + (center - 0.5) / texel) / layer_size,
            uv_scale: 1.0 / (texel * layer_size),
            // At most the center of the last texel, so that bilinear reads stay within the blur.
            half_extent: (center + reach).min(Vec2::splat(n as f32 * 0.5 - texel + 0.5)),
        }
    }
}

/// Five standard deviations of the softening by the taper in `disk_kernels` in psf.rs, in texels of
/// the blur's own grid.
const SOFT_EDGE: u32 = 4;
const BILINEAR_TAP: u32 = 2;

/// In rows of the blur's own grid. No light reaches the rows past this, so they are skipped.
pub(super) fn blur_margin(n: u32, size: u32, region: UVec2, radius: f32) -> u32 {
    let margin = (radius * size as f32 / n as f32).ceil() as u32 + SOFT_EDGE + BILINEAR_TAP;
    margin.min((size - blur_image_rows(n, size, region)).div_ceil(2))
}

/// Must match `blur_image_rows` in `lens_flare.wesl`.
pub(super) fn blur_image_rows(n: u32, size: u32, region: UVec2) -> u32 {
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

fn glare_params(
    settings: &LensFlare,
    kernels: &ViewKernels,
    textures: &ViewTextures,
    viewport: UVec4,
) -> Params {
    let key = &kernels.glare.key;
    Params {
        region: key.region,
        glare_share: key.glare_share(settings.intensity),
        fireflies: settings.fireflies as u32,
        source_is_screen: (textures.clamped.is_none() && textures.downsampled_columns.is_none())
            as u32,
        viewport,
        ..default()
    }
}

fn ghost_params(settings: &LensFlare, ghosts: &ViewGhosts) -> Params {
    let (setup, traced) = (&ghosts.setup, &ghosts.traced);
    let mut params = Params {
        region: setup.region,
        ghost_count: traced.ghosts.len().min(MAX_GHOSTS) as u32,
        ..default()
    };
    for (place, blur) in params.blurs.iter_mut().zip(&traced.radii) {
        let size = blur_grid_size(blur.texels, setup.n as usize) as u32;
        *place = BlurPlace::new(setup.n, size, setup.region, blur.texels);
    }
    for (draw, ghost) in params.ghosts.iter_mut().zip(&traced.ghosts) {
        *draw = GhostDraw::new(ghost, settings.ghost_intensity);
    }
    params
}
