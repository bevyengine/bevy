//! Native GPU regressions for independent focal offsets.
//! Run with `cargo test --test radial_gradient -- --ignored --test-threads=1`.
#![cfg(all(feature = "ui", not(target_family = "wasm")))]

use bevy::{
    camera::RenderTarget,
    prelude::*,
    render::{
        pipelined_rendering::PipelinedRenderingPlugin,
        render_resource::{PollType, TextureFormat},
        renderer::RenderDevice,
        view::screenshot::{Screenshot, ScreenshotCaptured},
        RenderPlugin,
    },
    window::ExitCondition,
    winit::WinitPlugin,
};
use std::time::Duration;

struct Fixture {
    app: App,
    target: RenderTarget,
    size: u32,
}

impl Fixture {
    fn new(size: u32) -> Self {
        let mut app = App::new();
        let plugins = DefaultPlugins
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: ExitCondition::DontExit,
                ..default()
            })
            .set(RenderPlugin {
                synchronous_pipeline_compilation: true,
                ..default()
            })
            .disable::<WinitPlugin>()
            .disable::<PipelinedRenderingPlugin>()
            .disable::<bevy::log::LogPlugin>();
        #[cfg(feature = "bevy_audio")]
        let plugins = plugins.disable::<bevy::audio::AudioPlugin>();
        app.add_plugins(plugins);
        app.finish();
        app.cleanup();
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::new_target_texture(
                size,
                size,
                TextureFormat::Rgba8UnormSrgb,
                None,
            ));
        let target = RenderTarget::Image(image.into());
        app.world_mut().spawn((
            Camera2d,
            Camera {
                clear_color: ClearColorConfig::Custom(Color::NONE),
                ..default()
            },
            target.clone(),
            IsDefaultUiCamera,
        ));
        Self { app, target, size }
    }

    fn frame(&mut self) {
        self.app.update();
        self.app
            .world()
            .resource::<RenderDevice>()
            .wgpu_device()
            .poll(PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(30)),
            })
            .unwrap();
    }

    fn warm_up(&mut self) {
        for _ in 0..15 {
            self.frame();
        }
    }

    // Capture the first visible frame so a later update can't hide stale gradients.
    fn capture(&mut self) -> impl Fn(u32, u32) -> [u8; 4] + use<> {
        let (send, recv) = std::sync::mpsc::channel();
        self.app
            .world_mut()
            .spawn(Screenshot(self.target.clone()))
            .observe(move |event: On<ScreenshotCaptured>| {
                send.send(event.image.clone()).unwrap();
            });
        for _ in 0..30 {
            self.frame();
            if let Ok(image) = recv.try_recv() {
                let pixels = image.try_into_dynamic().unwrap().into_rgba8();
                assert_eq!(pixels.dimensions(), (self.size, self.size));
                return move |x, y| pixels.get_pixel(x, y).0;
            }
        }
        panic!("radial gradient readback timed out");
    }
}

#[test]
#[ignore = "requires GPU"]
fn displaced_ellipse_preserves_rim_and_underlay() {
    let mut scene = Fixture::new(256);
    let node = scene
        .app
        .world_mut()
        .spawn((
            Node {
                width: px(200),
                height: px(120),
                ..default()
            },
            BackgroundGradient(vec![
                LinearGradient::to_top_right(vec![
                    Color::BLACK.into(),
                    Color::srgb(0., 0., 1.).into(),
                ])
                .into(),
                RadialGradient {
                    position: UiPosition::CENTER.at_px(0.5, 0.5),
                    shape: RadialGradientShape::Ellipse(px(80), px(40)),
                    stops: vec![Color::WHITE.into(), Color::WHITE.with_alpha(0.).into()],
                    color_space: InterpolationColorSpace::LinearRgba,
                    ..default()
                }
                .into(),
            ]),
        ))
        .id();
    scene.warm_up();
    let centered = scene.capture();
    let set_focus = |world: &mut World, offset| {
        let mut layers = world.get_mut::<BackgroundGradient>(node).unwrap();
        let Gradient::Radial(g) = &mut layers.0[1] else {
            unreachable!()
        };
        g.focal_offset = offset;
    };
    set_focus(
        scene.app.world_mut(),
        UiPosition::CENTER.at_percent(25., 0.),
    );
    let moved = scene.capture();
    assert_eq!(centered(100, 60), [255; 4]);
    assert_eq!(moved(150, 60), [255; 4]);
    assert!(moved(100, 60)[0] < 255);
    assert_ne!(
        centered(5, 5),
        centered(195, 115),
        "expected a visible underlay"
    );
    // Half-opaque white over blue gives linear red 0.5 (sRGB 188).
    for (x, y) in [(85, 60), (165, 60), (125, 40), (125, 80)] {
        assert!(moved(x, y)[0].abs_diff(188) <= 1, "midpoint ({x},{y})");
    }
    for (x, y) in [
        (20, 60),
        (180, 60),
        (100, 20),
        (100, 100),
        (5, 5),
        (195, 115),
    ] {
        assert_eq!(centered(x, y), moved(x, y));
        assert_eq!(moved(x, y)[0], 0);
    }
    scene.app.world_mut().get_mut::<Node>(node).unwrap().width = px(160);
    let resized = scene.capture();
    assert_eq!(resized(120, 60), [255; 4]);
    // A focus one pixel inside the rim should stay put.
    set_focus(scene.app.world_mut(), UiPosition::CENTER.at_px(0., -39.));
    let near_rim = scene.capture();
    assert_eq!(near_rim(80, 21), [255; 4]);
    assert_eq!(near_rim(80, 20)[0], 0);
    set_focus(scene.app.world_mut(), default());
    let reset = scene.capture();
    assert_eq!(reset(80, 60), [255; 4]);
}

