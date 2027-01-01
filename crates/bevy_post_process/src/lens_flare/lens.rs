//! Lens ghosts from a lens prescription, with paraxial optics.

use core::ops::Range;
use std::f32::consts::PI;

use bevy_math::{mat2, ops, vec2, FloatPow, Mat2, UVec2, Vec2, Vec4};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};

use crate::lens_flare::Aperture;

/// One refracting surface of a lens, listed front to back in a [`LensDesign`].
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Debug, Clone, PartialEq)]
pub struct LensSurface {
    /// Radius of curvature in mm, positive when the center of curvature is behind the surface.
    /// `0.0` is flat, and so is infinity.
    pub radius: f32,
    /// Distance to the next surface along the axis, in mm. This is ignored for the last surface,
    /// because the sensor is placed where the lens focuses light from infinity.
    pub thickness: f32,
    /// Refractive index (d line, 587.6 nm) of the medium after the surface. `1.0` is air.
    pub n_d: f32,
    /// Abbe number of the medium after the surface. `0.0` disables dispersion.
    pub v_d: f32,
    /// Clear diameter, in mm.
    pub diameter: f32,
}

impl LensSurface {
    /// A surface followed by glass or another medium. Lengths are in mm.
    pub const fn new(radius: f32, thickness: f32, n_d: f32, v_d: f32, diameter: f32) -> Self {
        Self {
            radius,
            thickness,
            n_d,
            v_d,
            diameter,
        }
    }

    /// A surface followed by air. Lengths are in mm.
    pub const fn air(radius: f32, thickness: f32, diameter: f32) -> Self {
        Self::new(radius, thickness, 1.0, 0.0, diameter)
    }

    /// The aperture stop, as a flat opening in air. `diameter` is its widest, in mm.
    pub const fn stop(thickness: f32, diameter: f32) -> Self {
        Self::air(0.0, thickness, diameter)
    }
}

/// The anti-reflection coating on a lens, which sets the brightness and tint of its ghosts.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Debug, Clone, PartialEq)]
pub enum Coating {
    /// Bare glass reflects about 4 to 8% at each surface that faces air, so the ghosts are bright
    /// and untinted.
    None,
    /// A single layer, a quarter of a wavelength thick. It tints the ghosts with the colors far
    /// from `wavelength`, which it reflects most.
    QuarterWave {
        /// Refractive index, between those of air and the glass.
        index: f32,
        /// The wavelength that is reflected least, in nm.
        wavelength: f32,
    },
}

impl Coating {
    /// Magnesium fluoride designed for 550 nm, which gives purple ghosts.
    pub const MGF2: Self = Self::QuarterWave {
        index: 1.38,
        wavelength: 550.0,
    };
}

/// A lens whose internal reflections make the ghosts.
///
/// The sensor is assumed to be the size that gives the camera's field of view, so any design works
/// with any field of view. A design that forms no image makes no ghosts.
///
/// Each pair of surfaces on the same side of the stop makes a ghost, and the 32 brightest are
/// drawn.
///
/// Designs can be transcribed from a prescription, such as one in a lens patent:
///
/// ```
/// # use bevy_post_process::lens_flare::{Coating, LensDesign, LensSurface};
/// let singlet = LensDesign {
///     surfaces: vec![
///         LensSurface::new(51.7, 5.0, 1.517, 64.2, 25.0),
///         LensSurface::air(0.0, 5.0, 25.0),
///         LensSurface::stop(0.0, 12.0),
///     ],
///     stop: 2,
///     coating: Coating::None,
/// };
/// ```
#[derive(Clone, Debug, PartialEq, Reflect)]
#[reflect(Debug, Default, Clone, PartialEq)]
pub struct LensDesign {
    /// From front to back, including the stop.
    pub surfaces: Vec<LensSurface>,
    /// The index in [`surfaces`](Self::surfaces) of the aperture stop. There are no ghosts if it is
    /// out of range.
    pub stop: usize,
    /// Applies to every surface between air and glass.
    pub coating: Coating,
}

