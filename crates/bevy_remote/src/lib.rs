//! An implementation of the Bevy Remote Protocol, to allow for remote control of a Bevy app.
//!
//! Adding the [`RemotePlugin`] to your [`App`] will setup everything needed without
//! starting any transports. To start accepting remote connections you will need to
//! add a second plugin like the [`RemoteHttpPlugin`](http::RemoteHttpPlugin) to enable communication
//! over HTTP. These *remote clients* can inspect and alter the state of the
//! entity-component system.
//!
//! The Bevy Remote Protocol is based on the JSON-RPC 2.0 protocol.
//!
//! ## Request objects
//!
//! A typical client request might look like this:
//!
//! ```json
//! {
//!     "method": "world.get_components",
//!     "id": 0,
//!     "params": {
//!         "entity": "5v0",
//!         "components": [
//!             "bevy_transform::components::transform::Transform"
//!         ]
//!     }
//! }
//! ```
//!
//! The `id` and `method` fields are required. The `params` field may be omitted
//! for certain methods:
//!
//! * `id` is arbitrary JSON data. The server completely ignores its contents,
//!   and the client may use it for any purpose. It will be copied via
//!   serialization and deserialization (so object property order, etc. can't be
//!   relied upon to be identical) and sent back to the client as part of the
//!   response.
//!
//! * `method` is a string that specifies one of the possible [`BrpRequest`]
//!   variants: `world.query`, `world.get_components`, `world.insert_components`, etc. It's case-sensitive.
//!
//! * `params` is parameter data specific to the request.
//!
//! For more information, see the documentation for [`BrpRequest`].
//! [`BrpRequest`] is serialized to JSON via `serde`, so [the `serde`
//! documentation] may be useful to clarify the correspondence between the Rust
//! structure and the JSON format.
//!
//! ## Response objects
//!
//! A response from the server to the client might look like this:
//!
//! ```json
//! {
//!     "jsonrpc": "2.0",
//!     "id": 0,
//!     "result": {
//!         "bevy_transform::components::transform::Transform": {
//!             "rotation": { "x": 0.0, "y": 0.0, "z": 0.0, "w": 1.0 },
//!             "scale": { "x": 1.0, "y": 1.0, "z": 1.0 },
//!             "translation": { "x": 0.0, "y": 0.5, "z": 0.0 }
//!         }
//!     }
//! }
//! ```
//!
//! The `id` field will always be present. The `result` field will be present if the
//! request was successful. Otherwise, an `error` field will replace it.
//!
//! * `id` is the arbitrary JSON data that was sent as part of the request. It
//!   will be identical to the `id` data sent during the request, modulo
//!   serialization and deserialization. If there's an error reading the `id` field,
//!   it will be `null`.
//!
//! * `result` will be present if the request succeeded and will contain the response
//!   specific to the request.
//!
//! * `error` will be present if the request failed and will contain an error object
//!   with more information about the cause of failure.
//!
//! ## Error objects
//!
//! An error object might look like this:
//!
//! ```json
//! {
//!     "code": -32602,
//!     "message": "Missing \"entity\" field"
//! }
//! ```
//!
//! The `code` and `message` fields will always be present. There may also be a `data` field.
//!
//! * `code` is an integer representing the kind of an error that happened. Error codes documented
//!   in the [`error_codes`] module.
//!
//! * `message` is a short, one-sentence human-readable description of the error.
//!
//! * `data` is an optional field of arbitrary type containing additional information about the error.
//!
//! ## Built-in methods
//!
//! The Bevy Remote Protocol includes a number of built-in methods for accessing and modifying data
//! in the ECS.
//!
//! ### `world.get_components`
//!
//! Retrieve the values of one or more components from an entity.
//!
//! `params`:
//! - `entity`: The ID of the entity whose components will be fetched.
//! - `components`: An array of [fully-qualified type names] of components to fetch.
//! - `strict` (optional): A flag to enable strict mode which will fail if any one of the
//!   components is not present or can not be reflected. Defaults to false.
//!
//! If `strict` is false:
//!
//! `result`:
//! - `components`: A map associating each type name to its value on the requested entity.
//! - `errors`: A map associating each type name with an error if it was not on the entity
//!   or could not be reflected.
//!
//! If `strict` is true:
//!
//! `result`: A map associating each type name to its value on the requested entity.
//!
//! ### `world.query`
//!
//! Perform a query over components in the ECS, returning all matching entities and their associated
//! component values.
//!
//! All of the arrays that comprise this request are optional, and when they are not provided, they
//! will be treated as if they were empty.
//!
//! `params`:
//! - `data`:
//!   - `components` (optional): An array of [fully-qualified type names] of components to fetch,
//!     see _below_ example for a query to list all the type names in **your** project.
//!   - `option` (optional): An array of fully-qualified type names of components to fetch optionally.
//!     to fetch all reflectable components, you can pass in the string `"all"`.
//!   - `has` (optional): An array of fully-qualified type names of components whose presence will be
//!     reported as boolean values.
//! - `filter` (optional):
//!   - `with` (optional): An array of fully-qualified type names of components that must be present
//!     on entities in order for them to be included in results.
//!   - `without` (optional): An array of fully-qualified type names of components that must *not* be
//!     present on entities in order for them to be included in results.
//!   - `name_path` (optional): An array of names (strings) and child indices (numbers) that
//!     entities must match, from an ancestor down to the entity itself. A name matches an entity
//!     whose `Name` is exactly that string; the segment before it may match any ancestor, so
//!     `["Settings", "Jump", "Rebind"]` is an entity named `Rebind` somewhere below `Jump`,
//!     somewhere below `Settings`. An index `N` matches the `N`th child (counting from zero) of
//!     the entity the segment before it matches, so `["List", 2, "Label"]` is a `Label` inside
//!     the third child of `List`. A path may not start with an index. See
//!     [`BrpQueryFilter::name_path`](builtin_methods::BrpQueryFilter::name_path) for details.
//! - `strict` (optional): A flag to enable strict mode which will fail if any one of the components
//!   is not present or can not be reflected. Defaults to false.
//!
//! `result`: An array, each of which is an object containing:
//! - `entity`: The ID of a query-matching entity.
//! - `components`: A map associating each type name from `components`/`option` to its value on the matching
//!   entity if the component is present.
//! - `has`: A map associating each type name from `has` to a boolean value indicating whether or not the
//!   entity has that component. If `has` was empty or omitted, this key will be omitted in the response.
//!
//! #### Example
//! To use the query API and retrieve Transform data for all entities that have a Transform
//! use this query:
//!
//! ```json
//! {
//!     "jsonrpc": "2.0",
//!     "method": "world.query",
//!     "id": 0,
//!     "params": {
//!         "data": {
//!             "components": ["bevy_transform::components::transform::Transform"]
//!             "option": [],
//!             "has": []
//!         },
//!         "filter": {
//!           "with": [],
//!           "without": []
//!         },
//!         "strict": false
//!     }
//! }
//! ```
//!
//!
//! To query all entities and all of their Reflectable components (and retrieve their values), you can pass in "all" for the option field:
//! ```json
//! {
//!     "jsonrpc": "2.0",
//!     "method": "world.query",
//!     "id": 0,
//!     "params": {
//!         "data": {
//!             "components": []
//!             "option": "all",
//!             "has": []
//!         },
//!         "filter": {
//!            "with": [],
//!           "without": []
//!         },
//!         "strict": false
//!     }
//! }
//! ```
//!
//! This should return you something like the below (in a larger list):
//! ```json
//! {
//!   "components": {
//!     "bevy_camera::Camera3d": {
//!       "depth_load_op": {
//!         "Clear": 0.0
//!       },
//!       "depth_texture_usages": 16,
//!     },
//!     "bevy_render::view::DebandDither": "Enabled",
//!     "bevy_render::view::Tonemapping": "TonyMcMapface",
//!     "bevy_light::cluster::ClusterConfig": {
//!       "FixedZ": {
//!      "dynamic_resizing": true,
//!         "total": 4096,
//!         "z_config": {
//!           "far_z_mode": "MaxClusterableObjectRange",
//!           "first_slice_depth": 5.0
//!         },
//!         "z_slices": 24
//!       }
//!     },
//!     "bevy_camera::Camera": {
//!       "clear_color": "Default",
//!       "is_active": true,
//!       "msaa_writeback": true,
//!       "order": 0,
//!       "sub_camera_view": null,
//!       "target": {
//!         "Window": "Primary"
//!       },
//!    "viewport": null
//!     },
//!     "bevy_camera::Projection": {
//!       "Perspective": {
//!         "aspect_ratio": 1.7777777910232544,
//!         "far": 1000.0,
//!         "fov": 0.7853981852531433,
//!         "near": 0.10000000149011612
//!       }
//!     },
//!     "bevy_camera::primitives::Frustum": {},
//!  "bevy_render::sync_world::RenderEntity": "4v0",
//!     "bevy_render::sync_world::SyncToRenderWorld": {},
//!     "bevy_render::view::Msaa": "Sample4",
//!     "bevy_camera::visibility::InheritedVisibility": true,
//!     "bevy_camera::visibility::ViewVisibility": false,
//!     "bevy_camera::visibility::Visibility": "Inherited",
//!     "bevy_camera::visibility::VisibleEntities": {},
//!     "bevy_transform::components::global_transform::GlobalTransform": [
//!       0.9635179042816162,
//!       -3.725290298461914e-9,
//!       0.26764383912086487,
//!       0.11616238951683044,
//!       0.9009039402008056,
//!       -0.4181846082210541,
//!       -0.24112138152122495,
//!       0.4340185225009918,
//!       0.8680371046066284,
//!       -2.5,
//!       4.5,
//!       9.0
//!     ],
//!     "bevy_transform::components::transform::Transform": {
//!    "rotation": [
//!         -0.22055435180664065,
//!         -0.13167093694210052,
//!         -0.03006339818239212,
//!         0.9659786224365234
//!       ],
//!       "scale": [
//!         1.0,
//!         1.0,
//!         1.0
//!    ],
//!       "translation": [
//!         -2.5,
//!       4.5,
//!         9.0
//!       ]
//!     },
//!   },
//!   "entity": "34v0"
//!},
//! ```
//!
//! ### `world.spawn_entity`
//!
//! Create a new entity with the provided components and return the resulting entity ID.
//!
//! `params`:
//! - `components`: A map associating each component's [fully-qualified type name] with its value.
//!
//! `result`:
//! - `entity`: The ID of the newly spawned entity.
//!
//! ### `world.despawn_entity`
//!
//! Despawn the entity with the given ID.
//!
//! `params`:
//! - `entity`: The ID of the entity to be despawned.
//!
//! `result`: null.
//!
//! ### `world.remove_components`
//!
//! Delete one or more components from an entity.
//!
//! `params`:
//! - `entity`: The ID of the entity whose components should be removed.
//! - `components`: An array of [fully-qualified type names] of components to be removed.
//!
//! `result`: null.
//!
//! ### `world.insert_components`
//!
//! Insert one or more components into an entity.
//!
//! `params`:
//! - `entity`: The ID of the entity to insert components into.
//! - `components`: A map associating each component's fully-qualified type name with its value.
//!
//! `result`: null.
//!
//! ### `world.mutate_components`
//!
//! Mutate a field in a component.
//!
//! Immutable components and relationships cannot be mutated in place: they are instead replaced with an edited
//! copy, which triggers their `Discard` and `Insert` hooks and observers, and keeps relationship targets in sync.
//! This requires every field to be copyable through reflection: for example, fields marked `#[reflect(ignore)]` need a
//! `#[reflect(clone)]` attribute, so that they are not lost.
//!
//! `params`:
//! - `entity`: The ID of the entity with the component to mutate.
//! - `component`: The component's [fully-qualified type name].
//! - `path`: The path of the field within the component. See
//!   [`GetPath`](bevy_reflect::GetPath#syntax) for more information on formatting this string.
//! - `value`: The value to insert at `path`.
//!
//! `result`: null.
//!
//! ### `world.reparent_entities`
//!
//! Assign a new parent to one or more entities.
//!
//! `params`:
//! - `entities`: An array of entity IDs of entities that will be made children of the `parent`.
//! - `parent` (optional): The entity ID of the parent to which the child entities will be assigned.
//!   If excluded, the given entities will be removed from their parents.
//!
//! `result`: null.
//!
//! ### `world.list_components`
//!
//! List all registered components or all components present on an entity.
//!
//! When `params` is not provided, this lists all registered components. If `params` is provided,
//! this lists only those components present on the provided entity.
//!
//! `params` (optional):
//! - `entity`: The ID of the entity whose components will be listed.
//!
//! `result`: An array of fully-qualified type names of components.
//!
//! ### `world.get_components+watch`
//!
//! Watch the values of one or more components from an entity.
//!
//! `params`:
//! - `entity`: The ID of the entity whose components will be fetched.
//! - `components`: An array of [fully-qualified type names] of components to fetch.
//! - `strict` (optional): A flag to enable strict mode which will fail if any one of the
//!   components is not present or can not be reflected. Defaults to false.
//!
//! If `strict` is false:
//!
//! `result`:
//! - `components`: A map of components added or changed in the last tick associating each type
//!   name to its value on the requested entity.
//! - `removed`: An array of fully-qualified type names of components removed from the entity
//!   in the last tick.
//! - `errors`: A map associating each type name with an error if it was not on the entity
//!   or could not be reflected.
//!
//! If `strict` is true:
//!
//! `result`:
//! - `components`: A map of components added or changed in the last tick associating each type
//!   name to its value on the requested entity.
//! - `removed`: An array of fully-qualified type names of components removed from the entity
//!   in the last tick.
//!
//! ### `world.list_components+watch`
//!
//! Watch all components present on an entity.
//!
//! When `params` is not provided, this lists all registered components. If `params` is provided,
//! this lists only those components present on the provided entity.
//!
//! `params`:
//! - `entity`: The ID of the entity whose components will be listed.
//!
//! `result`:
//! - `added`: An array of fully-qualified type names of components added to the entity in the
//!   last tick.
//! - `removed`: An array of fully-qualified type names of components removed from the entity
//!   in the last tick.
//!
//! ### `world.get_resources`
//!
//! Extract the value of a given resource from the world.
//!
//! `params`:
//! - `resource`: The [fully-qualified type name] of the resource to get.
//!
//! `result`:
//! - `value`: The value of the resource in the world.
//!
//! ### `world.insert_resources`
//!
//! Insert the given resource into the world with the given value.
//!
//! `params`:
//! - `resource`: The [fully-qualified type name] of the resource to insert.
//! - `value`: The value of the resource to be inserted.
//!
//! `result`: null.
//!
//! ### `world.remove_resources`
//!
//! Remove the given resource from the world.
//!
//! `params`
//! - `resource`: The [fully-qualified type name] of the resource to remove.
//!
//! `result`: null.
//!
//! ### `world.mutate_resources`
//!
//! Mutate a field in a resource.
//!
//! `params`:
//! - `resource`: The [fully-qualified type name] of the resource to mutate.
//! - `path`: The path of the field within the resource. See
//!   [`GetPath`](bevy_reflect::GetPath#syntax) for more information on formatting this string.
//! - `value`: The value to be inserted at `path`.
//!
//! `result`: null.
//!
//! ### `world.list_resources`
//!
//! List all reflectable registered resource types. This method has no parameters.
//!
//! `result`: An array of [fully-qualified type names] of registered resource types.
//!
//! ### `world.trigger_event`
//!
//! Triggers an event.
//!
//! `params`:
//! - `event`: The [fully-qualified type name] of the event to trigger.
//! - `value`: The value of the event to trigger.
//!
//! `result`: null.
//!
//! ### `registry.schema`
//!
//! Retrieve schema information about registered types in the Bevy app's type registry.
//!
//! `params` (optional):
//! - `with_crates`: An array of crate names to include in the results. When empty or omitted, types from all crates will be included.
//! - `without_crates`: An array of crate names to exclude from the results. When empty or omitted, no crates will be excluded.
//! - `type_limit`: Additional type constraints:
//!   - `with`: An array of [fully-qualified type names] that must be present for a type to be included
//!   - `without`: An array of [fully-qualified type names] that must not be present for a type to be excluded
//!
//! `result`: A map associating each type's [fully-qualified type name] to a [`JsonSchemaBevyType`](crate::schemas::json_schema::JsonSchemaBevyType).
//! This contains schema information about that type, including field definitions, type information, reflect type information, and other metadata
//! helpful for understanding the structure of the type.
//!
//! ### `app.info`
//!
//! Retrieve the name of the running application and the Bevy version it was built against. This method has no parameters.
//!
//! `result`: An object with `app_name`, `bevy_version`, and `sub_app` string fields. `sub_app` is either
//! `"main"` or `"render"`, depending on which `SubApp` handled the request.
//!
//! ### `diagnostics.list`
//!
//! List the paths of all diagnostics registered in the app. This method has no parameters.
//!
//! `result`: An object with a `diagnostics` field containing a sorted array of diagnostic paths.
//!
//! ### `diagnostics.get`
//!
//! Retrieve the current values of diagnostics, skipping any path that is not registered.
//!
//! `params` (optional):
//! - `paths`: An array of diagnostic paths to retrieve. When omitted, all diagnostics are returned.
//!
//! `result`: An object with a `diagnostics` field containing an array of objects with `path`, `value`, `average`, `smoothed`, `suffix` and `history_len` fields.
//!
//! ### `world.inspect`
//!
//! Inspect an entity, returning its label, memory size, spawn details and the inspection of every
//! component on it.
//!
//! `params`:
//! - `entity`: The ID of the entity to inspect.
//! - `settings` (optional): Entity inspection settings. Defaults are used when omitted, and
//!   structured component values are always included.
//!
//! `result`: An entity inspection object with `entity`, `label`, `total_memory_size`, `components`
//! and `spawn_details` fields.
//!
//! ### `world.inspect_component`
//!
//! Inspect a single component on an entity.
//!
//! `params`:
//! - `entity`: The ID of the entity that owns the component.
//! - `component`: The [fully-qualified type name] of the component.
//! - `settings` (optional): Component inspection settings. Defaults are used when omitted, and the
//!   structured value is always included.
//!
//! `result`: A component inspection object with `entity`, `component_id`, `name`, `memory_size`,
//! `value` and `serialized_value` fields.
//!
//! ### `world.inspect_component_type`
//!
//! Inspect a component type itself, rather than a component on a specific entity.
//!
//! `params`:
//! - `component`: The [fully-qualified type name] of the component type.
//!
//! `result`: An object with an `entity_count` field and a `metadata` field describing the type.
//!
//! ### `world.inspect_resource`
//!
//! Inspect a resource.
//!
//! `params`:
//! - `resource`: The [fully-qualified type name] of the resource.
//! - `settings` (optional): Resource inspection settings. Defaults are used when omitted, and the
//!   structured value is always included.
//!
//! `result`: A resource inspection object with `component_id`, `name`, `value`, `memory_size` and
//! `serialized_value` fields.
//!
//! ### `world.inspect_all_resources`
//!
//! Inspect every resource present in the world.
//!
//! `params` (optional):
//! - `settings`: Resource inspection settings, applied to every resource.
//!
//! `result`: An array of resource inspection objects.
//!
//! ### `world.summarize`
//!
//! Summarize the world, reporting entity, archetype and resource counts along with per-archetype
//! data.
//!
//! `params` (optional):
//! - `settings`: Summary settings controlling component names, empty archetypes and row limits.
//!
//! `result`: An object with `total_entities`, `total_archetypes`, `empty_archetypes`,
//! `total_send_resources`, `total_non_send_resources` and `archetype_summaries` fields.
//!
//! ### `registry.component_metadata`
//!
//! Retrieve metadata for every component type registered in the world. This method has no
//! parameters.
//!
//! `result`: An object with a `map` field associating component IDs with their type metadata.
//! Clients are expected to fetch this map once and cache it, which is why the server-side
//! `inspect_cached` method has no remote counterpart.
//!
//! ### `input.click`
//!
//! Click on a UI node, or at a point in a window, with the same events a window backend sends for
//! a real click. The cursor moves to the target, then the button is pressed and released, each on
//! its own frame. If earlier input is still pending, the click is queued after it. A node hidden by
//! a scrolled ancestor is scrolled into view first, and the cursor waits a frame for layout to move
//! the node.
//!
//! `params`:
//! - `entity`: The ID of a UI node to click. The click lands at the node's center. Give either
//!   this, or `window` and `position`.
//! - `window`: The ID of the window to click in, with `position`.
//! - `position`: The point to click in `window`, as an array of two numbers, in physical pixels
//!   from the window's top left.
//! - `button` (optional): The mouse button, such as `"Left"` or `"Right"`. Defaults to `"Left"`.
//! - `state` (optional): `"Pressed"` or `"Released"`, to send only the press or only the release,
//!   for example to hold the button through a drag. When omitted, the button is pressed and
//!   released.
//! - `hold` (optional): How many frames the button stays pressed, when it is pressed and released.
//!   Defaults to 1. Can't be combined with `state`.
//!
//! `result`: null, once the app has run the frame that receives the button's last event.
//!
//! ### `input.move_cursor`
//!
//! Move the mouse cursor to a UI node, or to a point in a window, without pressing anything, so
//! that hover effects and tooltips respond. The app receives one cursor position per frame for
//! `frames` frames. The cursor starts where earlier `input.*` requests left it, or where the
//! window reports the cursor to be if they did not leave it in the target's window, and ends on
//! the target. If the cursor's position in that window is unknown, it is at the target on every
//! frame. A node hidden by a scrolled ancestor is scrolled into view first.
//!
//! `params`:
//! - `entity`, or `window` and `position`: Where to move the mouse cursor to, as for
//!   `input.click`.
//! - `frames` (optional): How many frames the move is spread over, from 1 to 255. Defaults to 1,
//!   which jumps straight to the target.
//! - `ease` (optional): How far along the straight line to the target the cursor is on each frame,
//!   as an [`EaseFunction`](bevy_curve::EaseFunction). `"Linear"` takes steps of the same length,
//!   and `"QuadraticInOut"` starts slowly, speeds up, and slows down again before the target.
//!   Defaults to `"Linear"`.
//!
//! `result`: null, once the app has run the frame that receives the cursor's last move.
//!
//! To drag, chain calls: `input.click` with `state` `"Pressed"` where the drag starts, one or more
//! `input.move_cursor`s, and `input.click` with `state` `"Released"` where it ends. Picking sends
//! its drag events on the moves, and drops on what is under the cursor at the release. To cancel a
//! drag partway, send `input.key` with `"Escape"` before the release, if the app cancels on Escape.
//!
//! ### `input.scroll`
//!
//! Turn the mouse wheel over a UI node, or over a point in a window. The mouse cursor moves to the
//! target, and the wheel turns on the next frame, so that picking scrolls what is under the cursor.
//! A node hidden by a scrolled ancestor is scrolled into view first.
//!
//! `params`:
//! - `entity`, or `window` and `position`: Where to scroll, as for `input.click`.
//! - `delta`: How far the wheel turns, as an array of two numbers, horizontal then vertical. As
//!   with a real wheel, a positive vertical value scrolls up, and a positive horizontal value
//!   scrolls right.
//! - `unit` (optional): The scroll units used by `delta`: `"Line"` or `"Pixel"`. Defaults to
//!   `"Line"`.
//!
//! `result`: null, once the app has run the frame that receives the wheel's turn.
//!
//! ### `input.key`
//!
//! Press a key and release it `hold` frames later, with the same events a window backend sends for
//! a real key. Give `state` to send only the press or only the release, for example to hold a
//! modifier down across other input. Each event arrives on its own frame, queued after any input
//! that is still pending.
//!
//! `params`:
//! - `key_code`: The physical key, as a `KeyCode` variant such as `"KeyA"` or `"Escape"`.
//! - `logical_key` (optional): What the key means in the keyboard layout, as a `Key` such as
//!   `{ "Character": "a" }` or `"Escape"`. If omitted, the logical key and text are taken from a US
//!   layout, and a key that layout doesn't cover is an error.
//! - `text` (optional): The text the key types, if any. This takes precedence over the US layout's
//!   text.
//! - `state` (optional): `"Pressed"` or `"Released"`, to send only that event.
//! - `hold` (optional): How many frames the key stays pressed. Defaults to 1. Can't be combined
//!   with `state`.
//! - `window` (optional): The ID of the window to send the key to. Defaults to the primary window.
//!
//! `result`: null, once the app has run the frame that receives the last key event.
//!
//! To test with another keyboard layout, give `logical_key` and `text` as that layout produces
//! them. On a Russian keyboard, for example, the WASD keys type `ц`, `ф`, `ы` and `в`. A game that
//! binds movement to physical keys sees the same `key_code`, while anything that reads text or
//! logical keys sees the Russian letter:
//!
//! ```json
//! { "key_code": "KeyW", "logical_key": { "Character": "ц" }, "text": "ц" }
//! ```
//!
//! `input.type` always types as a US keyboard would, so to type text in another layout, send each
//! key with `input.key`.
//!
//! ### `input.type`
//!
//! Type text as a US keyboard would. Each character becomes a press and a release of its key,
//! with Shift pressed around them when the character needs it. Every event arrives on its own
//! frame. A character a US keyboard can't type is sent with an unidentified key code, and with the
//! character itself as the logical key and text, so it still reaches text fields.
//!
//! `params`:
//! - `text`: The text to type.
//! - `window` (optional): The ID of the window to type in. Defaults to the primary window.
//!
//! `result`: null, once the app has run the frame that receives the last key event.
//!
//! ### `rpc.discover`
//!
//! Discover available remote methods and server information. This follows the [`OpenRPC` specification for service discovery](https://spec.open-rpc.org/#service-discovery-method).
//!
//! This method takes no parameters.
//!
//! `result`: An `OpenRPC` document containing:
//! - Information about all available remote methods
//! - Server connection information (when using HTTP transport)
//! - `OpenRPC` specification version
//!
//! ## Custom methods
//!
//! In addition to the provided methods, the Bevy Remote Protocol can be extended to include custom
//! methods. This is primarily done during the initialization of [`RemotePlugin`], although the
//! methods may also be extended at runtime using the [`RemoteMethods`] resource.
//!
//! ### Example
//! ```ignore
//! fn main() {
//!     App::new()
//!         .add_plugins(DefaultPlugins)
//!         .add_plugins(
//!             // `default` adds all of the built-in methods, while `with_method` extends them
//!             RemotePlugin::default()
//!                 .with_method("super_user/cool_method", path::to::my::cool::handler)
//!                 // ... more methods can be added by chaining `with_method`
//!         )
//!         .add_systems(
//!             // ... standard application setup
//!         )
//!         .run();
//! }
//! ```
//!
//! The handler is expected to be a system-convertible function which takes optional JSON parameters
//! as input and returns a [`BrpResult`]. This means that it should have a type signature which looks
//! something like this:
//! ```
//! # use serde_json::Value;
//! # use bevy_ecs::prelude::{In, World};
//! # use bevy_remote::BrpResult;
//! fn handler(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
//!     todo!()
//! }
//! ```
//!
//! Arbitrary system parameters can be used in conjunction with the optional `Value` input. The
//! handler system will always run with exclusive `World` access.
//!
//! [the `serde` documentation]: https://serde.rs/
//! [fully-qualified type names]: bevy_reflect::TypePath::type_path
//! [fully-qualified type name]: bevy_reflect::TypePath::type_path

