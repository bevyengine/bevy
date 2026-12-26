//! The [`MotionBlur`] component that users configure, and the uniform that carries its settings to
//! the shaders.

use bevy_camera::{Camera, Camera3d, TonemappingPass};
use bevy_core_pipeline::prepass::MotionVectorPrepass;
use bevy_ecs::{
    component::Component,
    query::{QueryItem, With},
    reflect::ReflectComponent,
};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_render::{
    extract_component::ExtractComponent, render_resource::ShaderType,
    sync_component::SyncComponent, RenderApp,
};

use super::{pipeline::MotionBlurPipelines, MotionBlurTextures};

/// A component that enables and configures motion blur when added to a 3D camera.
///
/// Motion blur is an effect that simulates how moving objects blur as they change position during
/// the exposure of film, a sensor, or an eyeball.
///
/// Because rendering simulates discrete steps in time, we use per-pixel motion vectors to estimate
/// the path of objects between frames. A gather filter based on *A Fast and Stable Feature-Aware
/// Motion Blur Filter* (Guertin et al., HPG 2014) then reconstructs the blur from them, including
/// outside of the silhouettes of moving objects.
///
/// This kind of implementation has some limitations:
/// - Only what is visible in the current frame can be revealed behind a moving object. Background
///   that is hidden by the object is approximated with nearby background.
/// - Without [`MotionBlur::velocity_history`], motion is assumed to be linear during the exposure.
/// - Transparent objects do not write to depth or motion vectors, so they are blurred with the
///   motion of whatever is behind them, not their own.
/// - The blur radius is limited to [`MotionBlur::max_blur`].
/// - The result is noisy at low sample counts. Motion blur runs after temporal anti-aliasing, which
///   does not reduce this noise.
/// - MSAA is not supported on WebGL2. It is on by default, so add `Msaa::Off` to the camera there.
///
/// With the default settings, it uses about 20 bytes of memory per pixel of the camera's render
/// target: 42 MB at 1080p.
///
/// # Usage
///
/// Add the [`MotionBlur`] component to a 3D camera to enable and configure motion blur
/// for that camera.
///
/// ```
/// # use bevy_post_process::motion_blur::MotionBlur;
/// # use bevy_camera::Camera3d;
/// # use bevy_ecs::prelude::*;
/// # fn test(mut commands: Commands) {
/// commands.spawn((
///     Camera3d::default(),
///     MotionBlur::default(),
/// ));
/// # }
/// ```
#[derive(Reflect, Component, Clone)]
#[reflect(Component, Default, Clone)]
#[require(MotionVectorPrepass, TonemappingPass)]
pub struct MotionBlur {
    /// The strength of motion blur, usually from `0.0` to `1.0`.
    ///
    /// The shutter angle describes the fraction of a frame that a camera's shutter is open and
    /// exposing the film/sensor. For 24fps cinematic film, a shutter angle of 0.5 (180 degrees) is
    /// common. This means that the shutter was open for half of the frame, or 1/48th of a second.
    /// The lower the shutter angle, the less exposure time and thus less blur. Setting this to
    /// `0.0` disables motion blur.
    ///
    /// A value greater than one is non-physical and results in an object's blur stretching further
    /// than it traveled in that frame. This might be a desirable effect for artistic reasons, but
    /// consider allowing users to opt out of this.
    ///
    /// This value is intentionally tied to framerate to avoid the aforementioned non-physical
    /// over-blurring. If you want to emulate a cinematic look, your options are:
    ///   - Framelimit your app to 24fps, and set the shutter angle to 0.5 (180 deg). Note that
    ///     depending on artistic intent or the action of a scene, it is common to set the shutter
    ///     angle between 0.125 (45 deg) and 0.5 (180 deg). This is the most faithful way to
    ///     reproduce the look of film.
    ///   - Set the shutter angle greater than one. For example, to emulate the blur strength of
    ///     film while rendering at 60fps, you would set the shutter angle to `60/24 * 0.5 = 1.25`.
    ///     Note that this will result in artifacts where the motion of objects will stretch further
    ///     than they moved between frames; users may find this distracting.
    pub shutter_angle: f32,
    /// The quality of motion blur: half of the most samples taken per pixel. They are split evenly
    /// between two directions: that of the fastest motion nearby, and that of the pixel itself.
    ///
    /// Higher values reduce the noise in long blurs, and cost more. A blur never takes many more
    /// samples than it is pixels long, so high values change nothing for short ones. Static pixels
    /// next to something moving, where noise shows most, take twice as many.
    ///
    /// Setting this to `0` disables motion blur.
    pub samples: u32,
    /// How much of the blur caused by the camera turning to keep. Clamped between `0.0` and `1.0`.
    ///
    /// At `1.0`, all motion is blurred the same way, like a real camera. Lower values reduce the
    /// blur that players most often find distracting or uncomfortable. With this and
    /// [`camera_translation_blur`](Self::camera_translation_blur) at `0.0`, only the motion of
    /// objects themselves is blurred, and never by more than they move on screen, so an object that
    /// the camera follows stays sharp.
    ///
    /// Values other than `1.0` in either cost a little extra work per pixel.
    pub camera_rotation_blur: f32,
    /// How much of the blur caused by the camera moving to keep. Clamped between `0.0` and `1.0`.
    ///
    /// See [`camera_rotation_blur`](Self::camera_rotation_blur).
    pub camera_translation_blur: f32,
    /// The resolution that the blur is computed at. Lower ones are cheaper, which matters most when
    /// the whole screen moves.
    ///
    /// This has no effect on cameras with a transparent clear color, whose alpha has to be blurred
    /// too: they always use [`MotionBlurResolution::Full`]. Set that for cameras with
    /// `ClearColorConfig::None` that draw over one of those.
    pub resolution: MotionBlurResolution,
    /// The longest blur, on each side of a pixel, as a fraction of the viewport's width.
    ///
    /// Motion that would blur further than this is shortened to this length, keeping its
    /// direction. The default of `0.05` is 96 pixels at 1080p. Larger values let very fast
    /// objects leave longer streaks, but those streaks get noisier, because the same number of
    /// samples are spread over more pixels.
    pub max_blur: f32,
    /// Blur turning motion along the curve it follows, rather than along a straight line.
    ///
    /// A motion vector is the chord from where a point was a frame ago to where it is now, so
    /// blurring along it is right for things moving in straight lines, but not for things turning
    /// fast: the blur of a spinning wheel streaks across it rather than around it. With this on,
    /// blur follows the circle through where each point was in the last frames. Where those are
    /// unknown or don't fit a circle, for example as a point enters the screen, the blur falls back
    /// to a straight line.
    ///
    /// This costs some GPU time, and 6 bytes of memory per pixel of the camera's render target. It
    /// has no effect without compute shaders (WebGL2).
    pub velocity_history: bool,
}