impl Default for LensDesign {
    fn default() -> Self {
        Self::double_gauss()
    }
}

impl LensDesign {
    /// A 50 mm f/2 double-Gauss, the classic normal lens: six elements in four groups, from
    /// US patent 2,673,491 (Tronnier) as tabulated in Smith, *Modern Lens Design*, scaled to
    /// 50 mm. Single coated.
    pub fn double_gauss() -> Self {
        Self::coated(
            vec![
                LensSurface::new(29.475, 3.76, 1.670, 47.1, 25.2),
                LensSurface::air(84.83, 0.12, 25.2),
                LensSurface::new(19.275, 4.025, 1.670, 47.1, 23.0),
                LensSurface::new(40.77, 3.275, 1.699, 30.1, 23.0),
                LensSurface::air(12.75, 5.705, 18.0),
                LensSurface::stop(4.5, 17.1),
                LensSurface::new(-14.495, 1.18, 1.603, 38.0, 17.0),
                LensSurface::new(40.77, 6.065, 1.658, 57.3, 20.0),
                LensSurface::air(-20.385, 0.19, 20.0),
                LensSurface::new(437.065, 3.22, 1.717, 48.0, 20.0),
                LensSurface::air(-39.73, 0.0, 20.0),
            ],
            5,
        )
    }

    /// A 50 mm f/5 Cooke triplet (Taylor, 1893): three elements, the simplest lens that
    /// corrects most aberrations, and so few ghosts. The SK16 / F2 example from the Optiland
    /// lens gallery. Its stop is the size that gives its 10 mm entrance pupil, and its other
    /// diameters are estimated from that. Single coated.
    pub fn cooke_triplet() -> Self {
        Self::coated(
            vec![
                LensSurface::new(22.01359, 3.25896, 1.62041, 60.32, 14.0),
                LensSurface::air(-435.76044, 6.00755, 14.0),
                LensSurface::new(-22.21328, 0.99997, 1.62004, 36.37, 11.0),
                LensSurface::air(20.29192, 0.0, 11.0),
                LensSurface::stop(4.75041, 7.61),
                LensSurface::new(79.6836, 2.95208, 1.62041, 60.32, 12.0),
                LensSurface::air(-18.39533, 0.0, 12.0),
            ],
            4,
        )
    }

    /// A 50 mm f/3.5 Zeiss Tessar: four elements in three groups. Swiss patent 314,381,
    /// example 1, as transcribed by photonstophotos.net with its diameters. Single coated.
    pub fn tessar() -> Self {
        Self::coated(
            vec![
                LensSurface::new(15.1503, 3.059, 1.62041, 60.3, 15.64),
                LensSurface::air(380.5595, 3.174, 14.76),
                LensSurface::new(-34.9072, 0.889, 1.59551, 39.2, 13.48),
                LensSurface::air(12.7472, 2.050, 12.76),
                LensSurface::stop(0.417, 11.586),
                LensSurface::new(329.5515, 0.861, 1.58144, 40.8, 12.66),
                LensSurface::new(10.8812, 6.214, 1.67003, 47.2, 13.50),
                LensSurface::air(-24.3596, 0.0, 13.50),
            ],
            4,
        )
    }