extern crate alloc;

use alloc::sync::Arc;
use async_channel::{Receiver, Sender};
use bevy_app::{prelude::*, MainScheduleOrder};
use bevy_derive::{Deref, DerefMut};
use bevy_dev_tools::synthetic_input::{write_due_input, InputQueue};
use bevy_ecs::{
    entity::Entity,
    message::Messages,
    observer::On,
    resource::Resource,
    schedule::{
        common_conditions::resource_exists, InternedScheduleLabel, IntoScheduleConfigs,
        ScheduleBuildMetadata, ScheduleBuilt, ScheduleLabel, SystemSet,
    },
    system::{Commands, In, IntoSystem, ResMut, System, SystemId},
    world::World,
};
use bevy_platform::collections::HashMap;
#[cfg(feature = "bevy_render")]
use bevy_render::{Render, RenderApp, RenderScheduleOrder, RenderStartup};
use bevy_utils::prelude::default;
use bevy_window::WindowEvent;
use serde::{ser::SerializeMap, Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Mutex, RwLock};

pub mod builtin_methods;
#[cfg(all(feature = "client", not(target_family = "wasm")))]
pub mod client;
#[cfg(feature = "http")]
pub mod http;
pub mod input_methods;
pub mod inspection_methods;
pub mod schemas;
pub mod stepping_methods;

