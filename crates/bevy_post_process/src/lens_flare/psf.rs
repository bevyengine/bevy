//! The lens's point spread function (PSF), and the convolution kernels built from it.

use alloc::sync::Arc;
use std::f32::consts::{PI, TAU};

use bevy_asset::Handle;
use bevy_image::Image;
use bevy_math::{ops, FloatPow, Vec2};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};

use crate::{
    bloom::Bloom,
    lens_flare::{lens::BlurRadius, mask::MaskPixels},
};

pub(crate) const REFERENCE_WAVELENGTH_NM: f32 = 550.0;

/// The opening that light enters the lens through. Diffraction at its edges makes the starburst,
/// and ghosts take the shape of its outline.
#[derive(Clone, Debug, PartialEq, Reflect)]
#[reflect(Debug, Default, Clone, PartialEq)]
pub struct Aperture {
    /// The number of iris blades. Fewer than 3 gives a round aperture.
    pub blades: u32,
    /// Counter-clockwise rotation of the iris, in radians. At `0.0`, one of its corners points
    /// right (`+x`).
    pub rotation: f32,
    /// How curved the blades are, from `0.0` (straight edges: a regular polygon) to `1.0` (a
    /// circle).
    pub roundness: f32,
    /// What blocks light within the outline. This shapes the glare, but not the ghosts.
    pub obstructions: Vec<Obstruction>,
    /// An image of the aperture, for shapes that [`obstructions`](Self::obstructions) can't draw.
    /// It covers the square around the outline. This shapes the glare, but not the ghosts.
    ///
    /// The linear luminance times the alpha scales the amplitude of the light, so a middle gray in
    /// an sRGB image lets about 5% of the light through. The image needs an uncompressed format,
    /// and [`RenderAssetUsages::MAIN_WORLD`](bevy_asset::RenderAssetUsages::MAIN_WORLD). Until it
    /// has loaded, or if it can't be read, the aperture is drawn without it. Large images can cause
    /// a hitch on the frame where they load or change.
    ///
    /// The aperture is drawn at most half as wide as
    /// [`LensFlare::resolution`](crate::lens_flare::LensFlare::resolution), and finer detail is
    /// averaged away. An image more than 8 times as wide as that is undersampled.
    pub mask: Option<Handle<Image>>,
}

/// Something that blocks light inside an [`Aperture`]. Lengths are relative to the radius of the
/// outline, and `+y` is up.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Debug, Clone, PartialEq)]
pub enum Obstruction {
    /// Specks and scratches on the front element, which add fine streaks and a faint haze.
    Dust {
        /// From `0.0` (clean) to `1.0`.
        amount: f32,
        /// Picks where the specks and scratches are.
        seed: u32,
    },
    /// A strip with round ends, such as a strut or an eyelash. It makes a streak perpendicular to
    /// itself.
    Line { start: Vec2, end: Vec2, width: f32 },
    /// An opaque disk, such as a telescope's secondary mirror.
    Disk { center: Vec2, radius: f32 },
    /// Lines from a radius of `inner` to the edge, such as the fibers of the eye's lens. They make
    /// a colored ring around a source.
    RadialLines {
        count: u32,
        inner: f32,
        /// The share of the circle the lines cover, from `0.0` to `1.0`.
        coverage: f32,
    },
}

impl Default for Aperture {
    fn default() -> Self {
        Self::iris(3)
    }
}

impl Aperture {
    /// Slightly curved blades, with a little dust on the front element.
    pub fn iris(blades: u32) -> Self {
        Self {
            blades,
            rotation: 0.0,
            roundness: 0.1,
            obstructions: vec![Obstruction::Dust {
                amount: 0.2,
                seed: 0,
            }],
            mask: None,
        }
    }