    /// A 24 mm f/2.8 retrofocus wide-angle, the Nikkor-N Auto 24mm: nine elements, so many
    /// ghosts. US patent 3,622,227, example 1, scaled to 24 mm, with the diameters and stop
    /// position of the photonstophotos.net transcription. Single coated.
    pub fn wide_angle_24mm() -> Self {
        Self::coated(
            vec![
                LensSurface::new(60.00, 2.7, 1.62041, 60.3, 41.70),
                LensSurface::air(21.50, 6.3, 31.86),
                LensSurface::new(90.00, 5.5, 1.62041, 60.3, 31.19),
                LensSurface::air(-90.00, 0.1, 29.51),
                LensSurface::new(30.00, 2.7, 1.62041, 60.3, 23.74),
                LensSurface::air(11.00, 9.8, 17.00),
                LensSurface::new(25.25, 4.0, 1.62004, 36.3, 14.34),
                LensSurface::new(-18.58, 3.0, 1.51823, 59.0, 14.34),
                LensSurface::air(-34.90, 1.0, 14.34),
                LensSurface::stop(1.5, 13.236),
                LensSurface::new(-85.00, 5.3, 1.78470, 26.1, 14.30),
                LensSurface::air(32.40, 2.35, 14.30),
                LensSurface::new(-120.00, 1.0, 1.78470, 26.1, 19.76),
                LensSurface::new(28.496, 5.4, 1.62041, 60.3, 19.76),
                LensSurface::air(-20.00, 0.1, 19.76),
                LensSurface::new(192.00, 3.5, 1.74400, 44.9, 22.68),
                LensSurface::air(-46.6152, 0.0, 22.68),
            ],
            9,
        )
    }

    /// A 180 mm f/2.8 telephoto, the AI Nikkor 180mm ED: five elements, a large front group
    /// far ahead of the stop. US patent 4,338,001, example 2, scaled to 180 mm, with the
    /// diameters and stop position of the photonstophotos.net transcription. Single coated.
    pub fn telephoto_180mm() -> Self {
        Self::coated(
            vec![
                LensSurface::new(99.022, 11.5, 1.50032, 81.9, 64.94),
                LensSurface::air(-140.839, 2.1, 64.94),
                LensSurface::new(-138.056, 3.7, 1.7495, 35.0, 64.94),
                LensSurface::air(373.000, 6.3, 64.94),
                LensSurface::new(77.774, 9.2, 1.65844, 50.8, 61.00),
                LensSurface::air(239.999, 58.1, 61.00),
                LensSurface::stop(32.8, 31.503),
                LensSurface::new(-35.500, 1.8, 1.51454, 54.6, 31.36),
                LensSurface::air(-550.001, 0.5, 31.36),
                LensSurface::new(220.000, 5.0, 1.79668, 45.4, 31.36),
                LensSurface::air(-162.193, 0.0, 31.36),
            ],
            6,
        )
    }

    /// The human eye, as the schematic eye of Navarro, Santamaría and Bescós (1985). Its ghosts are
    /// faint, because the refractive indices inside the eye are close together. Pair it with
    /// [`Aperture::human_pupil`](crate::lens_flare::Aperture::human_pupil).
    pub fn human_eye() -> Self {
        Self {
            surfaces: vec![
                LensSurface::new(7.72, 0.55, 1.376, 56.5, 12.0),
                LensSurface::new(6.50, 2.45, 1.3374, 49.61, 12.0),
                LensSurface::new(0.0, 0.6, 1.3374, 49.61, 8.0),
                LensSurface::new(10.20, 4.0, 1.42, 48.0, 9.8),
                LensSurface::new(-6.00, 16.40, 1.336, 50.9, 9.8),
            ],
            stop: 2,
            coating: Coating::None,
        }
    }

    fn coated(surfaces: Vec<LensSurface>, stop: usize) -> Self {
        Self {
            surfaces,
            stop,
            coating: Coating::MGF2,
        }
    }
}

/// Cauchy's equation `n = a + b / λ²`, fitted to the d-line index and Abbe number.
fn refractive_index(n_d: f32, v_d: f32, wavelength_nm: f32) -> f32 {
    if n_d <= 1.0 || v_d <= 0.0 {
        return n_d;
    }
    // The Fraunhofer lines that define the Abbe number, in nm.
    let (f, d, c) = (486.13f32, 587.56f32, 656.27f32);
    let b = (n_d - 1.0) / v_d / (1.0 / (f * f) - 1.0 / (c * c));
    n_d + b * (1.0 / (wavelength_nm * wavelength_nm) - 1.0 / (d * d))
}

