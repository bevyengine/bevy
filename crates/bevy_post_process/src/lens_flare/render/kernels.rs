//! Builds the convolution kernels in the background, and uploads them.

use alloc::sync::Arc;

use bevy_ecs::{
    component::Component,
    entity::Entity,
    system::{Commands, Query, Res},
};
use bevy_math::{UVec2, Vec2, Vec4};
use bevy_render::{
    render_resource::{Buffer, BufferDescriptor, BufferInitDescriptor, BufferUsages},
    renderer::RenderDevice,
    view::ExtractedView,
};
use bevy_tasks::{futures::check_ready, AsyncComputeTaskPool, Task};

use super::{
    uniforms::{blur_image_rows, blur_margin},
    workgroup_memory_bytes, ExtractedLensFlare, SMALLEST_GRID,
};
use crate::lens_flare::{
    lens::{GhostSetup, Ghosts},
    mask::{ApertureMasks, MaskPixels},
    psf, Glare, LensFlare,
};

/// Not restarted when the inputs change, or they would never finish while a window is being resized.
#[derive(Component, Default)]
pub struct PendingKernels {
    glare: Option<Task<ViewGlare>>,
    ghosts: Option<Task<ViewGhosts>>,
}

#[derive(Component)]
pub struct ViewKernels {
    pub(super) glare: ViewGlare,
    pub(super) ghosts: Option<ViewGhosts>,
}

pub(super) struct ViewGlare {
    pub key: GlareKey,
    pub kernel: Buffer,
    pub grid: Buffer,
}

#[derive(Clone, PartialEq)]
pub(super) struct GlareKey {
    pub n: u32,
    pub region: UVec2,
    share_at_full_intensity: f32,
    source: GlareSource,
}

#[derive(Clone, PartialEq)]
enum GlareSource {
    Lens(psf::GlareSettings),
    Bloom,
}

pub(super) struct ViewGhosts {
    pub setup: GhostSetup,
    pub traced: Ghosts,
    pub disks: Vec<Disks>,
    pub spectrum: Buffer,
    pub blur_grids: Buffer,
}

pub(super) struct Disks {
    pub divisor_index: usize,
    pub count: u32,
    pub max_rows: u32,
    pub kernels: Buffer,
}

impl Disks {
    pub fn size(&self, n: u32) -> u32 {
        n / BLUR_GRID_DIVISORS[self.divisor_index]
    }
}

/// Larger blurs have less detail, so they can use smaller, faster grids. Must match
/// `blur_grid_size` in psf.rs.
pub(super) const BLUR_GRID_DIVISORS: [u32; 3] = [2, 4, 8];

pub(super) fn prepare_kernels(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    masks: Res<ApertureMasks>,
    mut views: Query<(
        Entity,
        &ExtractedView,
        &ExtractedLensFlare,
        &mut PendingKernels,
        Option<&mut ViewKernels>,
    )>,
) {
    for (entity, view, extracted, mut pending, mut kernels) in &mut views {
        let settings = &extracted.settings;
        if !settings.is_on() {
            continue;
        }
        let mask = settings
            .aperture
            .mask
            .as_ref()
            .and_then(|handle| masks.0.get(&handle.id()).cloned().flatten());
        let n = grid_size(settings.resolution, &render_device);
        let size = UVec2::new(view.viewport.z, view.viewport.w).max(UVec2::ONE);
        let key = GlareKey::new(settings, n, image_region(n, size), mask);
        if kernels.as_ref().is_some_and(|k| k.glare.key == key) {
            // Or a kernel for settings that were changed back would show up at the next change.
            pending.glare = None;
        } else if let Some(glare) = take_finished(&mut pending.glare) {
            if let Some(kernels) = &mut kernels {
                kernels.glare = glare;
            } else {
                let ghosts = None;
                commands
                    .entity(entity)
                    .insert(ViewKernels { glare, ghosts });
            }
        } else if pending.glare.is_none() && !has_nan(&key) {
            let device = render_device.clone();
            let build = async move { ViewGlare::new(key, &device) };
            pending.glare = Some(AsyncComputeTaskPool::get().spawn(build));
        }
        if let Some(mut kernels) = kernels {
            let n = ghost_grid_size(n);
            prepare_ghosts(
                &mut pending.ghosts,
                &mut kernels.ghosts,
                extracted,
                n,
                size,
                &render_device,
            );
        }
    }
}

