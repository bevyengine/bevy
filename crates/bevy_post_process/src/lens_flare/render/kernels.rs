//! The convolution kernels: what the glare and each ghost blur look like, as spectra. They are
//! computed on the CPU, and only when their inputs change.

use alloc::sync::Arc;

use bevy_ecs::{
    component::Component,
    entity::Entity,
    system::{Commands, Query, Res},
};
use bevy_math::{UVec2, Vec2};
use bevy_platform::time::Instant;
use bevy_render::{
    render_resource::{Buffer, BufferDescriptor, BufferInitDescriptor, BufferUsages},
    renderer::RenderDevice,
    view::ExtractedView,
};
use bevy_tasks::{futures::check_ready, AsyncComputeTaskPool, Task};
use tracing::debug;

use super::{
    uniforms::{blur_margin, blur_rows},
    workgroup_memory, ExtractedLensFlare, SMALLEST_GRID,
};
use crate::lens_flare::{
    lens::{Ghost, GhostSetup, Ghosts},
    mask::{ApertureMasks, MaskKey, MaskPixels},
    psf, Aperture, Glare, LensFlare,
};

/// A view's kernels and FFT grids.
#[derive(Component)]
pub struct ViewKernels {
    pub(super) glare: ViewGlare,
    /// `None` while the ghosts are off.
    pub(super) ghosts: Option<ViewGhosts>,
    next_glare: Background<GlareKey, Vec<[u32; 2]>>,
    next_ghosts: Background<GhostBuild, Vec<DiskSpectra>>,
}

/// A view's glare kernel.
pub(super) struct ViewGlare {
    pub key: GlareKey,
    /// The kernel's spectrum: see [`pack_glare`].
    pub kernel: Buffer,
    /// The grid the glare's FFTs run on.
    pub grid: Buffer,
}

/// What the glare kernel depends on. When it changes, the kernel is rebuilt.
#[derive(Clone, PartialEq)]
pub(super) struct GlareKey {
    /// The FFT grid's size, and the image's in it.
    pub n: u32,
    pub region: UVec2,
    source: GlareSource,
}

#[derive(Clone, PartialEq)]
enum GlareSource {
    Lens {
        settings: psf::GlareSettings,
        /// See [`GlareSplit::share`].
        share: f32,
    },
    Bloom,
}

/// A view's ghosts and the kernels of their blurs.
pub(super) struct ViewGhosts {
    /// The ghosts, with their blur radius as an index into the radii.
    pub ghosts: Vec<Ghost>,
    pub disks_key: DisksKey,
    /// The blurs, by the size of their grid.
    pub disks: Vec<Disks>,
    /// The image's spectrum, and the grid the blurs are transformed back in.
    pub spectrum: Buffer,
    pub scratch: Buffer,
    /// What the ghosts were traced from.
    setup: GhostSetup,
}

/// What the ghost blurs' disks depend on.
#[derive(Clone, PartialEq)]
pub(super) struct DisksKey {
    /// The size of the ghosts' FFT grid, half the glare's, and the image's in it.
    pub n: u32,
    pub region: UVec2,
    outline: Aperture,
    /// Each blur's radius in grid texels, and whether its aperture is half a turn round.
    pub radii: Vec<(f32, bool)>,
}

/// The aperture disks whose blurs share a grid size.
pub(super) struct Disks {
    /// Their grid, as an index into [`BLUR_SHRINKS`].
    pub grid: usize,
    pub count: u32,
    /// The most rows that any of them reaches.
    pub rows: u32,
    /// Their spectra: see `disk_kernel` in the shader.
    pub kernels: Buffer,
}

impl Disks {
    /// The size of their grid, for ghosts on the `n` grid.
    pub fn size(&self, n: u32) -> u32 {
        n / BLUR_SHRINKS[self.grid]
    }
}

/// The grids a ghost blur can be transformed back at (see [`psf::blur_grid_size`]): the ghosts'
/// grid's size over the blur's, largest grid first.
pub(super) const BLUR_SHRINKS: [u32; 3] = [2, 4, 8];

/// A result being computed on another thread, and what it is computed from. Only one is waited for:
/// while an input keeps changing, as in a window resize, each result is still finished and shown.
/// Dropping it discards the result, but a computation that has begun runs to its end.
struct Background<K, T>(Option<(K, Task<T>)>);

