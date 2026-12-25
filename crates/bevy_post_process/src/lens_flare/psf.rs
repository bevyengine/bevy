//! The lens's point spread function (PSF), and the convolution kernels built from it.
//!
//! Everything here runs on the CPU when settings change, never per frame. The results are the
//! frequency-domain kernels the GPU multiplies the image's spectrum by.
//!
//! The PSF is Fraunhofer diffraction at the aperture: the far field of the pupil is its Fourier
//! transform, and the intensity is its squared magnitude (Goodman, *Introduction to Fourier
//! Optics*, ch. 4). One monochrome pattern is computed at a reference wavelength; the pattern at
//! another wavelength is the same pattern scaled by `λ / λ₀`, so the spectral PSF is a weighted
//! sum of rescaled copies (Ritschel et al. 2009, *Temporal Glare*). The weights are the CIE 1931
//! color matching functions converted to linear sRGB, so white light keeps its color.

use std::f32::consts::{PI, TAU};

use bevy_asset::Handle;
use bevy_image::Image;
use bevy_math::{ops, FloatPow, Vec2};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use rustfft::{num_complex::Complex32, Fft, FftPlanner};

use crate::lens_flare::mask::MaskKey;

/// The wavelength the monochrome pattern is computed at, in nanometers.
const REFERENCE_WAVELENGTH: f32 = 550.0;

/// The shape of the lens's aperture: the iris, and anything in or in front of it that blocks
/// light. Diffraction at its edges makes the starburst, and out-of-focus ghosts take its outline.
///
/// The outline is a polygon of [`blades`](Self::blades) or a circle, and
/// [`obstructions`](Self::obstructions) are drawn over it: dust, struts, the lashes and lens
/// fibers of an eye, or anything else built from [`Obstruction`]s.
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
    /// What blocks light within the outline, drawn in aperture units: the outline's corners are
    /// at radius 1, and `+y` is up. They shape the glare; ghosts keep the outline.
    pub obstructions: Vec<Obstruction>,
    /// An image over the whole aperture, read as how much of each spot is open: white is open,
    /// black or transparent is opaque, and gray is partly covered, as at the smooth edge of a
    /// shape. It covers the square around the outline, top up. Use it for shapes the outline and
    /// obstructions can't draw, such as a painted iris or scanned dust. It shapes the glare;
    /// ghosts keep the outline.
    ///
    /// The open share is the image's linear luminance times its alpha, so a middle gray in an sRGB
    /// image is about 22% open. The image needs an uncompressed format, and its pixels kept on the
    /// CPU (the default for loaded images). Until it has loaded, or if it can't be read, the
    /// aperture is drawn without it.
    ///
    /// The aperture is drawn half as wide as the FFT grid: 512 texels across at the default
    /// [`resolution`](crate::lens_flare::LensFlare::resolution) of `1024`. A larger starburst makes it smaller.
    /// Finer detail in the image is averaged away. An image more than 8 times as wide as the drawn
    /// aperture has pixels that are never read. That limit is 4096 pixels at the default resolution,
    /// 2048 at `512` and 8192 at `2048`.
    pub mask: Option<Handle<Image>>,
}