const CHANNEL_SIZE: usize = 16;

/// Add this plugin to your [`App`] to allow remote connections to inspect and modify entities.
///
/// This the main plugin for `bevy_remote`. See the [crate-level documentation] for details on
/// the available protocols and its default methods.
///
/// [crate-level documentation]: crate
pub struct RemotePlugin {
    /// The verbs that the server will recognize and respond to for the main app.
    methods: RwLock<Vec<(String, RemoteMethodHandler)>>,
    /// The verbs that the server will recognize and respond to for the render subapp.
    render_methods: RwLock<Vec<(String, RemoteMethodHandler)>>,
}

impl RemotePlugin {
    /// Create a [`RemotePlugin`] with the default address and port but without
    /// any associated methods.
    fn empty() -> Self {
        Self {
            methods: RwLock::new(vec![]),
            render_methods: RwLock::new(vec![]),
        }
    }

    /// Add a remote method to the plugin using the given `name` and `handler` to main app.
    #[inline]
    pub fn with_method_main<M>(
        self,
        name: impl Into<String>,
        handler: impl IntoSystem<In<Option<Value>>, BrpResult, M>,
    ) -> Self {
        self.with_method(name, handler, true)
    }

    /// Add a remote method to the plugin using the given `name` and `handler` to render app.
    #[inline]
    pub fn with_method_render<M>(
        self,
        name: impl Into<String>,
        handler: impl IntoSystem<In<Option<Value>>, BrpResult, M>,
    ) -> Self {
        self.with_method(name, handler, false)
    }

