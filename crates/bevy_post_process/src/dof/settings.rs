use super::{
    pipeline::CompositePipelineIds,
    resources::{DepthOfFieldHistory, DepthOfFieldLights, DepthOfFieldTextures, TILE_SIZE},
};
use bevy_camera::{Camera, PhysicalCameraParameters, Projection, TonemappingPass};
use bevy_ecs::{
    component::Component,
    query::QueryItem,
    reflect::ReflectComponent,
    system::{lifetimeless::Read, Query},
};
use bevy_math::{ops, FloatExt, URect, UVec2, UVec4, Vec4, Vec4Swizzles};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_render::{
    extract_component::ExtractComponent, render_resource::ShaderType,
    sync_component::SyncComponent, RenderApp,
};
use bevy_utils::{default, once};
use core::f32::consts::PI;
use tracing::warn;

/// A component that enables a [depth of field] effect when added to a [`Camera3d`], which blurs what
/// the camera isn't focused on, like a lens does.
///
/// ```
/// # use bevy_post_process::dof::DepthOfField;
/// # use bevy_camera::Camera3d;
/// # use bevy_core_pipeline::prepass::MotionVectorPrepass;
/// # use bevy_ecs::prelude::*;
/// # use bevy_render::view::Msaa;
/// # fn test(mut commands: Commands) {
/// commands.spawn((
///     Camera3d::default(),
///     DepthOfField {
///         focal_distance: 4.0,
///         aperture_f_stops: 1.4,
///         ..Default::default()
///     },
///     // Optional: without these two, small bright things flicker.
///     MotionVectorPrepass,
///     Msaa::Off,
/// ));
/// # }
/// ```
///
/// It runs before temporal anti-aliasing, motion blur and bloom.
///
/// # Usage notes
///
/// - Things smaller than a pixel that are there in one frame and gone in the next, such as glints,
///   flicker, each as a whole disc. With a [`MotionVectorPrepass`] and [`Msaa::Off`], both of which
///   temporal anti-aliasing needs too, they are averaged over the last frames instead.
/// - What a blurred thing in the foreground hides isn't in the image, so the background seen through
///   its edge is guessed from what is around it.
/// - Transparent things blur like what is behind them.
/// - The image comes out opaque, so don't use it on a camera that is drawn over another's image.
/// - Cameras that share a render target, as for split screen, also need [`Hdr`]. Without it their image
///   is tonemapped before this blurs it, and bright things lose their discs.
/// - Custom projections get no blur, and DLSS isn't supported. A [`sub_camera_view`] or an oblique
///   [`near_clip_plane`] makes the amount of blur wrong.
/// - It needs compute shaders. Without them, the plugin logs a warning and does nothing. WebGL2 isn't
///   supported.
///
/// [depth of field]: https://en.wikipedia.org/wiki/Depth_of_field
/// [`Camera3d`]: bevy_camera::Camera3d
/// [`Hdr`]: bevy_camera::Hdr
/// [`Msaa::Off`]: bevy_render::view::Msaa::Off
/// [`sub_camera_view`]: Camera::sub_camera_view
/// [`near_clip_plane`]: bevy_camera::PerspectiveProjection::near_clip_plane
/// [`MotionVectorPrepass`]: bevy_core_pipeline::prepass::MotionVectorPrepass
#[derive(Component, Reflect, Clone, Copy, Debug)]
#[reflect(Component, Default, Clone, Debug)]
#[require(TonemappingPass)]
#[doc(alias = "Bokeh")]
pub struct DepthOfField {
    /// The distance in meters to the location in focus.
    ///
    /// Note that this also applies to an orthographic camera. Moving the camera
    /// along its view direction moves the focal plane, whereas it normally
    /// only affects the near and far clipping planes.
    pub focal_distance: f32,

    /// The height of the [image sensor format] in meters.
    ///
    /// Focal length is derived from the FOV and this value. The default is
    /// 18.66mm, matching the [Super 35] format, which is popular in cinema.
    ///
    /// An orthographic camera can be thought of as a perspective camera with an
    /// infinite focal length, pulled back to infinity while its FOV shrinks so
    /// that its view height at the focal plane stays equal to the orthographic
    /// view height. Blurring an orthographic camera in this way works the same
    /// as a perspective camera: `sensor_height` and `aperture_f_stops` are
    /// applied in the same fashion. If the view height is at or below
    /// `sensor_height`, everything out of focus will get the maximum blur.
    ///
    /// [image sensor format]: https://en.wikipedia.org/wiki/Image_sensor_format
    ///
    /// [Super 35]: https://en.wikipedia.org/wiki/Super_35
    pub sensor_height: f32,

