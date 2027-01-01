use bevy_camera::Hdr;
use bevy_ecs::{component::Component, reflect::ReflectComponent};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};

use crate::lens_flare::{Aperture, LensDesign};

/// Lens glare and lens flare: the light a camera lens spreads around bright sources.
///
/// The flare is made from the image itself, so everything bright flares, without sprites or
/// per-light setup.
///
/// - **Glare** is the bloom and starburst around a light. The image is convolved with the lens's
///   point spread function, which includes diffraction at the [`aperture`](Self::aperture), and
///   scattering in the glass ([`halo`](Self::halo)). This uses an FFT, so the cost does not depend
///   on how large the glare is.
/// - **Ghosts** are light that reflects between surfaces of the [`lens`](Self::lens). Each is an
///   out-of-focus copy of the image in the shape of the aperture. They are off until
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
/// Glare conserves energy, while ghosts are added to the image. Both are only visible around
/// sources far brighter than the exposure, so use physical light units and exposure.
///
/// This replaces [`Bloom`](crate::bloom::Bloom). Don't use both on the same camera.
///
/// # Usage Notes
///
/// The flare is made from the image before temporal anti-aliasing, and added after TAA, motion blur
/// and depth of field. This means that the flare of a light that is moving or out of focus stays
/// sharp.
///
/// The patterns of the glare and the ghosts are computed on the CPU, which can take a few seconds
/// with a [`resolution`](Self::resolution) of `2048`. This happens in the background, so the glare
/// appears shortly after the camera is spawned, followed by the ghosts. The patterns are recomputed
/// when the window size or a setting that shapes them changes, and the old ones are used until the
/// new ones are ready. [`intensity`](Self::intensity) and
/// [`ghost_intensity`](Self::ghost_intensity) can change every frame without recomputing anything,
/// unless that turns the glare or the ghosts on. The ghosts also depend on the camera's field of
/// view.
///
/// # Limitations
///
/// - Only what is on screen flares: a light just outside the view casts no ghosts.
/// - Ghosts are not clipped by the lens barrel, so they keep their full shape at the edges of the
///   image.
/// - Ghosts take the field of view from a perspective projection. With any other, they are placed
///   as for a vertical field of view of 50 degrees.
/// - Only [`Camera3d`](bevy_camera::Camera3d) is supported.
/// - WebGL2 is not supported, because this needs compute shaders.
/// - On the web, and without the `multi_threaded` feature, patterns can't be computed in the
///   background, and cause a hitch instead.
#[derive(Component, Reflect, Clone, Debug)]
#[reflect(Component, Default, Clone, Debug)]
#[require(Hdr)]
pub struct LensFlare {
    /// The glare's strength. At `1.0`, the starburst's spikes carry as much light as a real lens's
    /// diffraction at [`aperture_f_stops`](Self::aperture_f_stops), on a full-frame sensor (24 mm
    /// tall). With the defaults at 1080p, about 3% of the image's light becomes glare. Values above
    /// `1.0` are stronger than a real lens, up to where all of the light is glare. `0.0` turns the
    /// glare off.
    pub intensity: f32,
    /// Shapes the starburst and the ghosts.
    pub aperture: Aperture,
    /// The radius of the starburst's central disk, as a fraction of the image's height. For a real
    /// lens, this is usually smaller than a pixel.
    ///
    /// The starburst can't be drawn smaller than the grid resolves: at 1080p, about `0.018` with a
    /// [`resolution`](Self::resolution) of `512`, `0.009` with `1024` and `0.0045` with `2048`.
    /// The default is below all three, so at 1080p it draws the smallest starburst of each grid.
    /// Below the smallest, this only sets the size of the halo's bright center.
    pub starburst_size: f32,
    /// The share of the light that the glass scatters into a smooth halo, at an
    /// [`intensity`](Self::intensity) of `1.0`. Unlike the starburst, it doesn't change with the
    /// [`aperture_f_stops`](Self::aperture_f_stops). From `0.0` to `1.0`.
    pub halo: f32,
    /// The lens's f-number, at least `0.5`. A smaller f-number makes larger, dimmer ghosts and
    /// weaker diffraction spikes. The ghosts stop growing at the widest that the stop of the
    /// [`lens`](Self::lens) opens, about f/2 for the default lens.
    ///
    /// The camera's exposure ([`PhysicalCameraParameters`](bevy_camera::PhysicalCameraParameters))
    /// and [`DepthOfField`](crate::dof::DepthOfField) each have an f-number of their own.
    pub aperture_f_stops: f32,
    /// Sets the position, size and color of the ghosts.
    pub lens: LensDesign,
    /// Scales the ghosts' brightness. At `1.0` they are as bright as the lens's coatings make
    /// them. Off by default (`0.0`), since they add to the cost.
    pub ghost_intensity: f32,
    /// The side of the square FFT grid: `512`, `1024` (the default) or `2048`. The image fills up
    /// to half of its width, and the rest keeps the glare from wrapping around the screen. Each
    /// grid cell covers about a whole number of screen pixels: at 1080p, 2 x 2 with `2048`, 4 x 4
    /// with `1024` and 8 x 8 with `512`. Larger is sharper and slower.
    /// `2048` needs 32 KiB of workgroup memory, more than WebGPU guarantees. Devices with less use
    /// the largest grid that fits.
    ///
    /// Other values are rounded down to one of the three, and those under `512` up to it.
    pub resolution: u32,
    /// Chooses between the glare of a lens and the blur of `Bloom`.
    pub glare: Glare,
    /// How to keep the glare of fireflies from flickering. Off by default, because the flare is
    /// averaged over frames when temporal anti-aliasing is used.
    pub fireflies: Fireflies,
}

