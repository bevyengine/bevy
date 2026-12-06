#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc(
    html_logo_url = "https://bevy.org/assets/icon.png",
    html_favicon_url = "https://bevy.org/assets/icon.png"
)]
#![no_std]

//! Named operations: the layer tools register their commands with, so buttons, menus and
//! extensions can run them by id.
//!
//! An operation has an id, a label, a description, declared parameters, an availability check
//! with a reason for when it is unavailable, and an undo declaration, [`OperationUndo`]. It is a
//! type implementing [`Operation`], or an [`OperationRegistration`] built at runtime. Operations
//! are one-shot systems looked up by id: registered operations live in the [`Operations`]
//! resource and run by type or by id from a [`World`](bevy_ecs::world::World) or from
//! [`Commands`](bevy_ecs::system::Commands). Each run triggers [`OperationRan`].
//!
//! With the `ui` feature, a `RunOperation` component binds a button or menu item to an operation:
//! activating it runs the operation, and it is disabled while the operation is unavailable.
//!
//! Operations sit above input and are not an input system. They do not read devices or map them
//! to intents. Key bindings are out of scope here and are expected to come from Bevy's input
//! handling, running an operation by its id.
//!
//! ```
//! use bevy_app::App;
//! use bevy_ecs::prelude::*;
//! use bevy_operations::{prelude::*, OperationError};
//!
//! #[derive(Resource, Default)]
//! struct Brush {
//!     radius: f64,
//! }
//!
//! struct GrowBrush;
//!
//! impl Operation for GrowBrush {
//!     const ID: &'static str = "terrain.brush.grow";
//!     const LABEL: &'static str = "Grow Brush";
//!     const DESCRIPTION: &'static str = "Makes the terrain brush larger";
//!     const UNDO: OperationUndo = OperationUndo::Skipped;
//!
//!     fn run() -> OperationSystem {
//!         operation_system(|_: InRef<OperationArgs>, mut brush: ResMut<Brush>| {
//!             brush.radius += 1.0;
//!             OperationResult::Finished
//!         })
//!     }
//!
//!     fn availability() -> Option<AvailabilitySystem> {
//!         Some(availability_system(|_: InRef<OperationArgs>, brush: Res<Brush>| {
//!             brush.radius < 1.0
//!         }))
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
//! assert_eq!(
//!     world.run_operation_by_id("terrain.brush.grow").unwrap(),
//!     OperationResult::Finished
//! );
//! assert!(matches!(
//!     world.run_operation::<GrowBrush>(),
//!     Err(OperationError::Unavailable(_))
//! ));
//! ```

extern crate alloc;

mod args;
mod operation;
mod registry;
mod run;
#[cfg(feature = "ui")]
mod ui;

#[cfg(test)]
mod tests;

pub use args::*;
pub use operation::*;
pub use registry::{OperationInfo, Operations};
pub use run::*;
#[cfg(feature = "ui")]
pub use ui::{
    OperationUnavailableReason, RunOperation, RunOperationSystems, SyncOperationBindings,
};

/// The types and functions needed to declare, register and run operations.
pub mod prelude {
    pub use crate::{
        availability_system, operation_system, reason_system, AvailabilitySystem, Operation,
        OperationArgs, OperationParam, OperationRegistration, OperationResult, OperationSystem,
        OperationUndo, OperationValueKind, OperationsAppExt, OperationsCommandsExt,
        OperationsPlugin, OperationsWorldExt, ReasonSystem,
    };
    #[cfg(feature = "ui")]
    pub use crate::{OperationUnavailableReason, RunOperation};
}

use bevy_app::{App, Plugin};
use registry::OperationEntry;

/// Adds the [`Operations`] registry, and with the `ui` feature the `RunOperation` binding.
#[derive(Default)]
pub struct OperationsPlugin;

impl Plugin for OperationsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Operations>();
        #[cfg(feature = "ui")]
        ui::build(app);
    }
}
