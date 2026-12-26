//! Physically based lens glare and lens flare for Bevy.
//!
//! See [`LensFlare`] for how it works, its settings and its limitations.

mod lens;
mod mask;
mod psf;
mod render;
mod settings;

use bevy_app::{App, Plugin};

pub use lens::{Coating, LensDesign, LensSurface};
pub use psf::{Aperture, Obstruction};
pub use settings::{Fireflies, Glare, LensFlare};

/// Adds [`LensFlare`] support to the app.
#[derive(Default)]
pub struct LensFlarePlugin;

impl Plugin for LensFlarePlugin {
    fn build(&self, app: &mut App) {
        render::build(app);
    }

    fn finish(&self, app: &mut App) {
        render::finish(app);
    }
}