/// The resolution that [`MotionBlur`] is computed at, relative to the camera's render target.
///
/// Pixels that do not move keep their full resolution detail at all of these.
#[derive(Reflect, Default, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[reflect(Default, Debug, Clone, PartialEq, Hash)]
pub enum MotionBlurResolution {
    /// The sharpest blur, for example for stills.
    Full,
    /// Blur one of every 2x2 pixels, and fill in the others from them.
    ///
    /// The blur itself, and the edges of moving objects, are a little softer and noisier than at
    /// full resolution. The difference is hard to see in motion.
    #[default]
    Half,
    /// Blur one of every 4x4 pixels, and fill in the others from them.
    ///
    /// The cheapest, especially with fewer [`MotionBlur::samples`]. The edges of moving objects are
    /// visibly rougher, small bright ones look blocky, and blurs of just a few pixels are left out.
    ///
    /// Turning off [`MotionBlur::velocity_history`] makes it cheaper still, but only do so if
    /// nothing spins fast: the blur of a spinning object then smears out past its edges.
    Quarter,
}

impl MotionBlurResolution {
    /// How many pixels apart the blurred ones are.
    pub(super) fn scale(self) -> u32 {
        match self {
            Self::Full => 1,
            Self::Half => 2,
            Self::Quarter => 4,
        }
    }
}

impl Default for MotionBlur {
    fn default() -> Self {
        Self {
            shutter_angle: 0.5,
            samples: 8,
            camera_rotation_blur: 1.0,
            camera_translation_blur: 1.0,
            resolution: MotionBlurResolution::Half,
            max_blur: 0.05,
            velocity_history: true,
        }
    }
}

impl MotionBlur {
    /// Whether the camera's motion is scaled, which needs it separated from objects' motion.
    pub(super) fn scales_camera_motion(&self) -> bool {
        self.camera_rotation_blur < 1.0 || self.camera_translation_blur < 1.0
    }
}

impl SyncComponent<RenderApp> for MotionBlur {
    type Target = (
        Self,
        MotionBlurUniform,
        MotionBlurPipelines,
        MotionBlurTextures,
    );
}

impl ExtractComponent<RenderApp> for MotionBlur {
    type QueryData = (&'static Self, &'static Camera);
    type QueryFilter = With<Camera3d>;
    type Out = (Self, MotionBlurUniform);

    fn extract_component((motion_blur, camera): QueryItem<Self::QueryData>) -> Option<Self::Out> {
        // Without the component, the view's textures are freed too.
        if !camera.is_active || motion_blur.samples == 0 || motion_blur.shutter_angle <= 0.0 {
            return None;
        }
        let uniform = MotionBlurUniform {
            shutter_angle: motion_blur.shutter_angle,
            samples: motion_blur.samples,
            camera_rotation_blur: motion_blur.camera_rotation_blur.clamp(0.0, 1.0),
            camera_translation_blur: motion_blur.camera_translation_blur.clamp(0.0, 1.0),
            max_blur: motion_blur.max_blur.max(0.0),
            ..Default::default()
        };
        Some((motion_blur.clone(), uniform))
    }
}

/// The settings that the shaders read. Must match `MotionBlur` in `bindings.wesl`.
#[doc(hidden)]
#[derive(Component, ShaderType, Clone, Default)]
pub struct MotionBlurUniform {
    shutter_angle: f32,
    samples: u32,
    camera_rotation_blur: f32,
    camera_translation_blur: f32,
    max_blur: f32,
    // WebGL2 requires uniform structs to be a multiple of 16 bytes.
    _padding_0: f32,
    _padding_1: f32,
    _padding_2: f32,
}