    /// Add a remote method to the plugin using the given `name` and `handler` to given app.
    #[must_use]
    fn with_method<M>(
        self,
        name: impl Into<String>,
        handler: impl IntoSystem<In<Option<Value>>, BrpResult, M>,
        to_main: bool,
    ) -> Self {
        self.with_handler(
            name,
            RemoteMethodHandler::Instant(Box::new(IntoSystem::into_system(handler))),
            to_main,
        )
    }

    /// Add a remote method with a watching handler to the plugin using the given `name` to main app.
    #[inline]
    pub fn with_watching_method_main<M>(
        self,
        name: impl Into<String>,
        handler: impl IntoSystem<In<Option<Value>>, BrpResult<Option<Value>>, M>,
    ) -> Self {
        self.with_watching_method(name, handler, true)
    }

    /// Add a remote method with a watching handler to the plugin using the given `name` to render app.
    #[inline]
    pub fn with_watching_method_render<M>(
        self,
        name: impl Into<String>,
        handler: impl IntoSystem<In<Option<Value>>, BrpResult<Option<Value>>, M>,
    ) -> Self {
        self.with_watching_method(name, handler, false)
    }

    /// Add a remote method with a watching handler to the plugin using the given `name` to given app.
    #[must_use]
    fn with_watching_method<M>(
        self,
        name: impl Into<String>,
        handler: impl IntoSystem<In<Option<Value>>, BrpResult<Option<Value>>, M>,
        to_main: bool,
    ) -> Self {
        self.with_handler(
            name,
            RemoteMethodHandler::Watching(Box::new(IntoSystem::into_system(handler))),
            to_main,
        )
    }

    /// Add a remote method with a deferred handler to the plugin using the given `name` to main app.
    ///
    /// The handler answers through the [`BrpResponder`] it's given, on the frame it receives the
    /// request or a later one.
    #[inline]
    pub fn with_deferred_method_main<M>(
        self,
        name: impl Into<String>,
        handler: impl IntoSystem<In<(Option<Value>, BrpResponder)>, (), M>,
    ) -> Self {
        self.with_deferred_method(name, handler, true)
    }

    /// Add a remote method with a deferred handler to the plugin using the given `name` to render app.
    ///
    /// The handler answers through the [`BrpResponder`] it's given, on the frame it receives the
    /// request or a later one.
    #[inline]
    pub fn with_deferred_method_render<M>(
        self,
        name: impl Into<String>,
        handler: impl IntoSystem<In<(Option<Value>, BrpResponder)>, (), M>,
    ) -> Self {
        self.with_deferred_method(name, handler, false)
    }

    /// Add a remote method with a deferred handler to the plugin using the given `name` to given app.
    #[must_use]
    fn with_deferred_method<M>(
        self,
        name: impl Into<String>,
        handler: impl IntoSystem<In<(Option<Value>, BrpResponder)>, (), M>,
        to_main: bool,
    ) -> Self {
        self.with_handler(
            name,
            RemoteMethodHandler::Deferred(Box::new(IntoSystem::into_system(handler))),
            to_main,
        )
    }

    /// Add a remote method with any kind of handler to the plugin using the given `name` to given app.
    #[must_use]
    fn with_handler(
        mut self,
        name: impl Into<String>,
        handler: RemoteMethodHandler,
        to_main: bool,
    ) -> Self {
        (if to_main {
            self.methods.get_mut()
        } else {
            self.render_methods.get_mut()
        })
        .unwrap()
        .push((name.into(), handler));
        self
    }