impl<K: Clone + Send + 'static, T: Send + 'static> Background<K, T> {
    /// Starts computing from `key`, unless something is being computed already.
    fn start(&mut self, key: K, compute: impl FnOnce(&K) -> T + Send + 'static) {
        if self.0.is_none() {
            let input = key.clone();
            let task = AsyncComputeTaskPool::get().spawn(async move { compute(&input) });
            self.0 = Some((key, task));
        }
    }

    /// The result, once.
    fn take(&mut self) -> Option<(K, T)> {
        let (_, task) = self.0.as_mut()?;
        let result = check_ready(task)?;
        self.0.take().map(|(key, _)| (key, result))
    }
}

/// Keeps each view's kernels up to date. When there is nothing to draw with yet, they are built at
/// once, so the first frame has its flare. After that they are built in the background, and the
/// old ones are drawn until the new are ready.
pub(super) fn prepare_kernels(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    masks: Option<Res<ApertureMasks>>,
    mut views: Query<(
        Entity,
        &ExtractedView,
        &ExtractedLensFlare,
        Option<&mut ViewKernels>,
    )>,
) {
    for (entity, view, extracted, kernels) in &mut views {
        let settings = &extracted.settings;
        if !settings.is_on() {
            continue;
        }
        let mask = settings
            .aperture
            .mask
            .as_ref()
            .and_then(|handle| masks.as_ref()?.0.get(&handle.id()).cloned());
        let n = fft_size(settings.resolution, max_grid(&render_device));
        let size = UVec2::new(view.viewport.z, view.viewport.w).max(UVec2::ONE);
        let key = GlareKey::new(settings, n, image_region(n, size), mask);
        if let Some(mut kernels) = kernels {
            let kernels = &mut *kernels;
            if kernels.glare.key != key
                && let Some((key, spectrum)) = kernels.next_glare.take()
            {
                kernels.glare =
                    ViewGlare::new(key, &spectrum, Some(&kernels.glare), &render_device);
            }
            if kernels.glare.key == key {
                // If the settings changed and changed back, a kernel for the change isn't shown.
                kernels.next_glare = Background(None);
            } else {
                kernels.next_glare.start(key, GlareKey::build);
            }
            prepare_ghosts(kernels, extracted, n / 2, size, &render_device);
        } else {
            let spectrum = key.build();
            let mut kernels = ViewKernels {
                glare: ViewGlare::new(key, &spectrum, None, &render_device),
                ghosts: None,
                next_glare: Background(None),
                next_ghosts: Background(None),
            };
            prepare_ghosts(&mut kernels, extracted, n / 2, size, &render_device);
            commands.entity(entity).insert(kernels);
        }
    }
}

/// Keeps a view's ghosts up to date. Tracing them is quick; the disks are not, and are rebuilt only
/// when their own inputs change.
fn prepare_ghosts(
    kernels: &mut ViewKernels,
    extracted: &ExtractedLensFlare,
    n: u32,
    size: UVec2,
    render_device: &RenderDevice,
) {
    let settings = &extracted.settings;
    // Their brightness is applied each frame, so it can change freely above 0.
    if settings.ghost_intensity.is_nan() || settings.ghost_intensity <= 0.0 {
        kernels.ghosts = None;
        kernels.next_ghosts = Background(None);
        return;
    }
    let region = image_region(n, size);
    let setup = GhostSetup {
        lens: settings.lens.clone(),
        f_number: settings.f_number,
        vertical_fov: extracted.vertical_fov,
        region,
        turn_shows: settings.aperture.turn_shows(),
    };
    let outline = settings.aperture.outline();
    let is_current = |ghosts: &Option<ViewGhosts>| {
        ghosts.as_ref().is_some_and(|ghosts| {
            ghosts.setup == setup && ghosts.disks_key.n == n && ghosts.disks_key.outline == outline
        })
    };
    if !is_current(&kernels.ghosts)
        && let Some((build, disks)) = kernels.next_ghosts.take()
    {
        kernels.ghosts = Some(ViewGhosts::new(build, &disks, render_device));
    }
    if is_current(&kernels.ghosts) {
        // As for the glare: disks for settings that have changed back aren't shown.
        kernels.next_ghosts = Background(None);
        return;
    }
    let Ghosts { ghosts, radii } = setup.ghosts();
    let disks_key = DisksKey {
        n,
        region,
        outline,
        radii,
    };
    match &mut kernels.ghosts {
        Some(old) if old.disks_key == disks_key => {
            old.setup = setup;
            old.ghosts = ghosts;
            kernels.next_ghosts = Background(None);
        }
        current => {
            let build = GhostBuild {
                setup,
                ghosts,
                disks_key,
            };
            if current.is_some() {
                kernels.next_ghosts.start(build, GhostBuild::disks);
            } else {
                let disks = build.disks();
                *current = Some(ViewGhosts::new(build, &disks, render_device));
            }
        }
    }
}