#[test]
#[ignore = "requires GPU"]
fn displaced_radial_distances() {
    let mut scene = Fixture::new(256);
    // Align the center with pixel (127, 127).
    let node = scene
        .app
        .world_mut()
        .spawn(Node {
            width: px(255),
            height: px(255),
            ..default()
        })
        .id();
    scene.warm_up();
    let mut check = |shape, dx, dy, end: f32, samples: &[(i32, i32, u8)]| {
        scene
            .app
            .world_mut()
            .entity_mut(node)
            .insert(BackgroundGradient::from(RadialGradient {
                shape,
                focal_offset: UiPosition::CENTER.at_px(dx, dy),
                stops: vec![Color::WHITE.into(), ColorStop::percent(Color::BLACK, end)],
                color_space: InterpolationColorSpace::LinearRgba,
                ..default()
            }));
        let shot = scene.capture();
        for &(x, y, expected) in samples {
            let pixel = shot((127 + x) as u32, (127 + y) as u32);
            assert!(
                pixel[..3].iter().all(|c| c.abs_diff(expected) <= 1) && pixel[3] == 255,
                "{shape:?} at offset ({x}, {y}) gave {pixel:?}, expected opaque gray {expected}"
            );
        }
    };

    // Each ray midpoint is 50% white (sRGB 188).
    let circle = RadialGradientShape::Circle(px(60));
    check(
        circle,
        -20.,
        -10.,
        100.,
        &[
            (-40, -5, 188),
            (20, -5, 188),
            (-10, -35, 188),
            (-10, 25, 188),
        ],
    );
    // With black at 125%, the rim is 20% white (sRGB 124).
    check(circle, -20., -12., 125., &[(60, 0, 124), (80, 3, 0)]);

    // Sample the focus, both midpoints and both ends of the short axis.
    let ellipse = |x: i32, y: i32| RadialGradientShape::Ellipse(px(x), px(y));
    check(
        ellipse(1024, 4),
        0.,
        2.,
        100.,
        &[
            (0, 2, 255),
            (0, 3, 188),
            (0, -1, 188),
            (0, 4, 0),
            (0, -4, 0),
        ],
    );
    check(
        ellipse(4, 1024),
        2.,
        0.,
        100.,
        &[
            (2, 0, 255),
            (3, 0, 188),
            (-1, 0, 188),
            (4, 0, 0),
            (-4, 0, 0),
        ],
    );
    // Off-axis samples catch incorrect aspect ratios.
    check(ellipse(128, 4), 0., 2., 100., &[(64, 1, 188)]);
    check(ellipse(4, 128), 2., 0., 100., &[(1, 64, 188)]);
}

#[test]
#[ignore = "requires GPU"]
fn focus_recovers_after_two_resize_cycles() {
    let mut scene = Fixture::new(128);
    let node = scene.app.world_mut().spawn(Node::default()).id();
    scene.warm_up();

    for shape in [
        RadialGradientShape::Circle(percent(50)),
        RadialGradientShape::Ellipse(percent(50), percent(25)),
    ] {
        scene
            .app
            .world_mut()
            .entity_mut(node)
            .insert(BackgroundGradient::from(RadialGradient {
                shape,
                focal_offset: UiPosition::CENTER.at_px(30., 0.),
                stops: vec![Color::WHITE.into(), Color::BLACK.into()],
                color_space: InterpolationColorSpace::LinearRgba,
                ..default()
            }));

        // Odd heights align the horizontal axis with pixel centers.
        // At contact and beyond, the focus is half a pixel inside the right rim.
        let full = (121, 121, 90);
        let contact = (60, 61, 59);
        let outside = (30, 31, 29);
        for (width, height, peak) in [full, contact, outside, full, contact, outside, full] {
            let mut layout = scene.app.world_mut().get_mut::<Node>(node).unwrap();
            layout.width = px(width);
            layout.height = px(height);

            let shot = scene.capture();
            assert_eq!(
                shot(peak, height / 2),
                [255; 4],
                "{shape:?} at width {width}"
            );
            assert!(shot(width / 2, height / 2)[0] < 255);
            assert_eq!(shot(width, height / 2)[3], 0);
            assert!((0..height).all(|y| (0..width).all(|x| shot(x, y)[3] == 255)));
        }
    }
}