/// Something that blocks light inside an [`Aperture`], in aperture units (radius 1, `+y` up).
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Debug, Clone, PartialEq)]
pub enum Obstruction {
    /// Specks of dust and fine scratches on the front element. They scatter a little light into
    /// fine streaks and a faint haze around sources.
    Dust {
        /// How much dust there is, from `0.0` (clean) to `1.0`.
        amount: f32,
        /// Picks where the specks and scratches are.
        seed: u32,
    },
    /// An opaque straight strip with round ends: a strut, a wire, an eyelash. Diffraction at its
    /// long edges spreads light into a streak across it.
    Line {
        /// Where the strip starts.
        start: Vec2,
        /// Where the strip ends.
        end: Vec2,
        /// How wide the strip is.
        width: f32,
    },
    /// An opaque disk, such as a telescope's secondary mirror.
    Disk {
        /// The disk's center.
        center: Vec2,
        /// The disk's radius.
        radius: f32,
    },
    /// Thin opaque lines pointing outwards to the edge: a radial grating, which spreads light
    /// into a colored ring around a source, as the fibers of the eye's lens do.
    RadialLines {
        /// How many lines there are, evenly spaced around the circle.
        count: u32,
        /// The radius the lines start at.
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
    /// A camera iris of `blades` slightly curved blades, with a little dust on the front
    /// element.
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

    /// The pupil of a human eye: round, with eyelashes hanging across its top and rising
    /// across its bottom, the radial fibers of the crystalline lens near its edge, and
    /// particles in the eye that scatter light into fine needles (Ritschel et al. 2009).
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
        // A few lashes from each lid, tilted a little this way and that.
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
            blades: 0,
            rotation: 0.0,
            roundness: 1.0,
            obstructions,
            mask: None,
        }
    }

    /// A reflecting telescope's aperture: a circle, the shadow of the secondary mirror in its
    /// center, and the four vanes that hold it, which make the familiar four-spiked stars.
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
            blades: 0,
            rotation: 0.0,
            roundness: 1.0,
            obstructions,
            mask: None,
        }
    }

    /// Sets the amount of dust, replacing any there is. The new dust keeps the seed of the first
    /// it replaces.
    pub fn with_dust(mut self, amount: f32) -> Self {
        let seed = self.obstructions.iter().find_map(|o| match o {
            Obstruction::Dust { seed, .. } => Some(*seed),
            _ => None,
        });
        self.obstructions
            .retain(|o| !matches!(o, Obstruction::Dust { .. }));
        if amount > 0.0 {
            self.obstructions.push(Obstruction::Dust {
                amount,
                seed: seed.unwrap_or(0),
            });
        }
        self
    }

    /// Whether the outline looks different after half a turn, as one with an odd number of blades
    /// does.
    pub(crate) fn turn_shows(&self) -> bool {
        self.blades >= 3 && self.blades % 2 == 1 && self.roundness < 1.0
    }

    /// The aperture's outline alone: the shape that blurs out-of-focus ghosts.
    pub(crate) fn outline(&self) -> Self {
        Self {
            blades: self.blades,
            rotation: self.rotation,
            roundness: self.roundness,
            obstructions: Vec::new(),
            mask: None,
        }
    }

    /// The radius of the aperture's edge at polar angle `theta`, counter-clockwise from `+x`, for
    /// an aperture of radius 1 at its corners.
    fn edge_radius(&self, theta: f32) -> f32 {
        if self.blades < 3 {
            return 1.0;
        }
        let n = self.blades as f32;
        let sector = TAU / n;
        // Distance from the center to a straight edge, at this angle within the edge's sector.
        let local = (theta - self.rotation).rem_euclid(sector) - sector * 0.5;
        let polygon = ops::cos(PI / n) / ops::cos(local);
        polygon + (1.0 - polygon) * self.roundness.clamp(0.0, 1.0)
    }

    /// Whether the outline lets light through at `p`, ignoring obstructions.
    fn transmits(&self, p: Vec2) -> bool {
        p.length() <= self.edge_radius(ops::atan2(p.y, p.x))
    }
}

/// A small deterministic random number generator, so the dust pattern is the same every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// An opaque speck of dust, in aperture units.
struct Speck {
    center: Vec2,
    radius: f32,
}

/// A thin straight scratch, in aperture units.
struct Scratch {
    center: Vec2,
    direction: Vec2,
    half_length: f32,
}

/// The specks and scratches of an [`Obstruction::Dust`].
struct Dust {
    specks: Vec<Speck>,
    scratches: Vec<Scratch>,
}

impl Dust {
    /// How many specks and scratches there are at an amount of 1.
    const MOST_SPECKS: f32 = 160.0;
    const MOST_SCRATCHES: f32 = 10.0;

    fn new(amount: f32, seed: u32) -> Self {
        let amount = amount.clamp(0.0, 1.0);
        let mut rng = Rng(0x5EED ^ ((seed as u64) << 32));
        // Specks are spread evenly over the disk. The product of two random numbers makes most of
        // them small: the radii are 0.4% to 2.4% of the aperture's.
        let specks = (0..(amount * Self::MOST_SPECKS) as usize)
            .map(|_| {
                let distance = rng.next().sqrt();
                let (sin, cos) = ops::sin_cos(-rng.next() * TAU);
                Speck {
                    center: Vec2::new(cos, sin) * distance,
                    radius: 0.004 + 0.02 * rng.next() * rng.next(),
                }
            })
            .collect();
        // Scratches lie anywhere, at any angle, and are 10% to 50% of the aperture's width long.
        let scratches = (0..(amount * Self::MOST_SCRATCHES) as usize)
            .map(|_| {
                let center = Vec2::new(rng.next() * 2.0 - 1.0, 1.0 - rng.next() * 2.0);
                let (sin, cos) = ops::sin_cos(-rng.next() * PI);
                Scratch {
                    center,
                    direction: Vec2::new(cos, sin),
                    half_length: 0.1 + 0.4 * rng.next(),
                }
            })
            .collect();
        Self { specks, scratches }
    }

    fn blocks(&self, p: Vec2, scratch_half_width: f32) -> bool {
        self.specks
            .iter()
            .any(|speck| p.distance_squared(speck.center) < speck.radius.squared())
            || self.scratches.iter().any(|scratch| {
                let offset = p - scratch.center;
                offset.dot(scratch.direction).abs() < scratch.half_length
                    && scratch.direction.perp_dot(offset).abs() < scratch_half_width
            })
    }
}