    /// The pupil of a human eye, with eyelashes, the fibers of the lens, and particles that scatter
    /// light into fine needles. Based on Ritschel et al. 2009, *Temporal Glare*:
    /// <https://doi.org/10.1111/j.1467-8659.2009.01357.x>
    pub fn human_pupil() -> Self {
        let mut obstructions = vec![
            Obstruction::RadialLines {
                count: 64,
                inner: 0.55,
                coverage: 0.25,
            },
            Obstruction::Dust {
                amount: 0.5,
                seed: 1,
            },
        ];
        let lashes = [
            (-0.7, 1.0, 0.15, 0.55),
            (-0.35, 1.0, -0.1, 0.8),
            (0.05, 1.0, 0.2, 0.65),
            (0.4, 1.0, -0.2, 0.9),
            (0.75, 1.0, 0.05, 0.5),
            (-0.45, -1.0, -0.15, 0.4),
            (0.3, -1.0, 0.1, 0.45),
        ];
        for (x, side, tilt, length) in lashes {
            let start = Vec2::new(x, side * 1.05);
            let end = start + Vec2::new(tilt, -side) * length;
            obstructions.push(Obstruction::Line {
                start,
                end,
                width: 0.025,
            });
        }
        Self {
            obstructions,
            ..Self::iris(0)
        }
    }

    /// A reflecting telescope, where the four vanes that hold the secondary mirror give stars four
    /// spikes.
    pub fn reflector() -> Self {
        let mut obstructions = vec![Obstruction::Disk {
            center: Vec2::ZERO,
            radius: 0.3,
        }];
        for (dx, dy) in [(1.0, 0.0), (0.0, 1.0)] {
            obstructions.push(Obstruction::Line {
                start: Vec2::new(-dx, -dy) * 1.1,
                end: Vec2::new(dx, dy) * 1.1,
                width: 0.015,
            });
        }
        Self {
            obstructions,
            ..Self::iris(0)
        }
    }

    pub(crate) fn outline_is_point_symmetric(&self) -> bool {
        self.blades < 3 || self.blades.is_multiple_of(2) || self.roundness >= 1.0
    }

    pub(crate) fn outline(&self) -> Self {
        Self {
            obstructions: Vec::new(),
            mask: None,
            ..self.clone()
        }
    }

    fn edge_radius(&self, theta: f32) -> f32 {
        let n = self.blades as f32;
        let sector = TAU / n;
        let local = (theta - self.rotation).rem_euclid(sector) - sector * 0.5;
        let polygon = ops::cos(PI / n) / ops::cos(local);
        polygon + (1.0 - polygon) * self.roundness.clamp(0.0, 1.0)
    }

    fn transmits(&self, p: Vec2) -> bool {
        p.length_squared() <= 1.0
            && (self.blades < 3 || p.length() <= self.edge_radius(ops::atan2(p.y, p.x)))
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        // SplitMix64: https://prng.di.unimi.it/splitmix64.c
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 40) as f32 / (1u64 << 24) as f32
    }
}

fn dust(amount: f32, seed: u32, scratch_width: f32) -> impl Iterator<Item = Obstruction> {
    const MOST_SPECKS: f32 = 160.0;
    const MOST_SCRATCHES: f32 = 10.0;
    let amount = amount.clamp(0.0, 1.0);
    let specks = (amount * MOST_SPECKS) as usize;
    let scratches = (amount * MOST_SCRATCHES) as usize;
    let mut rng = Rng(0x5EED ^ ((seed as u64) << 32));
    (0..specks + scratches).map(move |i| {
        if i < specks {
            let distance = rng.next().sqrt();
            let (sin, cos) = ops::sin_cos(-rng.next() * TAU);
            Obstruction::Disk {
                center: Vec2::new(cos, sin) * distance,
                // The product of two random numbers makes most specks small.
                radius: 0.004 + 0.02 * rng.next() * rng.next(),
            }
        } else {
            let center = Vec2::new(rng.next() * 2.0 - 1.0, 1.0 - rng.next() * 2.0);
            let (sin, cos) = ops::sin_cos(-rng.next() * PI);
            let half = Vec2::new(cos, sin) * (0.1 + 0.4 * rng.next());
            Obstruction::Line {
                start: center - half,
                end: center + half,
                width: scratch_width,
            }
        }
    })
}