    /// Create the default list of BRP methods
    fn add_default_methods(self, to_main: bool) -> Self {
        self.with_method(
            builtin_methods::BRP_GET_COMPONENTS_METHOD,
            builtin_methods::process_remote_get_components_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_QUERY_METHOD,
            builtin_methods::process_remote_query_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_SPAWN_ENTITY_METHOD,
            builtin_methods::process_remote_spawn_entity_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_INSERT_COMPONENTS_METHOD,
            builtin_methods::process_remote_insert_components_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_REMOVE_COMPONENTS_METHOD,
            builtin_methods::process_remote_remove_components_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_DESPAWN_COMPONENTS_METHOD,
            builtin_methods::process_remote_despawn_entity_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_REPARENT_ENTITIES_METHOD,
            builtin_methods::process_remote_reparent_entities_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_LIST_COMPONENTS_METHOD,
            builtin_methods::process_remote_list_components_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_MUTATE_COMPONENTS_METHOD,
            builtin_methods::process_remote_mutate_components_request,
            to_main,
        )
        .with_method(
            builtin_methods::RPC_DISCOVER_METHOD,
            builtin_methods::process_remote_list_methods_request,
            to_main,
        )
        .with_watching_method(
            builtin_methods::BRP_GET_COMPONENTS_AND_WATCH_METHOD,
            builtin_methods::process_remote_get_components_watching_request,
            to_main,
        )
        .with_watching_method(
            builtin_methods::BRP_LIST_COMPONENTS_AND_WATCH_METHOD,
            builtin_methods::process_remote_list_components_watching_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_GET_RESOURCE_METHOD,
            builtin_methods::process_remote_get_resources_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_INSERT_RESOURCE_METHOD,
            builtin_methods::process_remote_insert_resources_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_REMOVE_RESOURCE_METHOD,
            builtin_methods::process_remote_remove_resources_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_MUTATE_RESOURCE_METHOD,
            builtin_methods::process_remote_mutate_resources_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_LIST_RESOURCES_METHOD,
            builtin_methods::process_remote_list_resources_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_TRIGGER_EVENT_METHOD,
            builtin_methods::process_remote_trigger_event_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_WRITE_MESSAGE_METHOD,
            builtin_methods::process_remote_write_message_request,
            to_main,
        )
        .with_watching_method(
            builtin_methods::BRP_OBSERVE_METHOD,
            builtin_methods::process_remote_observe_watching_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_REGISTRY_SCHEMA_METHOD,
            builtin_methods::export_registry_types,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_SCHEDULE_LIST,
            builtin_methods::schedule_list,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_APP_INFO_METHOD,
            if to_main {
                builtin_methods::process_remote_app_info_request_main
                    as fn(In<Option<Value>>, &World) -> BrpResult
            } else {
                builtin_methods::process_remote_app_info_request_render
                    as fn(In<Option<Value>>, &World) -> BrpResult
            },
            to_main,
        )
        .with_method(
            builtin_methods::BRP_SCHEDULE_GRAPH,
            builtin_methods::schedule_graph,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_DIAGNOSTICS_LIST_METHOD,
            builtin_methods::process_remote_diagnostics_list_request,
            to_main,
        )
        .with_method(
            builtin_methods::BRP_DIAGNOSTICS_GET_METHOD,
            builtin_methods::process_remote_diagnostics_get_request,
            to_main,
        )
        .add_stepping_methods(to_main)
        .add_inspection_methods(to_main)
        .add_input_methods(to_main)
    }

    /// Add the `input.*` BRP methods, which act on the main world only.
    fn add_input_methods(self, to_main: bool) -> Self {
        if !to_main {
            return self;
        }
        self.with_deferred_method(
            input_methods::BRP_CLICK_METHOD,
            input_methods::process_remote_click_request,
            to_main,
        )
        .with_deferred_method(
            input_methods::BRP_MOVE_CURSOR_METHOD,
            input_methods::process_remote_move_cursor_request,
            to_main,
        )
        .with_deferred_method(
            input_methods::BRP_SCROLL_METHOD,
            input_methods::process_remote_scroll_request,
            to_main,
        )
        .with_deferred_method(
            input_methods::BRP_KEY_METHOD,
            input_methods::process_remote_key_request,
            to_main,
        )
        .with_deferred_method(
            input_methods::BRP_TYPE_METHOD,
            input_methods::process_remote_type_request,
            to_main,
        )
    }

    /// Add the inspection BRP methods.
    fn add_inspection_methods(self, to_main: bool) -> Self {
        self.with_method(
            inspection_methods::BRP_INSPECT_METHOD,
            inspection_methods::process_remote_inspect_request,
            to_main,
        )
        .with_method(
            inspection_methods::BRP_INSPECT_COMPONENT_METHOD,
            inspection_methods::process_remote_inspect_component_request,
            to_main,
        )
        .with_method(
            inspection_methods::BRP_INSPECT_COMPONENT_TYPE_METHOD,
            inspection_methods::process_remote_inspect_component_type_request,
            to_main,
        )
        .with_method(
            inspection_methods::BRP_INSPECT_RESOURCE_METHOD,
            inspection_methods::process_remote_inspect_resource_request,
            to_main,
        )
        .with_method(
            inspection_methods::BRP_INSPECT_ALL_RESOURCES_METHOD,
            inspection_methods::process_remote_inspect_all_resources_request,
            to_main,
        )
        .with_method(
            inspection_methods::BRP_SUMMARIZE_METHOD,
            inspection_methods::process_remote_summarize_request,
            to_main,
        )
        .with_method(
            inspection_methods::BRP_COMPONENT_METADATA_METHOD,
            inspection_methods::process_remote_component_metadata_request,
            to_main,
        )
    }

    /// Add the `stepping.*` BRP methods.
    #[cfg(feature = "bevy_debug_stepping")]
    fn add_stepping_methods(self, to_main: bool) -> Self {
        self.with_method(
            stepping_methods::BRP_STEPPING_STATUS,
            stepping_methods::stepping_status,
            to_main,
        )
        .with_method(
            stepping_methods::BRP_STEPPING_ENABLE,
            stepping_methods::stepping_enable,
            to_main,
        )
        .with_method(
            stepping_methods::BRP_STEPPING_DISABLE,
            stepping_methods::stepping_disable,
            to_main,
        )
        .with_method(
            stepping_methods::BRP_STEPPING_STEP_FRAME,
            stepping_methods::stepping_step_frame,
            to_main,
        )
        .with_method(
            stepping_methods::BRP_STEPPING_CONTINUE_FRAME,
            stepping_methods::stepping_continue_frame,
            to_main,
        )
    }

    /// Leaves the method list untouched without the `bevy_debug_stepping` feature.
    #[cfg(not(feature = "bevy_debug_stepping"))]
    fn add_stepping_methods(self, _to_main: bool) -> Self {
        self
    }
}

impl Default for RemotePlugin {
    fn default() -> Self {
        let mut t = Self::empty();
        t = t.add_default_methods(true);

        #[cfg(feature = "bevy_render")]
        {
            t = t.add_default_methods(false);
        }

        t
    }
}

impl Plugin for RemotePlugin {
    fn build(&self, app: &mut App) {
        let mut remote_methods = RemoteMethods::new();

        let plugin_methods = &mut *self.methods.write().unwrap();
        for (name, handler) in plugin_methods.drain(..) {
            remote_methods.insert(name, handler.register(app.main_mut().world_mut()));
        }

        if remote_methods.contains(builtin_methods::BRP_SCHEDULE_GRAPH) {
            app.init_resource::<PreviousScheduleBuildMetadata>()
                .add_observer(cache_schedule_build_metadata);
        }

        app.init_schedule(RemoteLast)
            .world_mut()
            .resource_mut::<MainScheduleOrder>()
            .insert_after(Last, RemoteLast);

        app.insert_resource(remote_methods)
            .init_resource::<schemas::SchemaTypesMetadata>()
            .init_resource::<RemoteWatchingRequests>()
            .init_resource::<builtin_methods::BrpEventObservers>()
            .add_systems(PreStartup, setup_mailbox_channel)
            .configure_sets(
                RemoteLast,
                (RemoteSystems::ProcessRequests, RemoteSystems::Cleanup).chain(),
            )
            .add_systems(
                RemoteLast,
                (
                    (process_remote_requests, process_ongoing_watching_requests)
                        .chain()
                        .in_set(RemoteSystems::ProcessRequests),
                    remove_closed_watching_requests.in_set(RemoteSystems::Cleanup),
                ),
            );

        let methods = app.world().resource::<RemoteMethods>();
        if [
            input_methods::BRP_CLICK_METHOD,
            input_methods::BRP_MOVE_CURSOR_METHOD,
            input_methods::BRP_SCROLL_METHOD,
            input_methods::BRP_KEY_METHOD,
            input_methods::BRP_TYPE_METHOD,
        ]
        .iter()
        .any(|method| methods.contains(method))
        {
            // After requests, so what a request queues for this frame is written in time.
            app.init_resource::<InputQueue>()
                .init_resource::<input_methods::PendingInputResponses>()
                .add_systems(
                    RemoteLast,
                    (input_methods::answer_received_input, write_due_input)
                        .chain()
                        .after(RemoteSystems::ProcessRequests)
                        .run_if(resource_exists::<Messages<WindowEvent>>),
                );
        }

        #[cfg(feature = "bevy_render")]
        {
            use bevy_ecs::schedule::common_conditions::run_once;

            let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
                return;
            };

            let mut render_remote_methods = RemoteMethods::new();

            let render_plugin_methods = &mut *self.render_methods.write().unwrap();
            for (name, handler) in render_plugin_methods.drain(..) {
                render_remote_methods.insert(name, handler.register(render_app.world_mut()));
            }

            render_app
                .init_schedule(RemoteLast)
                .world_mut()
                .resource_mut::<RenderScheduleOrder>()
                .insert_after(Render, RemoteLast);

            render_app
                .insert_resource(render_remote_methods)
                .init_resource::<schemas::SchemaTypesMetadata>()
                .init_resource::<RemoteWatchingRequests>()
                .add_systems(RenderStartup, setup_mailbox_channel.run_if(run_once))
                .configure_sets(
                    RemoteLast,
                    (RemoteSystems::ProcessRequests, RemoteSystems::Cleanup).chain(),
                )
                .add_systems(
                    RemoteLast,
                    (
                        (process_remote_requests, process_ongoing_watching_requests)
                            .chain()
                            .in_set(RemoteSystems::ProcessRequests),
                        remove_closed_watching_requests.in_set(RemoteSystems::Cleanup),
                    ),
                );
        }
    }
}

