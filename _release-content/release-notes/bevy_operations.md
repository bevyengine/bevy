---
title: Named operations
authors: ["@jbuehler23"]
pull_requests: [26838, 26839]
---

The new `bevy_operations` crate is a layer tools register their commands with, so buttons, menus and extensions can run them by id.
Each operation has an id, a label, a description, declared parameters, an availability check with a reason for when it cannot run, and an undo declaration.
Operations are one-shot systems looked up by id. They are registered on the `App` and run by type or by id from a `World` or from `Commands`, and each run triggers `OperationRan` with the id, the arguments and the undo declaration.
Operations sit above input. Key bindings are out of scope for this crate and are expected to come from Bevy's input handling, running an operation by its id.

```rust
struct ResetCamera;

impl Operation for ResetCamera {
    const ID: &'static str = "view.camera.reset";
    const LABEL: &'static str = "Reset Camera";
    const DESCRIPTION: &'static str = "Moves the camera back to its starting view";
    const UNDO: OperationUndo = OperationUndo::Skipped;

    fn run() -> OperationSystem {
        operation_system(
            |_: InRef<OperationArgs>, mut camera: Single<&mut Transform, With<Camera>>| {
                **camera = Transform::from_xyz(0.0, 4.0, 8.0).looking_at(Vec3::ZERO, Vec3::Y);
                OperationResult::Finished
            },
        )
    }
}

app.add_plugins(OperationsPlugin)
    .register_operation::<ResetCamera>();

commands.run_operation_by_id("view.camera.reset");
```

With `bevy_ui_widgets` enabled, a `RunOperation` component binds a button or menu item to an operation.
Activating the widget runs the operation. While the operation cannot run, the widget gets `InteractionDisabled` and an `OperationUnavailableReason`, for the widget's styling to show.

```rust
commands.spawn((Button, RunOperation::new::<ResetCamera>()));
```