    /// Along with the focal length, controls how much objects not in focus are
    /// blurred.
    ///
    /// **Tip:** For an orthographic camera, set `sensor_height` to half the
    /// height of the view in world units. Then `aperture_f_stops` is precisely
    /// the distance, in world units, from the focal plane at which the blur is
    /// one world unit in diameter.
    pub aperture_f_stops: f32,

    /// The maximum diameter, in pixels, that we allow a circle of confusion to be.
    ///
    /// A circle of confusion essentially describes the size of a blur.
    ///
    /// This value is nonphysical but is useful for avoiding pathologically-slow
    /// behavior. Larger values cost more and are noisier. It is limited to a
    /// fifth of the width of the view. 0 turns the effect off.
    pub max_circle_of_confusion_diameter: f32,

    /// Objects are never considered to be farther away than this distance as
    /// far as depth of field is concerned, even if they actually are.
    ///
    /// This is primarily useful to control the blur on backgrounds, such as
    /// skyboxes.
    ///
    /// These are treated as being very far away:
    ///  - when using a perspective camera, the skybox is considered to be at
    ///    infinity
    ///  - when using an orthographic camera, the skybox is considered to be at
    ///    the far plane
    ///
    /// In both cases, their circle of confusion can be very large, capped only
    /// by the `max_circle_of_confusion_diameter`, resulting in an extremely
    /// strong blur.
    ///
    /// This value caps the strength of the blur, by controlling the maximum
    /// "perceived" depth, allowing it to be used to essentially adjust how "far
    /// away" the skybox or background appear.
    pub max_depth: f32,

    /// Samples per pixel of the image that is blurred, for each of the background and the foreground.
    /// 32 by default, and 256 at most. More has less noise. 0 turns the effect off.
    pub samples: u32,
    /// Sides of the aperture, which out of focus lights take the shape of. 0 by default. Anything under
    /// 3 is a circle.
    pub blades: u32,
    /// How far the aperture's blades bow outward, from 0, the default, for straight sides, to 1 for a
    /// circle.
    pub roundness: f32,
    /// Turns the aperture, in radians, counterclockwise. At 0, the default, a corner points right in
    /// what is beyond the focus, and left in what is nearer.
    pub rotation: f32,
    /// Set to true to forget the last frames, such as when the camera cuts to another view.
    ///
    /// It is set back to false at the start of the next frame.
    pub reset: bool,
    /// The size of the image that is blurred. A quarter of the view's width and height by default.
    pub resolution: DepthOfFieldResolution,
}

/// The size of the image that [`DepthOfField`] blurs, next to the camera's.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default, Clone, Debug, PartialEq)]
pub enum DepthOfFieldResolution {
    /// Half its width and height. Takes about 1.8 times as long, for finer detail in slight blurs.
    Half,
    /// A quarter of its width and height.
    #[default]
    Quarter,
}

impl DepthOfField {
    /// Initializes [`DepthOfField`] from a set of
    /// [`PhysicalCameraParameters`].
    ///
    /// By passing the same [`PhysicalCameraParameters`] object to this function
    /// and to [`bevy_camera::Exposure::from_physical_camera`], matching
    /// results for both the exposure and depth of field effects can be
    /// obtained.
    ///
    /// All fields of the returned [`DepthOfField`] other than
    /// `sensor_height` and `aperture_f_stops` are set to their default values.
    pub fn from_physical_camera(camera: &PhysicalCameraParameters) -> DepthOfField {
        DepthOfField {
            sensor_height: camera.sensor_height,
            aperture_f_stops: camera.aperture_f_stops,
            ..default()
        }
    }
}

impl Default for DepthOfField {
    fn default() -> Self {
        let physical_camera_default = PhysicalCameraParameters::default();
        Self {
            focal_distance: 10.0,
            aperture_f_stops: physical_camera_default.aperture_f_stops,
            sensor_height: physical_camera_default.sensor_height,
            max_circle_of_confusion_diameter: 64.0,
            max_depth: f32::INFINITY,
            samples: 32,
            blades: 0,
            roundness: 0.0,
            rotation: 0.0,
            reset: false,
            resolution: DepthOfFieldResolution::default(),
        }
    }
}