impl ViewKernels {
    /// The ghosts, if there are any to draw.
    pub(super) fn visible_ghosts(&self) -> Option<&ViewGhosts> {
        self.ghosts.as_ref().filter(|g| !g.disks.is_empty())
    }
}

impl ViewGlare {
    /// Reuses the `old` kernel's grid if it is the right size.
    fn new(
        key: GlareKey,
        spectrum: &[[u32; 2]],
        old: Option<&Self>,
        render_device: &RenderDevice,
    ) -> Self {
        let grid = match old {
            Some(old) if old.key.n == key.n => old.grid.clone(),
            _ => grid_buffer(render_device, key.n * key.n),
        };
        Self {
            kernel: storage_buffer(
                render_device,
                "lens_flare_glare_kernel",
                bytemuck::cast_slice(spectrum),
            ),
            grid,
            key,
        }
    }
}

impl GlareKey {
    fn new(settings: &LensFlare, n: u32, region: UVec2, mask: Option<Arc<MaskPixels>>) -> Self {
        let source = match settings.glare {
            Glare::Lens => {
                let split = GlareSplit::new(settings, region);
                GlareSource::Lens {
                    settings: psf::GlareSettings {
                        aperture: settings.aperture.clone(),
                        // `max` also turns a NaN into 0. A NaN never equals itself, so the kernel
                        // would be rebuilt without end.
                        airy_radius: (settings.starburst_size * region.y as f32).max(0.0),
                        halo: split.halo,
                        mask: MaskKey(mask),
                    },
                    share: split.share,
                }
            }
            Glare::Bloom => GlareSource::Bloom,
        };
        Self { n, region, source }
    }

    /// The share of each pixel's light that goes into the glare, at `intensity`.
    pub fn share(&self, intensity: f32) -> f32 {
        let share = match &self.source {
            GlareSource::Lens { share, .. } => *share,
            GlareSource::Bloom => psf::BLOOM_INTENSITY,
        };
        // Also catches an infinite share at no intensity, which would multiply to NaN.
        if intensity > 0.0 {
            (intensity * share).min(1.0)
        } else {
            0.0
        }
    }

    /// The kernel's spectrum, packed for the shader.
    fn build(&self) -> Vec<[u32; 2]> {
        let start = Instant::now();
        let n = self.n as usize;
        let spectrum = match &self.source {
            GlareSource::Lens { settings, .. } => psf::glare_kernel(settings, n),
            GlareSource::Bloom => {
                psf::gaussian_kernel(&psf::BLOOM_GAUSSIANS, self.region.y as f32, n)
            }
        };
        let packed = pack_glare(&spectrum, n);
        debug!(
            "lens flare: built the glare kernel for a {0}x{0} grid in {1:.0?}",
            self.n,
            start.elapsed()
        );
        packed
    }
}

/// How a lens's glare divides its light.
struct GlareSplit {
    /// The share of each pixel's light that goes into the glare, at an intensity of 1.
    share: f32,
    /// The share of the glare that is halo.
    halo: f32,
}

impl GlareSplit {
    /// Far from its core, a diffraction pattern holds energy in proportion to its size, so a pattern
    /// drawn `k` times larger than a real lens's is weighted by `1 / k` to put the same light into
    /// its spikes. The pattern can't be drawn narrower than a few grid texels, so on a finer grid
    /// it is drawn smaller and weighted more.
    ///
    /// The halo is light scattered in the glass, so its share of the light depends on neither the
    /// aperture nor the size the pattern is drawn at.
    fn new(settings: &LensFlare, region: UVec2) -> Self {
        let height = region.y as f32;
        let drawn = psf::effective_airy_radius(settings.starburst_size * height) / height;
        let diffraction = real_airy_fraction(settings.f_number.max(0.5)) / drawn;
        let halo = settings.halo.max(0.0);
        let share = diffraction + halo;
        Self {
            share,
            halo: if share > 0.0 && share.is_finite() {
                halo / share
            } else {
                0.0
            },
        }
    }
}