fn blockers(aperture: &Aperture, texel: f32) -> Vec<Obstruction> {
    const SCRATCH_WIDTH: f32 = 0.003;
    let mut shapes = Vec::new();
    for obstruction in &aperture.obstructions {
        match *obstruction {
            Obstruction::Dust { amount, seed } => {
                // Thinner scratches would be drawn as dotted lines. Coverage along one varies by up
                // to 50% at a third of a texel, and by 8% at two texels.
                shapes.extend(dust(amount, seed, SCRATCH_WIDTH + 2.0 * texel));
            }
            shape => shapes.push(shape),
        }
    }
    shapes
}

fn blocks(shapes: &[Obstruction], p: Vec2) -> bool {
    shapes.iter().any(|shape| match *shape {
        Obstruction::Line { start, end, width } => {
            let along = end - start;
            let t = ((p - start).dot(along) / along.length_squared().max(1e-12)).clamp(0.0, 1.0);
            p.distance(start + along * t) < width * 0.5
        }
        Obstruction::Disk { center, radius } => p.distance(center) < radius,
        Obstruction::RadialLines {
            count,
            inner,
            coverage,
        } => {
            count > 0 && p.length() > inner && {
                let turns = ops::atan2(p.y, p.x) / TAU;
                (turns * count as f32).rem_euclid(1.0) < coverage.clamp(0.0, 1.0)
            }
        }
        Obstruction::Dust { .. } => false,
    })
}

/// Cooley-Tukey: <https://en.wikipedia.org/wiki/Cooley%E2%80%93Tukey_FFT_algorithm>
fn fft_columns(data: &mut [Vec2], rows: usize) {
    let width = data.len() / rows;
    for row in 0..rows {
        let reversed = row.reverse_bits() >> (usize::BITS - rows.ilog2());
        if row < reversed {
            let (before, after) = data.split_at_mut(reversed * width);
            before[row * width..][..width].swap_with_slice(&mut after[..width]);
        }
    }
    let mut half = 1;
    while half < rows {
        let twiddles: Vec<Vec2> = (0..half)
            .map(|k| {
                let (sin, cos) = ops::sin_cos(-PI * k as f32 / half as f32);
                Vec2::new(cos, sin)
            })
            .collect();
        for block in data.chunks_exact_mut(2 * half * width) {
            let (upper, lower) = block.split_at_mut(half * width);
            let pairs = upper
                .chunks_exact_mut(width)
                .zip(lower.chunks_exact_mut(width));
            for ((upper, lower), &twiddle) in pairs.zip(&twiddles) {
                for (a, b) in upper.iter_mut().zip(lower) {
                    let turned = twiddle.rotate(*b);
                    (*a, *b) = (*a + turned, *a - turned);
                }
            }
        }
        half *= 2;
    }
}

struct Grid {
    size: usize,
    /// Complex numbers, as `(real, imaginary)`.
    data: Vec<Vec2>,
}

impl Grid {
    fn new(size: usize) -> Self {
        Self {
            size,
            data: vec![Vec2::ZERO; size * size],
        }
    }

    /// [`fft_columns`] steps through whole rows at a time, in memory order. With the transposes,
    /// this is over twice as fast as transforming one row at a time (2048 x 2048).
    fn fft(&mut self) {
        for _ in 0..2 {
            fft_columns(&mut self.data, self.size);
            self.transpose();
        }
    }

    fn transpose(&mut self) {
        /// Blocks that fit in the cache save 6 ms per transform (1024 x 1024). On the web, building
        /// a kernel takes several of these within a frame.
        const BLOCK: usize = 16;
        let n = self.size;
        for top in (0..n).step_by(BLOCK) {
            for left in (top..n).step_by(BLOCK) {
                for y in top..(top + BLOCK).min(n) {
                    for x in left.max(y + 1)..(left + BLOCK).min(n) {
                        self.data.swap(y * n + x, x * n + y);
                    }
                }
            }
        }
    }
}