fn take_finished<T>(pending: &mut Option<Task<T>>) -> Option<T> {
    let result = check_ready(pending.as_mut()?)?;
    *pending = None;
    Some(result)
}

/// A NaN never equals itself, so kernels made from one would be rebuilt forever.
fn has_nan<K: Clone + PartialEq>(key: &K) -> bool {
    *key != key.clone()
}

/// Ghosts are faint and blurry, so half the resolution changes the image by at most 0.2/255 on
/// average.
pub(super) fn ghost_grid_size(glare_grid_size: u32) -> u32 {
    glare_grid_size / 2
}

fn prepare_ghosts(
    pending: &mut Option<Task<ViewGhosts>>,
    ghosts: &mut Option<ViewGhosts>,
    extracted: &ExtractedLensFlare,
    n: u32,
    size: UVec2,
    render_device: &RenderDevice,
) {
    let settings = &extracted.settings;
    if settings.ghost_intensity.is_nan() || settings.ghost_intensity <= 0.0 {
        *ghosts = None;
        *pending = None;
        return;
    }
    let setup = GhostSetup {
        lens: settings.lens.clone(),
        f_number: settings.aperture_f_stops,
        vertical_fov: extracted.vertical_fov,
        n,
        region: image_region(n, size),
        outline: settings.aperture.outline(),
    };
    if ghosts.as_ref().is_some_and(|ghosts| ghosts.setup == setup) {
        *pending = None;
        return;
    }
    if let Some(finished) = take_finished(pending) {
        *ghosts = Some(finished);
        return;
    }
    if has_nan(&setup) {
        return;
    }
    let traced = setup.ghosts();
    if let Some(ghosts) = ghosts
        && ghosts.traced.radii == traced.radii
        && (ghosts.setup.n, ghosts.setup.region) == (setup.n, setup.region)
        && ghosts.setup.outline == setup.outline
    {
        ghosts.setup = setup;
        ghosts.traced = traced;
        *pending = None;
    } else if pending.is_none() {
        let device = render_device.clone();
        let build = async move { ViewGhosts::new(setup, traced, &device) };
        *pending = Some(AsyncComputeTaskPool::get().spawn(build));
    }
}

impl ViewKernels {
    pub(super) fn visible_ghosts(&self) -> Option<&ViewGhosts> {
        self.ghosts.as_ref().filter(|g| !g.disks.is_empty())
    }
}

impl GlareKey {
    fn new(settings: &LensFlare, n: u32, region: UVec2, mask: Option<Arc<MaskPixels>>) -> Self {
        let (share_at_full_intensity, source) = match settings.glare {
            Glare::Lens => {
                let (glare_share, halo_share_of_glare) = glare_and_halo_share(settings, region);
                let glare = psf::GlareSettings {
                    aperture: settings.aperture.clone(),
                    airy_radius: (settings.starburst_size * region.y as f32).max(0.0),
                    halo_share_of_glare,
                    mask,
                };
                (glare_share, GlareSource::Lens(glare))
            }
            Glare::Bloom => (psf::BLOOM_INTENSITY, GlareSource::Bloom),
        };
        Self {
            n,
            region,
            share_at_full_intensity,
            source,
        }
    }

    pub fn glare_share(&self, intensity: f32) -> f32 {
        // The share can be infinite, and times 0 would be NaN.
        if intensity > 0.0 {
            (intensity * self.share_at_full_intensity).min(1.0)
        } else {
            0.0
        }
    }
}

/// The diffraction pattern of a real lens is usually smaller than a pixel. Drawn `k` times larger,
/// its spikes keep their light if it is weighted by `1 / k`.
fn glare_and_halo_share(settings: &LensFlare, region: UVec2) -> (f32, f32) {
    let height = region.y as f32;
    let drawn = psf::effective_airy_radius(settings.starburst_size * height) / height;
    let diffraction = airy_radius_per_image_height(settings.aperture_f_stops.max(0.5)) / drawn;
    let halo = settings.halo.max(0.0);
    let glare_share = diffraction + halo;
    if glare_share > 0.0 && glare_share.is_finite() {
        (glare_share, halo / glare_share)
    } else {
        (glare_share, 0.0)
    }
}

fn airy_radius_per_image_height(f_number: f32) -> f32 {
    const FULL_FRAME_HEIGHT_NM: f32 = 24.0e6;
    psf::AIRY_ZERO * psf::REFERENCE_WAVELENGTH_NM * f_number / FULL_FRAME_HEIGHT_NM
}