/// A distance far enough to be infinity, which not every platform can give a shader.
const FAR: f32 = 1e9;
/// The limit on [`DepthOfField::max_circle_of_confusion_diameter`], as a fraction of the view's width,
/// and on [`DepthOfField::samples`]. With much more the GPU can take so long that the system resets it.
const MAX_DIAMETER: f32 = 0.2;
const MAX_SAMPLES: u32 = 256;

/// [`DepthOfField`] on the GPU. Must match `DepthOfField` in `utils.wesl`.
#[derive(Component, ShaderType, Clone, Copy, Debug)]
pub struct DepthOfFieldUniform {
    /// The clip matrix's elements that turn depth into a distance: `z_axis.z`, `w_axis.z`,
    /// `z_axis.w` and `w_axis.w`.
    depth_from_view: Vec4,
    /// Where the camera's viewport starts, and its size, in pixels.
    pub(super) viewport: UVec4,
    focal_distance: f32,
    /// What a distance from the focus is multiplied by for a blur radius in pixels of the small
    /// image. In a perspective view, that is then multiplied by the focal distance over the distance.
    blur_scale: f32,
    max_depth: f32,
    /// The largest blur radius, in pixels of the small image.
    max_radius: f32,
    samples: u32,
    /// Sides of the aperture. Under 3 is a circle.
    blades: u32,
    /// From 0 for straight sides to 1 for a circle.
    roundness: f32,
    rotation: f32,
    /// The distance from the aperture's center to the middle of a side, before rounding, for an
    /// aperture with the area of a circle of radius 1.
    aperture_apothem: f32,
    /// The distance from the aperture's center to a corner, after rounding.
    aperture_reach: f32,
    /// Whether to forget the last frames.
    reset: u32,
    /// Pixels of the full size image in each pixel of the shrunk one, to each side.
    scale: u32,
}

/// Like [`f32::clamp`], but NaN becomes `low`.
fn clamp(value: f32, low: f32, high: f32) -> f32 {
    if value.is_nan() {
        low
    } else {
        value.clamp(low, high)
    }
}

impl DepthOfFieldUniform {
    /// `None` if there is nothing to draw.
    fn new(settings: &DepthOfField, projection: &Projection, viewport: URect) -> Option<Self> {
        let size = viewport.size();
        let samples = settings.samples.min(MAX_SAMPLES);
        let max_diameter = clamp(
            settings.max_circle_of_confusion_diameter,
            0.0,
            MAX_DIAMETER * size.x as f32,
        );
        if size.x == 0 || size.y == 0 || samples == 0 || max_diameter == 0.0 {
            return None;
        }

        let scale = match settings.resolution {
            DepthOfFieldResolution::Half => 2,
            DepthOfFieldResolution::Quarter => 4,
        };
        let focal_distance = clamp(settings.focal_distance, f32::EPSILON, FAR);
        // The height of the view at the focal distance.
        let view_height = match projection {
            Projection::Perspective(p) => 2.0 * focal_distance * ops::tan(0.5 * p.fov),
            Projection::Orthographic(o) => o.area.height(),
            Projection::Custom(_) => {
                once!(warn!(
                    "Depth of field needs a perspective or an orthographic projection."
                ));
                return None;
            }
        };
        let sensor_height = clamp(settings.sensor_height, 0.0, FAR);
        // See `blur_radius` in `utils.wesl` for the derivation. Kept finite when focused within the focal length.
        let blur_scale = sensor_height
            / (settings.aperture_f_stops * view_height * (view_height - sensor_height))
                .max(f32::EPSILON);

        let roundness = clamp(settings.roundness, 0.0, 1.0);
        let (aperture_apothem, aperture_reach) = if settings.blades < 3 {
            (1.0, 1.0)
        } else {
            let half_side = PI / settings.blades as f32;
            let apothem = (half_side / ops::tan(half_side)).sqrt();
            let corner = apothem / ops::cos(half_side);
            (apothem, corner.lerp(1.0, roundness))
        };

        let clip_from_view = projection.get_clip_from_view();
        Some(Self {
            depth_from_view: Vec4::new(
                clip_from_view.z_axis.z,
                clip_from_view.w_axis.z,
                clip_from_view.z_axis.w,
                clip_from_view.w_axis.w,
            ),
            viewport: UVec4::new(viewport.min.x, viewport.min.y, size.x, size.y),
            focal_distance,
            // From a diameter as a fraction of the view's height: half for the radius, in
            // pixels of the small image.
            blur_scale: blur_scale * size.y as f32 * 0.5 / scale as f32,
            max_depth: clamp(settings.max_depth, f32::EPSILON, FAR),
            max_radius: max_diameter * 0.5 / scale as f32,
            samples,
            blades: settings.blades,
            roundness,
            rotation: if settings.rotation.is_finite() {
                settings.rotation
            } else {
                0.0
            },
            aperture_apothem,
            aperture_reach,
            reset: settings.reset as u32,
            scale,
        })
    }