fn rasterize(n: usize, radius: f32, transmission: impl Fn(Vec2) -> f32) -> Grid {
    /// Per axis. With one sample, the aliased edge brightens the streaks.
    const SUBSAMPLES: usize = 4;
    let offsets: [f32; SUBSAMPLES] =
        std::array::from_fn(|i| (i as f32 + 0.5) / SUBSAMPLES as f32 - 0.5);
    let reach = radius + 1.0;
    let mut grid = Grid::new(n);
    for y in 0..n {
        let py = wrapped(y, n);
        if py.abs() > reach {
            continue;
        }
        for x in 0..n {
            let px = wrapped(x, n);
            if px.abs() > reach {
                continue;
            }
            let mut sum = 0.0;
            for dy in offsets {
                for dx in offsets {
                    sum += transmission(Vec2::new(px + dx, -(py + dy)) / radius);
                }
            }
            grid.data[y * n + x].x = sum / (SUBSAMPLES * SUBSAMPLES) as f32;
        }
    }
    grid
}

fn normalize<T>(texels: &mut [T], channel: impl Fn(&mut T) -> &mut f32) {
    let sum: f64 = texels.iter_mut().map(|t| *channel(t) as f64).sum();
    let sum = sum as f32;
    if sum.is_normal() {
        for texel in texels {
            *channel(texel) /= sum;
        }
    } else {
        // Convolving with an impulse leaves the image unchanged.
        for (i, texel) in texels.iter_mut().enumerate() {
            *channel(texel) = if i == 0 { 1.0 } else { 0.0 };
        }
    }
}

fn wrapped(i: usize, n: usize) -> f32 {
    if i < n / 2 {
        i as f32
    } else {
        i as f32 - n as f32
    }
}

fn wrapped_distance(x: usize, y: usize, n: usize) -> f32 {
    (wrapped(x, n).squared() + wrapped(y, n).squared()).sqrt()
}

fn mirrored(x: usize, y: usize, n: usize) -> usize {
    ((n - y) % n) * n + (n - x) % n
}

fn sample_wrapped(image: &[f32], n: usize, x: f32, y: f32) -> f32 {
    // Casting a negative float straight to `usize` gives 0.
    let wrap = |v: f32| v as isize as usize & (n - 1);
    bilinear(Vec2::new(x, y), |x, y| image[wrap(y) * n + wrap(x)])
}

pub(crate) fn bilinear(p: Vec2, at: impl Fn(f32, f32) -> f32) -> f32 {
    let low = p.floor();
    let t = p - low;
    let top = at(low.x, low.y) * (1.0 - t.x) + at(low.x + 1.0, low.y) * t.x;
    let bottom = at(low.x, low.y + 1.0) * (1.0 - t.x) + at(low.x + 1.0, low.y + 1.0) * t.x;
    top * (1.0 - t.y) + bottom * t.y
}

/// CIE 1931 2° color matching functions, from the multi-lobe Gaussian fit of Wyman, Sloan and
/// Shirley, *Simple Analytic Approximations to the CIE XYZ Color Matching Functions* (JCGT 2013).
fn cie_xyz(wavelength: f32) -> [f32; 3] {
    let g = |x: f32, mu: f32, s1: f32, s2: f32| {
        let t = (x - mu) / if x < mu { s1 } else { s2 };
        ops::exp(-0.5 * t * t)
    };
    let l = wavelength;
    [
        1.056 * g(l, 599.8, 37.9, 31.0) + 0.362 * g(l, 442.0, 16.0, 26.7)
            - 0.065 * g(l, 501.1, 20.4, 26.2),
        0.821 * g(l, 568.8, 46.9, 40.5) + 0.286 * g(l, 530.9, 16.3, 31.1),
        1.217 * g(l, 437.0, 11.8, 36.0) + 0.681 * g(l, 459.0, 26.0, 13.8),
    ]
}