/// At normal incidence, with the coating model of Hullin et al. 2011, *Physically-Based Real-Time
/// Lens Flare Rendering*: <https://doi.org/10.1145/1964921.1965003>
fn reflectance(n1: f32, n2: f32, wavelength: f32, coating: Coating) -> f32 {
    // Prescriptions can use the index of real air, 1.0003.
    let is_air = |n: f32| (n - 1.0).abs() < 1e-3;
    let (film, design) = match coating {
        Coating::QuarterWave { index, wavelength } if is_air(n1) != is_air(n2) => {
            (index, wavelength)
        }
        _ => return ((n1 - n2) / (n1 + n2)).squared(),
    };
    let r01 = (n1 - film) / (n1 + film);
    let r12 = (film - n2) / (film + n2);
    // A quarter wave film has a round trip phase of π at its design wavelength.
    let (sin, cos) = ops::sin_cos(PI * design / wavelength);
    // |r01 + r12 e^{-iδ}|² / |1 + r01 r12 e^{-iδ}|²
    let num = (r01 + r12 * cos).squared() + (r12 * sin).squared();
    let den = (1.0 + r01 * r12 * cos).squared() + (r01 * r12 * sin).squared();
    num / den
}

// Ray transfer matrices, for rays as `(height in mm, slope)`.

fn translation(dz: f32) -> Mat2 {
    mat2(vec2(1.0, 0.0), vec2(dz, 1.0))
}

/// Slopes are along the z axis, so this holds in either direction of travel.
fn refraction(curvature: f32, n1: f32, n2: f32) -> Mat2 {
    mat2(vec2(1.0, -curvature * (n2 - n1) / n2), vec2(0.0, n1 / n2))
}

fn reflection(curvature: f32) -> Mat2 {
    mat2(vec2(1.0, -2.0 * curvature), vec2(0.0, -1.0))
}

#[derive(Clone, Copy)]
enum Step {
    TowardSensor,
    TowardFront,
    Reflect,
}

#[derive(Clone, Copy)]
struct Reflections {
    first: usize,
    second: usize,
}

struct TracedPath {
    /// The heights of the rays that enter as `(1, 0)` and `(0, 1)`.
    at_stop: Vec2,
    to_exit: Mat2,
    max_entry_height: f32,
}

impl TracedPath {
    /// Returns `(a, b)`, where a ray at height `t` in the stop and angle `θ` lands at `a t + b θ`.
    /// From Lee and Eisemann 2013, *Practical Real-Time Lens-Flare Rendering*:
    /// <https://doi.org/10.1111/cgf.12145>
    fn stop_to_sensor(&self, distance: f32) -> (f32, f32) {
        // y_stop = p y0 + q θ, y_sensor = r y0 + s θ. Eliminate y0.
        let [p, q] = self.at_stop.to_array();
        let [r, s] = (translation(distance) * self.to_exit).row(0).to_array();
        (r / p, s - r * q / p)
    }
}

struct Layout {
    z: Vec<f32>,
    curvature: Vec<f32>,
    index_before: Vec<f32>,
    index_after: Vec<f32>,
    semi_diameter: Vec<f32>,
    stop: usize,
}

impl Layout {
    fn new(design: &LensDesign, wavelength_nm: f32) -> Self {
        let surfaces = &design.surfaces;
        let mut z = Vec::new();
        let mut position = 0.0;
        let mut index_before = Vec::new();
        let mut index_after = Vec::new();
        let mut previous = 1.0;
        for surface in surfaces {
            z.push(position);
            position += surface.thickness;
            index_before.push(previous);
            let n = refractive_index(surface.n_d, surface.v_d, wavelength_nm);
            index_after.push(n);
            previous = n;
        }
        let curvature = surfaces
            .iter()
            .map(|s| if s.radius == 0.0 { 0.0 } else { 1.0 / s.radius })
            .collect();
        Self {
            z,
            curvature,
            index_before,
            index_after,
            semi_diameter: surfaces.iter().map(|s| s.diameter.max(0.0) * 0.5).collect(),
            stop: design.stop,
        }
    }

