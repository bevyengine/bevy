use bevy_camera::Hdr;
use bevy_ecs::{component::Component, reflect::ReflectComponent};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};

use crate::lens_flare::{Aperture, LensDesign};

/// Lens glare and lens flare: the light a camera lens spreads around bright sources.
///
/// Every bright pixel gets the same treatment, so the sun, a lamp, a specular glint or an
/// explosion all flare, with no sprites or per-light setup.
///
/// - **Glare** (bloom and starburst) is the image convolved with the lens's point spread function
///   (PSF): the pattern one point of light makes on the sensor. The PSF is computed from the
///   [`aperture`](Self::aperture): diffraction at the iris blades gives the starburst's spikes,
///   dust on the front element gives fine streaks, and a smooth [`halo`](Self::halo) stands in
///   for scattering in the glass. Each wavelength diffracts to a different size, which gives the
///   spikes their color fringes. The convolution is done with an FFT, so its cost does not depend
///   on how large the glare is.
/// - **Ghosts** are light reflected back and forth between pairs of glass surfaces. Each one is an
///   out-of-focus image of the aperture, at a position along the line through the image center
///   and a size set by the [`lens`](Self::lens) design. They are computed from the lens's optics
///   and coating reflectance, per channel, then applied to the whole image: a ghost is the image
///   scaled about its center and blurred by the aperture's shape. They are off until
///   [`ghost_intensity`](Self::ghost_intensity) is above `0.0`.
///
/// ```
/// # use bevy_camera::Camera3d;
/// # use bevy_ecs::prelude::*;
/// # use bevy_post_process::lens_flare::LensFlare;
/// # fn setup(mut commands: Commands) {
/// commands.spawn((
///     Camera3d::default(),
///     LensFlare {
///         ghost_intensity: 1.0,
///         ..Default::default()
///     },
/// ));
/// # }
/// ```
///
/// Glare conserves energy: it takes its light from the image rather than adding to it. Ghosts are
/// added to the image. As in a real camera, both are only visible from sources far brighter than
/// the exposure: use physical light units and exposure.
///
/// This replaces [`Bloom`](crate::bloom::Bloom); don't use both on one camera.
///
/// The flare is made from the image before temporal antialiasing, which dims small lights and loses
/// those under a pixel. It is added after TAA, motion blur and depth of field, which would smear it
/// by the motion and depth of what is behind it. So the flare of a light that is out of focus or
/// moving stays sharp.
///
/// The patterns of the glare and the ghosts are computed on the CPU, which takes from about a tenth of
/// a second on the smallest grid to most of a second on the largest. The first ones are computed
/// within the first frame, and the first ghosts' within the frame that turns them on. When the window
/// size or a setting that shapes them changes, the new ones are made in the background, and the old
/// ones are drawn until then. For ghosts, the field of view is one of those settings. The intensities
/// can change every frame at no cost.
///
/// Limitations:
/// - Only what is on screen flares: a light just outside the view casts no ghosts.
/// - Ghosts are not clipped by the lens barrel, so they keep their full aperture shape at the
///   edges of the image.
/// - Glare is computed at a reduced resolution ([`resolution`](Self::resolution)), so it is
///   smooth, not pixel sharp, near the source.
/// - Ghosts take the field of view from a perspective projection. With any other, they are placed
///   as for a vertical field of view of 50 degrees.
/// - Only for [`Camera3d`](bevy_camera::Camera3d).
/// - Needs compute shaders: not supported on WebGL2.
/// - On the web, and without the `multi_threaded` feature, there is no background: new patterns are
///   computed within a frame.
#[derive(Component, Reflect, Clone, Debug)]
#[reflect(Component, Default, Clone, Debug)]
#[require(Hdr)]
pub struct LensFlare {
    /// The glare's strength. At `1.0`, the starburst's spikes carry as much light as a real lens's
    /// diffraction at [`aperture_f_stops`](Self::aperture_f_stops), on a full-frame sensor (24 mm tall). The
    /// starburst is drawn larger than a real one ([`starburst_size`](Self::starburst_size)), so
    /// this sets the share of each pixel's light that goes into it to match: about 3% at f/8
    /// with the defaults. Values above `1.0` are stronger than a real lens, up to where all of the
    /// light is glare. `0.0` turns the glare off.
    pub intensity: f32,
    /// The shape of the iris, which shapes the starburst and the ghosts.
    pub aperture: Aperture,
    /// The size of the diffraction starburst: the radius of its central disk as a fraction of
    /// the image's height. For a real lens this is far smaller than a pixel; larger values make
    /// the pattern read at screen resolution.
    ///
    /// The starburst can't be drawn smaller than the grid resolves: about `0.018` with a
    /// [`resolution`](Self::resolution) of `512`, `0.009` with `1024` and `0.0045` with `2048`, in a
    /// 16:9 view. The default is below all three, so it draws the smallest starburst of each grid.
    /// Below that, this only sets the size of the halo's bright center.
    pub starburst_size: f32,
    /// The share of the light that the glass scatters into a smooth halo, at an
    /// [`intensity`](Self::intensity) of `1.0`. Unlike the starburst, it doesn't change with the
    /// [`aperture_f_stops`](Self::aperture_f_stops). From `0.0` (no halo) to `1.0`; the default is `0.0044`.
    pub halo: f32,
    /// The lens's f-number, at least `0.5`. A smaller f-number makes larger, dimmer ghosts and
    /// weaker diffraction spikes. The ghosts stop growing at the widest that the stop of the
    /// [`lens`](Self::lens) opens, about f/2 for the default lens.
    ///
    /// The camera's exposure ([`PhysicalCameraParameters`](bevy_camera::PhysicalCameraParameters))
    /// and [`DepthOfField`](crate::dof::DepthOfField) each have an f-number of their own.
    pub aperture_f_stops: f32,
    /// The lens whose internal reflections make the ghosts.
    pub lens: LensDesign,
    /// Scales the ghosts' brightness. At `1.0` they are as bright as the lens's coatings make
    /// them. Off by default (`0.0`), since they add to the cost.
    pub ghost_intensity: f32,
    /// The side of the square FFT grid: `512`, `1024` (the default) or `2048`. The image fills up
    /// to half of its width, and the rest keeps the glare from wrapping around the screen. Each
    /// grid cell covers a whole number of screen pixels: at 1080p, 2 x 2 with `2048`, 4 x 4 with
    /// `1024` and 8 x 8 with `512`, and twice as wide at 4K. Larger is sharper and slower. `2048`
    /// needs 32 KiB of workgroup memory, more than WebGPU guarantees; on devices with less, it
    /// runs at `1024`.
    ///
    /// Other values are rounded down to one of the three, and those under `512` up to it.
    pub resolution: u32,
    /// What spreads the light: a lens's diffraction and scattering (the default), or the same
    /// blur as Bevy's `Bloom`, for comparing.
    pub glare: Glare,
    /// How to keep "fireflies", single pixels of specular aliasing that flicker from frame to
    /// frame, from making glare that flickers with them. Off by default: with temporal
    /// antialiasing, the flare is averaged over frames, which steadies it.
    pub fireflies: Fireflies,
}

