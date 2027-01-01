---
title: List incrementalization for UI widgets
authors: ["@rossleonardy"]
pull_requests: [26946]
---

`bevy_ui_widgets::diff` adds an ECS-native incremental list layer for keeping entities in sync with evolving data. *List incrementalization* refers to a pattern where a framework tracks changes to data-only lists, then generates a minimal set of operations to update a set of retained entities to match the most recent list. This lets the user easily render unmanaged collections of data while retaining local state on retained widgets.

This is a low-level API, ideally meant to be wrapped in a higher-level framework. This API is downstream of reactive patterns; whether you're using signals, coarse change detection, or dependency tracking, you'll need a way to keep lists synchronized between data and UI.

## Data Driven Layers

The diff API separates list incrementalization into three stages:

- **Data sources:** Read ECS state into a `Vec<T>` snapshot using Bevy systems composed with `.pipe(...)`.
- **Data publishing:** (`run_diff`/`run_diff_feed`/`DiffFeed::publish`) Check whether the snapshot has changed and publish a shared `Arc<Vec<T>>` on a headless `DiffFeed<T>` entity.
- **World mutation:** (`apply_diff`/`DiffHandler`) Review each `DiffSlot<R>` anchor for snapshot changes, then apply the minimum number of spawns, despawns, updates, and splices to the managed row entities.

Data sources produce lists of `DiffItem`s. You can implement this trait on any of your data items, with two constraints:

1. `DiffItem`s need stable, unique `Id`s. These should be consistent across frames and unique within each snapshot. Duplicate items lose per-row state.
2. `DiffItem`s need an exact `content_eq` comparison. You can ignore fields that don't affect the rows you're spawning, but avoid tolerance-based comparisons.

## Example

1. Pipe a producer into `run_diff`.
1. Reconcile with `apply_diff()`, using `.with_scene(...)` to spawn new rows, and `.with_update(...)` to update existing rows.
1. Spawn a slot inside a `Children [...]` container.

```rust
// Produce the data and feed it into the diff system
app.add_systems(
    Update,
    from_resource(|lb: &Leaderboard| lb.players.clone())
        .pipe(filter_players)
        .pipe(sort_players)
        .pipe(run_diff::<PlayerListSlot, _>()),
);

// Create and continue to update the UI representation of the list
app.add_systems(
    PostUpdate,
    apply_diff::<PlayerListSlot>()
        .with_scene(player_row)
        .with_update(|row, player| {
            if let Some(mut text) = row.get_mut::<Text>() {
                text.0 = format_player(player);
            }
        }),
);

// Spawn a slot inside a container
fn setup() -> impl Scene {
    bsn! {
        Node { flex_direction: FlexDirection::Column }
        Children [
            PlayerListSlot // #[require(DiffSlot)]
        ]
    }
}

app.add_systems(Startup, setup.spawn());
```

See the `data_driven_list` example (`examples/ui/widgets/data_driven_list.rs`) for a full live leaderboard demonstrating filtering, sorting, static siblings, and in-place row updates.

## Row State and Updates

`apply_diff(...)` uses the builder pattern to customize how changes get handled.

- `.with_scene(template)` adds a template to the handler that gets used to spawn new rows directly from data. By default, updates to the data will cause rows to get despawned and spawned again with this same template.
- If you want to handle updates yourself, `.with_update(|row, item| ...)` lets you update the row in-place. This lets you preserve hover, focus, animations, and child entity state.
- `.with_handler(...)` lets you replace the default handler with your own custom one, to take full control of how you handle data updates.
- By default, diffing works on the `ChildOf` relationship. If you want to use another one, `.with_related::<R>()` lets you set another relationship type.

## Sibling Layout

Placing a `DiffSlot<R>` anchor in a list of entities marks where the handler should spawn managed rows. Unmanaged rows before and after the `DiffSlot` will stay untouched.

```rust
bsn! {
    Node { flex_direction: FlexDirection::Column }
    Children [
        Text("Static header")
        --
        PlayerListSlot // #[require(DiffSlot)] - managed rows splice after this anchor
        --
        Text("Static footer")
    ]
}
```

## Slot-Level Diffing and Dynamic Feeds

Each slot diffs against its own snapshot of a shared `Arc<Vec<T>>` feed, so skipped revisions, systems paused by `run_if`, external row despawns, and feed switches are all handled correctly instead of resetting the entire list.

For the simplest use case of one data source to one UI list, we lazy-initialize a `DefaultDiffFeed`. This is "zero setup", but couples a data source and slot marker together. Explicit feeds let you reuse the same feed with multiple templates, spawn dynamic feeds at runtime, or point slots with the same marker at different feeds. Use `DiffFeed<T>` and `DiffSource` to create your own.