/// The airy radius of a real lens at `f_number`, as a fraction of the height of a full-frame
/// sensor: 1.22 λ N / 24 mm, at 550 nm.
fn real_airy_fraction(f_number: f32) -> f32 {
    1.22 * 550e-9 * f_number / 0.024
}

/// New ghosts whose disks are being computed.
#[derive(Clone)]
struct GhostBuild {
    setup: GhostSetup,
    ghosts: Vec<Ghost>,
    disks_key: DisksKey,
}

/// [`Disks`], before they are on the GPU.
struct DiskSpectra {
    grid: usize,
    count: u32,
    rows: u32,
    packed: Vec<u32>,
}

impl GhostBuild {
    fn disks(&self) -> Vec<DiskSpectra> {
        let start = Instant::now();
        let DisksKey {
            n,
            region,
            outline,
            radii,
        } = &self.disks_key;
        let (n, region) = (*n, *region);
        let spectra = psf::disk_kernels(outline, radii, n as usize);
        let mut disks = Vec::new();
        for (grid, size) in BLUR_SHRINKS
            .map(|shrink| n / shrink)
            .into_iter()
            .enumerate()
        {
            let (mut packed, mut count, mut rows) = (Vec::new(), 0, 0);
            for (layer, ((h, spectrum), &(radius, _))) in spectra.iter().zip(radii).enumerate() {
                if *h as u32 != size {
                    continue;
                }
                packed.extend(spectrum.iter().map(|c| {
                    let [re, im] = [c.re, c.im].map(|v| half::f16::from_f32(v).to_bits() as u32);
                    re | (im << 16)
                }));
                let margin = blur_margin(n, size, region, radius);
                packed.extend([margin, layer as u32]);
                count += 1;
                rows = rows.max((blur_rows(n, size, region) + 2 * margin).min(size));
            }
            if count > 0 {
                disks.push(DiskSpectra {
                    grid,
                    count,
                    rows,
                    packed,
                });
            }
        }
        debug!(
            "lens flare: built {} blurs for {} ghosts in {:.0?}",
            radii.len(),
            self.ghosts.len(),
            start.elapsed()
        );
        disks
    }
}

impl ViewGhosts {
    fn new(build: GhostBuild, disks: &[DiskSpectra], render_device: &RenderDevice) -> Self {
        let GhostBuild {
            setup,
            ghosts,
            disks_key,
        } = build;
        let n = disks_key.n;
        let texels = |d: &DiskSpectra| (n / BLUR_SHRINKS[d.grid]).pow(2) * d.count;
        let scratch = disks.iter().map(texels).max().unwrap_or(1);
        Self {
            ghosts,
            disks_key,
            disks: disks
                .iter()
                .map(|d| Disks {
                    grid: d.grid,
                    count: d.count,
                    rows: d.rows,
                    kernels: storage_buffer(
                        render_device,
                        "lens_flare_disk_kernels",
                        bytemuck::cast_slice(&d.packed),
                    ),
                })
                .collect(),
            spectrum: grid_buffer(render_device, n * n),
            scratch: grid_buffer(render_device, scratch),
            setup,
        }
    }
}

fn storage_buffer(render_device: &RenderDevice, label: &'static str, contents: &[u8]) -> Buffer {
    render_device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some(label),
        contents,
        usage: BufferUsages::STORAGE,
    })
}

/// A buffer for FFT grids of `texels` in all.
fn grid_buffer(render_device: &RenderDevice, texels: u32) -> Buffer {
    render_device.create_buffer(&BufferDescriptor {
        label: Some("lens_flare_grid"),
        size: texels as u64 * 16,
        usage: BufferUsages::STORAGE,
        mapped_at_creation: false,
    })
}

/// The glare kernel's spectrum as the shader's `glare_at` reads it: columns 0 to `n / 2`, one after
/// another, with 21 bits per channel. The other columns mirror them. The kernel has unit energy
/// and is nowhere negative, so its spectrum is from -1 to 1.
fn pack_glare(spectrum: &[[f32; 3]], n: usize) -> Vec<[u32; 2]> {
    let pack = |v: f32| ((v.clamp(-1.0, 1.0) as f64 + 1.0) * 1048575.0).round() as u32;
    (0..=n / 2)
        .flat_map(|x| (0..n).map(move |y| spectrum[y * n + x]))
        .map(|rgb| {
            let [r, g, b] = rgb.map(pack);
            [r | (b << 21), g | ((b >> 11) << 21)]
        })
        .collect()
}