/// Schedule that contains all systems to process Bevy Remote Protocol requests
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct RemoteLast;

/// The systems sets of the [`RemoteLast`] schedule.
///
/// These can be useful for ordering.
#[derive(Debug, Hash, PartialEq, Eq, Clone, SystemSet)]
pub enum RemoteSystems {
    /// Processing of remote requests.
    ProcessRequests,
    /// Cleanup (remove closed watchers etc)
    Cleanup,
}

/// A type to hold the allowed types of systems to be used as method handlers.
#[derive(Debug)]
pub enum RemoteMethodHandler {
    /// A handler that only runs once and returns one response.
    Instant(Box<dyn System<In = In<Option<Value>>, Out = BrpResult>>),
    /// A handler that watches for changes and response when a change is detected.
    Watching(Box<dyn System<In = In<Option<Value>>, Out = BrpResult<Option<Value>>>>),
    /// A handler that runs once and responds through a [`BrpResponder`], possibly on a later frame.
    Deferred(Box<dyn System<In = In<(Option<Value>, BrpResponder)>, Out = ()>>),
}

impl RemoteMethodHandler {
    /// Registers the handler in `world`, as a [`RemoteMethod`] to add to [`RemoteMethods`].
    #[must_use]
    pub fn register(self, world: &mut World) -> RemoteMethod {
        match self {
            Self::Instant(system) => {
                let id = world.register_boxed_system(system);
                RemoteMethod {
                    system: world.register_system(
                        move |In((params, responder)): In<(Option<Value>, BrpResponder)>,
                              world: &mut World| {
                            let result = world
                                .run_system_with(id, params)
                                .unwrap_or_else(|error| Err(handler_error(error)));
                            responder.respond(result);
                        },
                    ),
                    kind: RemoteMethodKind::Once,
                }
            }
            Self::Watching(system) => {
                let id = world.register_boxed_system(system);
                RemoteMethod {
                    system: world.register_system(
                        move |In((params, responder)): In<(Option<Value>, BrpResponder)>,
                              mut requests: ResMut<RemoteWatchingRequests>| {
                            requests.0.push(WatchingRequest {
                                params,
                                responder,
                                system: id,
                            });
                        },
                    ),
                    kind: RemoteMethodKind::Stream,
                }
            }
            Self::Deferred(system) => RemoteMethod {
                system: world.register_boxed_system(system),
                kind: RemoteMethodKind::Once,
            },
        }
    }
}

/// The [`SystemId`] of a function that implements a remote instant method (`world.get_components`, `world.query`, etc.)
///
/// The first parameter is the JSON value of the `params`. Typically, an
/// implementation will deserialize these as the first thing they do.
///
/// The returned JSON value will be returned as the response. Bevy will
/// automatically populate the `id` field before sending.
pub type RemoteInstantMethodSystemId = SystemId<In<Option<Value>>, BrpResult>;

/// The [`SystemId`] of a function that implements a remote watching method (`world.get_components+watch`, `world.list_components+watch`, etc.)
///
/// The first parameter is the JSON value of the `params`. Typically, an
/// implementation will deserialize these as the first thing they do.
///
/// The optional returned JSON value will be sent as a response. If no
/// changes were detected this should be [`None`]. Re-running of this
/// handler is done in the [`RemotePlugin`].
pub type RemoteWatchingMethodSystemId = SystemId<In<Option<Value>>, BrpResult<Option<Value>>>;

/// The [`SystemId`] of a remote method's handler, as [`RemoteMethodHandler::register`] makes it.
///
/// The first parameter is the JSON value of the `params`, and the second the [`BrpResponder`] that
/// answers the request. The handler can answer straight away, or keep the responder, for example in
/// a resource, and answer on a later frame.
pub type RemoteMethodSystemId = SystemId<In<(Option<Value>, BrpResponder)>>;

/// Whether a remote method answers each request once, or streams answers.
///
/// Transports choose how to answer a request before it reaches the world, for example with a
/// single HTTP response or with server-sent events, so they read this from a clone of
/// [`RemoteMethods`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteMethodKind {
    /// The method answers each request once, on the frame that received it or a later one.
    Once,
    /// The method streams answers until the client stops listening.
    Stream,
}

/// A remote method known to the server.
#[derive(Debug, Clone, Copy)]
pub struct RemoteMethod {
    /// The handler that answers the method's requests.
    pub system: RemoteMethodSystemId,
    /// Whether the handler answers once or streams answers.
    pub kind: RemoteMethodKind,
}

/// Holds all implementations of methods known to the server.
///
/// Custom methods can be added to this list using [`RemoteMethods::insert`].
#[derive(Debug, Resource, Default, Clone)]
pub struct RemoteMethods(Arc<RwLock<HashMap<String, RemoteMethod>>>);

impl RemoteMethods {
    /// Creates a new [`RemoteMethods`] resource with no methods registered in it.
    pub fn new() -> Self {
        default()
    }

    /// Adds a new method, replacing any existing method with that name.
    ///
    /// If there was an existing method with that name, returns it.
    pub fn insert(
        &mut self,
        method_name: impl Into<String>,
        method: RemoteMethod,
    ) -> Option<RemoteMethod> {
        self.0.write().unwrap().insert(method_name.into(), method)
    }

    /// Get a [`RemoteMethod`] with its method name.
    pub fn get(&self, method: &str) -> Option<RemoteMethod> {
        self.0.read().unwrap().get(method).copied()
    }

    /// Whether there is a method with this name.
    pub fn contains(&self, method: &str) -> bool {
        self.0.read().unwrap().contains_key(method)
    }

    /// Get a [`Vec<String>`] with method names.
    pub fn methods(&self) -> Vec<String> {
        self.0.read().unwrap().keys().cloned().collect()
    }
}

/// Holds the ongoing requests to watching methods, along with their handlers.
#[derive(Debug, Resource, Default)]
pub struct RemoteWatchingRequests(Vec<WatchingRequest>);

#[derive(Debug)]
struct WatchingRequest {
    params: Option<Value>,
    responder: BrpResponder,
    system: RemoteWatchingMethodSystemId,
}

/// A single request from a Bevy Remote Protocol client to the server,
/// serialized in JSON.
///
/// The JSON payload is expected to look like this:
///
/// ```json
/// {
///     "jsonrpc": "2.0",
///     "method": "world.get_components",
///     "id": 0,
///     "params": {
///         "entity": "5v0",
///         "components": [
///             "bevy_transform::components::transform::Transform"
///         ]
///     }
/// }
/// ```
/// Or, to list all the fully-qualified type paths in **your** project, pass Null to the
/// `params`.
/// ```json
/// {
///    "jsonrpc": "2.0",
///    "method": "world.list_components",
///    "id": 0,
///    "params": null
///}
///```
///
/// In Rust:
/// ```
/// # use bevy_remote::builtin_methods::BRP_LIST_COMPONENTS_METHOD;
/// # use bevy_remote::BrpRequest;
/// # use serde_json::Value;
/// let req = BrpRequest {
///     method: BRP_LIST_COMPONENTS_METHOD.to_string(), // All the methods are consts
///     id: Some(Value::from(1)),
///     params: None,
/// };
/// ```
#[derive(Debug, Clone)]
pub struct BrpRequest {
    /// The action to be performed.
    pub method: String,

    /// Arbitrary data that will be returned verbatim to the client as part of
    /// the response.
    pub id: Option<Value>,