/// The matrix from XYZ to linear sRGB is from IEC 61966-2-1.
fn wavelength_rgb(wavelength: f32) -> [f32; 3] {
    let [x, y, z] = cie_xyz(wavelength);
    [
        (3.2406 * x - 1.5372 * y - 0.4986 * z).max(0.0),
        (-0.9689 * x + 1.8758 * y + 0.0415 * z).max(0.0),
        (0.0557 * x - 0.2040 * y + 1.0570 * z).max(0.0),
    ]
}

#[derive(Clone, PartialEq)]
pub(crate) struct GlareSettings {
    pub aperture: Aperture,
    /// In texels, at [`REFERENCE_WAVELENGTH_NM`].
    pub airy_radius: f32,
    pub halo_share_of_glare: f32,
    pub mask: Option<Arc<MaskPixels>>,
}

/// In `wavelength / diameter`, from the [Airy pattern](https://en.wikipedia.org/wiki/Airy_disk).
pub(crate) const AIRY_ZERO: f32 = 1.22;

/// A smaller pattern needs an aperture over half the grid wide, which would alias.
const MIN_AIRY_RADIUS: f32 = 2.0 * AIRY_ZERO;

pub(crate) fn effective_airy_radius(airy_radius: f32) -> f32 {
    airy_radius.max(MIN_AIRY_RADIUS)
}

/// `(sigma, weight)`, with `sigma` relative to the image's height. Fitted to a simulation of the
/// mip chain of [`Bloom::NATURAL`], within 2.4%.
pub(crate) const BLOOM_GAUSSIANS: [(f32, f32); 14] = [
    (0.002222, 0.295178),
    (0.003143, 0.087321),
    (0.006285, 0.164641),
    (0.008889, 0.033751),
    (0.012571, 0.055219),
    (0.017778, 0.073206),
    (0.025142, 0.020581),
    (0.035556, 0.054771),
    (0.050283, 0.025788),
    (0.071111, 0.017536),
    (0.100566, 0.048759),
    (0.142222, 0.000286),
    (0.284444, 0.117606),
    (0.402265, 0.038663),
];

pub(crate) const BLOOM_INTENSITY: f32 = Bloom::NATURAL.intensity;

pub(crate) fn gaussian_kernel(
    gaussians: &[(f32, f32)],
    texels_per_height: f32,
    n: usize,
) -> Vec<[f32; 3]> {
    /// The narrowest Gaussians can be under a texel wide.
    const SUBSAMPLES: usize = 8;
    let total: f32 = gaussians.iter().map(|(_, weight)| weight).sum();
    let mut spectrum = vec![0.0; n * n];
    for &(sigma, weight) in gaussians {
        let sigma = sigma * texels_per_height;
        let mut row: Vec<Vec2> = (0..n)
            .map(|x| {
                let d = wrapped(x, n);
                let sum: f32 = (0..SUBSAMPLES)
                    .map(|s| {
                        let t = d + (s as f32 + 0.5) / SUBSAMPLES as f32 - 0.5;
                        ops::exp(-t * t / (2.0 * sigma * sigma))
                    })
                    .sum();
                Vec2::new(sum, 0.0)
            })
            .collect();
        normalize(&mut row, |c| &mut c.x);
        fft_columns(&mut row, n);
        for (y, values) in spectrum.chunks_exact_mut(n).enumerate() {
            for (value, column) in values.iter_mut().zip(&row) {
                *value += weight / total * row[y].x * column.x;
            }
        }
    }
    spectrum.into_iter().map(|v| [v; 3]).collect()
}

pub(crate) fn glare_kernel(settings: &GlareSettings, n: usize) -> Vec<[f32; 3]> {
    spectrum_of_symmetric(&glare_psf(settings, n), n)
}