#[test]
#[ignore = "requires GPU"]
fn exact_stop_opacity() {
    let mut scene = Fixture::new(256);
    // The midpoint between the focus and the right rim falls on pixel 105.
    let blue = Color::srgba(0., 0., 1., 0.5);
    for (top, stops) in [
        (
            0,
            vec![Color::WHITE.into(), blue.into(), Color::BLACK.into()],
        ),
        // Just past the stop, t still rounds to 1.
        (
            128,
            vec![
                ColorStop::new(Color::WHITE, px(-100.)),
                ColorStop::new(blue, px(30_f32.next_down())),
                ColorStop::new(Color::BLACK, px(60.)),
            ],
        ),
    ] {
        scene.app.world_mut().spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(top),
                width: px(121),
                height: px(121),
                ..default()
            },
            BackgroundGradient::from(RadialGradient {
                shape: RadialGradientShape::Circle(px(60)),
                focal_offset: UiPosition::CENTER.at_px(30., 0.),
                stops,
                ..default()
            }),
        ));
    }
    scene.warm_up();
    let shot = scene.capture();
    for (label, x, y) in [("offset", 105, 60), ("past stop", 105, 188)] {
        let alpha = shot(x, y)[3];
        println!("{label} alpha {alpha}");
        assert!(
            alpha.abs_diff(128) <= 1,
            "{label} alpha {alpha}, expected 128"
        );
    }
}

#[test]
#[ignore = "requires GPU"]
fn fractional_ellipse_rim_color() {
    let mut scene = Fixture::new(512);
    let node = scene
        .app
        .world_mut()
        .spawn(Node {
            width: px(512),
            height: px(512),
            ..default()
        })
        .id();
    let center = Vec2::new(0.4765625, 0.34375);
    let unit = Vec2::new(3841., 3845.) / 128.;
    let radii = unit * 5.;
    let rim = unit * Vec2::new(3., 4.);
    let inside = Vec2::new(rim.x, rim.y.next_down());
    // Align both highlights so the same pixel detects unwanted clamping.
    let mut samples = Vec::new();
    for (offset, origin) in [
        (rim, center),
        (inside, center + (rim - inside)),
        (rim * 2., center),
    ] {
        scene
            .app
            .world_mut()
            .entity_mut(node)
            .insert(BackgroundGradient::from(RadialGradient {
                position: UiPosition::CENTER.at_px(origin.x, origin.y),
                shape: RadialGradientShape::Ellipse(px(radii.x), px(radii.y)),
                focal_offset: UiPosition::CENTER.at_px(offset.x, offset.y),
                stops: vec![Color::WHITE.into(), Color::BLACK.into()],
                ..default()
            }));
        if samples.is_empty() {
            scene.warm_up();
        }
        samples.push(scene.capture()(346, 376));
    }
    println!("pixel (346, 376) at contact, one step inside and beyond: {samples:?}");
    let black = [0, 0, 0, 255];
    assert_eq!(samples, [black, [255; 4], black]);
}

#[test]
#[ignore = "requires GPU"]
fn hidden_focus_changes_border_color_without_moving_coverage() {
    let mut scene = Fixture::new(160);
    let world = scene.app.world_mut();
    let parent = world
        .spawn(Node {
            width: px(70),
            height: px(80),
            overflow: Overflow::clip(),
            ..default()
        })
        .id();
    let border = world
        .spawn((
            ChildOf(parent),
            Node {
                position_type: PositionType::Absolute,
                width: px(160),
                height: px(80),
                border: UiRect::all(px(14)),
                border_radius: BorderRadius::all(px(24)),
                ..default()
            },
            UiTransform::from_rotation(Rot2::degrees(15.)),
            BorderGradient::from(RadialGradient {
                shape: RadialGradientShape::Ellipse(px(80), px(40)),
                stops: vec![Color::WHITE.into(), Color::BLACK.into()],
                ..default()
            }),
        ))
        .id();
    let set_focus = |world: &mut World, offset| {
        let mut layer = world.get_mut::<BorderGradient>(border).unwrap();
        let Gradient::Radial(g) = &mut layer.0[0] else {
            unreachable!()
        };
        g.focal_offset = offset;
    };
    scene.warm_up();
    let centered = scene.capture();
    let offset = UiPosition::CENTER.at_px(30., -10.);
    set_focus(scene.app.world_mut(), offset);
    let moved = scene.capture();
    let mut changed = false;
    for y in 0..80 {
        for x in 0..160 {
            let (a, b) = (centered(x, y), moved(x, y));
            assert_eq!(a[3], b[3]);
            changed |= a[3] == 255 && a != b;
        }
    }
    assert!(changed);
    scene.app.world_mut().get_mut::<Node>(parent).unwrap().width = px(0);
    let hidden = scene.capture();
    assert!((0..80).all(|y| (0..160).all(|x| hidden(x, y)[3] == 0)));
    set_focus(scene.app.world_mut(), default());
    scene.frame();
    scene.app.world_mut().get_mut::<Node>(parent).unwrap().width = px(70);
    let revealed = scene.capture();
    for y in 0..80 {
        for x in 0..160 {
            assert_eq!(revealed(x, y), centered(x, y));
        }
    }
}