    /// The parameters, specific to each method.
    ///
    /// These are passed as the first argument to the method handler.
    /// Sometimes params can be omitted.
    pub params: Option<Value>,
}

// BRP uses json-rpc 2.0, so we need to include `"jsonrpc":"2.0"` in the json output
// and check for its presence in the input.
// This is similar to the inverse of `#[serde(skip)]`, but serde doesn't provide
// an attribute for this behavior so we need a manual ser/de implementation.
impl Serialize for BrpRequest {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("jsonrpc", "2.0")?;
        map.serialize_entry("method", &self.method)?;
        if self.id.is_some() {
            map.serialize_entry("id", &self.id)?;
        }
        if self.params.is_some() {
            map.serialize_entry("params", &self.params)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for BrpRequest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::de::Deserializer<'de>,
    {
        use serde::de;

        #[derive(Deserialize)]
        #[serde(field_identifier, rename_all = "lowercase")]
        enum Field {
            JsonRpc,
            Method,
            Id,
            Params,
        }

        struct Visitor;

        impl<'de> de::Visitor<'de> for Visitor {
            type Value = BrpRequest;

            fn expecting(&self, formatter: &mut core::fmt::Formatter) -> core::fmt::Result {
                formatter.write_str("struct BrpRequest")
            }

            fn visit_map<V>(self, mut map: V) -> Result<Self::Value, V::Error>
            where
                V: de::MapAccess<'de>,
            {
                let mut jsonrpc = false;
                let mut method = None;
                let mut id = None;
                let mut params = None;
                while let Some(key) = map.next_key()? {
                    match key {
                        Field::JsonRpc => {
                            let value = map.next_value::<String>()?;
                            if value != "2.0" {
                                return Err(de::Error::invalid_value(
                                    de::Unexpected::Str(&value),
                                    &"2.0",
                                ));
                            }
                            if jsonrpc {
                                return Err(de::Error::duplicate_field("jsonrpc"));
                            }
                            jsonrpc = true;
                        }
                        Field::Method => {
                            if method.is_some() {
                                return Err(de::Error::duplicate_field("method"));
                            }
                            method = Some(map.next_value()?);
                        }
                        Field::Id => {
                            if id.is_some() {
                                return Err(de::Error::duplicate_field("id"));
                            }
                            id = Some(map.next_value()?);
                        }
                        Field::Params => {
                            if params.is_some() {
                                return Err(de::Error::duplicate_field("params"));
                            }
                            params = Some(map.next_value()?);
                        }
                    }
                }
                if !jsonrpc {
                    return Err(de::Error::missing_field("jsonrpc"));
                }
                let method = method.ok_or_else(|| de::Error::missing_field("method"))?;
                let id = id.flatten();
                let params = params.flatten();
                Ok(BrpRequest { method, id, params })
            }
        }

        deserializer.deserialize_map(Visitor)
    }
}

/// A response according to BRP.
#[derive(Debug, Clone)]
pub struct BrpResponse {
    /// The id of the original request.
    pub id: Option<Value>,

    /// The actual response payload.
    pub payload: BrpPayload,
}

// BRP uses json-rpc 2.0, so we need to include `"jsonrpc":"2.0"` in the json output
// and check for its presence in the input.
impl Serialize for BrpResponse {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("jsonrpc", "2.0")?;
        if self.id.is_some() {
            map.serialize_entry("id", &self.id)?;
        }
        match &self.payload {
            BrpPayload::Result(value) => {
                map.serialize_entry("result", value)?;
            }
            BrpPayload::Error(error) => {
                map.serialize_entry("error", error)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for BrpResponse {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::de::Deserializer<'de>,
    {
        use serde::de;

        #[derive(Deserialize)]
        #[serde(field_identifier, rename_all = "lowercase")]
        enum Field {
            JsonRpc,
            Id,
            Result,
            Error,
        }

        struct Visitor;

        impl<'de> de::Visitor<'de> for Visitor {
            type Value = BrpResponse;

            fn expecting(&self, formatter: &mut core::fmt::Formatter) -> core::fmt::Result {
                formatter.write_str("struct BrpResponse")
            }

            fn visit_map<V>(self, mut map: V) -> Result<Self::Value, V::Error>
            where
                V: de::MapAccess<'de>,
            {
                let mut jsonrpc = false;
                let mut id = None;
                let mut payload = None;
                while let Some(key) = map.next_key()? {
                    match key {
                        Field::JsonRpc => {
                            let value = map.next_value::<String>()?;
                            if value != "2.0" {
                                return Err(de::Error::invalid_value(
                                    de::Unexpected::Str(&value),
                                    &"2.0",
                                ));
                            }
                            if jsonrpc {
                                return Err(de::Error::duplicate_field("jsonrpc"));
                            }
                            jsonrpc = true;
                        }
                        Field::Id => {
                            if id.is_some() {
                                return Err(de::Error::duplicate_field("id"));
                            }
                            id = Some(map.next_value()?);
                        }
                        Field::Result => {
                            if payload.is_some() {
                                return Err(de::Error::duplicate_field("payload"));
                            }
                            payload = Some(BrpPayload::Result(map.next_value()?));
                        }
                        Field::Error => {
                            if payload.is_some() {
                                return Err(de::Error::duplicate_field("payload"));
                            }
                            payload = Some(BrpPayload::Error(map.next_value()?));
                        }
                    }
                }
                if !jsonrpc {
                    return Err(de::Error::missing_field("jsonrpc"));
                }
                let payload = payload.ok_or_else(|| de::Error::missing_field("payload"))?;
                Ok(BrpResponse { id, payload })
            }
        }

        deserializer.deserialize_map(Visitor)
    }
}

impl BrpResponse {
    /// Generates a [`BrpResponse`] from an id and a `Result`.
    #[must_use]
    pub fn new(id: Option<Value>, result: BrpResult) -> Self {
        Self {
            id,
            payload: BrpPayload::from(result),
        }
    }
}

/// A result/error payload present in every response.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "snake_case")]
pub enum BrpPayload {
    /// `Ok` variant
    Result(Value),
    /// `Err` variant
    Error(BrpError),
}

impl From<BrpResult> for BrpPayload {
    fn from(value: BrpResult) -> Self {
        match value {
            Ok(v) => Self::Result(v),
            Err(err) => Self::Error(err),
        }
    }
}

/// An error a request might return.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpError {
    /// Defines the general type of the error.
    pub code: i16,
    /// Short, human-readable description of the error.
    pub message: String,
    /// Optional additional error data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl BrpError {
    /// Entity wasn't found.
    #[must_use]
    pub fn entity_not_found(entity: Entity) -> Self {
        Self {
            code: error_codes::ENTITY_NOT_FOUND,
            message: format!("Entity {entity} not found"),
            data: None,
        }
    }

    /// Component wasn't found in an entity.
    #[must_use]
    pub fn component_not_present(component: &str, entity: Entity) -> Self {
        Self {
            code: error_codes::COMPONENT_NOT_PRESENT,
            message: format!("Component `{component}` not present in Entity {entity}"),
            data: None,
        }
    }

    /// An arbitrary component error. Possibly related to reflection.
    #[must_use]
    pub fn component_error<E: ToString>(error: E) -> Self {
        Self {
            code: error_codes::COMPONENT_ERROR,
            message: error.to_string(),
            data: None,
        }
    }

    /// Resource was not present in the world.
    #[must_use]
    pub fn resource_not_present(resource: &str) -> Self {
        Self {
            code: error_codes::RESOURCE_NOT_PRESENT,
            message: format!("Resource `{resource}` not present in the world"),
            data: None,
        }
    }

    /// An arbitrary resource error. Possibly related to reflection.
    #[must_use]
    pub fn resource_error<E: ToString>(error: E) -> Self {
        Self {
            code: error_codes::RESOURCE_ERROR,
            message: error.to_string(),
            data: None,
        }
    }

    /// An arbitrary internal error.
    #[must_use]
    pub fn internal<E: ToString>(error: E) -> Self {
        Self {
            code: error_codes::INTERNAL_ERROR,
            message: error.to_string(),
            data: None,
        }
    }

    /// Attempt to reparent an entity to itself.
    #[must_use]
    pub fn self_reparent(entity: Entity) -> Self {
        Self {
            code: error_codes::SELF_REPARENT,
            message: format!("Cannot reparent Entity {entity} to itself"),
            data: None,
        }
    }
}

/// Error codes used by BRP.
pub mod error_codes {
    // JSON-RPC errors
    // Note that the range -32728 to -32000 (inclusive) is reserved by the JSON-RPC specification.

    /// Invalid JSON.
    pub const PARSE_ERROR: i16 = -32700;

    /// JSON sent is not a valid request object.
    pub const INVALID_REQUEST: i16 = -32600;

    /// The method does not exist / is not available.
    pub const METHOD_NOT_FOUND: i16 = -32601;

    /// Invalid method parameter(s).
    pub const INVALID_PARAMS: i16 = -32602;

    /// Internal error.
    pub const INTERNAL_ERROR: i16 = -32603;

    // Bevy errors (i.e. application errors)

    /// Entity not found.
    pub const ENTITY_NOT_FOUND: i16 = -23401;

    /// Could not reflect or find component.
    pub const COMPONENT_ERROR: i16 = -23402;

    /// Could not find component in entity.
    pub const COMPONENT_NOT_PRESENT: i16 = -23403;

    /// Cannot reparent an entity to itself.
    pub const SELF_REPARENT: i16 = -23404;

    /// Could not reflect or find resource.
    pub const RESOURCE_ERROR: i16 = -23501;

    /// Could not find resource in the world.
    pub const RESOURCE_NOT_PRESENT: i16 = -23502;

    /// The component metadata map does not contain the requested type name.
    pub const COMPONENT_NAME_NOT_IN_METADATA: i16 = -23405;
}

/// The result of a request.
pub type BrpResult<T = Value> = Result<T, BrpError>;

/// The requests may occur on their own or in batches.
/// Actual parsing is deferred for the sake of proper
/// error reporting.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BrpBatch {
    /// Multiple requests with deferred parsing.
    Batch(Vec<Value>),
    /// A single request with deferred parsing.
    Single(Value),
}

/// A message from the Bevy Remote Protocol server thread to the main world.
///
/// This is placed in the [`BrpReceiver`].
#[derive(Debug, Clone)]
pub struct BrpMessage {
    /// The request method.
    pub method: String,