fn glare_psf(settings: &GlareSettings, n: usize) -> Vec<[f32; 3]> {
    let mut psf = spectral_sum(&diffraction_pattern(settings, n), n);
    for y in 0..n {
        for x in 0..n {
            let fade = edge_fade(wrapped_distance(x, y, n), n);
            for value in &mut psf[y * n + x] {
                *value *= fade;
            }
        }
    }
    for c in 0..3 {
        normalize(&mut psf, |texel| &mut texel[c]);
    }
    let halo = settings.halo_share_of_glare.clamp(0.0, 1.0);
    for (texel, h) in psf.iter_mut().zip(halo_profile(settings.airy_radius, n)) {
        for value in texel {
            *value = (1.0 - halo) * *value + halo * h;
        }
    }
    psf
}

/// Fraunhofer diffraction, from Goodman, *Introduction to Fourier Optics*, chapter 4.
fn diffraction_pattern(settings: &GlareSettings, n: usize) -> Vec<f32> {
    let aperture = &settings.aperture;
    let diameter = AIRY_ZERO * n as f32 / effective_airy_radius(settings.airy_radius);
    let radius = diameter * 0.5;
    let shapes = blockers(aperture, 1.0 / radius);
    let mut pupil = rasterize(n, radius, |p| {
        if !aperture.transmits(p) || blocks(&shapes, p) {
            return 0.0;
        }
        settings.mask.as_ref().map_or(1.0, |mask| mask.sample(p))
    });
    pupil.fft();
    pupil.data.iter().map(|c| c.length_squared()).collect()
}

/// Diffraction patterns scale with the wavelength, so a single one is enough for all colors. From
/// Ritschel et al. 2009, *Temporal Glare*: <https://doi.org/10.1111/j.1467-8659.2009.01357.x>
fn spectral_sum(pattern: &[f32], n: usize) -> Vec<[f32; 3]> {
    /// With 8, the copies are far enough apart to double the error in the colors.
    const WAVELENGTHS: usize = 16;
    const FIRST_WAVELENGTH_NM: f32 = 410.0;
    const WAVELENGTH_STEP_NM: f32 = 20.0;
    let mut psf = vec![[0.0f32; 3]; n * n];
    for i in 0..WAVELENGTHS {
        let wavelength = FIRST_WAVELENGTH_NM + WAVELENGTH_STEP_NM * i as f32;
        let weight = wavelength_rgb(wavelength);
        let s = REFERENCE_WAVELENGTH_NM / wavelength;
        for y in 0..=n / 2 {
            let py = wrapped(y, n) * s;
            for x in 0..n {
                // [`edge_fade`] is zero here.
                if wrapped_distance(x, y, n) >= n as f32 * 0.5 {
                    continue;
                }
                // Scaling the pattern by `1 / s` spreads its light over `1 / s²` times the area.
                let value = sample_wrapped(pattern, n, wrapped(x, n) * s, py) * s * s;
                for (sum, weight) in psf[y * n + x].iter_mut().zip(weight) {
                    *sum += value * weight;
                }
            }
        }
    }
    // The aperture is real-valued, so its pattern is point symmetric, and half of it is enough.
    for y in n / 2 + 1..n {
        for x in 0..n {
            psf[y * n + x] = psf[mirrored(x, y, n)];
        }
    }
    psf
}

const HALO_FALLOFF: f32 = 2.5;