/// An aperture's obstructions, ready to test points against.
struct Blockers {
    dust: Vec<Dust>,
    scratch_half_width: f32,
    /// Every obstruction but the dust.
    shapes: Vec<Obstruction>,
}

impl Blockers {
    /// `texel` is the size of the pupil grid's texels in aperture units. Scratches are thinner
    /// than most grids can show, so they are drawn at least a texel to each side of their center,
    /// which keeps them unbroken.
    fn new(aperture: &Aperture, texel: f32) -> Self {
        const SCRATCH_HALF_WIDTH: f32 = 0.0015;
        let mut dust = Vec::new();
        let mut shapes = Vec::new();
        for obstruction in &aperture.obstructions {
            match *obstruction {
                Obstruction::Dust { amount, seed } => dust.push(Dust::new(amount, seed)),
                other => shapes.push(other),
            }
        }
        Self {
            dust,
            scratch_half_width: SCRATCH_HALF_WIDTH + texel,
            shapes,
        }
    }

    /// Whether `p` is blocked.
    fn blocks(&self, p: Vec2) -> bool {
        let in_shape = |shape: &Obstruction| match *shape {
            Obstruction::Line { start, end, width } => {
                let along = end - start;
                let t =
                    ((p - start).dot(along) / along.length_squared().max(1e-12)).clamp(0.0, 1.0);
                p.distance(start + along * t) < width * 0.5
            }
            Obstruction::Disk { center, radius } => p.distance(center) < radius,
            Obstruction::RadialLines {
                count,
                inner,
                coverage,
            } => {
                let turns = ops::atan2(p.y, p.x) / TAU;
                count > 0
                    && p.length() > inner
                    && (turns * count as f32).rem_euclid(1.0) < coverage.clamp(0.0, 1.0)
            }
            Obstruction::Dust { .. } => false,
        };
        self.dust
            .iter()
            .any(|dust| dust.blocks(p, self.scratch_half_width))
            || self.shapes.iter().any(in_shape)
    }
}

/// A square complex image, stored row by row.
struct Grid {
    size: usize,
    data: Vec<Complex32>,
}

impl Grid {
    fn new(size: usize) -> Self {
        Self {
            size,
            data: vec![Complex32::default(); size * size],
        }
    }

    /// In-place 2D FFT: every row, then every column.
    fn fft(&mut self, fft: &dyn Fft<f32>) {
        let n = self.size;
        let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
        fft.process_with_scratch(&mut self.data, &mut scratch);
        let mut column = vec![Complex32::default(); n];
        for x in 0..n {
            for y in 0..n {
                column[y] = self.data[y * n + x];
            }
            fft.process_with_scratch(&mut column, &mut scratch);
            for y in 0..n {
                self.data[y * n + x] = column[y];
            }
        }
    }
}

/// Draws an aperture of `radius` texels, centered on texel 0 of a wrapped `n` by `n` grid.
/// `transmission` gives the light let through at a point in aperture units (radius 1, `+y` up).
/// Each texel is its average over a grid of points.
fn rasterize(n: usize, radius: f32, transmission: impl Fn(Vec2) -> f32) -> Grid {
    /// Points along each side of a texel.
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
                    // The grid's rows run down the image.
                    sum += transmission(Vec2::new(px + dx, -(py + dy)) / radius);
                }
            }
            grid.data[y * n + x].re = sum / (SUBSAMPLES * SUBSAMPLES) as f32;
        }
    }
    grid
}

/// Scales one channel of a wrapped image to sum to 1, so that convolving with it conserves energy.
/// `channel` picks the channel out of a texel. A channel with nothing in it, such as the light
/// through an aperture that blocks everything, becomes a unit impulse, which leaves the image as it
/// is.
fn normalize<T>(texels: &mut [T], channel: impl Fn(&mut T) -> &mut f32) {
    let sum: f64 = texels.iter_mut().map(|t| *channel(t) as f64).sum();
    let sum = sum as f32;
    if sum.is_normal() {
        for texel in texels {
            *channel(texel) /= sum;
        }
    } else {
        for (i, texel) in texels.iter_mut().enumerate() {
            *channel(texel) = if i == 0 { 1.0 } else { 0.0 };
        }
    }
}

/// Signed distance from `i` to the origin of a wrapped (periodic) axis of length `n`.
fn wrapped(i: usize, n: usize) -> f32 {
    if i < n / 2 {
        i as f32
    } else {
        i as f32 - n as f32
    }
}

