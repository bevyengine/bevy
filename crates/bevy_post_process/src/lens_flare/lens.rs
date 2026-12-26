//! Lens ghosts from a lens prescription, with paraxial optics.
//!
//! A ghost is light that reflects off one glass surface, back off an earlier one, and then
//! continues to the sensor. For every such pair of surfaces, a paraxial trace (heights and
//! slopes, linear in the ray) gives two numbers per wavelength:
//!
//! - where the ghost of a light lands, as a multiple `m` of where the light's own image is. The
//!   ghost of the whole image is the image scaled about its center by `m`.
//! - how large it is: the ghost is an out-of-focus image of the aperture stop, scaled by how
//!   much the path magnifies the stop onto the sensor.
//!
//! Its brightness is the product of the two surfaces' reflectances. Air-glass surfaces carry the
//! design's [`Coating`], whose reflectance depends on wavelength, which tints the ghosts.
//!
//! The matrix formulation follows Lee and Eisemann, *Practical Real-Time Lens-Flare Rendering*
//! (EGSR 2013), and the coating model Hullin et al., *Physically-Based Real-Time Lens Flare
//! Rendering* (SIGGRAPH 2011).

use std::f32::consts::PI;

use bevy_math::{mat2, ops, vec2, FloatPow, Mat2, UVec2, Vec2, Vec4};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};

/// One refracting surface of a lens, listed front to back in a [`LensDesign`].
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Debug, Clone, PartialEq)]
pub struct LensSurface {
    /// Radius of curvature in mm, positive when the center of curvature is behind the surface.
    /// `0.0` is flat, and so is infinity.
    pub radius: f32,
    /// Distance to the next surface along the axis, in mm. The last surface's isn't used: the
    /// sensor is put where the lens focuses light from infinity.
    pub thickness: f32,
    /// Refractive index (d line, 587.6 nm) of the medium after the surface. `1.0` is air.
    pub n_d: f32,
    /// Abbe number of that medium, which sets how its index changes with wavelength. `0.0`
    /// for none.
    pub v_d: f32,
    /// Clear diameter, in mm.
    pub diameter: f32,
}

impl LensSurface {
    /// A surface followed by glass (or another medium) of index `n_d` and Abbe number `v_d`.
    pub const fn new(radius: f32, thickness: f32, n_d: f32, v_d: f32, diameter: f32) -> Self {
        Self {
            radius,
            thickness,
            n_d,
            v_d,
            diameter,
        }
    }

    /// A surface followed by air.
    pub const fn air(radius: f32, thickness: f32, diameter: f32) -> Self {
        Self::new(radius, thickness, 1.0, 0.0, diameter)
    }

    /// The aperture stop: a flat opening in air, `diameter` across at its widest.
    pub const fn stop(thickness: f32, diameter: f32) -> Self {
        Self::air(0.0, thickness, diameter)
    }
}

/// The anti-reflection coating on a lens's air-glass surfaces, which sets how bright its ghosts
/// are and tints them.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Debug, Clone, PartialEq)]
pub enum Coating {
    /// Bare glass, as on lenses before the 1940s: about 4 to 8% reflected at each air-glass
    /// surface, so the ghosts are bright and untinted.
    None,
    /// A single layer a quarter of a wavelength thick, which reflects least at `wavelength`
    /// (nm) and tints the ghosts with the colors it reflects most.
    QuarterWave {
        /// The coating's refractive index.
        index: f32,
        /// The wavelength it is designed for, in nm.
        wavelength: f32,
    },
}

impl Coating {
    /// Magnesium fluoride designed for 550 nm, the classic single coating: purple and amber
    /// ghosts.
    pub const MGF2: Self = Self::QuarterWave {
        index: 1.38,
        wavelength: 550.0,
    };
}

