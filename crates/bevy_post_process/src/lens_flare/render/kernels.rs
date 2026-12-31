//! Builds the convolution kernels in the background, and uploads them.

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

use super::{workgroup_memory_bytes, ExtractedLensFlare, SMALLEST_GRID};
use crate::lens_flare::{psf, LensFlare};

/// Not restarted when the inputs change, or they would never finish while a window is being resized.
#[derive(Component, Default)]
pub struct PendingKernels {
    glare: Option<Task<ViewGlare>>,
}

#[derive(Component)]
pub struct ViewKernels {
    pub(super) glare: ViewGlare,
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
    settings: psf::GlareSettings,
}

pub(super) fn prepare_kernels(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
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
        let n = grid_size(settings.resolution, &render_device);
        let size = UVec2::new(view.viewport.z, view.viewport.w).max(UVec2::ONE);
        let key = GlareKey::new(settings, n, image_region(n, size));
        if kernels.as_ref().is_some_and(|k| k.glare.key == key) {
            // Or a kernel for settings that were changed back would show up at the next change.
            pending.glare = None;
        } else if let Some(glare) = take_finished(&mut pending.glare) {
            if let Some(kernels) = &mut kernels {
                kernels.glare = glare;
            } else {
                commands.entity(entity).insert(ViewKernels { glare });
            }
        } else if pending.glare.is_none() && !has_nan(&key) {
            let device = render_device.clone();
            let build = async move { ViewGlare::new(key, &device) };
            pending.glare = Some(AsyncComputeTaskPool::get().spawn(build));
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

impl GlareKey {
    fn new(settings: &LensFlare, n: u32, region: UVec2) -> Self {
        let (share_at_full_intensity, halo_share_of_glare) = glare_and_halo_share(settings, region);
        Self {
            n,
            region,
            share_at_full_intensity,
            settings: psf::GlareSettings {
                aperture: settings.aperture.clone(),
                airy_radius: (settings.starburst_size * region.y as f32).max(0.0),
                halo_share_of_glare,
            },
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
        let spectrum = psf::glare_kernel(&key.settings, n);
        Self {
            kernel: storage_buffer(render_device, &pack_glare(&spectrum, n)),
            grid: grid_buffer(render_device, key.n * key.n),
            key,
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
