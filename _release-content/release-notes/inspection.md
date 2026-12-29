---
title: Entity inspection tools
authors: ["@jbuehler23", "@alice-i-cecile", "@Nilirad", "@Zeophlite"]
pull_requests: [25818, 25822, 25823, 25824, 25826, 25837, 25845, 25866, 25883, 25884, 25885, 25923, 26014, 26063, 26172, 26171, 26163, 26201, 26184, 26200, 26327, 26395, 26113, 26452, 26519, 26543, 26559, 26570, 26613, 26655, 26743, 26698, 26679, 26744, 27037, 27003, 27005]
---

`bevy_dev_tools::inspection` is gaining a backend for inspecting worlds, entities, components, and resources.

This note will be completed once the rest of the series lands.

- Added the `inspector` cargo feature, part of `dev`: `DefaultPlugins` then includes an inspector overlay, hidden until F12 is pressed, laid out as a dock with the entity tree and resources on the left, the details on the right and the app in the center. Tabs can be dragged between groups and splitters resize them
- Control the relative speed of `Time<Virtual>`: allowing you to scale, pause, resume and step through your game one frame at a time. While the overlay is shown, F9 pauses and resumes and F10 steps.
- Added `app.info` to the Bevy Remote Protocol (#25822)
- Added `diagnostics.list` and `diagnostics.get` to the Bevy Remote Protocol (#25824)
- Added `WorldSummary` to `bevy_dev_tools` inspection (#25818)
- Added component inspection to `bevy_dev_tools` (#25823)
- Added `stepping.*` methods to the Bevy Remote Protocol (#25826); the handlers need `bevy_debug_stepping`, while the method names and response types are always available for clients
- Added a native BRP client behind the `client` feature (#25837)
- Added entity and resource inspection to `bevy_dev_tools` (#25845)
- Added serde support and structured values to the inspection types (#25866)
- Added `world.inspect*`, `world.summarize` and `registry.component_metadata` to the Bevy Remote Protocol (#25883)
- Added the `bevy_inspector` crate with a local entity tree and an editable details panel (#25884, #25885, #25923)
- Added a remote source to `bevy_inspector`, showing the entity tree of a separate running app over the Bevy Remote Protocol (#26014)
- Added color picking and enum variant switching to the `bevy_inspector` details panel (#26063)
- Added `type_path` to `ComponentInspection` and `ComponentTypeMetadata`, so remote inspectors can match results to schema types
- `registry.schema` now includes each type's default value when it registers `ReflectDefault`
- Added a connection panel to the `bevy_inspector` remote source
- `registry.schema` now includes `bevy_annotations` (range, step, unit, read-only, tooltip and display name) on types, fields and enum variants
- Added `SchemaRegistry` to `bevy_remote`, an index over `registry.schema` schemas that resolves field, item and map types, so local and remote inspectors can read type structure the same way
- Added stepping controls to the `bevy_inspector` remote source
- The `bevy_inspector` details panel now honors `bevy_annotations` on fields and component types: display names, read-only values, value ranges, steps, precisions and units. Ranges, steps, precisions and units also apply to the items of a collection and to the payload of an `Option`. Number inputs with a step snap to multiples of it when dragged, and number inputs with a precision round dragged values to it
- Added main and render subapp compatibility via `InspectorSources`
- The `bevy_inspector` entity tree shows an eye on each local row with a `Visibility`, which hides or shows the entity when clicked. Rows in feathers tree views now indent with a margin, so the row highlight starts at the row's own indent
- Added a Resources tab beside the `bevy_inspector` entity tree, listing the local world's resources so they can be viewed and edited in the details panel
- Clicking an entity in the app selects it while the `bevy_inspector` panels are shown, expanding the tree down to its row. Meshes can be clicked without `MeshPickingPlugin`, and apps that add it keep using their own mesh picking backend. In Edit mode the selected entity is outlined with a gizmo box around its bounds, clicking empty space clears the selection, and the app gets no picking hover or pointer events. Touches select like the mouse, and a press that selects or clears is removed from `ButtonInput<MouseButton>` and `Touches` before the app's `Update` systems run. Preview mode leaves clicks to the app and hides the outline
- Added a fuzzy filter to the `bevy_inspector` entity tree. It shows the entities whose label or component names match, with their ancestors expanded, and highlights the matched characters. Clearing it restores the previously expanded rows and reveals the selection. Apps can set it through `EntityTreeFilter`
- The `bevy_inspector` Resources tab has a fuzzy filter. It shows the resources whose short type name matches, best match first, and highlights the matched characters. Apps can set it through `ResourceListFilter`
- The `bevy_inspector` details panel has a collapsed Entity section above the components of a local selection, showing the entity's index and generation, archetype and table location, component count, spawn tick, spawn location (with the `track_location` feature) and whether it is disabled
- The `bevy_inspector` details panel shows how long ago each expanded local component was added and changed, with its ticks, and marks the components and rows the app wrote with an accent bar, leaving out edits made in the panel
- Added an Observers tab with a fuzzy filter beside the `bevy_inspector` Resources tab, listing the local world's observers and the events, components and entities they watch. Clicking a row selects the observer. System, event and component names and hiding the engine's observers need the `debug` cargo feature
- In Edit mode on the local world, and while one of its text inputs has focus, the `bevy_inspector` overlay keeps `ButtonInput<KeyCode>` and `ButtonInput<Key>` from the app's systems from `Update` on, so typing in a filter or pressing keys while editing no longer drives the app. Systems reading `KeyboardInput` messages can use the `inspector_captures_keyboard` run condition, `PreUpdate` systems can run after `InspectorKeyboardSystems`, and apps with their own input layer can turn the hiding off with `InspectorKeyboard::hide_keys`. Hiding the overlay also takes focus away from its inputs
- Added a Query tab beside the `bevy_inspector` Observers tab, listing the local world's entities that have, or do not have, a set of components typed by name, as in `Transform !Camera3d`. Clicking a row selects the entity. Naming components that are not registered for reflection needs the `debug` cargo feature
- Added a Diagnostics tab next to the `bevy_inspector` Details tab, listing the local world's diagnostics with their latest and smoothed values and a graph of the history each keeps. It adds `FrameTimeDiagnosticsPlugin` and `EntityCountDiagnosticsPlugin` unless the app already has them or `InspectorDiagnosticsPlugin::add_default_diagnostics` is `false`