fn halo_profile(airy_radius: f32, n: usize) -> Vec<f32> {
    /// The radius can be 0.
    const MIN_CORE: f32 = 0.25;
    /// Without supersampling the core, the strength of the halo would depend on the grid.
    const SUPERSAMPLED_RADIUS: f32 = 8.0;
    const SUBSAMPLES: usize = 16;
    let core = airy_radius.max(MIN_CORE);
    let halo_at = |r_squared: f32| ops::powf(1.0 + r_squared / core.squared(), -0.5 * HALO_FALLOFF);
    let average_at = |x: f32, y: f32| {
        let mut sum = 0.0;
        for i in 0..SUBSAMPLES * SUBSAMPLES {
            let offset = |i: usize| (i as f32 + 0.5) / SUBSAMPLES as f32 - 0.5;
            let (dx, dy) = (offset(i % SUBSAMPLES), offset(i / SUBSAMPLES));
            sum += halo_at((x + dx).squared() + (y + dy).squared());
        }
        sum / (SUBSAMPLES * SUBSAMPLES) as f32
    };
    let mut halo = Vec::with_capacity(n * n);
    for y in 0..n {
        for x in 0..n {
            let r = wrapped_distance(x, y, n);
            let value = if r < SUPERSAMPLED_RADIUS {
                average_at(wrapped(x, n), wrapped(y, n))
            } else {
                halo_at(r.squared())
            };
            halo.push(value * edge_fade(r, n));
        }
    }
    normalize(&mut halo, |v| v);
    halo
}

/// Avoids a visible edge where the PSF would wrap around the grid.
fn edge_fade(r: f32, n: usize) -> f32 {
    const START: f32 = 0.8;
    let t = ((r / (n as f32 * 0.5) - START) / (1.0 - START)).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

fn spectrum_of_symmetric(image: &[[f32; 3]], n: usize) -> Vec<[f32; 3]> {
    let mut rg = Grid::new(n);
    let mut b = Grid::new(n);
    for (i, texel) in image.iter().enumerate() {
        rg.data[i] = Vec2::new(texel[0], texel[1]);
        b.data[i] = Vec2::new(texel[2], 0.0);
    }
    rg.fft();
    b.fft();
    // The spectrum of a symmetric image is real, so red and green are simply the two parts.
    rg.data
        .iter()
        .zip(&b.data)
        .map(|(rg, b)| [rg.x, rg.y, b.x])
        .collect()
}

/// The taper in [`disk_kernels`] softens edges by 0.8 texels of this grid. The thresholds keep that
/// under 6% of the radius, for radii over 27. Must match `BLUR_GRID_DIVISORS` in kernels.rs.
pub(crate) fn blur_grid_size(radius: f32, n: usize) -> usize {
    if radius >= 108.0 {
        n / 8
    } else if radius >= 54.0 {
        n / 4
    } else {
        n / 2
    }
}

pub(crate) struct DiskKernel {
    pub grid_size: usize,
    /// Complex numbers, as `(real, imaginary)`, in columns.
    pub spectrum: Vec<Vec2>,
}

pub(crate) fn disk_kernels(aperture: &Aperture, radii: &[BlurRadius], n: usize) -> Vec<DiskKernel> {
    radii
        .iter()
        .map(|blur| {
            let radius = blur.texels;
            let mut disk = rasterize(n, radius, |p| f32::from(aperture.transmits(p)));
            normalize(&mut disk.data, |c| &mut c.x);
            disk.fft();
            let h = blur_grid_size(radius, n);
            // Without a taper, cutting off the spectrum adds ripples, which give ghosts dotted
            // edges. Its width must match `SOFT_EDGE` in uniforms.rs.
            let sigma = h as f32 / 5.0;
            let taper = |k: f32| ops::exp(-0.5 * (k / sigma).squared());
            let at = |i: usize| (if i < h / 2 { i } else { i + n - h }, taper(wrapped(i, h)));
            let mut spectrum = Vec::with_capacity(h * h);
            for x in 0..h {
                let (fx, wx) = at(x);
                for y in 0..h {
                    let (fy, wy) = at(y);
                    let value = disk.data[fy * n + fx] * wx * wy;
                    spectrum.push(if blur.rotated_180 {
                        Vec2::new(value.x, -value.y)
                    } else {
                        value
                    });
                }
            }
            DiskKernel {
                grid_size: h,
                spectrum,
            }
        })
        .collect()
}
