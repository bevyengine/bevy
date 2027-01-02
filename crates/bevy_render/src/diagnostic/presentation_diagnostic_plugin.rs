use bevy_app::{App, Plugin, PreUpdate};
use bevy_diagnostic::{Diagnostic, DiagnosticPath, Diagnostics, RegisterDiagnostic};
use bevy_ecs::{
    resource::Resource,
    schedule::IntoScheduleConfigs,
    system::{Query, Res, ResMut},
};
use bevy_platform::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use bevy_time::{Real, Time};

use crate::{renderer::render_system, view::ExtractedWindow, Render, RenderApp, RenderSystems};

/// Frames presented per second, sampled every update.
static PRESENTED_FPS: DiagnosticPath = DiagnosticPath::const_new("presented_fps");

/// Measures how often frames are presented, summed over all windows.
///
/// [`FrameTimeDiagnosticsPlugin::FPS`](bevy_diagnostic::FrameTimeDiagnosticsPlugin::FPS) counts app updates,
/// which continue while nothing is presented.
#[derive(Default)]
pub struct PresentationDiagnosticPlugin;

impl PresentationDiagnosticPlugin {
    /// Get the [`DiagnosticPath`] for presented frames per second
    pub fn presented_fps_diagnostic_path() -> &'static DiagnosticPath {
        &PRESENTED_FPS
    }
}

impl Plugin for PresentationDiagnosticPlugin {
    fn build(&self, app: &mut App) {
        let presented = PresentedFrames::default();
        app.register_diagnostic(
            Diagnostic::new(Self::presented_fps_diagnostic_path().clone()).with_suffix(" fps"),
        )
        .insert_resource(presented.clone())
        .add_systems(PreUpdate, measure_presented_fps);

        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .insert_resource(presented)
                .init_resource::<AcquiredWindows>()
                .add_systems(
                    Render,
                    (
                        count_acquired.before(render_system),
                        count_presented.after(render_system),
                    )
                        .in_set(RenderSystems::Render),
                );
        }
    }
}

/// Frames presented since the last measurement, shared between the main and render worlds.
#[derive(Resource, Default, Clone)]
struct PresentedFrames(Arc<AtomicU64>);

/// Windows holding a swapchain texture ahead of this frame's present.
#[derive(Resource, Default)]
struct AcquiredWindows(u64);

fn count_acquired(windows: Query<&ExtractedWindow>, mut acquired: ResMut<AcquiredWindows>) {
    acquired.0 = holding_texture(&windows);
}

/// Presenting takes the swapchain texture, so windows still holding one were not presented.
fn count_presented(
    windows: Query<&ExtractedWindow>,
    acquired: Res<AcquiredWindows>,
    presented: Res<PresentedFrames>,
) {
    let count = acquired.0 - holding_texture(&windows);
    presented.0.fetch_add(count, Ordering::Relaxed);
}

fn holding_texture(windows: &Query<&ExtractedWindow>) -> u64 {
    windows
        .iter()
        .filter(|window| window.has_swapchain_texture())
        .count() as u64
}

fn measure_presented_fps(
    mut diagnostics: Diagnostics,
    presented: Res<PresentedFrames>,
    time: Res<Time<Real>>,
) {
    let delta_seconds = time.delta_secs_f64();
    if delta_seconds == 0.0 {
        return;
    }
    let frames = presented.0.swap(0, Ordering::Relaxed);
    diagnostics.add_measurement(&PRESENTED_FPS, || frames as f64 / delta_seconds);
}