/// Distance of texel `(x, y)` from texel 0 of a wrapped `n` by `n` grid.
fn wrapped_distance(x: usize, y: usize, n: usize) -> f32 {
    (wrapped(x, n).squared() + wrapped(y, n).squared()).sqrt()
}

/// The index of the texel opposite `(x, y)` through texel 0 of a wrapped `n` by `n` grid.
fn mirrored(x: usize, y: usize, n: usize) -> usize {
    ((n - y) % n) * n + (n - x) % n
}

/// Bilinear lookup in a wrapped real image, at signed coordinates.
fn sample_wrapped(image: &[f32], n: usize, x: f32, y: f32) -> f32 {
    let half = (n / 2) as f32;
    if x.abs() >= half - 1.0 || y.abs() >= half - 1.0 {
        return 0.0;
    }
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let at = |dx: f32, dy: f32| {
        let xi = (x0 + dx).rem_euclid(n as f32) as usize;
        let yi = (y0 + dy).rem_euclid(n as f32) as usize;
        image[yi * n + xi]
    };
    let top = at(0.0, 0.0) * (1.0 - fx) + at(1.0, 0.0) * fx;
    let bottom = at(0.0, 1.0) * (1.0 - fx) + at(1.0, 1.0) * fx;
    top * (1.0 - fy) + bottom * fy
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

/// The linear sRGB weight of each wavelength, from an equal-energy spectrum.
fn wavelength_rgb(wavelength: f32) -> [f32; 3] {
    let [x, y, z] = cie_xyz(wavelength);
    [
        (3.2406 * x - 1.5372 * y - 0.4986 * z).max(0.0),
        (-0.9689 * x + 1.8758 * y + 0.0415 * z).max(0.0),
        (0.0557 * x - 0.2040 * y + 1.0570 * z).max(0.0),
    ]
}

/// Settings that determine the glare kernel.
#[derive(Clone, PartialEq)]
pub(crate) struct GlareSettings {
    pub aperture: Aperture,
    /// The radius of the diffraction pattern's central disk at 550 nm, in texels of the FFT
    /// grid. Larger values make the starburst larger.
    pub airy_radius: f32,
    /// The fraction of the glare that is a smooth halo rather than diffraction.
    pub halo: f32,
    /// The pixels of [`Aperture::mask`], once loaded.
    pub mask: MaskKey,
}

/// The radius of the first dark ring of a circular aperture's pattern on an `n` grid, times the
/// aperture's diameter over `n`: the first zero of the Airy pattern.
const AIRY_ZERO: f32 = 1.22;

/// The smallest the pattern's central disk can be drawn, in texels. The aperture is then half the
/// grid wide. A wider one would alias, since its pattern has detail finer than the texels.
const MIN_AIRY_RADIUS: f32 = 2.0 * AIRY_ZERO;

/// The radius the diffraction pattern's central disk is drawn at, in texels, for a requested
/// radius.
pub(crate) fn effective_airy_radius(airy_radius: f32) -> f32 {
    airy_radius.max(MIN_AIRY_RADIUS)
}

/// The blur of Bevy's `Bloom::NATURAL`, as a sum of Gaussians `(sigma, weight)`, with `sigma` a
/// fraction of the image's height. Bloom blurs through a chain of mips whose first is 512 texels
/// tall at any screen size, so its blur scales with the screen's height. This is a fit, within 2.4%,
/// to that chain simulated from Bevy's shaders without its firefly weighting.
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

/// The share of the image Bevy's `Bloom::NATURAL` replaces with its blur.
pub(crate) const BLOOM_INTENSITY: f32 = 0.15;

/// The spectrum of a sum of Gaussians `(sigma, weight)` on an `n` by `n` grid, in the layout of
/// [`glare_kernel`]. The sigmas are fractions of the image's height, and `texels_per_height` is that
/// height in grid texels. Each Gaussian is averaged over each texel and normalized on the grid, so
/// ones narrower than a texel become a single texel. The sum is scaled to unit energy.
pub(crate) fn gaussian_kernel(
    gaussians: &[(f32, f32)],
    texels_per_height: f32,
    n: usize,
) -> Vec<[f32; 3]> {
    /// Points along each side of a texel.
    const SUBSAMPLES: usize = 8;
    let mut grid = Grid::new(n);
    for &(sigma, weight) in gaussians {
        let sigma = sigma * texels_per_height;
        let mut row: Vec<f32> = (0..n)
            .map(|x| {
                let d = wrapped(x, n);
                (0..SUBSAMPLES)
                    .map(|s| {
                        let t = d + (s as f32 + 0.5) / SUBSAMPLES as f32 - 0.5;
                        ops::exp(-t * t / (2.0 * sigma * sigma))
                    })
                    .sum()
            })
            .collect();
        normalize(&mut row, |v| v);
        for y in 0..n {
            for x in 0..n {
                grid.data[y * n + x].re += weight * row[x] * row[y];
            }
        }
    }
    normalize(&mut grid.data, |c| &mut c.re);
    grid.fft(&*FftPlanner::new().plan_fft_forward(n));
    grid.data.iter().map(|c| [c.re; 3]).collect()
}

/// The glare kernel for an `n` by `n` FFT grid: the spectrum of [`glare_psf`], one `[r, g, b]` per
/// frequency, row by row. The PSF is symmetric about its center, so its spectrum is real.
pub(crate) fn glare_kernel(settings: &GlareSettings, n: usize) -> Vec<[f32; 3]> {
    real_spectrum(&glare_psf(settings, n), n)
}

/// The glare's PSF on an `n` by `n` grid, one `[r, g, b]` per texel, row by row, wrapped so that its
/// center is at texel 0. Each channel sums to 1.
pub(crate) fn glare_psf(settings: &GlareSettings, n: usize) -> Vec<[f32; 3]> {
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
    let halo = settings.halo.clamp(0.0, 1.0);
    for (texel, h) in psf.iter_mut().zip(halo_profile(settings.airy_radius, n)) {
        for value in texel {
            *value = (1.0 - halo) * *value + halo * h;
        }
    }
    psf
}

/// The diffraction pattern of the aperture at [`REFERENCE_WAVELENGTH`], in any unit.
fn diffraction_pattern(settings: &GlareSettings, n: usize) -> Vec<f32> {
    let aperture = &settings.aperture;
    let diameter = AIRY_ZERO * n as f32 / effective_airy_radius(settings.airy_radius);
    let radius = diameter * 0.5;
    let blockers = Blockers::new(aperture, 1.0 / radius);
    let mut pupil = rasterize(n, radius, |p| {
        if !aperture.transmits(p) || blockers.blocks(p) {
            return 0.0;
        }
        settings.mask.0.as_ref().map_or(1.0, |mask| mask.sample(p))
    });
    pupil.fft(&*FftPlanner::new().plan_fft_forward(n));
    pupil.data.iter().map(Complex32::norm_sqr).collect()
}

/// The pattern in linear sRGB: the sum of copies of the monochrome `pattern`, each scaled to its
/// wavelength.
fn spectral_sum(pattern: &[f32], n: usize) -> Vec<[f32; 3]> {
    // 410 to 710 nm, where the eye sees nearly all it can. The steps are close enough that the
    // copies of a spike or ring run together.
    const WAVELENGTHS: usize = 16;
    const FIRST_WAVELENGTH: f32 = 410.0;
    const WAVELENGTH_STEP: f32 = 20.0;
    let mut psf = vec![[0.0f32; 3]; n * n];
    for i in 0..WAVELENGTHS {
        let wavelength = FIRST_WAVELENGTH + WAVELENGTH_STEP * i as f32;
        let weight = wavelength_rgb(wavelength);
        // At a longer wavelength the pattern is larger: the value at `x` is the reference
        // pattern's value at `x * λ₀ / λ`. The factor `s²` keeps each copy's energy equal.
        let s = REFERENCE_WAVELENGTH / wavelength;
        for y in 0..=n / 2 {
            let py = wrapped(y, n) * s;
            for x in 0..n {
                let value = sample_wrapped(pattern, n, wrapped(x, n) * s, py) * s * s;
                for (sum, weight) in psf[y * n + x].iter_mut().zip(weight) {
                    *sum += value * weight;
                }
            }
        }
    }
    // The pattern is symmetric about its center, so the other rows mirror these.
    for y in n / 2 + 1..n {
        for x in 0..n {
            psf[y * n + x] = psf[mirrored(x, y, n)];
        }
    }
    psf
}

/// How fast the halo falls off: its intensity drops as `1 / r^HALO_FALLOFF` far from the source.
const HALO_FALLOFF: f32 = 2.5;

/// The halo of light scattered in the glass, on an `n` by `n` grid. It sums to 1. Its core is the
/// requested `airy_radius`, which on coarse grids is under a texel, so near the center each texel is
/// the halo's average over it. That gives the halo the same strength on every grid.
fn halo_profile(airy_radius: f32, n: usize) -> Vec<f32> {
    /// Keeps the core from vanishing, in texels.
    const MIN_CORE: f32 = 0.25;
    /// Further out than this, in texels, the halo is smooth enough to read once per texel.
    const AVERAGED: f32 = 8.0;
    /// Points along each side of an averaged texel.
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
            let value = if r < AVERAGED {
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

/// Fades the PSF out over the outer fifth of the grid's half-width, so that it ends smoothly before
/// it would wrap around.
fn edge_fade(r: f32, n: usize) -> f32 {
    const START: f32 = 0.8;
    let t = ((r / (n as f32 * 0.5) - START) / (1.0 - START)).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// The spectrum of each channel of an image that is symmetric about texel 0, and so has a real
/// spectrum.
fn real_spectrum(image: &[[f32; 3]], n: usize) -> Vec<[f32; 3]> {
    // R and G are taken in one complex FFT, and B in another.
    let mut rg = Grid::new(n);
    let mut b = Grid::new(n);
    for (i, texel) in image.iter().enumerate() {
        rg.data[i] = Complex32::new(texel[0], texel[1]);
        b.data[i] = Complex32::new(texel[2], 0.0);
    }
    let fft = FftPlanner::new().plan_fft_forward(n);
    rg.fft(&*fft);
    b.fft(&*fft);
    (0..n * n)
        .map(|i| {
            // Separate the two real signals: X(k) = R(k) + i G(k), where the real parts of R and G
            // are even and their imaginary parts are odd.
            let (x, xm) = (rg.data[i], rg.data[mirrored(i % n, i / n, n)].conj());
            let r = (x + xm) * 0.5;
            let g = (x - xm) * Complex32::new(0.0, -0.5);
            [r.re, g.re, b.data[i].re]
        })
        .collect()
}

/// The size of the grid a ghost blur of `radius` texels of the `n` grid is transformed back at.
///
/// A blur of twice the radius has the same detail for its size at half the resolution. The taper
/// in [`disk_kernels`] softens an edge by about 0.8 texels of the blur's own grid. Quarter and
/// eighth grids are used where that is under 6% of the radius. Narrower blurs use the half grid:
/// a full grid costs four times as much, and only sharpens ghosts a few texels wide.
pub(crate) fn blur_grid_size(radius: f32, n: usize) -> usize {
    if radius >= 108.0 {
        n / 8
    } else if radius >= 54.0 {
        n / 4
    } else {
        n / 2
    }
}

/// Spectra of aperture-shaped disks of the given radii (in texels of the `n` grid), each with unit
/// energy.
///
/// A ghost is an out-of-focus image of the aperture, so blurring the image with these gives each
/// ghost the aperture's shape. Each is returned with the size `h` of its [`blur_grid_size`] grid,
/// and has that grid's `h * h` frequencies, column by column. Those marked `true` have the
/// aperture turned half a turn.
pub(crate) fn disk_kernels(
    aperture: &Aperture,
    radii: &[(f32, bool)],
    n: usize,
) -> Vec<(usize, Vec<Complex32>)> {
    let fft = FftPlanner::new().plan_fft_forward(n);
    radii
        .iter()
        .map(|&(radius, flipped)| {
            // Narrower than a texel, a disk is about an impulse.
            let radius = radius.max(0.5);
            let mut disk = rasterize(n, radius, |p| f32::from(aperture.transmits(p)));
            normalize(&mut disk.data, |c| &mut c.re);
            disk.fft(&*fft);
            // The GPU keeps only frequencies below h / 2 on each axis. Cutting the disk's
            // spectrum off there leaves ripples around its edge, which show as dotted ghosts.
            // A Gaussian fade removes them, at the cost of softening the edge by about one
            // texel of the blur's grid.
            let h = blur_grid_size(radius, n);
            let sigma = h as f32 / 5.0;
            let taper = |k: f32| ops::exp(-0.5 * (k / sigma).squared());
            // The blur grid's frequency `i` in the full grid, and its fade.
            let at = |i: usize| (if i < h / 2 { i } else { i + n - h }, taper(wrapped(i, h)));
            let mut spectrum = Vec::with_capacity(h * h);
            for x in 0..h {
                let (fx, wx) = at(x);
                for y in 0..h {
                    let (fy, wy) = at(y);
                    let value = disk.data[fy * n + fx] * wx * wy;
                    // Half a turn in the image is the conjugate of its spectrum.
                    spectrum.push(if flipped { value.conj() } else { value });
                }
            }
            (h, spectrum)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use alloc::sync::Arc;

    use super::*;
    use crate::lens_flare::mask::MaskPixels;
    use bevy_asset::RenderAssetUsages;
    use bevy_render::render_resource::{Extent3d, TextureDimension, TextureFormat};

    fn settings(aperture: Aperture) -> GlareSettings {
        GlareSettings {
            aperture,
            airy_radius: 4.0,
            halo: 0.3,
            mask: MaskKey(None),
        }
    }

    /// A round aperture with one obstruction.
    fn round(obstruction: Option<Obstruction>) -> Aperture {
        Aperture {
            blades: 0,
            obstructions: obstruction.into_iter().collect(),
            ..Aperture::default()
        }
    }

    /// Transformed back on its blur grid, each disk must come back without ripples around it.
    #[test]
    fn ghost_disks_have_no_ripples() {
        let n = 1024;
        let radii = [1.5, 3.0, 30.0, 60.0, 200.0];
        let sizes = [n / 2, n / 2, n / 2, n / 4, n / 8];
        let turned = radii.map(|radius| (radius, false));
        let kernels = disk_kernels(&Aperture::iris(6), &turned, n);
        for ((radius, size), (h, spectrum)) in radii.iter().zip(sizes).zip(kernels) {
            assert_eq!(h, size, "radius {radius}");
            let mut blur = Grid::new(h);
            blur.data = spectrum;
            blur.fft(&*FftPlanner::new().plan_fft_inverse(h));
            let values: Vec<f32> = blur.data.iter().map(|c| c.re).collect();
            let max = values.iter().copied().fold(f32::MIN, f32::max);
            let min = values.iter().copied().fold(f32::MAX, f32::min);
            assert!(
                min > -0.01 * max,
                "radius {radius}: ripple {min} against peak {max}"
            );
        }
    }

    /// The spectrum at frequency zero is the PSF's total energy.
    fn assert_unit_energy(spectrum: &[[f32; 3]]) {
        assert!(spectrum.iter().flatten().all(|v| v.is_finite()));
        for energy in spectrum[0] {
            assert!((energy - 1.0).abs() < 1e-3, "{energy}");
        }
    }

    #[test]
    fn glare_conserves_energy_and_is_symmetric() {
        let n = 128;
        let settings = settings(Aperture::iris(6).with_dust(0.3));
        assert_unit_energy(&glare_kernel(&settings, n));
        // Only a symmetric PSF has the real spectrum that the kernel keeps.
        let psf = glare_psf(&settings, n);
        for y in 0..n {
            for x in 0..n {
                let (a, b) = (psf[y * n + x], psf[mirrored(x, y, n)]);
                for c in 0..3 {
                    assert!((a[c] - b[c]).abs() <= 1e-6 + a[c].abs() * 1e-3);
                }
            }
        }
    }

    #[test]
    fn gaussians_conserve_energy() {
        for height in [1.0, 135.0] {
            assert_unit_energy(&gaussian_kernel(&BLOOM_GAUSSIANS, height, 512));
        }
    }

    fn mask(value: f32) -> MaskKey {
        let size = Extent3d {
            width: 2,
            height: 2,
            ..Extent3d::default()
        };
        let texel: Vec<u8> = [value, value, value, 1.0]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        let image = Image::new_fill(
            size,
            TextureDimension::D2,
            &texel,
            TextureFormat::Rgba32Float,
            RenderAssetUsages::default(),
        );
        MaskKey(Some(Arc::new(MaskPixels::from_image(&image).unwrap())))
    }

    /// With no light through the aperture there is no pattern, and the kernel leaves the image as it
    /// is.
    #[test]
    fn a_blocked_aperture_makes_no_glare() {
        let covered = round(Some(Obstruction::Disk {
            center: Vec2::ZERO,
            radius: 1.5,
        }));
        for (aperture, mask) in [
            (covered, MaskKey(None)),
            (round(None), mask(0.0)),
            (round(None), mask(f32::NAN)),
        ] {
            let settings = GlareSettings {
                mask,
                halo: 0.0,
                ..settings(aperture)
            };
            let psf = glare_psf(&settings, 64);
            assert_eq!(psf[0], [1.0; 3]);
            assert!(psf[1..].iter().all(|texel| *texel == [0.0; 3]));
            assert_unit_energy(&glare_kernel(&settings, 64));
            assert_unit_energy(&glare_kernel(
                &GlareSettings {
                    halo: 0.3,
                    ..settings
                },
                64,
            ));
        }
    }

    /// The outline turns counter-clockwise, in the same space that obstructions are drawn in.
    #[test]
    fn the_outline_turns_with_the_obstructions() {
        let (n, radius) = (64, 20.0);
        // Three straight blades, with a corner up.
        let aperture = Aperture {
            rotation: PI / 2.0,
            roundness: 0.0,
            ..Aperture::iris(3)
        };
        let blockers = Blockers::new(
            &round(Some(Obstruction::Line {
                start: Vec2::ZERO,
                end: Vec2::Y,
                width: 0.2,
            })),
            0.0,
        );
        let outline = rasterize(n, radius, |p| f32::from(aperture.transmits(p)));
        let line = rasterize(n, radius, |p| f32::from(blockers.blocks(p)));
        // Rows run down the image, so 16 texels up is the 16th row from the end.
        let (up, down) = ((n - 16) * n, 16 * n);
        for grid in [&outline, &line] {
            assert_eq!(grid.data[up].re, 1.0);
            assert_eq!(grid.data[down].re, 0.0);
        }
        // A small turn counter-clockwise moves the corner at `+x` up.
        let turned = Aperture {
            rotation: 0.3,
            ..aperture
        };
        assert!(turned.transmits(Vec2::from_angle(0.3) * 0.95));
        assert!(!turned.transmits(Vec2::from_angle(-0.3) * 0.95));
    }

    #[test]
    fn obstructions_block_their_shapes() {
        let blocks = |obstruction, x, y| {
            Blockers::new(&round(Some(obstruction)), 0.0).blocks(Vec2::new(x, y))
        };
        let line = Obstruction::Line {
            start: Vec2::new(0.0, 0.5),
            end: Vec2::new(0.5, 0.5),
            width: 0.1,
        };
        assert!(blocks(line, 0.25, 0.54));
        assert!(!blocks(line, 0.25, 0.56));
        assert!(!blocks(line, 0.25, -0.5));
        assert!(!blocks(line, 0.6, 0.5));

        let disk = Obstruction::Disk {
            center: Vec2::new(0.2, 0.3),
            radius: 0.1,
        };
        assert!(blocks(disk, 0.2, 0.39));
        assert!(!blocks(disk, 0.2, 0.41));
        assert!(!blocks(disk, 0.2, -0.3));

        // Each quarter turn starts with a line that covers half of it.
        let lines = |count| Obstruction::RadialLines {
            count,
            inner: 0.5,
            coverage: 0.5,
        };
        for quarter in 0..4 {
            let at = |angle: f32, r: f32| {
                let p = Vec2::from_angle(angle + quarter as f32 * PI / 2.0) * r;
                blocks(lines(4), p.x, p.y)
            };
            assert!(at(0.1, 0.6));
            assert!(!at(0.1, 0.4));
            assert!(!at(1.0, 0.6));
        }
        assert!(!blocks(lines(0), 0.6, 0.0));
    }

    #[test]
    fn dust_blocks_its_specks_and_scratches() {
        let dust = Dust::new(1.0, 0);
        assert_eq!((dust.specks.len(), dust.scratches.len()), (160, 10));
        for speck in &dust.specks {
            assert!(dust.blocks(speck.center, 0.001));
        }
        for scratch in &dust.scratches {
            let along = scratch.direction * scratch.half_length * 0.9;
            assert!(dust.blocks(scratch.center + along, 0.001));
            assert!(dust.blocks(scratch.center - along, 0.001));
        }
        // Most of the aperture stays clear.
        let clear = rasterize(128, 60.0, |p| {
            f32::from(p.length() <= 1.0 && !dust.blocks(p, 0.001))
        });
        let open: f32 = clear.data.iter().map(|c| c.re).sum();
        assert!((0.8..0.99).contains(&(open / (PI * 60.0 * 60.0))));
    }

    #[test]
    fn with_dust_keeps_the_seed() {
        let dust = |amount, seed| Obstruction::Dust { amount, seed };
        let dusty = round(Some(dust(0.5, 7))).with_dust(0.2);
        assert_eq!(dusty.obstructions, [dust(0.2, 7)]);
        assert_eq!(round(None).with_dust(0.2).obstructions, [dust(0.2, 0)]);
        assert_eq!(dusty.with_dust(0.0).obstructions, []);
    }

    /// A round aperture's pattern has its first dark ring at the requested radius.
    #[test]
    fn the_first_dark_ring_is_at_the_airy_radius() {
        for airy_radius in [10.0, 20.0] {
            let settings = GlareSettings {
                airy_radius,
                ..settings(round(None))
            };
            let pattern = diffraction_pattern(&settings, 512);
            let ring = (1..).find(|&x| pattern[x + 1] > pattern[x]).unwrap();
            assert!((ring as f32 - airy_radius).abs() <= 1.0, "{ring}");
            assert!(pattern[ring] < 1e-3 * pattern[0]);
        }
    }

    /// The share of the halo's light that lands far from its source is the same on every grid.
    #[test]
    fn the_halo_is_as_strong_on_every_grid() {
        // An image 1920 x 1080 pixels, at the default starburst size.
        let far_light = |n: usize| {
            let height = n as f32 * 135.0 / 512.0;
            let halo = halo_profile(0.004 * height, n);
            let light = halo.iter().enumerate();
            light
                .filter(|(i, _)| wrapped_distance(i % n, i / n, n) > 0.1 * height)
                .map(|(_, h)| *h as f64)
                .sum::<f64>()
        };
        let finest = far_light(2048);
        for n in [512, 1024] {
            let share = far_light(n) / finest;
            assert!((share - 1.0).abs() < 0.01, "{n}: {share}");
        }
    }
}