    /// The size of the small image, which covers the viewport.
    pub(super) fn small_size(&self) -> UVec2 {
        self.viewport.zw().map(|n| n.div_ceil(self.scale))
    }

    /// The size of the coarse image, which covers the small one.
    pub(super) fn coarse_size(&self) -> UVec2 {
        self.small_size().map(|n| n.div_ceil(2))
    }

    /// The size of the small image in tiles.
    pub(super) fn tile_count(&self) -> UVec2 {
        self.small_size().map(|n| n.div_ceil(TILE_SIZE))
    }
}

impl SyncComponent<RenderApp> for DepthOfField {
    type Target = (
        DepthOfFieldUniform,
        CompositePipelineIds,
        DepthOfFieldTextures,
        DepthOfFieldHistory,
        DepthOfFieldLights,
    );
}

impl ExtractComponent<RenderApp> for DepthOfField {
    type QueryData = (Read<Self>, Read<Projection>, Read<Camera>);
    type QueryFilter = ();
    type Out = DepthOfFieldUniform;

    fn extract_component(
        (settings, projection, camera): QueryItem<Self::QueryData>,
    ) -> Option<Self::Out> {
        if !camera.is_active {
            return None;
        }
        DepthOfFieldUniform::new(settings, projection, camera.physical_viewport_rect()?)
    }
}

/// Sets [`DepthOfField::reset`] back, once a frame was rendered with it.
pub(super) fn finish_reset(mut cameras: Query<&mut DepthOfField>) {
    for mut settings in &mut cameras {
        if settings.reset {
            settings.reset = false;
        }
    }
}

