---
title: Named operations
authors: ["@jbuehler23"]
pull_requests: [26838, 26839]
---

The new `bevy_operations` crate is a layer tools register their commands with, so buttons, menus and extensions can run them by id.
Each operation has an id, a label, a description, declared parameters and a `run_if` condition, with a reason for when it cannot run.
An operation is a set of one-shot systems. Registering it on the `App` adds them to the `World`, and it runs by type or by id from a `World` or from `Commands`. Each run triggers `OperationRan` with the id, the arguments and the outcome.
Arguments are reflected values, so any type that implements `Reflect` can be passed, and they are checked against the declared parameter types before the operation runs.
Parameters are required unless they are marked optional or given a default, which fills in a missing argument.

```rust
struct MoveCamera;

impl Operation for MoveCamera {
    const ID: &'static str = "view.camera.move";
    const LABEL: &'static str = "Move Camera";
    const DESCRIPTION: &'static str = "Moves the camera to look at a point from a position";
    const PARAMETERS: &'static [OperationParam] = &[
        OperationParam::new::<Vec3>("position", "Where the camera goes"),
        OperationParam::with_default::<Vec3>("target", "The point it looks at", &|| Vec3::ZERO),
    ];

    fn system() -> OperationSystem {
        OperationSystem::new(
            |InRef(args): InRef<OperationArgs>, mut camera: Single<&mut Transform, With<Camera>>| {
                **camera = Transform::from_translation(*args.required::<Vec3>("position"))
                    .looking_at(*args.required::<Vec3>("target"), Vec3::Y);
                OperationOutcome::Finished
            },
        )
    }
}

app.add_plugins(OperationsPlugin)
    .register_operation::<MoveCamera>();

commands.run_operation_with::<MoveCamera>(
    OperationArgs::new().with("position", Vec3::new(0.0, 4.0, 8.0)),
);
```

With `bevy_ui_widgets` enabled, a `RunOperation` component binds a button or menu item to an operation.
Activating the widget runs the operation. While the operation cannot run, the widget gets `InteractionDisabled` and an `OperationUnavailableReason`, for the widget's styling to show.

```rust
commands.spawn((
    Button,
    RunOperation::new::<MoveCamera>()
        .with_args(OperationArgs::new().with("position", Vec3::new(0.0, 4.0, 8.0))),
));
```