    fn trace(&self, reflections: Option<Reflections>) -> TracedPath {
        let count = self.z.len();
        let forward = |i| (i, Step::TowardSensor);
        let backward = |i| (i, Step::TowardFront);
        let steps: Vec<(usize, Step)> = match reflections {
            None => (0..count).map(forward).collect(),
            Some(Reflections { first, second }) => (0..first)
                .map(forward)
                .chain([(first, Step::Reflect)])
                .chain((second + 1..first).rev().map(backward))
                .chain([(second, Step::Reflect)])
                .chain((second + 1..count).map(forward))
                .collect(),
        };

        let mut path = Mat2::IDENTITY;
        let mut z = 0.0;
        let mut at_stop = Vec2::ZERO;
        let mut max_entry_height = f32::MAX;
        for (i, step) in steps {
            path = translation(self.z[i] - z) * path;
            z = self.z[i];
            if i == self.stop {
                // The f-number sets how far the stop opens, so it isn't part of `max_entry_height`.
                at_stop = path.row(0);
            } else {
                let height = path.x_axis.x.abs().max(1e-6);
                max_entry_height = max_entry_height.min(self.semi_diameter[i] / height);
            }
            let (curvature, before, after) =
                (self.curvature[i], self.index_before[i], self.index_after[i]);
            let surface = match step {
                Step::TowardSensor => refraction(curvature, before, after),
                Step::TowardFront => refraction(curvature, after, before),
                Step::Reflect => reflection(curvature),
            };
            path = surface * path;
        }
        TracedPath {
            at_stop,
            to_exit: path,
            max_entry_height,
        }
    }

    fn focus_distance(&self) -> Option<f32> {
        let parallel = self.trace(None).to_exit.x_axis;
        let distance = -parallel.x / parallel.y;
        (0.0..f32::INFINITY).contains(&distance).then_some(distance)
    }
}

struct MainImage {
    sensor_distance: f32,
    focal_length: f32,
    stop_height_per_entry_height: f32,
    stop_radius: f32,
}

impl MainImage {
    fn new(lens: &LensDesign, f_number: f32) -> Option<Self> {
        if lens.stop >= lens.surfaces.len() {
            return None;
        }
        let layout = Layout::new(lens, CHANNEL_WAVELENGTHS_NM[GREEN]);
        let sensor_distance = layout.focus_distance()?;
        let path = layout.trace(None);
        let (_, focal_length) = path.stop_to_sensor(sensor_distance);
        let stop_height_per_entry_height = path.at_stop[0];
        // The entrance pupil is `focal_length / f_number` wide, by definition.
        let stop_radius = (stop_height_per_entry_height.abs() * focal_length.abs()
            / (2.0 * f_number.max(0.5)))
        .min(lens.surfaces[lens.stop].diameter * 0.5);
        (focal_length.is_finite() && focal_length.abs() > 1e-6 && stop_radius > 0.0).then_some(
            Self {
                sensor_distance,
                focal_length,
                stop_height_per_entry_height,
                stop_radius,
            },
        )
    }
}

/// Each ghost takes up to 6 texture samples per texel of the grid.
pub(crate) const MAX_GHOSTS: usize = 32;
/// About the dominant wavelengths of the sRGB primaries.
const CHANNEL_WAVELENGTHS_NM: [f32; 3] = [610.0, 550.0, 465.0];
const GREEN: usize = 1;
/// The reflectance of a coating can be near zero at a single wavelength, so it is averaged over a
/// band.
const BAND_HALF_WIDTH_NM: f32 = 30.0;
/// With fewer, ghosts are blended from blurs that are further apart, which is less accurate.
pub(crate) const MAX_RADII_PER_ORIENTATION: usize = 6;
/// Blending two disks only approximates the one between them, and misplaces up to 42% of its light
/// at this ratio. A smaller ratio needs more convolutions.
const MAX_RADIUS_RATIO: f32 = 2.2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BlurRadius {
    /// On the grid that the ghosts are drawn on.
    pub texels: f32,
    pub rotated_180: bool,
}