impl ViewGlare {
    fn new(key: GlareKey, render_device: &RenderDevice) -> Self {
        let n = key.n as usize;
        let spectrum = match &key.source {
            GlareSource::Lens(settings) => psf::glare_kernel(settings, n),
            GlareSource::Bloom => {
                psf::gaussian_kernel(&psf::BLOOM_GAUSSIANS, key.region.y as f32, n)
            }
        };
        Self {
            kernel: storage_buffer(render_device, &pack_glare(&spectrum, n)),
            grid: grid_buffer(render_device, key.n * key.n),
            key,
        }
    }
}

impl ViewGhosts {
    /// The packing must match `disk_kernel` in `lens_flare.wesl`.
    fn new(setup: GhostSetup, traced: Ghosts, render_device: &RenderDevice) -> Self {
        let (n, region) = (setup.n, setup.region);
        let kernels = psf::disk_kernels(&setup.outline, &traced.radii, n as usize);
        let mut disks = Vec::new();
        for (divisor_index, divisor) in BLUR_GRID_DIVISORS.into_iter().enumerate() {
            let size = n / divisor;
            let (mut packed, mut count, mut max_rows) = (Vec::new(), 0, 0);
            for (layer, (kernel, blur)) in kernels.iter().zip(&traced.radii).enumerate() {
                if kernel.grid_size as u32 != size {
                    continue;
                }
                packed.extend(kernel.spectrum.iter().map(|c| {
                    let [re, im] = c
                        .to_array()
                        .map(|v| half::f16::from_f32(v).to_bits() as u32);
                    re | (im << 16)
                }));
                let margin = blur_margin(n, size, region, blur.texels);
                packed.extend([margin, layer as u32]);
                count += 1;
                max_rows = max_rows.max((blur_image_rows(n, size, region) + 2 * margin).min(size));
            }
            if count > 0 {
                disks.push(Disks {
                    divisor_index,
                    count,
                    max_rows,
                    kernels: storage_buffer(render_device, &packed),
                });
            }
        }
        let blur_texels = disks.iter().map(|d| d.size(n).pow(2) * d.count).max();
        Self {
            setup,
            traced,
            disks,
            spectrum: grid_buffer(render_device, n * n),
            blur_grids: grid_buffer(render_device, blur_texels.unwrap_or(1)),
        }
    }
}

fn storage_buffer<T: bytemuck::NoUninit>(render_device: &RenderDevice, contents: &[T]) -> Buffer {
    render_device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("lens_flare_kernel"),
        contents: bytemuck::cast_slice(contents),
        usage: BufferUsages::STORAGE,
    })
}

fn grid_buffer(render_device: &RenderDevice, texels: u32) -> Buffer {
    render_device.create_buffer(&BufferDescriptor {
        label: Some("lens_flare_grid"),
        size: texels as u64 * size_of::<Vec4>() as u64,
        usage: BufferUsages::STORAGE,
        mapped_at_creation: false,
    })
}

/// Must match `glare_at` in `lens_flare.wesl`.
fn pack_glare(spectrum: &[[f32; 3]], n: usize) -> Vec<[u32; 2]> {
    let pack = |v: f32| ((v.clamp(-1.0, 1.0) as f64 + 1.0) * ((1 << 20) - 1) as f64).round() as u32;
    (0..=n / 2)
        .flat_map(|x| (0..n).map(move |y| spectrum[y * n + x]))
        .map(|rgb| {
            let [r, g, b] = rgb.map(pack);
            [r | (b << 21), g | ((b >> 11) << 21)]
        })
        .collect()
}

/// WebGPU only guarantees enough workgroup memory for 1024.
pub(super) fn grid_size(resolution: u32, device: &RenderDevice) -> u32 {
    let memory = device.limits().max_compute_workgroup_storage_size;
    [2048, 1024]
        .into_iter()
        .find(|&n| n <= resolution && workgroup_memory_bytes(n) <= memory)
        .unwrap_or(SMALLEST_GRID)
}

/// At least half of the grid is padding, or the convolution would wrap light around the screen.
/// Cells are as close to a whole number of pixels as rounding allows, which takes the fewest
/// bilinear taps to downsample.
fn image_region(n: u32, size: UVec2) -> UVec2 {
    let long = (n / 2) as f32;
    let cell = (size.max_element() as f32 / long).ceil().max(1.0);
    (size.as_vec2() / cell).round().max(Vec2::ONE).as_uvec2()
}