    /// The request params.
    pub params: Option<Value>,

    /// The channel on which the response is to be sent.
    ///
    /// The value sent here is serialized and sent back to the client.
    pub sender: Sender<BrpResult>,
}

/// Answers a request to a remote method, on the frame that received it or a later one.
///
/// If dropped, the request gets an error response.
///
/// The client waits for as long as the responder is kept, so a method that waits for something
/// that may never happen, or for frames while the app is paused, should answer with an error after
/// a limit of its own.
#[derive(Debug)]
pub struct BrpResponder(Arc<Mutex<Answer>>);

#[derive(Debug)]
struct Answer {
    sender: Option<Sender<BrpResult>>,
    sent: bool,
}

impl BrpResponder {
    /// Makes a responder that answers on `sender`, such as a [`BrpMessage`]'s.
    pub fn new(sender: Sender<BrpResult>) -> Self {
        Self(Arc::new(Mutex::new(Answer {
            sender: Some(sender),
            sent: false,
        })))
    }

    /// Answers the request.
    pub fn respond(self, result: BrpResult) {
        if let Some(sender) = self.0.lock().unwrap().sender.take() {
            let _ = sender.force_send(result);
        }
    }

    /// Sends one answer of a stream, for a [`RemoteMethodKind::Stream`] method, and returns
    /// whether it was sent.
    ///
    /// If the client has gone, or isn't reading the answers as fast as they're sent, the stream is
    /// closed.
    pub fn send(&mut self, result: BrpResult) -> bool {
        let mut answer = self.0.lock().unwrap();
        let Some(sender) = &answer.sender else {
            return false;
        };
        let sent = sender.try_send(result).is_ok();
        if !sent {
            sender.close();
        }
        answer.sent = true;
        sent
    }

    /// Whether the client has stopped waiting for answers, for example because it disconnected.
    ///
    /// A responder kept across frames can be dropped once this is true.
    pub fn is_closed(&self) -> bool {
        self.0
            .lock()
            .unwrap()
            .sender
            .as_ref()
            .is_none_or(Sender::is_closed)
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take()
            && !self.sent
        {
            let _ = sender.force_send(Err(BrpError {
                code: error_codes::INTERNAL_ERROR,
                message: "The request was dropped without a response".into(),
                data: None,
            }));
        }
    }
}

/// A resource holding the matching sender for the [`BrpReceiver`]'s receiver.
#[derive(Debug, Resource, Deref, DerefMut)]
pub struct BrpSender(Sender<BrpMessage>);

/// A resource that receives messages sent by Bevy Remote Protocol clients.
///
/// Every frame, the `process_remote_requests` system drains this mailbox and
/// processes the messages within.
#[derive(Debug, Resource, Deref, DerefMut)]
pub struct BrpReceiver(Receiver<BrpMessage>);

fn setup_mailbox_channel(mut commands: Commands) {
    // Create the channel and the mailbox.
    let (request_sender, request_receiver) = async_channel::bounded(CHANNEL_SIZE);
    commands.insert_resource(BrpSender(request_sender));
    commands.insert_resource(BrpReceiver(request_receiver));
}

/// A system that receives requests placed in the [`BrpReceiver`] and processes
/// them, using the [`RemoteMethods`] resource to map each request to its handler.
///
/// This needs exclusive access to the [`World`] because clients can manipulate
/// anything in the ECS.
fn process_remote_requests(world: &mut World) {
    if !world.contains_resource::<BrpReceiver>() {
        return;
    }

    while let Ok(message) = world.resource_mut::<BrpReceiver>().try_recv() {
        // Fetch the handler for the method. If there's no such handler
        // registered, return an error.
        let Some(method) = world.resource::<RemoteMethods>().get(&message.method) else {
            let _ = message.sender.force_send(Err(BrpError {
                code: error_codes::METHOD_NOT_FOUND,
                message: format!("Method `{}` not found", message.method),
                data: None,
            }));
            continue;
        };

        let responder = BrpResponder::new(message.sender);
        let answer = responder.0.clone();
        if let Err(error) = world.run_system_with(method.system, (message.params, responder))
            && let Some(sender) = answer.lock().unwrap().sender.take()
        {
            let _ = sender.force_send(Err(handler_error(error)));
        }
    }
}

/// A system that checks all ongoing watching requests for changes that should be sent
/// and handles it if so.
fn process_ongoing_watching_requests(world: &mut World) {
    world.resource_scope::<RemoteWatchingRequests, ()>(|world, mut requests| {
        for request in &mut requests.0 {
            let result = match world.run_system_with(request.system, request.params.clone()) {
                Ok(Ok(Some(value))) => Ok(value),
                Ok(Ok(None)) => continue,
                Ok(Err(error)) => Err(error),
                Err(error) => Err(handler_error(error)),
            };
            request.responder.send(result);
        }
    });
}

fn remove_closed_watching_requests(mut requests: ResMut<RemoteWatchingRequests>) {
    requests.0.retain(|request| !request.responder.is_closed());
}

fn handler_error(error: impl core::fmt::Display) -> BrpError {
    BrpError {
        code: error_codes::INTERNAL_ERROR,
        message: format!("Failed to run method handler: {error}"),
        data: None,
    }
}

/// Resource tracking the last [`ScheduleBuildMetadata`] of each schedule as it is built.
///
/// This allows the `schedule.graph` endpoint to return better results for schedules.
#[derive(Resource, Default)]
struct PreviousScheduleBuildMetadata(HashMap<InternedScheduleLabel, ScheduleBuildMetadata>);

fn cache_schedule_build_metadata(
    event: On<ScheduleBuilt>,
    mut metadata: ResMut<PreviousScheduleBuildMetadata>,
) {
    let new_metadata = ScheduleBuildMetadata {
        // We intentionally don't bother cloning the warnings, since they aren't used by the
        // `ScheduleData`.
        warnings: vec![],
        edges_added_by_build_passes: event.build_metadata.edges_added_by_build_passes.clone(),
    };
    metadata.0.insert(event.label, new_metadata);
}

#[cfg(test)]
mod tests {
    use crate::BrpRequest;
    use serde_json::json;

    #[test]
    fn deserialize_brp_request_params_optional() {
        let request_json: &str = r#"{
            "jsonrpc": "2.0",
            "method": "world.list_components",
            "id": 1
        }"#;

        let request: BrpRequest = serde_json::from_str(request_json).unwrap();

        assert_eq!(request.method, "world.list_components");
        assert_eq!(request.id, Some(json!(1)));
        assert_eq!(request.params, None);
    }

    #[test]
    fn deserialize_brp_request_id_optional() {
        let request_json: &str = r#"{
            "jsonrpc": "2.0",
            "method": "world.list_components",
            "params": {
                "number": 5
            }
        }"#;

        let request: BrpRequest = serde_json::from_str(request_json).unwrap();

        assert_eq!(request.method, "world.list_components");
        assert_eq!(request.id, None);
        assert_eq!(request.params, Some(json!({ "number": 5 })));
    }
}