/// Each `xyz` is one value per color channel.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Ghost {
    pub scale: Vec4,
    /// Fractional, to blend between two of `radii`.
    pub radius_index: Vec4,
    pub gain: Vec4,
    pub radii: Range<usize>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct GhostSetup {
    pub lens: LensDesign,
    pub f_number: f32,
    pub vertical_fov: f32,
    /// The side of the grid that the ghosts are drawn on.
    pub n: u32,
    /// In grid texels.
    pub region: UVec2,
    pub outline: Aperture,
}

pub(crate) struct Ghosts {
    pub ghosts: Vec<Ghost>,
    pub radii: Vec<BlurRadius>,
}

#[derive(Default)]
struct Candidate {
    scale: [f32; 3],
    /// In grid texels.
    radius: [f32; 3],
    gain: [f32; 3],
    rotated_180: bool,
}

impl Candidate {
    fn is_visible(&self) -> bool {
        self.peak_brightness() > 0.0
            && [self.scale, self.radius, self.gain]
                .as_flattened()
                .iter()
                .all(|v| v.is_finite())
    }

    fn peak_brightness(&self) -> f32 {
        let radius = self.radius[GREEN].max(1.0);
        self.gain[GREEN] * self.scale[GREEN].squared() / radius.squared()
    }

    /// Drawing the ghost scales the image, and its blur with it.
    fn blur_radius(&self, channel: usize) -> f32 {
        self.radius[channel] / self.scale[channel].abs().max(1e-3)
    }
}

impl GhostSetup {
    pub fn ghosts(&self) -> Ghosts {
        let mut candidates = match MainImage::new(&self.lens, self.f_number) {
            Some(image) => self.trace_ghosts(&image),
            None => Vec::new(),
        };
        candidates.sort_by(|a, b| b.peak_brightness().total_cmp(&a.peak_brightness()));
        candidates.truncate(MAX_GHOSTS);
        self.assign_blurs(&candidates)
    }

    fn trace_ghosts(&self, image: &MainImage) -> Vec<Candidate> {
        let layouts = CHANNEL_WAVELENGTHS_NM.map(|w| Layout::new(&self.lens, w));
        let stop = self.lens.stop;
        let mut candidates = Vec::new();
        for first in 1..self.lens.surfaces.len() {
            for second in 0..first {
                // Reflecting on both sides of the stop crosses it three times, but `at_stop` holds
                // one crossing.
                if first == stop || second == stop || (second < stop) != (first < stop) {
                    continue;
                }
                let candidate = self.trace_ghost(image, &layouts, Reflections { first, second });
                if candidate.is_visible() {
                    candidates.push(candidate);
                }
            }
        }
        candidates
    }