/// Given the sensor height and the FOV, returns the focal length.
///
/// See <https://photo.stackexchange.com/a/97218>.
pub fn calculate_focal_length(sensor_height: f32, fov: f32) -> f32 {
    0.5 * sensor_height / ops::tan(0.5 * fov)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_camera::{OrthographicProjection, PerspectiveProjection};
    use bevy_math::{FloatPow, Rect};

    const VIEWPORT: URect = URect {
        min: UVec2::new(10, 20),
        max: UVec2::new(1290, 740),
    };

    fn uniform(settings: DepthOfField) -> Option<DepthOfFieldUniform> {
        DepthOfFieldUniform::new(&settings, &Projection::default(), VIEWPORT)
    }

    #[test]
    fn bad_settings_stay_finite() {
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let good = DepthOfField::default();
            for settings in [
                DepthOfField {
                    focal_distance: bad,
                    ..good
                },
                DepthOfField {
                    aperture_f_stops: bad,
                    ..good
                },
                DepthOfField {
                    sensor_height: bad,
                    ..good
                },
                DepthOfField {
                    max_depth: bad,
                    ..good
                },
                DepthOfField {
                    max_circle_of_confusion_diameter: bad,
                    ..good
                },
                DepthOfField {
                    roundness: bad,
                    ..good
                },
                DepthOfField {
                    rotation: bad,
                    ..good
                },
            ] {
                let Some(u) = uniform(settings) else {
                    assert_ne!(
                        settings.max_circle_of_confusion_diameter,
                        good.max_circle_of_confusion_diameter,
                        "{settings:?} draws nothing"
                    );
                    continue;
                };
                for value in [
                    u.focal_distance,
                    u.blur_scale,
                    u.max_depth,
                    u.max_radius,
                    u.roundness,
                    u.rotation,
                    // The radius of something far away, in a perspective view.
                    u.blur_scale * (u.max_depth - u.focal_distance) * u.focal_distance
                        / u.max_depth,
                ] {
                    assert!(value.is_finite(), "{settings:?} gives {u:?}");
                }
                assert!(u.focal_distance > 0.0 && u.max_depth > 0.0 && u.blur_scale >= 0.0);
            }
        }
    }

    #[test]
    fn blur_is_that_of_a_thin_lens() {
        let (focus, distance, f_stops, sensor_height, fov) = (4.0, 9.0, 1.4, 0.024, 0.5);
        let settings = DepthOfField {
            focal_distance: focus,
            aperture_f_stops: f_stops,
            sensor_height,
            resolution: DepthOfFieldResolution::Half,
            ..default()
        };
        let projection = Projection::from(PerspectiveProjection { fov, ..default() });
        let u = DepthOfFieldUniform::new(&settings, &projection, VIEWPORT).unwrap();

        // The field of view is that of the lens when focused at infinity.
        let focal_length = 0.5 * sensor_height / ops::tan(0.5 * fov);
        let on_sensor = focal_length / f_stops * focal_length / (focus - focal_length)
            * (distance - focus)
            / distance;
        // The radius in the small image, as `blur_radius` in `utils.wesl` has it.
        let expected = on_sensor / sensor_height * 720.0 / 4.0;
        let radius = u.blur_scale * (distance - focus) * focus / distance;
        assert!((radius / expected - 1.0).abs() < 1e-4);
    }

    #[test]
    fn orthographic_blur_is_as_documented() {
        let settings = DepthOfField {
            aperture_f_stops: 2.0,
            // Half the view's height.
            sensor_height: 3.0,
            resolution: DepthOfFieldResolution::Half,
            ..default()
        };
        let projection = Projection::from(OrthographicProjection {
            area: Rect::new(-4.0, -3.0, 4.0, 3.0),
            ..OrthographicProjection::default_3d()
        });
        let u = DepthOfFieldUniform::new(&settings, &projection, VIEWPORT).unwrap();
        // 2 units from the focus, the blur is 1 of the view's 6 units wide.
        let radius = u.blur_scale * 2.0;
        assert!((radius - 720.0 / 6.0 / 4.0).abs() < 1e-3);
    }

    #[test]
    fn resolutions_blur_alike() {
        let [half, quarter] = [
            DepthOfFieldResolution::Half,
            DepthOfFieldResolution::Quarter,
        ]
        .map(|resolution| {
            uniform(DepthOfField {
                resolution,
                ..default()
            })
            .unwrap()
        });
        assert_eq!(half.blur_scale, quarter.blur_scale * 2.0);
        assert_eq!(half.max_radius, quarter.max_radius * 2.0);
    }

    #[test]
    fn costly_settings_are_limited() {
        let u = uniform(DepthOfField {
            max_circle_of_confusion_diameter: 1e4,
            samples: u32::MAX,
            ..default()
        })
        .unwrap();
        assert_eq!(u.samples, MAX_SAMPLES);
        assert_eq!(u.max_radius, MAX_DIAMETER * 1280.0 * 0.5 / u.scale as f32);
    }

    #[test]
    fn nothing_to_draw() {
        assert!(uniform(DepthOfField {
            samples: 0,
            ..default()
        })
        .is_none());
        assert!(uniform(DepthOfField {
            max_circle_of_confusion_diameter: 0.0,
            ..default()
        })
        .is_none());
    }

    #[test]
    fn apertures_have_the_area_of_a_circle() {
        for blades in 3..12 {
            let u = uniform(DepthOfField {
                blades,
                ..default()
            })
            .unwrap();
            let half_side = PI / blades as f32;
            let area = blades as f32 * u.aperture_apothem.squared() * ops::tan(half_side);
            assert!((area - PI).abs() < 1e-4, "{blades} blades have area {area}");
            assert!(u.aperture_reach > 1.0);
        }
        let rounded = uniform(DepthOfField {
            blades: 5,
            roundness: 1.0,
            ..default()
        })
        .unwrap();
        assert_eq!(rounded.aperture_reach, 1.0);
    }

    #[test]
    fn small_size_covers_odd_viewports() {
        let viewport = URect::new(0, 0, 1281, 1);
        for (resolution, width) in [
            (DepthOfFieldResolution::Half, 641),
            (DepthOfFieldResolution::Quarter, 321),
        ] {
            let settings = DepthOfField {
                resolution,
                ..default()
            };
            let u = DepthOfFieldUniform::new(&settings, &Projection::default(), viewport).unwrap();
            assert_eq!(u.small_size(), UVec2::new(width, 1));
        }
    }
}