/// The grid size for a [`LensFlare::resolution`] on a device whose largest grid is `max`.
fn fft_size(resolution: u32, max: u32) -> u32 {
    match resolution.min(max) {
        2048.. => 2048,
        1024.. => 1024,
        _ => SMALLEST_GRID,
    }
}

/// The largest grid whose lines fit in the device's workgroup memory. WebGPU guarantees enough for
/// 1024.
fn max_grid(device: &RenderDevice) -> u32 {
    let memory = device.limits().max_compute_workgroup_storage_size;
    [2048, 1024]
        .into_iter()
        .find(|n| workgroup_memory(*n) <= memory)
        .unwrap_or(SMALLEST_GRID)
}

/// The image region's size in an `n` grid: at most half the grid along the image's longer side,
/// and an exact fraction of the screen, so each grid cell covers a whole number of pixels (4 by
/// 4 at 1080p with the 1024 grid). The shrink can then weigh every pixel exactly once.
fn image_region(n: u32, size: UVec2) -> UVec2 {
    let long = (n / 2) as f32;
    let cell = (size.max_element() as f32 / long).ceil().max(1.0);
    (size.as_vec2() / cell).round().max(Vec2::ONE).as_uvec2()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_utils::default;

    const SCREEN: UVec2 = UVec2::new(1920, 1080);

    #[test]
    fn grids_round_down_and_fit_the_device() {
        assert_eq!(fft_size(0, 2048), 512);
        assert_eq!(fft_size(1024, 2048), 1024);
        assert_eq!(fft_size(1500, 2048), 1024);
        assert_eq!(fft_size(u32::MAX, 2048), 2048);
        assert_eq!(fft_size(2048, 1024), 1024);
        assert_eq!(fft_size(1024, 512), 512);
    }

    /// The image takes up at most half the grid each way, which leaves room for the glare of one edge
    /// not to wrap round to the other, and keeps its shape.
    #[test]
    fn image_fits_half_the_grid() {
        assert_eq!(image_region(1024, SCREEN), UVec2::new(480, 270));
        assert_eq!(image_region(512, SCREEN), UVec2::new(240, 135));
        assert_eq!(image_region(1024, UVec2::ONE), UVec2::ONE);
        for n in [256, 512, 1024, 2048] {
            for size in [SCREEN, UVec2::new(1366, 768), UVec2::new(400, 3000)] {
                let region = image_region(n, size);
                assert!(region.max_element() <= n / 2, "{n} {size}: {region}");
                let cell = size.as_vec2() / region.as_vec2();
                assert!((cell.x / cell.y - 1.0).abs() < 0.02, "{n} {size}: {cell}");
            }
        }
    }

    /// Every grid that [`psf::blur_grid_size`] picks has a pipeline.
    #[test]
    fn blur_grids_are_all_in_the_table() {
        for radius in 0..512 {
            let size = psf::blur_grid_size(radius as f32, 512) as u32;
            assert!(BLUR_SHRINKS.contains(&(512 / size)), "{radius}: {size}");
        }
    }

    /// The starburst's spikes match real diffraction on every grid and at every starburst size, and
    /// their light halves with the f-number. The halo's light stays the same. At f/8 on the default
    /// grid, the glare takes about 3% of the light.
    #[test]
    fn glare_split_follows_the_lens() {
        for n in [512, 1024, 2048] {
            for starburst_size in [0.002, 0.004, 0.01] {
                let mut settings = LensFlare {
                    starburst_size,
                    ..default()
                };
                let region = image_region(n, SCREEN);
                let height = region.y as f32;
                let drawn = psf::effective_airy_radius(starburst_size * height) / height;
                for f_number in [8.0, 4.0] {
                    settings.f_number = f_number;
                    let split = GlareSplit::new(&settings, region);
                    // Spike energy beyond a radius scales with the pattern's size times its weight.
                    let diffraction = split.share * (1.0 - split.halo) * drawn;
                    assert!((diffraction / real_airy_fraction(f_number) - 1.0).abs() < 1e-4);
                    let halo = split.share * split.halo;
                    assert!((halo / settings.halo - 1.0).abs() < 1e-4);
                }
            }
        }
        let at_f8 = GlareSplit::new(&LensFlare::default(), image_region(1024, SCREEN)).share;
        assert!((0.02..0.04).contains(&at_f8), "{at_f8}");
    }

    /// A change that doesn't alter the kernel doesn't rebuild it.
    #[test]
    fn glare_key_holds_only_what_the_kernel_uses() {
        let region = image_region(1024, SCREEN);
        let key = |settings: &LensFlare| GlareKey::new(settings, 1024, region, None);
        let settings = LensFlare::default();
        let brighter = LensFlare {
            intensity: 3.0,
            ghost_intensity: 1.0,
            ..default()
        };
        assert!(key(&settings) == key(&brighter));
        let mut stopped_down = LensFlare {
            f_number: 16.0,
            ..default()
        };
        assert!(key(&settings) != key(&stopped_down));
        // Bloom has no lens.
        let bloom = LensFlare {
            glare: Glare::Bloom,
            ..default()
        };
        stopped_down.glare = Glare::Bloom;
        assert!(key(&bloom) == key(&stopped_down));
    }

    /// Every value comes back from [`pack_glare`] to within half a step, whichever channel it's in.
    #[test]
    fn packed_glare_unpacks() {
        let n = 4;
        let value = |i: usize| ((i * 37 % 101) as f32 / 50.0 - 1.0).clamp(-1.0, 1.0);
        let spectrum: Vec<[f32; 3]> = (0..n * n)
            .map(|i| [value(i), value(i + 5), value(i + 11)])
            .collect();
        for (i, [x, y]) in pack_glare(&spectrum, n).into_iter().enumerate() {
            let source = spectrum[(i % n) * n + i / n];
            // As in `glare_at`.
            let rgb = [x & 0x1fffff, y & 0x1fffff, (x >> 21) | ((y >> 21) << 11)];
            for c in 0..3 {
                let unpacked = rgb[c] as f64 / 1048575.0 - 1.0;
                assert!((unpacked - source[c] as f64).abs() < 5e-7, "{i} {c}");
            }
        }
    }

    /// Writes the default glare PSF for a 1920 x 1080 view, for checking the convolution against a
    /// reference and for the report's figures. `LF_EYE`, `LF_RES`, `LF_APERTURE=reflector`,
    /// `LF_ROUNDNESS`, `LF_HALO`, `LF_BLADES`, `LF_DUST` and `LF_FNUMBER` change its settings.
    /// `out/psf-<LF_TAG or n>.f32` holds `n`, the image region's width and height as little-endian
    /// u32, the fraction of light moved into glare as an f32, then `n * n` RGB f32 texels with the
    /// PSF's center at texel 0.
    #[test]
    #[ignore = "writes a file"]
    fn dump_psf() {
        let mut settings = if std::env::var("LF_EYE").is_ok() {
            LensFlare::human_eye()
        } else {
            LensFlare::default()
        };
        if let Some(v) = std::env::var("LF_RES").ok().and_then(|v| v.parse().ok()) {
            settings.resolution = v;
        }
        if std::env::var("LF_APERTURE").as_deref() == Ok("reflector") {
            settings.aperture = Aperture::reflector();
        }
        // Overrides, for comparing settings.
        let env = |key: &str| std::env::var(key).ok().and_then(|v| v.parse::<f32>().ok());
        if let Some(v) = env("LF_ROUNDNESS") {
            settings.aperture.roundness = v;
        }
        if let Some(v) = env("LF_HALO") {
            settings.halo = v;
        }
        if let Some(v) = env("LF_BLADES") {
            settings.aperture.blades = v as u32;
        }
        if let Some(v) = env("LF_DUST") {
            settings.aperture = settings.aperture.clone().with_dust(v);
        }
        if let Some(v) = env("LF_FNUMBER") {
            settings.f_number = v;
        }
        let n = fft_size(settings.resolution, 2048);
        let region = image_region(n, UVec2::new(1920, 1080));
        let key = GlareKey::new(&settings, n, region, None);
        let GlareSource::Lens {
            settings: glare, ..
        } = &key.source
        else {
            panic!("the default glare is a lens's");
        };
        let mut bytes = Vec::new();
        for v in [n, region.x, region.y] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        // The fraction of light that `LensFlare` moves into glare at these settings.
        bytes.extend_from_slice(&key.share(settings.intensity).to_le_bytes());
        bytes.extend_from_slice(bytemuck::cast_slice(&psf::glare_psf(glare, n as usize)));
        std::fs::create_dir_all("out").unwrap();
        let tag = std::env::var("LF_TAG").unwrap_or_else(|_| n.to_string());
        std::fs::write(format!("out/psf-{tag}.f32"), bytes).unwrap();
    }
}
