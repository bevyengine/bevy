use bevy_camera::Hdr;
use bevy_ecs::{component::Component, reflect::ReflectComponent};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};

use crate::lens_flare::Aperture;

/// Lens glare: the light a camera lens spreads around bright sources.
///
/// The flare is made from the image itself, so everything bright flares, without sprites or
/// per-light setup.
///
/// Glare is the bloom and starburst around a light. The image is convolved with the lens's
/// point spread function, which includes diffraction at the [`aperture`](Self::aperture), and
/// scattering in the glass ([`halo`](Self::halo)). This uses an FFT, so the cost does not depend
/// on how large the glare is.
///
/// ```
/// # use bevy_camera::Camera3d;
/// # use bevy_ecs::prelude::*;
/// # use bevy_post_process::lens_flare::LensFlare;
/// # fn setup(mut commands: Commands) {
/// commands.spawn((
///     Camera3d::default(),
///     LensFlare {
///         intensity: 2.0,
///         ..Default::default()
///     },
/// ));
/// # }
/// ```
///
/// Glare conserves energy. It is only visible around sources far brighter than the exposure, so use
/// physical light units and exposure.
///
/// This replaces [`Bloom`](crate::bloom::Bloom). Don't use both on the same camera.
///
/// # Usage Notes
///
/// The flare is made from the image before temporal anti-aliasing, and added after TAA, motion blur
/// and depth of field. This means that the flare of a light that is moving or out of focus stays
/// sharp.
///
/// The pattern of the glare is computed on the CPU, which can take a few seconds with a
/// [`resolution`](Self::resolution) of `2048`. This happens in the background, so the glare appears
/// shortly after the camera is spawned. The pattern is recomputed when the window size or a setting
/// that shapes it changes, and the old one is used until the new one is ready.
/// [`intensity`](Self::intensity) can change every frame without recomputing anything.
///
/// # Limitations
///
/// - Only what is on screen flares.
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
    /// Shapes the starburst.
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
    /// The lens's f-number, at least `0.5`. A smaller f-number makes weaker diffraction spikes.
    ///
    /// The camera's exposure ([`PhysicalCameraParameters`](bevy_camera::PhysicalCameraParameters))
    /// and [`DepthOfField`](crate::dof::DepthOfField) each have an f-number of their own.
    pub aperture_f_stops: f32,
    /// The side of the square FFT grid: `512`, `1024` (the default) or `2048`. The image fills up
    /// to half of its width, and the rest keeps the glare from wrapping around the screen. Each
    /// grid cell covers about a whole number of screen pixels: at 1080p, 2 x 2 with `2048`, 4 x 4
    /// with `1024` and 8 x 8 with `512`. Larger is sharper and slower.
    /// `2048` needs 32 KiB of workgroup memory, more than WebGPU guarantees. Devices with less use
    /// the largest grid that fits.
    ///
    /// Other values are rounded down to one of the three, and those under `512` up to it.
    pub resolution: u32,
}

impl Default for LensFlare {
    fn default() -> Self {
        Self {
            intensity: 1.0,
            aperture: Aperture::default(),
            starburst_size: 0.004,
            halo: 0.0044,
            aperture_f_stops: 8.0,
            resolution: 1024,
        }
    }
}

impl LensFlare {
    pub(super) fn is_on(&self) -> bool {
        self.intensity > 0.0
    }

    /// Glare as a human eye sees it, with [`Aperture::human_pupil`].
    /// The eye scatters more light than glass, so the halo is stronger. The pupil is about 4 mm
    /// across. Open it at night by lowering [`aperture_f_stops`](Self::aperture_f_stops): about
    /// f/2.4 for a 7 mm pupil.
    pub fn human_eye() -> Self {
        Self {
            aperture: Aperture::human_pupil(),
            aperture_f_stops: 4.0,
            halo: 0.0083,
            ..Self::default()
        }
    }
}
