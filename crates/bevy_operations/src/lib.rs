#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc(
    html_logo_url = "https://bevy.org/assets/icon.png",
    html_favicon_url = "https://bevy.org/assets/icon.png"
)]
#![no_std]

//! Named operations: the layer tools register their commands with, so buttons, menus and
//! extensions can run them by id.
//!
//! An operation is a type implementing [`Operation`](operation::Operation), or an
//! [`OperationRegistration`](run::OperationRegistration) built at runtime. It is described by an
//! [`OperationInfo`](registry::OperationInfo) and made of one-shot systems: an
//! [`OperationSystem`](operation::OperationSystem) that does the work, and optionally an
//! [`AvailabilitySystem`](operation::AvailabilitySystem) used as its
//! [`run_if`](operation::Operation::run_if) condition and a
//! [`ReasonSystem`](operation::ReasonSystem). Registering an operation adds those systems to the
//! [`World`](bevy_ecs::world::World) and records them in the
//! [`Operations`](registry::Operations) resource under the operation's id. Running it by type or
//! by id, from a [`World`](bevy_ecs::world::World) with
//! [`OperationsWorldExt`](run::OperationsWorldExt) or from
//! [`Commands`](bevy_ecs::system::Commands) with
//! [`OperationsCommandsExt`](run::OperationsCommandsExt), checks its
//! [`OperationArgs`](args::OperationArgs), checks its availability, runs it and triggers
//! [`OperationRan`](run::OperationRan).
//!
//! With the `ui` feature, a `RunOperation` component binds a button or menu item to an operation:
//! activating it runs the operation, and it is disabled while the operation is unavailable.
//!
//! ```
//! use bevy_app::App;
//! use bevy_ecs::prelude::*;
//! use bevy_operations::{prelude::*, run::OperationError};
//!
//! #[derive(Resource, Default)]
//! struct Brush {
//!     radius: f32,
//! }
//!
//! struct GrowBrush;
//!
//! impl Operation for GrowBrush {
//!     const ID: &'static str = "terrain.brush.grow";
//!     const LABEL: &'static str = "Grow Brush";
//!     const DESCRIPTION: &'static str = "Makes the terrain brush larger";
//!     const PARAMETERS: &'static [OperationParam] =
//!         &[OperationParam::new::<f32>("by", "How much to grow the radius by")];
//!
//!     fn system() -> OperationSystem {
//!         OperationSystem::new(|InRef(args): InRef<OperationArgs>, mut brush: ResMut<Brush>| {
//!             brush.radius += args.required::<f32>("by");
//!             OperationOutcome::Finished
//!         })
//!     }
//!
//!     fn run_if() -> Option<AvailabilitySystem> {
//!         Some(AvailabilitySystem::new(
//!             |_: InRef<OperationArgs>, brush: Res<Brush>| brush.radius < 1.0,
//!         ))
//!     }
//! }
//!
//! let mut app = App::new();
//! app.add_plugins(OperationsPlugin)
//!     .init_resource::<Brush>()
//!     .register_operation::<GrowBrush>();
//!
//! #[cfg(feature = "ui")]
//! app.world_mut()
//!     .spawn((bevy_ui_widgets::Button, RunOperation::new::<GrowBrush>()));
//!
//! let world = app.world_mut();
//! let args = OperationArgs::new().with("by", 2.0_f32);
//! assert_eq!(
//!     world.run_operation_by_id_with("terrain.brush.grow", args.clone()).unwrap(),
//!     OperationOutcome::Finished
//! );
//! assert!(matches!(
//!     world.run_operation_with::<GrowBrush>(args),
//!     Err(OperationError::Unavailable(_))
//! ));
//! ```

extern crate alloc;

pub mod args;
pub mod operation;
pub mod registry;
pub mod run;
#[cfg(feature = "ui")]
pub mod ui;

#[cfg(test)]
mod tests;

/// The types and traits needed to declare, register and run operations.
pub mod prelude {
    #[cfg(feature = "ui")]
    pub use crate::ui::{OperationUnavailableReason, RunOperation};
    pub use crate::{
        args::OperationArgs,
        operation::{
            AvailabilitySystem, Operation, OperationOutcome, OperationParam, OperationSystem,
            ReasonSystem,
        },
        registry::{OperationInfo, Operations},
        run::{
            OperationRan, OperationRegistration, OperationsAppExt, OperationsCommandsExt,
            OperationsWorldExt,
        },
        OperationsPlugin,
    };
}

use bevy_app::{App, Plugin};

/// Adds the [`Operations`](registry::Operations) registry, and with the `ui` feature the
/// `RunOperation` binding.
#[derive(Default)]
pub struct OperationsPlugin;

impl Plugin for OperationsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<registry::Operations>();
        #[cfg(feature = "ui")]
        ui::build(app);
    }
}