/// How a [`LensFlare`] treats fireflies: pixels much brighter than those around them, which
/// specular aliasing makes appear and vanish from frame to frame.
#[derive(Reflect, Clone, Copy, Default, PartialEq, Eq, Debug)]
#[reflect(Default, Clone, PartialEq, Debug)]
pub enum Fireflies {
    /// Spread every pixel's light alike, as a real lens does.
    #[default]
    Off,
    /// Before spreading, limit each pixel's brightness to the brightest of its eight neighbors.
    /// A lone bright pixel loses most of its glare. A light more than a pixel across keeps all of
    /// it. For rendering without temporal antialiasing.
    Clamp,
    /// Dim every pixel as Bevy's bloom does. A pixel of luminance `L` is multiplied by
    /// `0.5 / (1 + L / 8) + 0.5 / (1 + L / 32)`, so it counts as 20 at most. Everything much
    /// brighter than that makes about the same small glare, lamps and the sun included. For
    /// matching Bloom.
    Bloom,
}

/// What spreads the light in a [`LensFlare`].
#[derive(Reflect, Clone, Copy, Default, PartialEq, Eq, Debug)]
#[reflect(Default, Clone, PartialEq, Debug)]
pub enum Glare {
    /// A lens's diffraction through the [`aperture`](LensFlare::aperture), and the
    /// [`halo`](LensFlare::halo) from scattering.
    #[default]
    Lens,
    /// The same blur as Bevy's `Bloom::NATURAL`, taken from its mip chain. With
    /// [`Fireflies::Bloom`] and an [`intensity`](LensFlare::intensity) of `1.0`, it matches Bloom.
    /// The aperture, halo, starburst size and f-number don't apply.
    Bloom,
}

impl Default for LensFlare {
    fn default() -> Self {
        Self {
            intensity: 1.0,
            aperture: Aperture::default(),
            starburst_size: 0.004,
            halo: 0.0044,
            aperture_f_stops: 8.0,
            lens: LensDesign::default(),
            ghost_intensity: 0.0,
            resolution: 1024,
            glare: Glare::Lens,
            fireflies: Fireflies::Off,
        }
    }
}

impl LensFlare {
    /// Whether it changes the image at all.
    pub(super) fn is_on(&self) -> bool {
        self.intensity > 0.0 || self.ghost_intensity > 0.0
    }

    /// Bevy's `Bloom::NATURAL`, done by FFT: the same blur and the same dimming of bright pixels.
    /// No ghosts. It uses the 512 grid, whose glow around small lights is slightly softer than
    /// Bloom's. The 1024 grid matches it more closely.
    pub fn bevy_bloom() -> Self {
        Self {
            glare: Glare::Bloom,
            fireflies: Fireflies::Bloom,
            resolution: 512,
            ..Self::default()
        }
    }

    /// Glare as a human eye sees it, rather than a camera: a round pupil about 4 mm across,
    /// with eyelashes, lens fibers and particles in the eye
    /// ([`Aperture::human_pupil`]), and the eye's optics ([`LensDesign::human_eye`]). The eye
    /// scatters more light than glass, so the halo is stronger. Open the pupil at night by
    /// lowering [`aperture_f_stops`](Self::aperture_f_stops): about f/2.4 for a 7 mm pupil.
    pub fn human_eye() -> Self {
        Self {
            aperture: Aperture::human_pupil(),
            lens: LensDesign::human_eye(),
            aperture_f_stops: 4.0,
            halo: 0.0083,
            ..Self::default()
        }
    }
}