    fn trace_ghost(
        &self,
        image: &MainImage,
        layouts: &[Layout; 3],
        reflections: Reflections,
    ) -> Candidate {
        let texels_per_mm = self.region.y as f32 * 0.5
            / (image.focal_length.abs() * ops::tan(self.vertical_fov * 0.5));
        let mut ghost = Candidate::default();
        for (channel, layout) in layouts.iter().enumerate() {
            let path = layout.trace(Some(reflections));
            let (a, b) = path.stop_to_sensor(image.sensor_distance);
            let scale = b / image.focal_length;
            if channel == GREEN {
                // The image on the sensor is upside down, so the aperture shows rotated if `a` is
                // positive. Drawing with a negative `scale` rotates the blur again.
                ghost.rotated_180 = !self.outline.outline_is_point_symmetric() && a * scale > 0.0;
            }
            let stop_height = path.at_stop[0];
            let max_stop_height = image
                .stop_radius
                .min(path.max_entry_height * stop_height.abs());
            let relative_entrance_area = (max_stop_height * image.stop_height_per_entry_height
                / (stop_height * image.stop_radius))
                .squared();
            let reflected = self.reflected(layout, reflections, CHANNEL_WAVELENGTHS_NM[channel]);
            ghost.scale[channel] = scale;
            ghost.radius[channel] = (a * max_stop_height * texels_per_mm).abs();
            // The ghost spreads its light over `scale²` times the area.
            ghost.gain[channel] = reflected * relative_entrance_area / scale.squared().max(1e-6);
        }
        ghost
    }

    fn reflected(&self, layout: &Layout, reflections: Reflections, wavelength: f32) -> f32 {
        let band = [
            wavelength - BAND_HALF_WIDTH_NM,
            wavelength,
            wavelength + BAND_HALF_WIDTH_NM,
        ];
        let at = |surface: usize, wavelength: f32| {
            let (before, after) = (layout.index_before[surface], layout.index_after[surface]);
            reflectance(before, after, wavelength, self.lens.coating)
        };
        let sum: f32 = band
            .iter()
            .map(|&w| at(reflections.first, w) * at(reflections.second, w))
            .sum();
        sum / band.len() as f32
    }

    /// Every radius costs a convolution, so the ghosts share a few, and blend between them.
    fn assign_blurs(&self, candidates: &[Candidate]) -> Ghosts {
        // A wider blur could wrap around the grid.
        let max_radius = ((self.region.max_element() / 2) as f32).max(1.0);
        let mut ghosts = Vec::new();
        let mut radii = Vec::new();
        for rotated_180 in [false, true] {
            let kind = || candidates.iter().filter(|c| c.rotated_180 == rotated_180);
            if kind().next().is_none() {
                continue;
            }
            let (mut lo, mut hi) = (f32::MAX, 1.0f32);
            for blur in kind().flat_map(|c| [0, 1, 2].map(|channel| c.blur_radius(channel))) {
                let blur = blur.clamp(1.0, max_radius);
                lo = lo.min(blur);
                hi = hi.max(blur);
            }
            // Rounded to half octaves, or zooming would keep rebuilding the blurs.
            let lo = ops::exp2((ops::log2(lo) * 2.0).floor() * 0.5);
            let hi = ops::exp2((ops::log2(hi) * 2.0).ceil() * 0.5).min(max_radius);
            // `range` is a divisor, and must not be 0.
            let hi = hi.max(lo * 1.01);
            let range = ops::ln(hi / lo);
            let steps = (range / ops::ln(MAX_RADIUS_RATIO)).ceil() as usize;
            let count = (steps + 1).clamp(2, MAX_RADII_PER_ORIENTATION);
            let last = (count - 1) as f32;
            let first = radii.len();
            radii.extend((0..count).map(|i| BlurRadius {
                texels: lo * ops::powf(hi / lo, i as f32 / last),
                rotated_180,
            }));

            let radius_index =
                |blur: f32| first as f32 + (ops::ln(blur / lo) / range * last).clamp(0.0, last);
            // Limiting the blur concentrates its light.
            let kept = |blur: f32| (max_radius / blur.max(max_radius)).squared();
            let channels = |f: &dyn Fn(usize) -> f32| Vec4::new(f(0), f(1), f(2), 0.0);
            ghosts.extend(kind().map(|c| Ghost {
                scale: channels(&|i| c.scale[i]),
                radius_index: channels(&|i| radius_index(c.blur_radius(i))),
                gain: channels(&|i| c.gain[i] * kept(c.blur_radius(i))),
                radii: first..first + count,
            }));
        }
        Ghosts { ghosts, radii }
    }
}