/// How a [`LensFlare`] treats fireflies: pixels much brighter than those around them, which
/// specular aliasing makes appear and vanish from frame to frame.
#[derive(Reflect, Clone, Copy, Default, PartialEq, Eq, Debug)]
#[reflect(Default, Clone, PartialEq, Debug)]
pub enum Fireflies {
    /// Spread the light of every pixel equally, as a real lens does.
    #[default]
    Off,
    /// Before spreading, limit each pixel's brightness to the brightest of its eight neighbors.
    /// A lone bright pixel loses most of its glare. A light several pixels across keeps nearly
    /// all of it. For rendering without temporal anti-aliasing.
    Clamp,
    /// Dim bright pixels as Bevy's bloom does. Everything much brighter than a luminance of 20
    /// makes about the same small glare, lamps and the sun included. For matching `Bloom`.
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
    /// A close match to the blur of Bevy's `Bloom::NATURAL`. With [`Fireflies::Bloom`] and an
    /// [`intensity`](LensFlare::intensity) of `1.0`, the glare matches Bloom.
    /// The aperture, halo, starburst size and f-number don't affect this glare.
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
    pub(super) fn is_on(&self) -> bool {
        self.intensity > 0.0 || self.ghost_intensity > 0.0
    }

    /// The look of [`Bloom::NATURAL`](crate::bloom::Bloom::NATURAL), for comparing the two effects.
    ///
    /// This uses the 512 grid, which is slightly softer than `Bloom` around small lights. The 1024
    /// grid matches it more closely.
    pub fn bevy_bloom() -> Self {
        Self {
            glare: Glare::Bloom,
            fireflies: Fireflies::Bloom,
            resolution: 512,
            ..Self::default()
        }
    }

    /// Glare as a human eye sees it, with [`Aperture::human_pupil`] and [`LensDesign::human_eye`].
    /// The eye scatters more light than glass, so the halo is stronger. The pupil is about 4 mm
    /// across. Open it at night by lowering [`aperture_f_stops`](Self::aperture_f_stops): about
    /// f/2.4 for a 7 mm pupil.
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