/// A lens whose internal reflections make the ghosts: its surfaces from front to back, which of
/// them is the aperture stop, and the coating on its air-glass surfaces.
///
/// The sensor is taken to be the size that gives the camera's field of view, so any design works
/// with any field of view, and only the proportions of a design matter. A design that forms no image
/// makes no ghosts.
///
/// Each pair of surfaces on the same side of the stop makes a ghost, and the 32 brightest are drawn.
/// Pairs on opposite sides of the stop are left out.
///
/// Use one of the built-in designs, or describe your own from a prescription, for example from
/// a lens patent:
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
    /// The refracting surfaces in order from the front, including the stop.
    pub surfaces: Vec<LensSurface>,
    /// The index in [`surfaces`](Self::surfaces) of the aperture stop. The stop reflects
    /// nothing. There are no ghosts if it is out of range.
    pub stop: usize,
    /// The coating on every surface between air and glass.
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

    /// The human eye, as the Navarro, Santamaría and Bescós (1985) schematic eye: cornea,
    /// aqueous humor, the iris, the crystalline lens and the vitreous humor, which holds the
    /// retina. Nothing is coated, and the indices inside the eye are close together, so its
    /// ghosts (the Purkinje images) are far too faint to see. Pair it with
    /// [`Aperture::human_pupil`](crate::lens_flare::Aperture::human_pupil).
    pub fn human_eye() -> Self {
        Self {
            surfaces: vec![
                LensSurface::new(7.72, 0.55, 1.376, 56.5, 12.0),
                LensSurface::new(6.50, 2.45, 1.3374, 49.61, 12.0),
                // The iris, in the aqueous humor: up to 8 mm open.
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

/// Refractive index at `wavelength` (nm), from the d-line index and Abbe number with a Cauchy
/// fit `n = a + b / λ²`.
fn index(n_d: f32, v_d: f32, wavelength: f32) -> f32 {
    if n_d <= 1.0 || v_d <= 0.0 {
        return n_d;
    }
    // The Fraunhofer lines that define the Abbe number, in nm.
    let (f, d, c) = (486.13f32, 587.56f32, 656.27f32);
    let b = (n_d - 1.0) / v_d / (1.0 / (f * f) - 1.0 / (c * c));
    n_d + b * (1.0 / (wavelength * wavelength) - 1.0 / (d * d))
}

/// Reflectance at normal incidence of the boundary between media `n1` and `n2`. Boundaries
/// between air and another medium carry `coating`. An opening in air has no glass to coat, and
/// reflects nothing.
fn reflectance(n1: f32, n2: f32, wavelength: f32, coating: Coating) -> f32 {
    // Wide enough for the index of real air, 1.0003.
    let is_air = |n: f32| (n - 1.0).abs() < 1e-3;
    let (film, design) = match coating {
        Coating::QuarterWave { index, wavelength } if is_air(n1) != is_air(n2) => {
            (index, wavelength)
        }
        _ => return ((n1 - n2) / (n1 + n2)).squared(),
    };
    let r01 = (n1 - film) / (n1 + film);
    let r12 = (film - n2) / (film + n2);
    // The film is a quarter wave thick at its design wavelength, so its round trip phase is π
    // there.
    let (sin, cos) = ops::sin_cos(PI * design / wavelength);
    // |r01 + r12 e^{-iδ}|² / |1 + r01 r12 e^{-iδ}|²
    let num = (r01 + r12 * cos).squared() + (r12 * sin).squared();
    let den = (1.0 + r01 * r12 * cos).squared() + (r01 * r12 * sin).squared();
    num / den
}

// Ray transfer matrices, for a ray as (height in mm, slope dy/dz).

fn translation(dz: f32) -> Mat2 {
    mat2(vec2(1.0, 0.0), vec2(dz, 1.0))
}

/// From index `n1` into `n2` at a surface of curvature `c`. In terms of slopes along z, this is the
/// same in either direction of travel.
fn refraction(c: f32, n1: f32, n2: f32) -> Mat2 {
    mat2(vec2(1.0, -c * (n2 - n1) / n2), vec2(0.0, n1 / n2))
}

/// At a surface of curvature `c`.
fn reflection(c: f32) -> Mat2 {
    mat2(vec2(1.0, -2.0 * c), vec2(0.0, -1.0))
}

/// What a light path does at a surface.
#[derive(Clone, Copy)]
enum Step {
    /// Passes through, towards the sensor.
    Forward,
    /// Passes through, towards the front.
    Backward,
    Reflect,
}

/// The two surfaces a ghost's light reflects off: `first`, then `second`, which is nearer the
/// front.
#[derive(Clone, Copy)]
struct Reflections {
    first: usize,
    second: usize,
}

/// A light path traced through the whole lens.
struct TracedPath {
    /// The heights at the stop of the rays that enter the lens at
    /// (height 1, slope 0) and (height 0, slope 1).
    at_stop: Vec2,
    /// The path's matrix, up to the last surface. Its columns are those two rays as they leave it.
    exit: Mat2,
    /// The largest height at the front surface of light from straight ahead that clears every
    /// surface on the path but the stop.
    entry: f32,
}

impl TracedPath {
    /// How a ray's height at the stop (`t`) and its angle (`θ`) map to its height on a sensor
    /// `distance` behind the last surface, `y = a t + b θ`. Returns `(a, b)`.
    fn stop_to_sensor(&self, distance: f32) -> (f32, f32) {
        // The basis rays are (height 1, slope 0) and (height 0, slope 1) at the front surface:
        // y_stop = p y0 + q θ, y_sensor = r y0 + s θ. Eliminate y0.
        let [p, q] = self.at_stop.to_array();
        let [r, s] = (translation(distance) * self.exit).row(0).to_array();
        (r / p, s - r * q / p)
    }
}

/// Positions of the lens's surfaces along the axis, and the media around them.
struct Layout {
    z: Vec<f32>,
    curvature: Vec<f32>,
    /// Index before and after each surface, at one wavelength.
    n_before: Vec<f32>,
    n_after: Vec<f32>,
    /// Each surface's clear radius.
    semi_diameter: Vec<f32>,
    stop: usize,
}

impl Layout {
    fn new(design: &LensDesign, wavelength: f32) -> Self {
        let surfaces = &design.surfaces;
        let mut z = Vec::new();
        let mut position = 0.0;
        let mut n_before = Vec::new();
        let mut n_after = Vec::new();
        let mut previous = 1.0;
        for surface in surfaces {
            z.push(position);
            position += surface.thickness;
            n_before.push(previous);
            let n = index(surface.n_d, surface.v_d, wavelength);
            n_after.push(n);
            previous = n;
        }
        let curvature = surfaces
            .iter()
            .map(|s| if s.radius == 0.0 { 0.0 } else { 1.0 / s.radius })
            .collect();
        Self {
            z,
            curvature,
            n_before,
            n_after,
            semi_diameter: surfaces.iter().map(|s| s.diameter.max(0.0) * 0.5).collect(),
            stop: design.stop,
        }
    }

    /// Traces the path that reflects off the two surfaces of `reflections`, or that goes straight
    /// through for `None`. It must cross the stop only once.
    fn trace(&self, reflections: Option<Reflections>) -> TracedPath {
        let count = self.z.len();
        let forward = |i| (i, Step::Forward);
        let backward = |i| (i, Step::Backward);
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
        let mut entry = f32::MAX;
        for (i, step) in steps {
            path = translation(self.z[i] - z) * path;
            z = self.z[i];
            if i == self.stop {
                // The f-number sets how far the stop opens, so it doesn't limit `entry`.
                at_stop = path.row(0);
            } else {
                let height = path.x_axis.x.abs().max(1e-6);
                entry = entry.min(self.semi_diameter[i] / height);
            }
            let (curvature, before, after) = (self.curvature[i], self.n_before[i], self.n_after[i]);
            let surface = match step {
                Step::Forward => refraction(curvature, before, after),
                Step::Backward => refraction(curvature, after, before),
                Step::Reflect => reflection(curvature),
            };
            path = surface * path;
        }
        TracedPath {
            at_stop,
            exit: path,
            entry,
        }
    }

    /// The paraxial focus of light from infinity, as a distance behind the last surface: where a
    /// ray that enters parallel to the axis crosses it. `None` if it never does.
    fn focus(&self) -> Option<f32> {
        let parallel = self.trace(None).exit.x_axis;
        let distance = -parallel.x / parallel.y;
        (0.0..f32::INFINITY).contains(&distance).then_some(distance)
    }
}

/// How the lens makes the main image, which its ghosts are measured against.
struct MainImage {
    /// The sensor's distance behind the last surface, in mm.
    sensor: f32,
    /// Where light at angle `θ` lands on the sensor, per unit `θ`, in mm.
    focal_length: f32,
    /// The height at the stop of a ray that enters parallel to the axis at height 1.
    stop_height: f32,
    /// The stop's radius at the camera's f-number, in mm.
    stop_radius: f32,
}

impl MainImage {
    /// `None` if the lens forms no image, or its stop lets no light through.
    fn new(lens: &LensDesign, f_number: f32) -> Option<Self> {
        if lens.stop >= lens.surfaces.len() {
            return None;
        }
        let layout = Layout::new(lens, CHANNEL_WAVELENGTHS[GREEN]);
        let sensor = layout.focus()?;
        let path = layout.trace(None);
        let (_, focal_length) = path.stop_to_sensor(sensor);
        let stop_height = path.at_stop[0];
        // The entrance pupil is focal length / f-number across, and the stop is that, magnified
        // by the front group. It is never larger than the stop itself.
        let stop_radius = (stop_height.abs() * focal_length.abs() / (2.0 * f_number.max(0.5)))
            .min(lens.surfaces[lens.stop].diameter * 0.5);
        (focal_length.is_finite() && focal_length.abs() > 1e-6 && stop_radius > 0.0).then_some(
            Self {
                sensor,
                focal_length,
                stop_height,
                stop_radius,
            },
        )
    }
}

/// The most ghosts the shader takes.
pub(crate) const MAX_GHOSTS: usize = 32;
/// Representative wavelengths of the red, green and blue channels, for positions and sizes.
const CHANNEL_WAVELENGTHS: [f32; 3] = [610.0, 550.0, 465.0];
/// The channel that stands for all three where a ghost needs a single value.
const GREEN: usize = 1;
/// How far each channel's band reaches to either side of its wavelength, in nm. A coating's
/// reflectance changes across the band, so it is averaged over it.
const BAND_HALF_WIDTH: f32 = 30.0;
/// The most aperture-disk blur radii that ghosts of one kind interpolate between.
pub(crate) const BIN_COUNT: usize = 6;
/// The largest ratio of one radius to the one before, unless that takes more than [`BIN_COUNT`].
/// A ghost blends the two blurs nearest its radius, so they need to be close in size.
const BIN_STEP: f32 = 2.2;

/// One ghost: a value per channel in each member. The fourth is unused.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Ghost {
    /// The ghost's position relative to the image center, as a multiple of the source's.
    pub scale: Vec4,
    /// Which blur radius to read, as a fractional index into [`Ghosts::radii`].
    pub bin: Vec4,
    /// Intensity.
    pub gain: Vec4,
    /// The first of the blurs `bin` may read, and how many there are: the ghosts that show the
    /// aperture each way round have their own.
    pub blurs: (usize, usize),
}

/// Everything ghosts depend on.
#[derive(Clone, PartialEq)]
pub(crate) struct GhostSetup {
    pub lens: LensDesign,
    pub f_number: f32,
    pub vertical_fov: f32,
    /// The image's size, in grid texels.
    pub region: UVec2,
    /// Whether the aperture looks different after half a turn ([`crate::lens_flare::Aperture::turn_shows`]).
    pub turn_shows: bool,
}

/// A lens's visible ghosts, and the blurs they are made from.
pub(crate) struct Ghosts {
    pub ghosts: Vec<Ghost>,
    /// The aperture-disk blur radii, in grid texels, and whether each is for ghosts that show the
    /// aperture half a turn round. Each kind has 2 to [`BIN_COUNT`] radii, one after another.
    pub radii: Vec<(f32, bool)>,
}

/// A ghost on the sensor, with a value per channel.
#[derive(Default)]
struct Candidate {
    /// Its position, as a multiple of the source's.
    scale: [f32; 3],
    /// Its radius, in grid texels.
    radius: [f32; 3],
    gain: [f32; 3],
    /// Whether it shows the aperture half a turn round.
    flipped: bool,
}

impl Candidate {
    /// Whether it has any light, and a size and place that can be drawn.
    fn is_visible(&self) -> bool {
        self.peak() > 0.0
            && [self.scale, self.radius, self.gain]
                .as_flattened()
                .iter()
                .all(|v| v.is_finite())
    }

    /// Its brightness per unit area.
    fn peak(&self) -> f32 {
        let radius = self.radius[GREEN].max(1.0);
        self.gain[GREEN] * self.scale[GREEN].squared() / radius.squared()
    }

    /// The radius of the blur that makes it from the image. The blurred image is then scaled by
    /// `|scale|`, blur included.
    fn blur(&self, channel: usize) -> f32 {
        self.radius[channel] / self.scale[channel].abs().max(1e-3)
    }
}

impl GhostSetup {
    /// The lens's brightest ghosts. None for a lens that forms no image, or whose stop is shut.
    pub fn ghosts(&self) -> Ghosts {
        let mut candidates = match MainImage::new(&self.lens, self.f_number) {
            Some(image) => self.trace_ghosts(&image),
            None => Vec::new(),
        };
        // The brightest per unit area are the visible ones.
        candidates.sort_by(|a, b| b.peak().total_cmp(&a.peak()));
        candidates.truncate(MAX_GHOSTS);
        self.assign_blurs(&candidates)
    }

    /// Traces the ghost of every pair of surfaces.
    fn trace_ghosts(&self, image: &MainImage) -> Vec<Candidate> {
        let layouts = CHANNEL_WAVELENGTHS.map(|w| Layout::new(&self.lens, w));
        let stop = self.lens.stop;
        let mut candidates = Vec::new();
        for first in 1..self.lens.surfaces.len() {
            for second in 0..first {
                // The stop is not a surface: nothing reflects off it. Paths that reflect on both
                // sides of the stop cross it three times and are left out, as in Lee and
                // Eisemann.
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

    /// Traces the ghost of one pair of surfaces.
    fn trace_ghost(
        &self,
        image: &MainImage,
        layouts: &[Layout; 3],
        reflections: Reflections,
    ) -> Candidate {
        // Half the image's height is f tan(fov / 2) on the sensor.
        let texels_per_mm = self.region.y as f32 * 0.5
            / (image.focal_length.abs() * ops::tan(self.vertical_fov * 0.5));
        let mut ghost = Candidate::default();
        for (channel, layout) in layouts.iter().enumerate() {
            let path = layout.trace(Some(reflections));
            let (a, b) = path.stop_to_sensor(image.sensor);
            let scale = b / image.focal_length;
            // The picture on the sensor is upside down, so a disk that keeps the stop's way up
            // there is upside down in the image.
            if channel == GREEN {
                ghost.flipped = self.turn_shows && a * scale > 0.0;
            }
            // The stop limits the beam, unless the path squeezes it through the stop: then the
            // lens elements on the path limit it. `reach` is the largest height at the stop that
            // the beam reaches.
            let stop_height = path.at_stop[0];
            let reach = image.stop_radius.min(path.entry * stop_height.abs());
            // The ghost's share of the light entering the lens: the two reflectances, times the
            // area of the entrance bundle that passes the stop on this path, relative to the main
            // image's. The ghost of the image is the image times `scale`, which spreads its energy
            // over `scale²` times the area.
            let bundle = (reach * image.stop_height / (stop_height * image.stop_radius)).squared();
            let reflected = self.reflected(layout, reflections, CHANNEL_WAVELENGTHS[channel]);
            ghost.scale[channel] = scale;
            ghost.radius[channel] = (a * reach * texels_per_mm).abs();
            ghost.gain[channel] = reflected * bundle / scale.squared().max(1e-6);
        }
        ghost
    }

    /// The share of light that both `reflections` send on, averaged over the band around
    /// `wavelength`.
    fn reflected(&self, layout: &Layout, reflections: Reflections, wavelength: f32) -> f32 {
        let band = [
            wavelength - BAND_HALF_WIDTH,
            wavelength,
            wavelength + BAND_HALF_WIDTH,
        ];
        let at = |surface: usize, wavelength: f32| {
            let (before, after) = (layout.n_before[surface], layout.n_after[surface]);
            reflectance(before, after, wavelength, self.lens.coating)
        };
        let sum: f32 = band
            .iter()
            .map(|&w| at(reflections.first, w) * at(reflections.second, w))
            .sum();
        sum / band.len() as f32
    }

    /// Picks the blur radii that cover `candidates`, and each ghost's place among them. The ghosts
    /// that show the aperture each way round have radii of their own.
    fn assign_blurs(&self, candidates: &[Candidate]) -> Ghosts {
        // A blur can't spread further than the grid's zero border.
        let max_radius = ((self.region.max_element() / 2) as f32).max(1.0);
        let mut ghosts = Vec::new();
        let mut radii = Vec::new();
        for flipped in [false, true] {
            let kind = || candidates.iter().filter(|c| c.flipped == flipped);
            if kind().next().is_none() {
                continue;
            }
            let (mut lo, mut hi) = (f32::MAX, 1.0f32);
            for blur in kind().flat_map(|c| [0, 1, 2].map(|channel| c.blur(channel))) {
                let blur = blur.clamp(1.0, max_radius);
                lo = lo.min(blur);
                hi = hi.max(blur);
            }
            // In steps of half an octave, so that the disks, which are slow to build, stay the same
            // through most frames of a zoom.
            let lo = ops::exp2((ops::log2(lo) * 2.0).floor() * 0.5);
            let hi = ops::exp2((ops::log2(hi) * 2.0).ceil() * 0.5).min(max_radius);
            // Kept apart, since bins divide by the logarithm of their ratio.
            let hi = hi.max(lo * 1.01);
            let range = ops::ln(hi / lo);
            let steps = (range / ops::ln(BIN_STEP)).ceil() as usize;
            let count = (steps + 1).clamp(2, BIN_COUNT);
            let last = (count - 1) as f32;
            let first = radii.len();
            radii.extend((0..count).map(|i| (lo * ops::powf(hi / lo, i as f32 / last), flipped)));

            let bin =
                |blur: f32| first as f32 + (ops::ln(blur / lo) / range * last).clamp(0.0, last);
            // A ghost whose blur is cut to `max_radius` covers less of the image than it should.
            // Its light is cut by the same share, so that it isn't brighter for it.
            let kept = |blur: f32| (max_radius / blur.max(max_radius)).squared();
            let channels = |f: &dyn Fn(usize) -> f32| Vec4::new(f(0), f(1), f(2), 0.0);
            ghosts.extend(kind().map(|c| Ghost {
                scale: channels(&|i| c.scale[i]),
                bin: channels(&|i| bin(c.blur(i))),
                gain: channels(&|i| c.gain[i] * kept(c.blur(i))),
                blurs: (first, count),
            }));
        }
        Ghosts { ghosts, radii }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The d line, which the designs' focal lengths are given at.
    const D_LINE: f32 = 587.56;

    /// Every preset camera lens, with its documented focal length and widest f-number.
    fn cameras() -> [(LensDesign, f32, f32); 5] {
        [
            (LensDesign::double_gauss(), 50.0, 2.0),
            (LensDesign::cooke_triplet(), 50.0, 5.0),
            (LensDesign::tessar(), 50.0, 3.5),
            (LensDesign::wide_angle_24mm(), 24.0, 2.8),
            (LensDesign::telephoto_180mm(), 180.0, 2.8),
        ]
    }

    /// How a ray's height at the stop and its angle map to its height at the focus. The second is
    /// the focal length.
    fn at_focus(design: &LensDesign) -> (f32, f32) {
        let layout = Layout::new(design, D_LINE);
        layout.trace(None).stop_to_sensor(layout.focus().unwrap())
    }

    #[test]
    fn designs_focus_at_their_focal_lengths() {
        for (design, focal_length, _) in cameras() {
            let (a, f) = at_focus(&design);
            // In focus: every ray from one direction lands at one point, whatever its stop height.
            assert!(a.abs() < 1e-3, "{a}");
            assert!(
                (f / focal_length - 1.0).abs() < 0.08,
                "{f} for {focal_length}"
            );
        }
        // The eye's focal length in air terms is about 17 mm; its image lands in the vitreous.
        let eye = LensDesign::human_eye();
        let (_, f) = at_focus(&eye);
        assert!((15.0..18.5).contains(&f), "eye {f}");
        // In focus about on the retina, at the end of the vitreous.
        let focus = Layout::new(&eye, D_LINE).focus().unwrap();
        let vitreous = eye.surfaces.last().unwrap().thickness;
        assert!((focus - vitreous).abs() < 1.0, "retina at {focus}");
    }

    #[test]
    fn stops_open_to_the_documented_f_numbers() {
        for (design, _, f_number) in cameras() {
            let (_, f) = at_focus(&design);
            let stop_height = Layout::new(&design, D_LINE).trace(None).at_stop[0];
            let pupil = design.surfaces[design.stop].diameter / stop_height.abs();
            let widest = f.abs() / pupil;
            assert!(
                (widest / f_number - 1.0).abs() < 0.05,
                "f/{widest} for f/{f_number}"
            );
        }
    }

    /// The default lens at f/8, in a view 40 degrees tall.
    fn setup() -> GhostSetup {
        GhostSetup {
            lens: LensDesign::default(),
            f_number: 8.0,
            vertical_fov: 40f32.to_radians(),
            region: UVec2::new(480, 270),
            turn_shows: true,
        }
    }

    fn ghosts_of(lens: LensDesign, f_number: f32) -> Ghosts {
        GhostSetup {
            lens,
            f_number,
            ..setup()
        }
        .ghosts()
    }

    /// A thin lens in air, of refractive index 1.5, right behind its stop.
    fn thin_lens(radius: f32) -> LensDesign {
        LensDesign {
            surfaces: vec![
                LensSurface::stop(0.0, 10.0),
                LensSurface::new(radius, 0.0, 1.5, 0.0, 20.0),
                LensSurface::air(-radius, 0.0, 20.0),
            ],
            stop: 0,
            coating: Coating::None,
        }
    }

    /// Two reflections inside a thin lens make it `(3n - 1) / (n - 1)` times as strong: 7 times, for
    /// `n = 1.5`. At its focus, light from the edge of the stop then lands 6 times as far out, on the
    /// other side.
    #[test]
    fn a_thin_lens_has_the_ghost_that_optics_gives() {
        let layout = Layout::new(&thin_lens(50.0), D_LINE);
        let focal_length = layout.focus().unwrap();
        assert!((focal_length - 50.0).abs() < 1e-3);
        let path = layout.trace(Some(Reflections {
            first: 2,
            second: 1,
        }));
        let (a, b) = path.stop_to_sensor(focal_length);
        assert!((a + 6.0).abs() < 1e-3 && (b - 50.0).abs() < 1e-3, "{a} {b}");
    }

    /// A lens that spreads light forms no image for its ghosts to be in.
    #[test]
    fn a_diverging_lens_has_no_ghosts() {
        assert!(!ghosts_of(thin_lens(50.0), 8.0).ghosts.is_empty());
        assert_no_ghosts(thin_lens(-50.0), 8.0);
    }

    #[test]
    fn every_design_has_ghosts() {
        let eye = LensDesign::human_eye();
        for design in cameras()
            .map(|(design, ..)| design)
            .into_iter()
            .chain([eye])
        {
            assert!(!ghosts_of(design, 4.0).ghosts.is_empty());
        }
    }

    fn assert_no_ghosts(lens: LensDesign, f_number: f32) {
        let Ghosts { ghosts, radii } = ghosts_of(lens, f_number);
        assert!(ghosts.is_empty() && radii.is_empty());
    }

    #[test]
    fn an_infinite_f_number_has_no_ghosts() {
        assert_no_ghosts(LensDesign::default(), f32::INFINITY);
    }

    #[test]
    fn a_shut_stop_has_no_ghosts() {
        let mut lens = LensDesign::default();
        lens.surfaces[lens.stop].diameter = 0.0;
        assert_no_ghosts(lens, 8.0);
    }

    #[test]
    fn a_stop_out_of_range_has_no_ghosts() {
        let mut lens = LensDesign::default();
        lens.stop = lens.surfaces.len();
        assert_no_ghosts(lens, 8.0);
    }

    /// Prescriptions often list openings besides the stop, which have no glass to reflect light.
    #[test]
    fn an_opening_in_air_makes_no_ghosts() {
        let glass = LensDesign::default();
        let mut opening = glass.clone();
        opening.surfaces.push(LensSurface::air(0.0, 0.0, 20.0));
        let count = |lens| ghosts_of(lens, 8.0).ghosts.len();
        assert_eq!(count(opening), count(glass));
    }

    #[test]
    fn flat_plates_have_no_ghosts() {
        let lens = LensDesign {
            surfaces: vec![
                LensSurface::new(0.0, 5.0, 1.517, 64.2, 25.0),
                LensSurface::air(0.0, 5.0, 25.0),
                LensSurface::stop(5.0, 12.0),
            ],
            stop: 2,
            coating: Coating::None,
        };
        assert_eq!(Layout::new(&lens, D_LINE).focus(), None);
        assert_no_ghosts(lens, 8.0);
    }

    /// Some of the default lens's ghosts show the aperture half a turn round, and each reads only
    /// blurs of its own kind.
    #[test]
    fn ghosts_show_the_aperture_both_ways_round() {
        let Ghosts { ghosts, radii } = setup().ghosts();
        let kinds: Vec<bool> = ghosts
            .iter()
            .map(|ghost| {
                let (first, count) = ghost.blurs;
                let blurs = &radii[first..first + count];
                assert!(blurs.iter().all(|blur| blur.1 == blurs[0].1));
                blurs[0].1
            })
            .collect();
        assert!(kinds.contains(&true) && kinds.contains(&false));
    }

    /// A zoom from 40 to 20 degrees over 60 frames keeps the same blurs on nearly all of them.
    #[test]
    fn a_zoom_rarely_changes_the_blurs() {
        let radii: Vec<_> = (0..=60)
            .map(|i| {
                let vertical_fov = (40.0 - i as f32 / 3.0).to_radians();
                GhostSetup {
                    vertical_fov,
                    ..setup()
                }
                .ghosts()
                .radii
            })
            .collect();
        let changes = radii.windows(2).filter(|w| w[0] != w[1]).count();
        assert!((1..=8).contains(&changes), "{changes}");
    }

    #[test]
    fn a_tiny_view_has_ghosts() {
        let tiny = GhostSetup {
            region: UVec2::ONE,
            ..setup()
        };
        assert!(!tiny.ghosts().ghosts.is_empty());
    }

    #[test]
    fn coating_reflects_least_at_design_wavelength() {
        let at = |w| reflectance(1.0, 1.67, w, Coating::MGF2);
        assert!(at(550.0) < 0.01);
        assert!(at(550.0) < at(450.0) && at(550.0) < at(650.0));
        // Uncoated glass reflects about 6%.
        let bare = reflectance(1.0, 1.67, 550.0, Coating::None);
        assert!((0.055..0.07).contains(&bare), "{bare}");
        // A coating only goes on surfaces that face air.
        let cemented = |coating| reflectance(1.5, 1.7, 550.0, coating);
        assert_eq!(cemented(Coating::MGF2), cemented(Coating::None));
    }
}
