//! Built-in verbs for the Bevy Remote Protocol.

use alloc::{collections::BTreeMap, sync::Arc};
use core::any::TypeId;
use std::sync::Mutex;

use anyhow::{anyhow, Result as AnyhowResult};
use bevy_dev_tools::schedule_data::serde::ScheduleData;
use bevy_diagnostic::{DiagnosticPath, DiagnosticsStore};
use bevy_ecs::{
    component::ComponentId,
    entity::Entity,
    hierarchy::{ChildOf, Children},
    lifecycle::RemovedComponentEntity,
    message::MessageCursor,
    name::Name,
    query::QueryBuilder,
    reflect::{
        AppTypeRegistry, ReflectComponent, ReflectComponentError, ReflectEvent, ReflectFromWorld,
        ReflectMessage, ReflectResource,
    },
    resource::Resource,
    schedule::Schedules,
    system::{In, Local},
    world::{DeferredWorld, EntityRef, EntityWorldMut, FilteredEntityRef, Mut, World},
};
use bevy_log::warn_once;
use bevy_platform::collections::HashMap;
use bevy_reflect::{
    serde::{ReflectSerializer, TypedReflectDeserializer},
    std_traits::ReflectDefault,
    structs::DynamicStruct,
    GetPath, PartialReflect, Reflect, ReflectFromReflect, TypeRegistration, TypeRegistry,
};
use serde::{de::DeserializeSeed as _, de::IntoDeserializer, Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    error_codes,
    schemas::{
        json_schema::{export_type, JsonSchemaBevyType},
        open_rpc::OpenRpcDocument,
    },
    BrpError, BrpResult, PreviousScheduleBuildMetadata,
};

#[cfg(all(feature = "http", not(target_family = "wasm")))]
use {crate::schemas::open_rpc::ServerObject, bevy_utils::default};

/// The method path for a `world.get_components` request.
pub const BRP_GET_COMPONENTS_METHOD: &str = "world.get_components";

/// The method path for a `world.query` request.
pub const BRP_QUERY_METHOD: &str = "world.query";

/// The method path for a `world.spawn_entity` request.
pub const BRP_SPAWN_ENTITY_METHOD: &str = "world.spawn_entity";

/// The method path for a `world.insert_components` request.
pub const BRP_INSERT_COMPONENTS_METHOD: &str = "world.insert_components";

/// The method path for a `world.remove_components` request.
pub const BRP_REMOVE_COMPONENTS_METHOD: &str = "world.remove_components";

/// The method path for a `world.despawn_entity` request.
pub const BRP_DESPAWN_COMPONENTS_METHOD: &str = "world.despawn_entity";

/// The method path for a `world.reparent_entities` request.
pub const BRP_REPARENT_ENTITIES_METHOD: &str = "world.reparent_entities";

/// The method path for a `world.list_components` request.
pub const BRP_LIST_COMPONENTS_METHOD: &str = "world.list_components";

/// The method path for a `world.mutate_components` request.
pub const BRP_MUTATE_COMPONENTS_METHOD: &str = "world.mutate_components";

/// The method path for a `world.get_components+watch` request.
pub const BRP_GET_COMPONENTS_AND_WATCH_METHOD: &str = "world.get_components+watch";

/// The method path for a `world.list_components+watch` request.
pub const BRP_LIST_COMPONENTS_AND_WATCH_METHOD: &str = "world.list_components+watch";

/// The method path for a `world.get_resources` request.
pub const BRP_GET_RESOURCE_METHOD: &str = "world.get_resources";

/// The method path for a `world.insert_resources` request.
pub const BRP_INSERT_RESOURCE_METHOD: &str = "world.insert_resources";

/// The method path for a `world.remove_resources` request.
pub const BRP_REMOVE_RESOURCE_METHOD: &str = "world.remove_resources";

/// The method path for a `world.mutate_resources` request.
pub const BRP_MUTATE_RESOURCE_METHOD: &str = "world.mutate_resources";

/// The method path for a `world.list_resources` request.
pub const BRP_LIST_RESOURCES_METHOD: &str = "world.list_resources";

/// The method path for a `world.trigger_event` request.
pub const BRP_TRIGGER_EVENT_METHOD: &str = "world.trigger_event";

/// The method path for a `world.write_message` request.
pub const BRP_WRITE_MESSAGE_METHOD: &str = "world.write_message";

/// The method path for a `registry.schema` request.
pub const BRP_REGISTRY_SCHEMA_METHOD: &str = "registry.schema";

/// The method path for a `schedule.list` request.
pub const BRP_SCHEDULE_LIST: &str = "schedule.list";

/// The method path for a `world.observe+watch` request.
pub const BRP_OBSERVE_METHOD: &str = "world.observe+watch";

/// The method path for a `schedule.graph` request.
pub const BRP_SCHEDULE_GRAPH: &str = "schedule.graph";

/// The method path for an `app.info` request.
pub const BRP_APP_INFO_METHOD: &str = "app.info";

/// The method path for a `diagnostics.list` request.
pub const BRP_DIAGNOSTICS_LIST_METHOD: &str = "diagnostics.list";

/// The method path for a `diagnostics.get` request.
pub const BRP_DIAGNOSTICS_GET_METHOD: &str = "diagnostics.get";

/// The method path for a `rpc.discover` request.
pub const RPC_DISCOVER_METHOD: &str = "rpc.discover";

/// `world.get_components`: Retrieves one or more components from the entity with the given
/// ID.
///
/// The server responds with a [`BrpGetComponentsResponse`].
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpGetComponentsParams {
    /// The ID of the entity from which components are to be requested.
    pub entity: Entity,

    /// The [full paths] of the component types that are to be requested
    /// from the entity.
    ///
    /// Note that these strings must consist of the *full* type paths: e.g.
    /// `bevy_transform::components::transform::Transform`, not just
    /// `Transform`.
    ///
    /// [full paths]: bevy_reflect::TypePath::type_path
    pub components: Vec<String>,

    /// An optional flag to fail when encountering an invalid component rather
    /// than skipping it. Defaults to false.
    #[serde(default)]
    pub strict: bool,
}

/// `world.get_resources`: Retrieves the value of a given resource.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpGetResourcesParams {
    /// The [full path] of the resource type being requested.
    ///
    /// [full path]: bevy_reflect::TypePath::type_path
    pub resource: String,
}

/// `world.query`: Performs a query over components in the ECS, returning entities
/// and component values that match.
///
/// The server responds with a [`BrpQueryResponse`].
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpQueryParams {
    /// The components to select.
    pub data: BrpQuery,

    /// An optional filter that specifies which entities to include or
    /// exclude from the results.
    #[serde(default)]
    pub filter: BrpQueryFilter,

    /// An optional flag to fail when encountering an invalid component rather
    /// than skipping it. Defaults to false.
    #[serde(default)]
    pub strict: bool,
}

/// `world.spawn_entity`: Creates a new entity with the given components and responds
/// with its ID.
///
/// The server responds with a [`BrpSpawnEntityResponse`].
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpSpawnEntityParams {
    /// A map from each component's full path to its serialized value.
    ///
    /// These components will be added to the entity.
    ///
    /// Note that the keys of the map must be the [full type paths]: e.g.
    /// `bevy_transform::components::transform::Transform`, not just
    /// `Transform`.
    ///
    /// [full type paths]: bevy_reflect::TypePath::type_path
    pub components: HashMap<String, Value>,
}

/// `world.despawn_entity`: Given an ID, despawns the entity with that ID.
///
/// The server responds with an okay.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpDespawnEntityParams {
    /// The ID of the entity to despawn.
    pub entity: Entity,
}

/// `world.remove_components`: Deletes one or more components from an entity.
///
/// The server responds with a null.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpRemoveComponentsParams {
    /// The ID of the entity from which components are to be removed.
    pub entity: Entity,

    /// The full paths of the component types that are to be removed from
    /// the entity.
    ///
    /// Note that these strings must consist of the [full type paths]: e.g.
    /// `bevy_transform::components::transform::Transform`, not just
    /// `Transform`.
    ///
    /// [full type paths]: bevy_reflect::TypePath::type_path
    pub components: Vec<String>,
}

/// `world.remove_resources`: Removes the given resource from the world.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpRemoveResourcesParams {
    /// The [full path] of the resource type to remove.
    ///
    /// [full path]: bevy_reflect::TypePath::type_path
    pub resource: String,
}

/// `world.insert_components`: Adds one or more components to an entity.
///
/// The server responds with a null.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpInsertComponentsParams {
    /// The ID of the entity that components are to be added to.
    pub entity: Entity,

    /// A map from each component's full path to its serialized value.
    ///
    /// These components will be added to the entity.
    ///
    /// Note that the keys of the map must be the [full type paths]: e.g.
    /// `bevy_transform::components::transform::Transform`, not just
    /// `Transform`.
    ///
    /// [full type paths]: bevy_reflect::TypePath::type_path
    pub components: HashMap<String, Value>,
}

/// `world.insert_resources`: Inserts a resource into the world with a given
/// value.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpInsertResourcesParams {
    /// The [full path] of the resource type to insert.
    ///
    /// [full path]: bevy_reflect::TypePath::type_path
    pub resource: String,

    /// The serialized value of the resource to be inserted.
    pub value: Value,
}

/// `world.reparent_entities`: Assign a new parent to one or more entities.
///
/// The server responds with a null.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpReparentEntitiesParams {
    /// The IDs of the entities that are to become the new children of the
    /// `parent`.
    pub entities: Vec<Entity>,

    /// The IDs of the entity that will become the new parent of the
    /// `entities`.
    ///
    /// If this is `None`, then the entities are removed from all parents.
    #[serde(default)]
    pub parent: Option<Entity>,
}

/// `world.list_components`: Returns a list of all type names of registered components in the
/// system (no params provided), or those on an entity (params provided).
///
/// The server responds with a [`BrpListComponentsResponse`]
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpListComponentsParams {
    /// The entity to query.
    pub entity: Entity,
}

/// `world.mutate_components`:
///
/// The server responds with a null.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpMutateComponentsParams {
    /// The entity of the component to mutate.
    pub entity: Entity,

    /// The [full path] of the component to mutate.
    ///
    /// [full path]: bevy_reflect::TypePath::type_path
    pub component: String,

    /// The [path] of the field within the component.
    ///
    /// [path]: bevy_reflect::GetPath
    pub path: String,

    /// The value to insert at `path`.
    pub value: Value,
}

/// `world.mutate_resources`:
///
/// The server responds with a null.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpMutateResourcesParams {
    /// The [full path] of the resource to mutate.
    ///
    /// [full path]: bevy_reflect::TypePath::type_path
    pub resource: String,

    /// The [path] of the field within the resource.
    ///
    /// [path]: bevy_reflect::GetPath
    pub path: String,

    /// The value to insert at `path`.
    pub value: Value,
}

/// `world.trigger_event`:
///
/// The server responds with a null.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpTriggerEventParams {
    /// The [full path] of the event to trigger.
    ///
    /// [full path]: bevy_reflect::TypePath::type_path
    pub event: String,
    /// The serialized value of the event to be triggered, if any.
    pub value: Option<Value>,
}

/// `world.write_message`:
///
/// The server responds with a null.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpWriteMessageParams {
    /// The [full path] of the message to write.
    ///
    /// [full path]: bevy_reflect::TypePath::type_path
    pub message: String,
    /// The serialized value of the message to be written, if any.
    pub value: Option<Value>,
}

/// `world.observe+watch`: Registers an observer for the given event type and
/// streams event data back to the client each time the event is triggered.
///
/// If `entity` is provided, observes only events targeting that entity.
/// Otherwise, observes all global triggers of the event.
///
/// The server responds with serialized event data when events are observed.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpObserveParams {
    /// The [full path] of the event type to observe.
    ///
    /// [full path]: bevy_reflect::TypePath::type_path
    pub event: String,

    /// An optional entity to scope the observer to.
    /// When set, only events targeting this entity will be observed.
    #[serde(default)]
    pub entity: Option<Entity>,
}

/// `schedule.graph`:
///
/// The server responds with [`BrpScheduleGraphResponse`] if the schedule is found,
/// or a `resource_error` if not found.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
struct BrpScheduleGraphParams {
    /// The schedule to describe.
    ///
    /// A list of describable schedules can be fetched from the `schedule.list` endpoint.
    pub schedule_label: String,
}

/// Describes the data that is to be fetched in a query.
#[derive(Debug, Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct BrpQuery {
    /// The [full path] of the type name of each component that is to be
    /// fetched.
    ///
    /// [full path]: bevy_reflect::TypePath::type_path
    #[serde(default)]
    pub components: Vec<String>,

    /// The [full path] of the type name of each component that is to be
    /// optionally fetched.
    ///
    /// [full path]: bevy_reflect::TypePath::type_path
    #[serde(default)]
    pub option: ComponentSelector,

    /// The [full path] of the type name of each component that is to be checked
    /// for presence.
    ///
    /// [full path]: bevy_reflect::TypePath::type_path
    #[serde(default)]
    pub has: Vec<String>,
}

/// Additional constraints that can be placed on a query to include or exclude
/// certain entities.
#[derive(Debug, Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct BrpQueryFilter {
    /// The [full path] of the type name of each component that must not be
    /// present on the entity for it to be included in the results.
    ///
    /// [full path]: bevy_reflect::TypePath::type_path
    #[serde(default)]
    pub without: Vec<String>,

    /// The [full path] of the type name of each component that must be present
    /// on the entity for it to be included in the results.
    ///
    /// [full path]: bevy_reflect::TypePath::type_path
    #[serde(default)]
    pub with: Vec<String>,

    /// A path that each entity in the results must match, from its ancestors
    /// down to the entity itself.
    ///
    /// The last segment matches the entity. A [`NamePathSegment::Name`] matches
    /// an entity whose [`Name`] is equal to it; the segment before it may match
    /// any ancestor of that entity, at any depth, so unnamed entities in between
    /// are skipped. A [`NamePathSegment::Index`] matches the child at that
    /// position in its parent's [`Children`]; the segment before it must match
    /// that parent.
    ///
    /// For example, `["Settings", "Jump", "Rebind"]` matches an entity named
    /// `Rebind` with an ancestor `Jump`, which itself has an ancestor `Settings`.
    /// `["List", 2, "Label"]` matches an entity named `Label` inside the third
    /// child of an entity named `List`.
    ///
    /// The path may match any number of entities. An empty path matches every
    /// entity. A path may not start with an index.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub name_path: Vec<NamePathSegment>,
}

/// One segment of [`BrpQueryFilter::name_path`].
///
/// In JSON, a name is a string and an index is a number.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(untagged)]
pub enum NamePathSegment {
    /// Matches an entity whose [`Name`] is exactly this string.
    Name(String),
    /// Matches the child at this position in its parent's
    /// [`Children`], counting from zero.
    Index(usize),
}

impl From<&str> for NamePathSegment {
    fn from(name: &str) -> Self {
        Self::Name(name.into())
    }
}

impl From<usize> for NamePathSegment {
    fn from(index: usize) -> Self {
        Self::Index(index)
    }
}

/// Constraints that can be placed on a query to include or exclude
/// certain definitions.
#[derive(Debug, Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct BrpJsonSchemaQueryFilter {
    /// The crate name of the type name of each component that must not be
    /// present on the entity for it to be included in the results.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub without_crates: Vec<String>,

    /// The crate name of the type name of each component that must be present
    /// on the entity for it to be included in the results.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub with_crates: Vec<String>,

    /// Constrain resource by type
    #[serde(default)]
    pub type_limit: JsonSchemaTypeLimit,
}

/// Additional [`BrpJsonSchemaQueryFilter`] constraints that can be placed on a query to include or exclude
/// certain definitions.
#[derive(Debug, Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct JsonSchemaTypeLimit {
    /// Schema cannot have specified reflect types
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub without: Vec<String>,

    /// Schema needs to have specified reflect types
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub with: Vec<String>,
}

/// The response to `registry.schema` request.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpJsonSchemaResponse {
    /// Id that serves as anchor for json schema validators.
    #[serde(rename = "$id")]
    pub id: String,

    /// Schema itself
    #[serde(flatten)]
    pub schema: BTreeMap<String, JsonSchemaBevyType>,
}

/// A response from the world to the client that specifies a single entity.
///
/// This is sent in response to `world.spawn_entity`.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpSpawnEntityResponse {
    /// The ID of the entity in question.
    pub entity: Entity,
}

/// The response to a `world.get_components` request.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(untagged)]
pub enum BrpGetComponentsResponse {
    /// The non-strict response that reports errors separately without failing the entire request.
    Lenient {
        /// A map of successful components with their values.
        components: HashMap<String, Value>,
        /// A map of unsuccessful components with their errors.
        errors: HashMap<String, Value>,
    },
    /// The strict response that will fail if any components are not present or aren't
    /// reflect-able.
    Strict(HashMap<String, Value>),
}

/// The response to a `world.get_resources` request.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpGetResourcesResponse {
    /// The value of the requested resource.
    pub value: Value,
}

/// A single response from a `world.get_components+watch` request.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(untagged)]
pub enum BrpGetComponentsWatchingResponse {
    /// The non-strict response that reports errors separately without failing the entire request.
    Lenient {
        /// A map of successful components with their values that were added or changes in the last
        /// tick.
        components: HashMap<String, Value>,
        /// An array of components that were been removed in the last tick.
        removed: Vec<String>,
        /// A map of unsuccessful components with their errors.
        errors: HashMap<String, Value>,
    },
    /// The strict response that will fail if any components are not present or aren't
    /// reflect-able.
    Strict {
        /// A map of successful components with their values that were added or changes in the last
        /// tick.
        components: HashMap<String, Value>,
        /// An array of components that were been removed in the last tick.
        removed: Vec<String>,
    },
}

/// The response to a `world.list_components` request.
pub type BrpListComponentsResponse = Vec<String>;

/// The response to a `world.list_resources` request.
pub type BrpListResourcesResponse = Vec<String>;

/// A single response from a `world.list_components+watch` request.
#[derive(Debug, Default, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpListComponentsWatchingResponse {
    added: Vec<String>,
    removed: Vec<String>,
}

/// The response to a `world.query` request.
pub type BrpQueryResponse = Vec<BrpQueryRow>;

/// The response to a `schedule.list` request.
///
/// Returns [`ScheduleLabel`](bevy_ecs::schedule::ScheduleLabel)s as [`String`]s.
/// - `schedule_labels` are available for further inspect.
/// - `unavailable_schedule_labels` are unavailable for further inspect.
/// - `empty_schedule_labels` are labels that don't have schedules.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Default)]
pub struct BrpScheduleListResponse {
    schedule_labels: Vec<String>,
    unavailable_schedule_labels: Vec<String>,
    empty_schedule_labels: Vec<String>,
}

/// The response to a `diagnostics.list` request.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Default)]
pub struct BrpDiagnosticsListResponse {
    /// The paths of every diagnostic registered in the world, sorted.
    pub diagnostics: Vec<String>,
}

/// `diagnostics.get`: Retrieves the current values of diagnostics.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Default)]
pub struct BrpDiagnosticsGetParams {
    /// The diagnostic paths to retrieve, or all diagnostics when omitted.
    pub paths: Option<Vec<String>>,
}

/// A single diagnostic in a `diagnostics.get` response.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpDiagnostic {
    /// The path identifying this diagnostic.
    pub path: String,
    /// The latest measured value, if any.
    pub value: Option<f64>,
    /// The simple moving average of the recorded history, if any.
    pub average: Option<f64>,
    /// The exponential moving average of the recorded history, if any.
    pub smoothed: Option<f64>,
    /// The suffix used when logging this diagnostic, typically a unit.
    pub suffix: String,
    /// The number of measurements currently kept in history.
    pub history_len: usize,
}

/// The response to a `diagnostics.get` request.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Default)]
pub struct BrpDiagnosticsGetResponse {
    /// The requested diagnostics, skipping any path that is not registered.
    pub diagnostics: Vec<BrpDiagnostic>,
}

/// The response to a `schedule.graph` request.
///
/// In Bevy, systems are ordered in a graph structure, [`ScheduleGraph`](`bevy_ecs::schedule::ScheduleGraph`).
/// A system can be placed inside a systemset in order to organize them.
/// Relative ordering can be defined between systems and/or systemsets.
/// The graph can be thought of as two Directed Acylic Graph's (DAG's) overlaid.
///
/// Each system (f1) creates a corresponding system set (F1).
/// Both these "system derived" system sets and developer-created systemsets are in `systemsets`.
/// There is a hierarchy edge between the system set and the system (F1 -> f1).
/// If a system (f2) is placed in a developer-created set (S1), then there is a hierarchy edge (S1 -> f2).
///
/// If a schedule adds a condition f1.after(S1) , then a dependency edge is added (S1 -> f1)
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct BrpScheduleGraphResponse {
    /// The extracted data for the requested schedule.
    pub schedule_data: ScheduleData,
}

/// Overrides the human-readable application name reported by an `app.info` request.
#[derive(Resource, Debug, Clone)]
pub struct RemoteAppName(pub String);

/// The response to an `app.info` request.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpAppInfoResponse {
    /// The human-readable name of the running application, not a unique identifier.
    pub app_name: String,
    /// The version of the Bevy engine the application was built against.
    pub bevy_version: String,
    /// Which `SubApp` handled the request: `"main"` or `"render"`.
    pub sub_app: String,
}

/// One query match result: a single entity paired with the requested components.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct BrpQueryRow {
    /// The ID of the entity that matched.
    pub entity: Entity,

    /// The serialized values of the requested components.
    pub components: HashMap<String, Value>,

    /// The boolean-only containment query results.
    #[serde(skip_serializing_if = "HashMap::is_empty", default)]
    pub has: HashMap<String, Value>,
}

/// A helper function used to parse a `serde_json::Value`.
pub fn parse<T: for<'de> Deserialize<'de>>(value: Value) -> Result<T, BrpError> {
    serde_json::from_value(value).map_err(|err| BrpError {
        code: error_codes::INVALID_PARAMS,
        message: err.to_string(),
        data: None,
    })
}

/// A helper function used to parse a `serde_json::Value` wrapped in an `Option`.
pub fn parse_some<T: for<'de> Deserialize<'de>>(value: Option<Value>) -> Result<T, BrpError> {
    match value {
        Some(value) => parse(value),
        None => Err(BrpError {
            code: error_codes::INVALID_PARAMS,
            message: String::from("Params not provided"),
            data: None,
        }),
    }
}

/// Handles a `world.get_components` request coming from a client.
pub fn process_remote_get_components_request(
    In(params): In<Option<Value>>,
    world: &World,
) -> BrpResult {
    let BrpGetComponentsParams {
        entity,
        components,
        strict,
    } = parse_some(params)?;

    let app_type_registry = world.resource::<AppTypeRegistry>();
    let type_registry = app_type_registry.read();
    let entity_ref = get_entity(world, entity)?;

    let response =
        reflect_components_to_response(components, strict, entity, entity_ref, &type_registry)?;
    serde_json::to_value(response).map_err(BrpError::internal)
}

/// Handles a `world.get_resources` request coming from a client.
pub fn process_remote_get_resources_request(
    In(params): In<Option<Value>>,
    world: &World,
) -> BrpResult {
    let BrpGetResourcesParams {
        resource: resource_path,
    } = parse_some(params)?;

    let app_type_registry = world.resource::<AppTypeRegistry>();
    let type_registry = app_type_registry.read();
    get_reflect_resource(&type_registry, &resource_path).map_err(BrpError::resource_error)?;
    let reflect_component =
        get_reflect_component(&type_registry, &resource_path).map_err(BrpError::component_error)?;
    let entity = get_resource_entity_pair(&type_registry, &resource_path, world)
        .map_err(BrpError::resource_error)?
        .0;
    let entity_ref = world.get_entity(entity).map_err(BrpError::resource_error)?;

    let Some(reflected) = reflect_component.reflect(entity_ref) else {
        return Err(BrpError::resource_not_present(&resource_path));
    };

    // Use the `ReflectSerializer` to serialize the value of the resource;
    // this produces a map with a single item.
    let reflect_serializer = ReflectSerializer::new(reflected.as_partial_reflect(), &type_registry);
    let Value::Object(serialized_object) =
        serde_json::to_value(&reflect_serializer).map_err(BrpError::resource_error)?
    else {
        return Err(BrpError {
            code: error_codes::RESOURCE_ERROR,
            message: format!("Resource `{resource_path}` could not be serialized"),
            data: None,
        });
    };

    // Get the single value out of the map.
    let value = serialized_object.into_values().next().ok_or_else(|| {
        BrpError::internal(anyhow!("Unexpected format of serialized resource value"))
    })?;
    let response = BrpGetResourcesResponse { value };
    serde_json::to_value(response).map_err(BrpError::internal)
}

/// Handles a `world.get_components+watch` request coming from a client.
pub fn process_remote_get_components_watching_request(
    In(params): In<Option<Value>>,
    world: &World,
    mut removal_cursors: Local<HashMap<ComponentId, MessageCursor<RemovedComponentEntity>>>,
) -> BrpResult<Option<Value>> {
    let BrpGetComponentsParams {
        entity,
        components,
        strict,
    } = parse_some(params)?;

    let app_type_registry = world.resource::<AppTypeRegistry>();
    let type_registry = app_type_registry.read();
    let entity_ref = get_entity(world, entity)?;

    let mut changed = Vec::new();
    let mut removed = Vec::new();
    let mut errors = <HashMap<_, _>>::default();

    'component_loop: for component_path in components {
        let Ok(type_registration) =
            get_component_type_registration(&type_registry, &component_path)
        else {
            let err =
                BrpError::component_error(format!("Unknown component type: `{component_path}`"));
            if strict {
                return Err(err);
            }
            errors.insert(
                component_path,
                serde_json::to_value(err).map_err(BrpError::internal)?,
            );
            continue;
        };
        let Some(component_id) = world.components().get_valid_id(type_registration.type_id())
        else {
            let err = BrpError::component_error(format!("Unknown component: `{component_path}`"));
            if strict {
                return Err(err);
            }
            errors.insert(
                component_path,
                serde_json::to_value(err).map_err(BrpError::internal)?,
            );
            continue;
        };

        if let Some(ticks) = entity_ref.get_change_ticks_by_id(component_id)
            && ticks.is_changed(world.last_change_tick(), world.read_change_tick())
        {
            changed.push(component_path);
            continue;
        };

        let Some(events) = world.removed_components().get(component_id) else {
            continue;
        };
        let cursor = removal_cursors
            .entry(component_id)
            .or_insert_with(|| events.get_cursor());
        for event in cursor.read(events) {
            if Entity::from(event.clone()) == entity {
                removed.push(component_path);
                continue 'component_loop;
            }
        }
    }

    if changed.is_empty() && removed.is_empty() {
        return Ok(None);
    }

    let response =
        reflect_components_to_response(changed, strict, entity, entity_ref, &type_registry)?;

    let response = match response {
        BrpGetComponentsResponse::Lenient {
            components,
            errors: mut errs,
        } => BrpGetComponentsWatchingResponse::Lenient {
            components,
            removed,
            errors: {
                errs.extend(errors);
                errs
            },
        },
        BrpGetComponentsResponse::Strict(components) => BrpGetComponentsWatchingResponse::Strict {
            components,
            removed,
        },
    };

    Ok(Some(
        serde_json::to_value(response).map_err(BrpError::internal)?,
    ))
}

/// Reflect a list of components on an entity into a [`BrpGetComponentsResponse`].
fn reflect_components_to_response(
    components: Vec<String>,
    strict: bool,
    entity: Entity,
    entity_ref: EntityRef,
    type_registry: &TypeRegistry,
) -> BrpResult<BrpGetComponentsResponse> {
    let mut response = if strict {
        BrpGetComponentsResponse::Strict(Default::default())
    } else {
        BrpGetComponentsResponse::Lenient {
            components: Default::default(),
            errors: Default::default(),
        }
    };

    for component_path in components {
        match reflect_component(&component_path, entity, entity_ref, type_registry) {
            Ok(serialized_object) => match response {
                BrpGetComponentsResponse::Strict(ref mut components)
                | BrpGetComponentsResponse::Lenient {
                    ref mut components, ..
                } => {
                    components.extend(serialized_object);
                }
            },
            Err(err) => match response {
                BrpGetComponentsResponse::Strict(_) => return Err(err),
                BrpGetComponentsResponse::Lenient { ref mut errors, .. } => {
                    let err_value = serde_json::to_value(err).map_err(BrpError::internal)?;
                    errors.insert(component_path, err_value);
                }
            },
        }
    }

    Ok(response)
}

/// Reflect a single component on an entity with the given component path.
fn reflect_component(
    component_path: &str,
    entity: Entity,
    entity_ref: EntityRef,
    type_registry: &TypeRegistry,
) -> BrpResult<Map<String, Value>> {
    let reflect_component =
        get_reflect_component(type_registry, component_path).map_err(BrpError::component_error)?;

    // Retrieve the reflected value for the given specified component on the given entity.
    let Some(reflected) = reflect_component.reflect(entity_ref) else {
        return Err(BrpError::component_not_present(component_path, entity));
    };

    // Each component value serializes to a map with a single entry.
    let reflect_serializer = ReflectSerializer::new(reflected.as_partial_reflect(), type_registry);
    let Value::Object(serialized_object) =
        serde_json::to_value(&reflect_serializer).map_err(BrpError::component_error)?
    else {
        return Err(BrpError {
            code: error_codes::COMPONENT_ERROR,
            message: format!("Component `{component_path}` could not be serialized"),
            data: None,
        });
    };

    Ok(serialized_object)
}

/// A selector for components in a query.
///
/// This can either be a list of component paths or an "all" selector that
/// indicates that all components should be selected.
/// The "all" selector is useful when you want to retrieve all components
/// present on an entity without specifying each one individually.
/// The paths in the `Paths` variant must be the [full type paths]: e.g.
/// `bevy_transform::components::transform::Transform`, not just
/// `Transform`.
///
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentSelector {
    /// An "all" selector that indicates all components should be selected.
    All,
    /// A list of component paths to select as optional components.
    #[serde(untagged)]
    Paths(Vec<String>),
}

impl Default for ComponentSelector {
    fn default() -> Self {
        Self::Paths(Vec::default())
    }
}

/// Handles a `world.query` request coming from a client.
pub fn process_remote_query_request(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let BrpQueryParams {
        data: BrpQuery {
            components,
            option,
            has,
        },
        filter,
        strict,
    } = match params {
        Some(params) => parse_some(Some(params))?,
        None => BrpQueryParams {
            data: BrpQuery {
                components: Vec::new(),
                option: ComponentSelector::default(),
                has: Vec::new(),
            },
            filter: BrpQueryFilter::default(),
            strict: false,
        },
    };

    let app_type_registry = world.resource::<AppTypeRegistry>().clone();
    let type_registry = app_type_registry.read();

    // Required components: must be present
    let (required, unregistered_in_required) =
        get_component_ids(&type_registry, world, components.clone(), strict)
            .map_err(BrpError::component_error)?;

    // Optional components: Option<&T> or all reflectable if "all"
    let (optional, _) = match &option {
        ComponentSelector::Paths(paths) => {
            get_component_ids(&type_registry, world, paths.clone(), strict)
                .map_err(BrpError::component_error)?
        }
        ComponentSelector::All => (Vec::new(), Vec::new()),
    };

    // Has components: presence check
    let (has_ids, unregistered_in_has) =
        get_component_ids(&type_registry, world, has, strict).map_err(BrpError::component_error)?;

    // Filters
    let (without, _) = get_component_ids(&type_registry, world, filter.without.clone(), strict)
        .map_err(BrpError::component_error)?;
    let (with, unregistered_in_with) =
        get_component_ids(&type_registry, world, filter.with.clone(), strict)
            .map_err(BrpError::component_error)?;

    // When "strict" is false:
    // - Unregistered components in "option" and "without" are ignored.
    // - Unregistered components in "has" are considered absent from the entity.
    // - Unregistered components in "components" and "with" result in an empty
    // response since they specify hard requirements.
    // If strict, fail if any required or with components are unregistered
    if !unregistered_in_required.is_empty() || !unregistered_in_with.is_empty() {
        return serde_json::to_value(BrpQueryResponse::default()).map_err(BrpError::internal);
    }

    if let Some(NamePathSegment::Index(_)) = filter.name_path.first() {
        return Err(BrpError {
            code: error_codes::INVALID_PARAMS,
            message: "`name_path` may not start with an index".into(),
            data: None,
        });
    }

    let mut query = QueryBuilder::<FilteredEntityRef>::new(world);
    for (_, component) in &required {
        query.ref_id(*component);
    }
    for (_, option) in &optional {
        query.optional(|query| {
            query.ref_id(*option);
        });
    }
    for (_, has) in &has_ids {
        query.optional(|query| {
            query.ref_id(*has);
        });
    }
    for (_, without) in without {
        query.without_id(without);
    }
    for (_, with) in with {
        query.with_id(with);
    }
    if let Some(NamePathSegment::Name(_)) = filter.name_path.last() {
        query.with::<Name>();
    }

    // Prepare has reflect info
    let has_paths_and_reflect_components: Vec<(&str, &ReflectComponent)> = has_ids
        .iter()
        .map(|(type_id, _)| reflect_component_from_id(*type_id, &type_registry))
        .collect::<AnyhowResult<Vec<(&str, &ReflectComponent)>>>()
        .map_err(BrpError::component_error)?;

    let mut response = BrpQueryResponse::default();
    let mut query = query.build();

    for row in query.iter(world) {
        let entity_id = row.id();
        if !matches_name_path(world, entity_id, &filter.name_path) {
            continue;
        }
        let entity_ref = world.get_entity(entity_id).expect("Entity should exist");

        // Required components
        let mut components_map = serialize_components(
            entity_ref,
            &type_registry,
            required
                .iter()
                .map(|(type_id, component_id)| (*type_id, Some(*component_id))),
        );

        // Optional components
        match &option {
            ComponentSelector::All => {
                // Add all reflectable components present on the entity (as Option<&T>)
                let all_optionals =
                    entity_ref
                        .archetype()
                        .components()
                        .iter()
                        .filter_map(|&component_id| {
                            let info = world.components().get_info(component_id)?;
                            let type_id = info.type_id()?;
                            // Skip required components (already included)
                            if required.iter().any(|(_, cid)| cid == &component_id) {
                                return None;
                            }
                            Some((type_id, Some(component_id)))
                        });
                components_map.extend(serialize_components(
                    entity_ref,
                    &type_registry,
                    all_optionals,
                ));
            }
            ComponentSelector::Paths(_) => {
                // Add only the requested optional components (as Option<&T>)
                let optionals = optional.iter().filter(|(_, component_id)| {
                    // Skip required components (already included)
                    !required.iter().any(|(_, cid)| cid == component_id)
                });
                components_map.extend(serialize_components(
                    entity_ref,
                    &type_registry,
                    optionals
                        .clone()
                        .map(|(type_id, component_id)| (*type_id, Some(*component_id))),
                ));
            }
        }

        // The map of boolean-valued component presences:
        let has_map = build_has_map(
            row,
            has_paths_and_reflect_components.iter().copied(),
            &unregistered_in_has,
        );

        let query_row = BrpQueryRow {
            entity: row.id(),
            components: components_map,
            has: has_map,
        };

        response.push(query_row);
    }

    serde_json::to_value(response).map_err(BrpError::internal)
}

/// Whether `entity` and its ancestors match `path`, as described on
/// [`BrpQueryFilter::name_path`].
///
/// `path` runs down from the root and `chain` runs up from the entity, so
/// `path[0]` is the highest segment and `chain[0]` is the entity itself.
///
/// Each segment is checked against every entity in the chain, highest segment
/// first. For each segment, `matched` records every entity it can fit with all
/// the higher segments fitting above it. Recording all of them, not just the
/// lowest, matters for indices: the lowest ancestor at the right index may have
/// the wrong parent while a higher one does not.
fn matches_name_path(world: &World, entity: Entity, path: &[NamePathSegment]) -> bool {
    if path.is_empty() {
        return true;
    }
    // The entity, then its parent, and so on up to the root.
    let chain: Vec<Entity> = core::iter::successors(Some(entity), |&e| {
        world.get::<ChildOf>(e).map(ChildOf::parent)
    })
    .collect();
    // Whether `segment` fits `chain[i]` on its own, ignoring the higher segments.
    let segment_matches = |segment: &NamePathSegment, i: usize| match segment {
        NamePathSegment::Name(name) => world
            .get::<Name>(chain[i])
            .is_some_and(|n| n.as_str() == name),
        NamePathSegment::Index(index) => chain.get(i + 1).is_some_and(|&parent| {
            world
                .get::<Children>(parent)
                .and_then(|children| children.get(*index))
                == Some(&chain[i])
        }),
    };
    // `matched[i]`: the current segment fits `chain[i]`, and every higher segment fits
    // above it.
    let mut matched: Vec<bool> = (0..chain.len())
        .map(|i| segment_matches(&path[0], i))
        .collect();
    for segment in &path[1..] {
        // `matched` for the segment just above this one.
        let higher = matched;
        // `above[i]`: `higher` holds at some ancestor of `chain[i]`.
        let mut above = vec![false; chain.len()];
        for i in (0..chain.len() - 1).rev() {
            above[i] = above[i + 1] || higher[i + 1];
        }
        // An index needs the higher segments to fit its parent; a name, any ancestor.
        matched = (0..chain.len())
            .map(|i| {
                let higher_fits = match segment {
                    NamePathSegment::Index(_) => higher.get(i + 1).copied().unwrap_or(false),
                    NamePathSegment::Name(_) => above[i],
                };
                higher_fits && segment_matches(segment, i)
            })
            .collect();
    }
    // The lowest segment must fit the entity itself.
    matched[0]
}

/// Serializes the specified components for an entity.
/// The iterator yields ([`TypeId`], Option<[`ComponentId`]>).
fn serialize_components(
    entity_ref: EntityRef,
    type_registry: &TypeRegistry,
    components: impl Iterator<Item = (TypeId, Option<ComponentId>)>,
) -> HashMap<String, Value> {
    let mut components_map = HashMap::new();
    for (type_id, component_id_opt) in components {
        let Some(type_registration) = type_registry.get(type_id) else {
            continue;
        };
        if let Some(reflect_component) = type_registration.data::<ReflectComponent>() {
            // If a component_id is provided, check if the entity has it
            if let Some(component_id) = component_id_opt
                && !entity_ref.contains_id(component_id)
            {
                continue;
            }
            if let Some(reflected) = reflect_component.reflect(entity_ref) {
                let reflect_serializer =
                    ReflectSerializer::new(reflected.as_partial_reflect(), type_registry);
                if let Ok(Value::Object(obj)) = serde_json::to_value(&reflect_serializer) {
                    components_map.extend(obj);
                } else {
                    warn_once!(
                        "Failed to serialize component `{}` for entity {:?}",
                        type_registration.type_info().type_path(),
                        entity_ref.id()
                    );
                }
            }
        }
    }
    components_map
}

/// Handles a `world.spawn_entity` request coming from a client.
pub fn process_remote_spawn_entity_request(
    In(params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult {
    let BrpSpawnEntityParams { components } = parse_some(params)?;

    let app_type_registry = world.resource::<AppTypeRegistry>().clone();
    let type_registry = app_type_registry.read();

    let reflect_components =
        deserialize_components(&type_registry, components).map_err(BrpError::component_error)?;

    let entity = world.spawn_empty();
    let entity_id = entity.id();
    insert_reflected_components(entity, reflect_components).map_err(BrpError::component_error)?;

    let response = BrpSpawnEntityResponse { entity: entity_id };
    serde_json::to_value(response).map_err(BrpError::internal)
}

/// Handles a `rpc.discover` request coming from a client.
pub fn process_remote_list_methods_request(
    In(_params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult {
    let remote_methods = world.resource::<crate::RemoteMethods>();

    #[cfg(all(feature = "http", not(target_family = "wasm")))]
    let servers = match (
        world.get_resource::<crate::http::HostAddress>(),
        world.get_resource::<crate::http::HostPort>(),
    ) {
        (Some(url), Some(port)) => Some(vec![ServerObject {
            name: "Server".to_owned(),
            url: format!("{}:{}", url.0, port.0),
            ..default()
        }]),
        (Some(url), None) => Some(vec![ServerObject {
            name: "Server".to_owned(),
            url: url.0.to_string(),
            ..default()
        }]),
        _ => None,
    };

    #[cfg(any(not(feature = "http"), target_family = "wasm"))]
    let servers = None;

    let doc = OpenRpcDocument {
        info: Default::default(),
        methods: remote_methods.into(),
        openrpc: "1.3.2".to_owned(),
        servers,
    };

    serde_json::to_value(doc).map_err(BrpError::internal)
}

/// Handles a `world.insert_components` request (insert components) coming from a client.
pub fn process_remote_insert_components_request(
    In(params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult {
    let BrpInsertComponentsParams { entity, components } = parse_some(params)?;

    let app_type_registry = world.resource::<AppTypeRegistry>().clone();
    let type_registry = app_type_registry.read();

    let reflect_components =
        deserialize_components(&type_registry, components).map_err(BrpError::component_error)?;

    insert_reflected_components(get_entity_mut(world, entity)?, reflect_components)
        .map_err(BrpError::component_error)?;

    Ok(Value::Null)
}

/// Handles a `world.insert_resources` request coming from a client.
pub fn process_remote_insert_resources_request(
    In(params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult {
    let BrpInsertResourcesParams {
        resource: resource_path,
        value,
    } = parse_some(params)?;

    let app_type_registry = world.resource::<AppTypeRegistry>().clone();
    let type_registry = app_type_registry.read();

    let reflected_resource = deserialize_resource(&type_registry, &resource_path, value)
        .map_err(BrpError::resource_error)?;

    let resource_registration = get_resource_type_registration(&type_registry, &resource_path)
        .map_err(BrpError::resource_error)?;
    let type_id = resource_registration.type_id();
    let resource_id = world
        .components()
        .get_id(type_id)
        .ok_or(anyhow!("Resource is not registered: `{}`", resource_path))
        .map_err(BrpError::resource_error)?;
    world.insert_reflect_resource(resource_id, reflected_resource);

    Ok(Value::Null)
}

/// Handles a `world.mutate_components` request coming from a client.
///
/// This method allows you to mutate a single field inside an Entity's
/// component.
pub fn process_remote_mutate_components_request(
    In(params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult {
    let BrpMutateComponentsParams {
        entity,
        component,
        path,
        value,
    } = parse_some(params)?;
    let app_type_registry = world.resource::<AppTypeRegistry>().clone();
    let type_registry = app_type_registry.read();

    // Get the fully-qualified type names of the component to be mutated.
    let component_type: &TypeRegistration = type_registry
        .get_with_type_path(&component)
        .ok_or_else(|| {
            BrpError::component_error(anyhow!("Unknown component type: `{}`", component))
        })?;

    let reflect_component = component_type.data::<ReflectComponent>().ok_or_else(|| {
        BrpError::component_error(anyhow!("Component `{}` isn't registered", component))
    })?;

    // Deserializes `value` as the type of the field at `path` in `reflected`.
    let deserialize_field = |reflected: &dyn Reflect| {
        let value_type: &TypeRegistration = type_registry
            .get_with_type_path(
                reflected
                    .reflect_path(path.as_str())
                    .map_err(BrpError::component_error)?
                    .reflect_type_path(),
            )
            .ok_or_else(|| {
                BrpError::component_error(anyhow!("Unknown component field type: `{}`", component))
            })?;
        TypedReflectDeserializer::new(value_type, &type_registry)
            .deserialize(&value)
            .map_err(BrpError::component_error)
    };

    // Immutable components, as all derived relationships are, cannot be mutated in place, so they are replaced
    // with an edited copy: their hooks and observers run, and relationship targets stay in sync.
    let replace = world
        .components()
        .get_id(component_type.type_id())
        .and_then(|id| world.components().get_info(id))
        .is_some_and(|info| !info.mutable());
    if replace {
        // `insert` builds the value with `FromReflect`, falling back to `Default` or `FromWorld`.
        if component_type.data::<ReflectFromReflect>().is_none()
            && component_type.data::<ReflectDefault>().is_none()
            && component_type.data::<ReflectFromWorld>().is_none()
        {
            return Err(BrpError::component_error(anyhow!(
                "Component `{}` is immutable, so it is mutated by replacing it, which needs `FromReflect`, `Default` or `FromWorld` to be reflected",
                component
            )));
        }
        let entity_ref = world
            .get_entity(entity)
            .map_err(|_| BrpError::entity_not_found(entity))?;
        let mut copy = reflect_component
            .reflect(entity_ref)
            .ok_or_else(|| {
                BrpError::component_error(anyhow!("Component `{}` is not on the entity", component))
            })?
            .reflect_clone()
            .map_err(|error| {
                BrpError::component_error(anyhow!(
                    "Component `{}` is immutable, so it is mutated by replacing it with an edited copy, but it cannot be copied through reflection: {}",
                    component,
                    error
                ))
            })?;
        let field = deserialize_field(&*copy)?;
        copy.reflect_path_mut(path.as_str())
            .map_err(BrpError::component_error)?
            .try_apply(field.as_ref())
            .map_err(BrpError::component_error)?;
        reflect_component.insert(
            &mut get_entity_mut(world, entity)?,
            copy.as_partial_reflect(),
            &type_registry,
        );
        return Ok(Value::Null);
    }

    let mut reflected = reflect_component
        .reflect_mut(get_entity_mut(world, entity)?)
        .map_err(BrpError::component_error)?;
    let field = deserialize_field(&*reflected)?;
    reflected
        .reflect_path_mut(path.as_str())
        .map_err(BrpError::component_error)?
        .try_apply(field.as_ref())
        .map_err(BrpError::component_error)?;

    Ok(Value::Null)
}

/// Handles a `world.mutate_resources` request coming from a client.
pub fn process_remote_mutate_resources_request(
    In(params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult {
    let BrpMutateResourcesParams {
        resource: resource_path,
        path: field_path,
        value,
    } = parse_some(params)?;

    let app_type_registry = world.resource::<AppTypeRegistry>().clone();
    let type_registry = app_type_registry.read();

    // Get the `ReflectResource` for the given resource path.
    get_reflect_resource(&type_registry, &resource_path).map_err(BrpError::resource_error)?;
    let reflect_component =
        get_reflect_component(&type_registry, &resource_path).map_err(BrpError::component_error)?;
    let entity = get_resource_entity_pair(&type_registry, &resource_path, world)
        .map_err(BrpError::resource_error)?
        .0;

    // Get the actual resource value from the world as a `dyn Reflect`.
    let mut reflected_component = reflect_component
        .reflect_mut(world.entity_mut(entity))
        .map_err(|error| match error {
            ReflectComponentError::MissingComponent(_) => {
                BrpError::resource_not_present(&resource_path)
            }
            error => BrpError::resource_error(error),
        })?;

    // Get the type registration for the field with the given path.
    let value_registration = type_registry
        .get_with_type_path(
            reflected_component
                .reflect_path(field_path.as_str())
                .map_err(BrpError::resource_error)?
                .reflect_type_path(),
        )
        .ok_or_else(|| {
            BrpError::resource_error(anyhow!("Unknown resource field type: `{}`", resource_path))
        })?;

    // Use the field's type registration to deserialize the given value.
    let deserialized_value: Box<dyn PartialReflect> =
        TypedReflectDeserializer::new(value_registration, &type_registry)
            .deserialize(&value)
            .map_err(BrpError::resource_error)?;

    // Apply the value to the resource.
    reflected_component
        .reflect_path_mut(field_path.as_str())
        .map_err(BrpError::resource_error)?
        .try_apply(&*deserialized_value)
        .map_err(BrpError::resource_error)?;

    Ok(Value::Null)
}

/// Handles a `world.remove_components` request (remove components) coming from a client.
pub fn process_remote_remove_components_request(
    In(params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult {
    let BrpRemoveComponentsParams { entity, components } = parse_some(params)?;

    let app_type_registry = world.resource::<AppTypeRegistry>().clone();
    let type_registry = app_type_registry.read();

    let component_ids = get_component_ids(&type_registry, world, components, true)
        .and_then(|(registered, unregistered)| {
            if unregistered.is_empty() {
                Ok(registered)
            } else {
                Err(anyhow!("Unregistered component types: {:?}", unregistered))
            }
        })
        .map_err(BrpError::component_error)?;

    // Remove the components.
    let mut entity_world_mut = get_entity_mut(world, entity)?;
    for (_, component_id) in component_ids.iter() {
        entity_world_mut.remove_by_id(*component_id);
    }

    Ok(Value::Null)
}

/// Handles a `world.remove_resources` request coming from a client.
pub fn process_remote_remove_resources_request(
    In(params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult {
    let BrpRemoveResourcesParams {
        resource: resource_path,
    } = parse_some(params)?;

    let app_type_registry = world.resource::<AppTypeRegistry>().clone();
    let type_registry = app_type_registry.read();

    let (entity, component_id) = get_resource_entity_pair(&type_registry, &resource_path, world)
        .map_err(BrpError::resource_error)?;
    world
        .get_entity_mut(entity)
        .expect("Resource exists in the world")
        .remove_by_id(component_id);

    Ok(Value::Null)
}

/// Handles a `world.despawn_entity` (despawn entity) request coming from a client.
pub fn process_remote_despawn_entity_request(
    In(params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult {
    let BrpDespawnEntityParams { entity } = parse_some(params)?;

    get_entity_mut(world, entity)?.despawn();

    Ok(Value::Null)
}

/// Handles a `world.reparent_entities` request coming from a client.
pub fn process_remote_reparent_entities_request(
    In(params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult {
    let BrpReparentEntitiesParams {
        entities,
        parent: maybe_parent,
    } = parse_some(params)?;

    // If `Some`, reparent the entities.
    if let Some(parent) = maybe_parent {
        let mut parent_commands =
            get_entity_mut(world, parent).map_err(|_| BrpError::entity_not_found(parent))?;
        for entity in entities {
            if entity == parent {
                return Err(BrpError::self_reparent(entity));
            }
            parent_commands.add_child(entity);
        }
    }
    // If `None`, remove the entities' parents.
    else {
        for entity in entities {
            get_entity_mut(world, entity)?.remove::<ChildOf>();
        }
    }

    Ok(Value::Null)
}

/// Handles a `world.list_components` request (list all components) coming from a client.
pub fn process_remote_list_components_request(
    In(params): In<Option<Value>>,
    world: &World,
) -> BrpResult {
    let app_type_registry = world.resource::<AppTypeRegistry>();
    let type_registry = app_type_registry.read();

    let mut response = BrpListComponentsResponse::default();

    // If `Some`, return all components of the provided entity.
    if let Some(BrpListComponentsParams { entity }) = params.map(parse).transpose()? {
        let entity = get_entity(world, entity)?;
        for &component_id in entity.archetype().components().iter() {
            let Some(component_info) = world.components().get_info(component_id) else {
                continue;
            };
            response.push(component_info.name().to_string());
        }
    }
    // If `None`, list all registered components.
    else {
        for registered_type in type_registry.iter() {
            if registered_type.data::<ReflectComponent>().is_some() {
                response.push(registered_type.type_info().type_path().to_owned());
            }
        }
    }

    // Sort both for cleanliness and to reduce the risk that clients start
    // accidentally depending on the order.
    response.sort();

    serde_json::to_value(response).map_err(BrpError::internal)
}

/// Handles a `world.list_resources` request coming from a client.
pub fn process_remote_list_resources_request(
    In(_params): In<Option<Value>>,
    world: &World,
) -> BrpResult {
    let mut response = BrpListResourcesResponse::default();

    let app_type_registry = world.resource::<AppTypeRegistry>();
    let type_registry = app_type_registry.read();

    for registered_type in type_registry.iter() {
        if registered_type.data::<ReflectResource>().is_some() {
            response.push(registered_type.type_info().type_path().to_owned());
        }
    }

    response.sort();

    serde_json::to_value(response).map_err(BrpError::internal)
}

/// Handles a `world.list_components+watch` request coming from a client.
pub fn process_remote_list_components_watching_request(
    In(params): In<Option<Value>>,
    world: &World,
    mut removal_cursors: Local<HashMap<ComponentId, MessageCursor<RemovedComponentEntity>>>,
) -> BrpResult<Option<Value>> {
    let BrpListComponentsParams { entity } = parse_some(params)?;
    let entity_ref = get_entity(world, entity)?;
    let mut response = BrpListComponentsWatchingResponse::default();

    for &component_id in entity_ref.archetype().components().iter() {
        let ticks = entity_ref
            .get_change_ticks_by_id(component_id)
            .ok_or(BrpError::internal("Failed to get ticks"))?;

        if ticks.is_added(world.last_change_tick(), world.read_change_tick()) {
            let Some(component_info) = world.components().get_info(component_id) else {
                continue;
            };
            response.added.push(component_info.name().to_string());
        }
    }

    for (component_id, events) in world.removed_components().iter() {
        let cursor = removal_cursors
            .entry(*component_id)
            .or_insert_with(|| events.get_cursor());
        for event in cursor.read(events) {
            if Entity::from(event.clone()) == entity {
                let Some(component_info) = world.components().get_info(*component_id) else {
                    continue;
                };
                response.removed.push(component_info.name().to_string());
            }
        }
    }

    if response.added.is_empty() && response.removed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(
            serde_json::to_value(response).map_err(BrpError::internal)?,
        ))
    }
}

/// Handles a `world.trigger_event` request coming from a client.
pub fn process_remote_trigger_event_request(
    In(params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult {
    let BrpTriggerEventParams { event, value } = parse_some(params)?;

    world.resource_scope(|world, registry: Mut<AppTypeRegistry>| {
        let registry = registry.read();

        let Some(registration) = registry.get_with_type_path(&event) else {
            return Err(BrpError::resource_error(format!(
                "Unknown event type: `{event}`"
            )));
        };
        let Some(reflect_event) = registration.data::<ReflectEvent>() else {
            return Err(BrpError::resource_error(format!(
                "Event `{event}` is not reflectable"
            )));
        };

        if let Some(payload) = value {
            let payload: Box<dyn PartialReflect> =
                TypedReflectDeserializer::new(registration, &registry)
                    .deserialize(payload.into_deserializer())
                    .map_err(|err| {
                        BrpError::resource_error(format!("{event} is invalid: {err}"))
                    })?;
            reflect_event.trigger(world, &*payload, &registry);
        } else {
            let payload = DynamicStruct::default();
            reflect_event.trigger(world, &payload, &registry);
        }

        Ok(Value::Null)
    })
}

/// Handles a `world.write_message` request coming from a client.
pub fn process_remote_write_message_request(
    In(params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult {
    let BrpWriteMessageParams { message, value } = parse_some(params)?;

    world.resource_scope(|world, registry: Mut<AppTypeRegistry>| {
        let registry = registry.read();

        let Some(registration) = registry.get_with_type_path(&message) else {
            return Err(BrpError::resource_error(format!(
                "Unknown message type: `{message}`"
            )));
        };
        let Some(reflect_message) = registration.data::<ReflectMessage>() else {
            return Err(BrpError::resource_error(format!(
                "Message `{message}` is not reflectable"
            )));
        };

        if let Some(payload) = value {
            let payload: Box<dyn PartialReflect> =
                TypedReflectDeserializer::new(registration, &registry)
                    .deserialize(payload.into_deserializer())
                    .map_err(|err| {
                        BrpError::resource_error(format!("{message} is invalid: {err}"))
                    })?;
            reflect_message.write_message(world, &*payload, &registry);
        } else {
            let payload = DynamicStruct::default();
            reflect_message.write_message(world, &payload, &registry);
        }

        Ok(Value::Null)
    })
}

/// Stores observer state for `world.observe+watch` requests.
#[derive(Resource, Default)]
pub struct BrpEventObservers {
    /// Map from observer key to buffered serialized events.
    /// The key encodes both event type and optional entity scope.
    observers: HashMap<String, Arc<Mutex<Vec<Value>>>>,
}

/// Handles a `world.observe+watch` request coming from a client.
///
/// On the first call for a given event/entity combination, this registers an observer that captures triggered
/// events. On each subsequent poll, it returns any events that have been captured since the last poll.
///
/// When `entity` is provided, the observer is scoped to that entity. Otherwise a global observer is registered.
pub fn process_remote_observe_watching_request(
    In(params): In<Option<Value>>,
    world: &mut World,
) -> BrpResult<Option<Value>> {
    let BrpObserveParams { event, entity } = parse_some(params)?;

    let key = match entity {
        Some(e) => format!("{event}@{e}"),
        None => event.clone(),
    };

    if !world.contains_resource::<BrpEventObservers>() {
        world.init_resource::<BrpEventObservers>();
    }

    let already_registered = world
        .resource::<BrpEventObservers>()
        .observers
        .contains_key(&key);

    if !already_registered {
        let app_type_registry = world.resource::<AppTypeRegistry>().clone();
        let reflect_event = {
            let type_registry = app_type_registry.read();
            let Some(registration) = type_registry.get_with_type_path(&event) else {
                return Err(BrpError::resource_error(format!(
                    "Unknown event type: `{event}`"
                )));
            };
            let Some(reflect_event) = registration.data::<ReflectEvent>() else {
                return Err(BrpError::resource_error(format!(
                    "Event `{event}` is not reflectable"
                )));
            };
            reflect_event.clone()
        };

        let buffer: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let buffer_clone = buffer.clone();
        let registry_clone = app_type_registry.clone();
        let event_clone = event.clone();

        let callback = Box::new(move |event_data: &dyn Reflect, _world: DeferredWorld| {
            let reg = registry_clone.read();
            let serializer = ReflectSerializer::new(event_data, &reg);
            match serde_json::to_value(&serializer) {
                Ok(value) => {
                    buffer_clone.lock().unwrap().push(value);
                }
                Err(err) => {
                    warn_once!("Failed to serialize observed event `{event_clone}`: {err}");
                    // Push a placeholder so the client still gets notified.
                    buffer_clone
                        .lock()
                        .unwrap()
                        .push(serde_json::json!({ "event": event_clone }));
                }
            }
        });

        let observer = reflect_event.create_observer(callback);
        if let Some(target) = entity {
            world.spawn(observer.with_entity(target));
        } else {
            world.spawn(observer);
        }

        world
            .resource_mut::<BrpEventObservers>()
            .observers
            .insert(key.clone(), buffer);
    }

    let observers = world.resource::<BrpEventObservers>();
    let Some(buffer) = observers.observers.get(&key) else {
        return Err(BrpError::internal(anyhow!("Observer state missing")));
    };

    let mut events = buffer.lock().unwrap();
    if events.is_empty() {
        return Ok(None);
    }

    let captured: Vec<Value> = events
        .drain(..)
        .map(|json_event| {
            json_event
                .get(&event)
                .expect("event keyed by its type path")
                .to_owned()
        })
        .collect();
    serde_json::to_value(captured)
        .map(Some)
        .map_err(BrpError::internal)
}

/// Handles a `registry.schema` request (list all registry types in form of schema) coming from a client.
pub fn export_registry_types(In(params): In<Option<Value>>, world: &World) -> BrpResult {
    let filter: BrpJsonSchemaQueryFilter = match params {
        None => Default::default(),
        Some(params) => parse(params)?,
    };

    let extra_info = world.resource::<crate::schemas::SchemaTypesMetadata>();
    let types = world.resource::<AppTypeRegistry>();
    let components = world.components();
    let types = types.read();
    let schemas = types
        .iter()
        .filter_map(|type_reg| {
            let path_table = type_reg.type_info().type_path_table();
            if let Some(crate_name) = &path_table.crate_name() {
                if !filter.with_crates.is_empty()
                    && !filter.with_crates.iter().any(|c| crate_name.eq(c))
                {
                    return None;
                }
                if !filter.without_crates.is_empty()
                    && filter.without_crates.iter().any(|c| crate_name.eq(c))
                {
                    return None;
                }
            }
            let (id, schema) = export_type(type_reg, extra_info, components, &types);

            if !filter.type_limit.with.is_empty()
                && !filter
                    .type_limit
                    .with
                    .iter()
                    .any(|c| schema.reflect_types.iter().any(|cc| c.eq(cc)))
            {
                return None;
            }
            if !filter.type_limit.without.is_empty()
                && filter
                    .type_limit
                    .without
                    .iter()
                    .any(|c| schema.reflect_types.iter().any(|cc| c.eq(cc)))
            {
                return None;
            }
            Some((id.to_string(), schema))
        })
        .collect::<BTreeMap<String, JsonSchemaBevyType>>();

    serde_json::to_value(BrpJsonSchemaResponse {
        id: "urn:bevy-remote:registry".into(),
        schema: schemas,
    })
    .map_err(BrpError::internal)
}

/// Handles an `app.info` request coming from a client connected to the main app.
pub fn process_remote_app_info_request_main(
    In(params): In<Option<Value>>,
    world: &World,
) -> BrpResult {
    process_remote_app_info_request(In(params), world, "main")
}

/// Handles an `app.info` request coming from a client connected to the render app.
pub fn process_remote_app_info_request_render(
    In(params): In<Option<Value>>,
    world: &World,
) -> BrpResult {
    process_remote_app_info_request(In(params), world, "render")
}

/// Handles an `app.info` request coming from a client.
fn process_remote_app_info_request(
    In(_params): In<Option<Value>>,
    world: &World,
    sub_app: &str,
) -> BrpResult {
    let app_name = world
        .get_resource::<RemoteAppName>()
        .map_or_else(|| "bevy".to_owned(), |name| name.0.clone());

    let response = BrpAppInfoResponse {
        app_name,
        bevy_version: env!("CARGO_PKG_VERSION").to_owned(),
        sub_app: sub_app.to_owned(),
    };

    serde_json::to_value(response).map_err(BrpError::internal)
}

/// Handles a `schedule.list` request coming from a client.
pub fn schedule_list(In(_params): In<Option<Value>>, world: &World) -> BrpResult {
    let schedules = world.resource::<Schedules>();

    let response = BrpScheduleListResponse {
        schedule_labels: schedules
            .iter()
            .map(|(label, _schedule)| format!("{:?}", label))
            .collect::<Vec<_>>(),
        unavailable_schedule_labels: schedules
            .get_temporarily_removed()
            .iter()
            .map(|label| format!("{:?}", label))
            .collect::<Vec<_>>(),
        empty_schedule_labels: schedules
            .get_empty_labels()
            .iter()
            .map(|label| format!("{:?}", label))
            .collect::<Vec<_>>(),
    };

    serde_json::to_value(response).map_err(BrpError::internal)
}

/// Handles a `diagnostics.list` request coming from a client.
///
/// Returns an empty list when no [`DiagnosticsStore`] is present in the world.
pub fn process_remote_diagnostics_list_request(
    In(_params): In<Option<Value>>,
    world: &World,
) -> BrpResult {
    let mut diagnostics = match world.get_resource::<DiagnosticsStore>() {
        Some(store) => store
            .iter()
            .map(|diagnostic| diagnostic.path().as_str().to_owned())
            .collect::<Vec<_>>(),
        None => Vec::new(),
    };
    diagnostics.sort();

    serde_json::to_value(BrpDiagnosticsListResponse { diagnostics }).map_err(BrpError::internal)
}

/// Handles a `diagnostics.get` request coming from a client.
///
/// Paths that are not registered are silently skipped, and an empty list is returned when no
/// [`DiagnosticsStore`] is present in the world.
pub fn process_remote_diagnostics_get_request(
    In(params): In<Option<Value>>,
    world: &World,
) -> BrpResult {
    let paths = params
        .map(parse::<BrpDiagnosticsGetParams>)
        .transpose()?
        .and_then(|params| params.paths);

    let Some(store) = world.get_resource::<DiagnosticsStore>() else {
        return serde_json::to_value(BrpDiagnosticsGetResponse::default())
            .map_err(BrpError::internal);
    };

    let to_response = |diagnostic: &bevy_diagnostic::Diagnostic| BrpDiagnostic {
        path: diagnostic.path().as_str().to_owned(),
        value: diagnostic.value(),
        average: diagnostic.average(),
        smoothed: diagnostic.smoothed(),
        suffix: diagnostic.suffix.to_string(),
        history_len: diagnostic.history_len(),
    };

    let diagnostics = match paths {
        Some(paths) => paths
            .into_iter()
            .filter_map(|path| store.get(&DiagnosticPath::new(path)))
            .map(to_response)
            .collect::<Vec<_>>(),
        None => {
            let mut diagnostics = store.iter().map(to_response).collect::<Vec<_>>();
            diagnostics.sort_by(|a, b| a.path.cmp(&b.path));
            diagnostics
        }
    };

    serde_json::to_value(BrpDiagnosticsGetResponse { diagnostics }).map_err(BrpError::internal)
}

/// Handles a `schedule.graph` request coming from a client.
///
/// Bevy removes a schedule from the world before running it, meaning that not all Schedules are available.
pub fn schedule_graph(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let BrpScheduleGraphParams { schedule_label } = parse_some(params)?;

    let schedules = world.resource::<Schedules>();

    let Some((_, mut schedule)) = schedules
        .iter()
        .find(|(label, _schedule)| format!("{:?}", label) == schedule_label)
    else {
        return Err(BrpError::resource_error(format!(
            "Schedule with label={:} not found. This may be because this schedule is currently running",
            schedule_label
        )));
    };
    // Get the interned label.
    let label = schedule.label();

    if schedule.is_changed() {
        match world.schedule_scope(label, |world, schedule| schedule.initialize(world)) {
            Ok(build_metadata) => {
                assert!(build_metadata.is_some());
            }
            Err(err) => {
                return Err(BrpError::internal(format!(
                    "Failed to initialize schedule with label={label:?}: {err}"
                )))
            }
        }
        // Note: we don't need to insert into the `PreviousScheduleBuildMetadata`, since the
        // metadata caching observer already does that for us.

        schedule = world.resource::<Schedules>().get(label).unwrap();
    }

    let metadata = world
        .get_resource::<PreviousScheduleBuildMetadata>()
        .and_then(|res| res.0.get(&label));

    // TODO: We should consider saving all the `ScheduleBuilt` events when BRP is enabled, and
    // looking it up here (or even building the schedule here to get the metadata to fill it in).
    let schedule_data = match ScheduleData::from_schedule(schedule, world.components(), metadata) {
        Ok(schedule_data) => schedule_data,
        Err(err) => {
            return Err(BrpError::internal(format!(
                "Failed to collect the schedule data for {:?}: {err}",
                label
            )));
        }
    };

    serde_json::to_value(BrpScheduleGraphResponse { schedule_data }).map_err(BrpError::internal)
}

/// Immutably retrieves an entity from the [`World`], returning an error if the
/// entity isn't present.
fn get_entity(world: &World, entity: Entity) -> Result<EntityRef<'_>, BrpError> {
    world
        .get_entity(entity)
        .map_err(|_| BrpError::entity_not_found(entity))
}

/// Mutably retrieves an entity from the [`World`], returning an error if the
/// entity isn't present.
fn get_entity_mut(world: &mut World, entity: Entity) -> Result<EntityWorldMut<'_>, BrpError> {
    world
        .get_entity_mut(entity)
        .map_err(|_| BrpError::entity_not_found(entity))
}

/// Given components full path, returns a tuple that contains
/// - A list of corresponding [`TypeId`] and [`ComponentId`] for registered components.
/// - A list of unregistered component paths.
///
/// Note that the supplied path names must be *full* path names: e.g.
/// `bevy_transform::components::transform::Transform` instead of `Transform`.
fn get_component_ids(
    type_registry: &TypeRegistry,
    world: &World,
    component_paths: Vec<String>,
    strict: bool,
) -> AnyhowResult<(Vec<(TypeId, ComponentId)>, Vec<String>)> {
    let mut component_ids = vec![];
    let mut unregistered_components = vec![];

    for component_path in component_paths {
        let maybe_component_tuple = get_component_type_registration(type_registry, &component_path)
            .ok()
            .and_then(|type_registration| {
                let type_id = type_registration.type_id();
                world
                    .components()
                    .get_valid_id(type_id)
                    .map(|component_id| (type_id, component_id))
            });
        if let Some((type_id, component_id)) = maybe_component_tuple {
            component_ids.push((type_id, component_id));
        } else if strict {
            return Err(anyhow!(
                "Component `{}` isn't registered or used in the world",
                component_path
            ));
        } else {
            unregistered_components.push(component_path);
        }
    }

    Ok((component_ids, unregistered_components))
}

/// Given an entity (`entity_ref`),
/// a list of reflected component information (`paths_and_reflect_components`)
/// and a list of unregistered components,
/// return a map which associates each component to a boolean value indicating
/// whether or not that component is present on the entity.
/// Unregistered components are considered absent from the entity.
fn build_has_map<'a>(
    entity_ref: FilteredEntityRef,
    paths_and_reflect_components: impl Iterator<Item = (&'a str, &'a ReflectComponent)>,
    unregistered_components: &[String],
) -> HashMap<String, Value> {
    let mut has_map = <HashMap<_, _>>::default();

    for (type_path, reflect_component) in paths_and_reflect_components {
        let has = reflect_component.contains(entity_ref);
        has_map.insert(type_path.to_owned(), Value::Bool(has));
    }
    unregistered_components.iter().for_each(|component| {
        has_map.insert(component.to_owned(), Value::Bool(false));
    });

    has_map
}

/// Given a component ID, return the associated [type path] and `ReflectComponent` if possible.
///
/// The `ReflectComponent` part is the meat of this; the type path is only used for error messages.
///
/// [type path]: bevy_reflect::TypePath::type_path
fn reflect_component_from_id(
    component_type_id: TypeId,
    type_registry: &TypeRegistry,
) -> AnyhowResult<(&str, &ReflectComponent)> {
    let Some(type_registration) = type_registry.get(component_type_id) else {
        return Err(anyhow!(
            "Component `{:?}` isn't registered",
            component_type_id
        ));
    };

    let type_path = type_registration.type_info().type_path();

    let Some(reflect_component) = type_registration.data::<ReflectComponent>() else {
        return Err(anyhow!("Component `{}` isn't reflectable", type_path));
    };

    Ok((type_path, reflect_component))
}

/// Given a collection of component paths and their associated serialized values (`components`),
/// return the associated collection of deserialized reflected values.
fn deserialize_components(
    type_registry: &TypeRegistry,
    components: HashMap<String, Value>,
) -> AnyhowResult<Vec<Box<dyn PartialReflect>>> {
    let mut reflect_components = vec![];

    for (component_path, component) in components {
        let Some(component_type) = type_registry.get_with_type_path(&component_path) else {
            return Err(anyhow!("Unknown component type: `{}`", component_path));
        };
        let reflected: Box<dyn PartialReflect> =
            TypedReflectDeserializer::new(component_type, type_registry)
                .deserialize(&component)
                .map_err(|err| anyhow!("{component_path} is invalid: {err}"))?;
        reflect_components.push(reflected);
    }

    Ok(reflect_components)
}

/// Given a resource path and an associated serialized value (`value`), return the
/// deserialized value.
fn deserialize_resource(
    type_registry: &TypeRegistry,
    resource_path: &str,
    value: Value,
) -> AnyhowResult<Box<dyn PartialReflect>> {
    let Some(resource_type) = type_registry.get_with_type_path(resource_path) else {
        return Err(anyhow!("Unknown resource type: `{}`", resource_path));
    };
    let reflected: Box<dyn PartialReflect> =
        TypedReflectDeserializer::new(resource_type, type_registry)
            .deserialize(&value)
            .map_err(|err| anyhow!("{resource_path} is invalid: {err}"))?;
    Ok(reflected)
}

/// Given a collection `reflect_components` of reflected component values, insert them into
/// the given entity (`entity_world_mut`).
fn insert_reflected_components(
    mut entity_world_mut: EntityWorldMut,
    reflect_components: Vec<Box<dyn PartialReflect>>,
) -> AnyhowResult<()> {
    for reflected in reflect_components {
        entity_world_mut.insert_reflect(reflected);
    }

    Ok(())
}

/// Given a component's type path, return the associated [`ReflectComponent`] from the given
/// `type_registry` if possible.
fn get_reflect_component<'r>(
    type_registry: &'r TypeRegistry,
    component_path: &str,
) -> AnyhowResult<&'r ReflectComponent> {
    let component_registration = get_component_type_registration(type_registry, component_path)?;

    component_registration
        .data::<ReflectComponent>()
        .ok_or_else(|| anyhow!("Component `{}` isn't reflectable", component_path))
}

/// Given a component's type path, return the associated [`TypeRegistration`] from the given
/// `type_registry` if possible.
fn get_component_type_registration<'r>(
    type_registry: &'r TypeRegistry,
    component_path: &str,
) -> AnyhowResult<&'r TypeRegistration> {
    type_registry
        .get_with_type_path(component_path)
        .ok_or_else(|| anyhow!("Unknown component type: `{}`", component_path))
}

/// Given a resource's type path, return the associated [`ReflectResource`] from the given
/// `type_registry` if possible.
fn get_reflect_resource<'r>(
    type_registry: &'r TypeRegistry,
    resource_path: &str,
) -> AnyhowResult<&'r ReflectResource> {
    let resource_registration = get_resource_type_registration(type_registry, resource_path)?;

    resource_registration
        .data::<ReflectResource>()
        .ok_or_else(|| anyhow!("Resource `{}` isn't reflectable", resource_path))
}

/// Given a resource's type path, return the associated [`TypeRegistration`] from the given
/// `type_registry` if possible.
fn get_resource_type_registration<'r>(
    type_registry: &'r TypeRegistry,
    resource_path: &str,
) -> AnyhowResult<&'r TypeRegistration> {
    type_registry
        .get_with_type_path(resource_path)
        .ok_or_else(|| anyhow!("Unknown resource type: `{}`", resource_path))
}

fn get_resource_entity_pair(
    type_registry: &TypeRegistry,
    resource_path: &str,
    world: &World,
) -> AnyhowResult<(Entity, ComponentId)> {
    let resource_registration = get_resource_type_registration(type_registry, resource_path)?;
    let type_id = resource_registration.type_id();
    let component_id = world
        .components()
        .get_id(type_id)
        .ok_or(anyhow!("Resource not registered: `{}`", resource_path))?;
    let entity = world
        .resource_entities()
        .get(component_id)
        .ok_or(anyhow!("Resource entity does not exist."))?;
    Ok((entity, component_id))
}

#[cfg(test)]
mod tests {
    /// A generic function that tests serialization and deserialization of any type
    /// implementing Serialize and Deserialize traits.
    fn test_serialize_deserialize<T>(value: T)
    where
        T: Serialize + for<'a> Deserialize<'a> + PartialEq + core::fmt::Debug,
    {
        // Serialize the value to JSON string
        let serialized = serde_json::to_string(&value).expect("Failed to serialize");

        // Deserialize the JSON string back into the original type
        let deserialized: T = serde_json::from_str(&serialized).expect("Failed to deserialize");

        // Assert that the deserialized value is the same as the original
        assert_eq!(
            &value, &deserialized,
            "Deserialized value does not match original"
        );
    }

    use super::*;
    use crate::{
        cache_schedule_build_metadata,
        schemas::json_schema::{ComponentMetadata, RelationshipKind, StorageKind},
    };
    use bevy_dev_tools::schedule_data::serde::{DependencyData, ScheduleIndex};
    use bevy_ecs::{
        component::Component,
        event::Event,
        message::{Message, Messages},
        observer::On,
        resource::Resource,
        schedule::{IntoScheduleConfigs as _, Schedule, ScheduleLabel, SystemSet},
        system::{Commands, Res, ResMut},
    };
    use bevy_reflect::Reflect;
    use serde_json::Value::Null;

    #[test]
    fn mutate_relationship_keeps_both_sides_in_sync() {
        let atr = AppTypeRegistry::default();
        {
            let mut registry = atr.write();
            registry.register::<ChildOf>();
            registry.register::<Entity>();
        }
        let mut world = World::new();
        world.insert_resource(atr);
        let a = world.spawn_empty().id();
        let b = world.spawn_empty().id();
        let child = world.spawn(ChildOf(a)).id();

        let params = serde_json::json!({
            "entity": child,
            "component": "bevy_ecs::hierarchy::ChildOf",
            "path": ".0",
            "value": b,
        });
        process_remote_mutate_components_request(In(Some(params)), &mut world).unwrap();

        assert_eq!(world.get::<ChildOf>(child), Some(&ChildOf(b)));
        assert!(world.get::<Children>(a).is_none());
        assert_eq!(&**world.get::<Children>(b).unwrap(), &[child]);
    }

    #[test]
    fn mutate_immutable_component_by_replacing_it() {
        #[derive(Component, Reflect)]
        #[reflect(Component)]
        #[component(immutable)]
        struct Fixed {
            value: u32,
        }

        let atr = AppTypeRegistry::default();
        atr.write().register::<Fixed>();
        let mut world = World::new();
        world.insert_resource(atr);
        let entity = world.spawn(Fixed { value: 1 }).id();

        let params = serde_json::json!({
            "entity": entity,
            "component": <Fixed as bevy_reflect::TypePath>::type_path(),
            "path": ".value",
            "value": 2,
        });
        process_remote_mutate_components_request(In(Some(params)), &mut world).unwrap();
        assert_eq!(world.get::<Fixed>(entity).unwrap().value, 2);
    }

    #[test]
    fn insert_reflect_only_component() {
        #[derive(Reflect, Component)]
        #[reflect(Component)]
        struct Player {
            name: String,
            health: u32,
        }
        let components: HashMap<String, Value> = [(
            String::from("bevy_remote::builtin_methods::tests::Player"),
            serde_json::json!({"name": "John", "health": 50}),
        )]
        .into();
        let atr = AppTypeRegistry::default();
        {
            let mut register = atr.write();
            register.register::<Player>();
        }
        let deserialized_components = {
            let type_reg = atr.read();
            deserialize_components(&type_reg, components).expect("FAIL")
        };
        let mut world = World::new();
        world.insert_resource(atr);
        let e = world.spawn_empty();
        insert_reflected_components(e, deserialized_components).expect("FAIL");
    }

    #[test]
    fn trigger_reflect_only_event() {
        #[derive(Event, Reflect)]
        #[reflect(Event)]
        struct Pass;

        #[derive(Resource)]
        struct TestResult(pub bool);

        let atr = AppTypeRegistry::default();
        {
            let mut register = atr.write();
            register.register::<Pass>();
        }
        let mut world = World::new();
        world.add_observer(move |_event: On<Pass>, mut result: ResMut<TestResult>| result.0 = true);
        world.insert_resource(TestResult(false));
        world.insert_resource(atr);

        let params = serde_json::to_value(&BrpTriggerEventParams {
            event: "bevy_remote::builtin_methods::tests::Pass".to_owned(),
            value: None,
        })
        .expect("FAIL");
        assert_eq!(
            process_remote_trigger_event_request(In(Some(params)), &mut world),
            Ok(Null)
        );
        assert!(world.resource::<TestResult>().0);
    }

    #[test]
    fn observe_watching_captures_triggered_events() {
        #[derive(Event, Reflect)]
        #[reflect(Event)]
        struct Ping {
            value: u32,
        }

        let atr = AppTypeRegistry::default();
        {
            let mut register = atr.write();
            register.register::<Ping>();
        }
        let mut world = World::new();
        world.insert_resource(atr);

        let observe_params = serde_json::to_value(&BrpObserveParams {
            event: "bevy_remote::builtin_methods::tests::Ping".to_owned(),
            entity: None,
        })
        .expect("FAIL");

        assert_eq!(
            process_remote_observe_watching_request(In(Some(observe_params.clone())), &mut world,),
            Ok(None)
        );
        assert!(world.contains_resource::<BrpEventObservers>());

        let trigger_params = serde_json::to_value(&BrpTriggerEventParams {
            event: "bevy_remote::builtin_methods::tests::Ping".to_owned(),
            value: Some(serde_json::json!({ "value": 42 })),
        })
        .expect("FAIL");
        assert_eq!(
            process_remote_trigger_event_request(In(Some(trigger_params)), &mut world),
            Ok(Null)
        );

        let captured =
            process_remote_observe_watching_request(In(Some(observe_params.clone())), &mut world)
                .expect("poll should succeed")
                .expect("events should be returned");
        let events: Vec<Value> =
            serde_json::from_value(captured).expect("captured events are a JSON array");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].get("value"), Some(&serde_json::json!(42)));

        assert_eq!(
            process_remote_observe_watching_request(In(Some(observe_params)), &mut world),
            Ok(None)
        );
    }

    #[test]
    fn write_reflect_only_message() {
        #[derive(Message, Reflect)]
        #[reflect(Message)]
        struct Pass;

        let atr = AppTypeRegistry::default();
        {
            let mut register = atr.write();
            register.register::<Pass>();
        }
        let mut world = World::new();
        world.insert_resource(atr);
        world.init_resource::<Messages<Pass>>();

        let params = serde_json::to_value(&BrpWriteMessageParams {
            message: "bevy_remote::builtin_methods::tests::Pass".to_owned(),
            value: None,
        })
        .expect("FAIL");
        assert_eq!(
            process_remote_write_message_request(In(Some(params)), &mut world),
            Ok(Null)
        );
        assert!(!world.get_resource::<Messages<Pass>>().unwrap().is_empty());
    }

    #[test]
    fn export_registry_types_with_reliationship() {
        #[derive(Component, Debug, Reflect)]
        #[reflect(Component, Debug)]
        #[require(Name)]
        #[relationship(relationship_target = FollowedBy)]
        struct Following(Entity);

        #[derive(Component, Debug, Reflect)]
        #[component(storage = "SparseSet")]
        #[reflect(Component, Debug)]
        #[relationship_target(relationship = Following)]
        struct FollowedBy(Vec<Entity>);

        let atr = AppTypeRegistry::default();
        {
            let mut register = atr.write();
            register.register::<Following>();
            register.register::<FollowedBy>();
        }

        let mut world = World::new();
        world.init_resource::<crate::schemas::SchemaTypesMetadata>();
        world.insert_resource(atr);
        world.register_component::<Following>();
        world.register_component::<FollowedBy>();

        let params = BrpJsonSchemaQueryFilter::default();

        let params_value = In(Some(
            serde_json::to_value(params).expect("Failed to serialize"),
        ));
        let result_value =
            export_registry_types(params_value, &world).expect("Failed to export registry types");

        let result: BrpJsonSchemaResponse =
            parse(result_value).expect("Failed to parse exported registry types");

        let actual_following = result
            .schema
            .get("bevy_remote::builtin_methods::tests::Following")
            .expect("Missing Following type in result")
            .component_info
            .clone();
        let expected_following = Some(ComponentMetadata {
            mutable: false,
            storage_type: StorageKind::Table,
            is_send_and_sync: true,
            required_component_types: vec!["bevy_ecs::name::Name".to_owned()],
            relationship_kind: Some(RelationshipKind::Relationship),
        });
        let actual_followed_by = result
            .schema
            .get("bevy_remote::builtin_methods::tests::FollowedBy")
            .expect("Missing FollowedBy type in result")
            .component_info
            .clone();
        let expected_followed_by = Some(ComponentMetadata {
            mutable: true,
            storage_type: StorageKind::SparseSet,
            is_send_and_sync: true,
            required_component_types: Vec::new(),
            relationship_kind: Some(RelationshipKind::RelationshipTarget),
        });
        assert_eq!(actual_following, expected_following);
        assert_eq!(actual_followed_by, expected_followed_by);
    }

    #[test]
    fn export_registry_types_is_deterministic() {
        #[derive(Component, Reflect)]
        #[reflect(Component)]
        struct First {
            z: u8,
            y: u8,
            x: u8,
            w: u8,
            v: u8,
        }

        #[derive(Component, Reflect)]
        #[reflect(Component)]
        struct Second(u8);

        fn export(register: impl FnOnce(&mut TypeRegistry)) -> String {
            let atr = AppTypeRegistry::default();
            register(&mut atr.write());
            let mut world = World::new();
            world.init_resource::<crate::schemas::SchemaTypesMetadata>();
            world.insert_resource(atr);
            let result = export_registry_types(In(None), &world).expect("Failed to export");
            serde_json::to_string(&result).expect("Failed to serialize")
        }

        let one = export(|registry| {
            registry.register::<First>();
            registry.register::<Second>();
        });
        let two = export(|registry| {
            registry.register::<Second>();
            registry.register::<First>();
        });
        assert_eq!(one, two);
    }

    #[test]
    fn serialization_tests() {
        test_serialize_deserialize(BrpQueryRow {
            components: Default::default(),
            entity: Entity::from_raw_u32(0).unwrap(),
            has: Default::default(),
        });
        test_serialize_deserialize(BrpListComponentsWatchingResponse::default());
        test_serialize_deserialize(BrpQuery::default());
        test_serialize_deserialize(BrpJsonSchemaQueryFilter::default());
        test_serialize_deserialize(BrpJsonSchemaQueryFilter {
            type_limit: JsonSchemaTypeLimit {
                with: vec!["Resource".to_owned()],
                ..Default::default()
            },
            ..Default::default()
        });
        test_serialize_deserialize(BrpListComponentsParams {
            entity: Entity::from_raw_u32(0).unwrap(),
        });
    }

    #[test]
    fn test_schedule_list() {
        let mut world = World::default();

        #[derive(ScheduleLabel, Hash, Clone, PartialEq, Eq, Debug)]
        struct ScheduleOuter;

        #[derive(ScheduleLabel, Hash, Clone, PartialEq, Eq, Debug)]
        struct Schedule1;

        #[derive(ScheduleLabel, Hash, Clone, PartialEq, Eq, Debug)]
        struct Schedule2;

        #[derive(ScheduleLabel, Hash, Clone, PartialEq, Eq, Debug)]
        struct Schedule3;

        // ScheduleOuter runs each schedule sequentially

        fn run_schedules(world: &mut World) {
            let _ = world.try_run_schedule(Schedule1);
            let _ = world.try_run_schedule(Schedule2);
            let _ = world.try_run_schedule(Schedule3);
        }

        let mut schedule_outer = Schedule::new(ScheduleOuter);
        schedule_outer.add_systems(run_schedules);

        let _ = schedule_outer.initialize(&mut world);
        world.add_schedule(schedule_outer);

        // Schedule1 is a "regular schedule"

        #[derive(Resource)]
        struct Resource1;

        fn f1(mut commands: Commands) {
            commands.insert_resource(Resource1);
        }

        let mut schedule1 = Schedule::new(Schedule1);
        schedule1.add_systems(f1);

        let _ = schedule1.initialize(&mut world);
        world.add_schedule(schedule1);

        // Purposely skip Schedule2

        // Schedule3 is the "BRP schedule"

        fn f3(world: &World) {
            let res = schedule_list(In(None), world);
            let res2 = res.expect("expect to work");
            let res3 = serde_json::from_value::<BrpScheduleListResponse>(res2).unwrap();

            assert_eq!(res3.schedule_labels.len(), 1); // Schedule1
            assert_eq!(res3.unavailable_schedule_labels.len(), 2); // ScheduleOuter, Schedule3
            assert_eq!(res3.empty_schedule_labels.len(), 1); // Schedule2
        }

        let mut schedule3 = Schedule::new(Schedule3);
        schedule3.add_systems(f3);

        let _ = schedule3.initialize(&mut world);
        world.add_schedule(schedule3);

        // Run the outer

        world.run_schedule(ScheduleOuter);
    }

    #[test]
    fn schedule_graph_for_uninitialized_schedule() {
        #[derive(Resource)]
        struct Resource1;

        fn f1(mut commands: Commands) {
            commands.insert_resource(Resource1);
        }
        fn f2(_r: Res<Resource1>) {}
        fn f3(_s: Res<Resource1>) {}
        fn f4(_t: Res<Resource1>) {}

        #[derive(SystemSet, Debug, Hash, PartialEq, Eq, Clone)]
        struct S1;

        #[derive(SystemSet, Debug, Hash, PartialEq, Eq, Clone)]
        struct S2;

        #[derive(ScheduleLabel, Hash, Clone, PartialEq, Eq, Debug)]
        struct MySchedule;

        let mut schedule = Schedule::new(MySchedule);

        schedule.add_systems((f1, f2).chain());
        schedule.add_systems(f3.in_set(S1));
        schedule.add_systems(f4.in_set(S2).after(S1));

        let mut world = World::default();
        world.add_schedule(schedule);

        // Normally, this is done by the `RemotePlugin`, but we don't actually want to start a
        // server here, so just manually init these.
        world.init_resource::<PreviousScheduleBuildMetadata>();
        world.add_observer(cache_schedule_build_metadata);

        let params = serde_json::to_value(&BrpScheduleGraphParams {
            schedule_label: "MySchedule".to_string(),
        })
        .expect("FAIL");

        // Each system creates a corresponding system set.
        // In the below notation we use f1 for the system, and F1 for the corresponding system set.
        // Above schedule should have the following layout:
        // - 5 systems (f1, f2, f3, f4, apply_deferred)
        // - 6 system sets (F1, F2, F3, F4, S1, S2)
        // - 6 hierarchy edges: F1 -> f1, F2 -> f2, F3 -> f3, F4 -> f4, S1 -> f3, S2 -> f4
        // - 4 dependency edges: f1 -> f2, S1 -> f4, f1 -> apply_deferred, apply_deferred -> f2

        let res = schedule_graph(In(Some(params)), &mut world);
        let res2 = res.expect("expect to work");
        let res3 = serde_json::from_value::<BrpScheduleGraphResponse>(res2).unwrap();

        assert_eq!(res3.schedule_data.systems.len(), 5);
        assert_eq!(res3.schedule_data.system_sets.len(), 6);
        assert_eq!(res3.schedule_data.hierarchy.len(), 6);
        assert_eq!(res3.schedule_data.dependency.len(), 4);
        assert_eq!(res3.schedule_data.components.len(), 2);
        assert_eq!(res3.schedule_data.conflicts.len(), 0);
    }

    #[test]
    fn schedule_graph_for_initialized_schedule() {
        #[derive(Resource)]
        struct Resource1;

        fn f1(mut commands: Commands) {
            commands.insert_resource(Resource1);
        }
        fn f2(_r: Res<Resource1>) {}

        #[derive(ScheduleLabel, Hash, Clone, PartialEq, Eq, Debug)]
        struct MySchedule;

        let mut schedule = Schedule::new(MySchedule);

        schedule.add_systems((f1, f2).chain());

        let mut world = World::default();
        world.add_schedule(schedule);

        // Normally, this is done by the `RemotePlugin`, but we don't actually want to start a
        // server here, so just manually init these.
        world.init_resource::<PreviousScheduleBuildMetadata>();
        world.add_observer(cache_schedule_build_metadata);

        // Initialize the schedule early. Now `schedule_graph` should still report the metadata.
        world
            .schedule_scope(MySchedule, |world, schedule| schedule.initialize(world))
            .unwrap();

        let params = serde_json::to_value(&BrpScheduleGraphParams {
            schedule_label: "MySchedule".to_string(),
        })
        .unwrap();

        let response = schedule_graph(In(Some(params)), &mut world).unwrap();
        let response = serde_json::from_value::<BrpScheduleGraphResponse>(response).unwrap();

        // We expect 3 edges thanks to the cached metadata: f1 -> f2, f1 -> apply_deferred -> f2
        fn system_index(
            response: &BrpScheduleGraphResponse,
            name_suffix: &str,
        ) -> Option<ScheduleIndex> {
            response
                .schedule_data
                .systems
                .iter()
                .enumerate()
                .find(|(_, system)| system.name.ends_with(name_suffix))
                .map(|(index, _)| index as _)
                .map(ScheduleIndex::System)
        }
        let f1_index = system_index(&response, "f1").unwrap();
        let f2_index = system_index(&response, "f2").unwrap();
        let apply_deferred_index = system_index(&response, "apply_deferred").unwrap();
        let strict = DependencyData::from_is_strict(true);
        let build_pass = DependencyData::from_build_pass();
        assert_eq!(response.schedule_data.dependency.len(), 3);
        assert!(response
            .schedule_data
            .dependency
            .contains(&(f1_index, f2_index, strict)));
        assert!(response.schedule_data.dependency.contains(&(
            f1_index,
            apply_deferred_index,
            build_pass
        )));
        assert!(response.schedule_data.dependency.contains(&(
            apply_deferred_index,
            f2_index,
            build_pass
        )));
    }

    #[test]
    fn app_info_defaults() {
        let world = World::default();

        let response = process_remote_app_info_request_main(In(None), &world).unwrap();
        let response = serde_json::from_value::<BrpAppInfoResponse>(response).unwrap();

        assert_eq!(response.app_name, "bevy");
        assert_eq!(response.bevy_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(response.sub_app, "main");
    }

    #[test]
    fn app_info_uses_remote_app_name() {
        let mut world = World::default();
        world.insert_resource(RemoteAppName("Demo".into()));

        let response = process_remote_app_info_request_main(In(None), &world).unwrap();
        let response = serde_json::from_value::<BrpAppInfoResponse>(response).unwrap();

        assert_eq!(response.app_name, "Demo");
        assert_eq!(response.bevy_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(response.sub_app, "main");
    }

    #[test]
    fn app_info_render_sub_app() {
        let world = World::default();

        let response = process_remote_app_info_request_render(In(None), &world).unwrap();
        let response = serde_json::from_value::<BrpAppInfoResponse>(response).unwrap();

        assert_eq!(response.sub_app, "render");
    }

    fn diagnostics_world() -> World {
        let mut world = World::default();
        let mut store = DiagnosticsStore::default();
        store.add(
            bevy_diagnostic::Diagnostic::new(DiagnosticPath::const_new("a/b")).with_suffix("ms"),
        );
        store.add(bevy_diagnostic::Diagnostic::new(DiagnosticPath::const_new(
            "c/d",
        )));
        store
            .get_mut(&DiagnosticPath::const_new("a/b"))
            .unwrap()
            .add_measurement(bevy_diagnostic::DiagnosticMeasurement {
                time: bevy_platform::time::Instant::now(),
                value: 4.0,
            });
        world.insert_resource(store);
        world
    }

    #[test]
    fn diagnostics_list_without_store() {
        let world = World::default();

        let response = process_remote_diagnostics_list_request(In(None), &world).unwrap();
        let response: BrpDiagnosticsListResponse = serde_json::from_value(response).unwrap();

        assert!(response.diagnostics.is_empty());
    }

    #[test]
    fn diagnostics_list_returns_sorted_paths() {
        let world = diagnostics_world();

        let response = process_remote_diagnostics_list_request(In(None), &world).unwrap();
        let response: BrpDiagnosticsListResponse = serde_json::from_value(response).unwrap();

        assert_eq!(
            response.diagnostics,
            vec!["a/b".to_owned(), "c/d".to_owned()]
        );
    }

    #[test]
    fn diagnostics_get_with_paths() {
        let world = diagnostics_world();
        let params = serde_json::json!({ "paths": ["a/b"] });

        let response = process_remote_diagnostics_get_request(In(Some(params)), &world).unwrap();
        let response: BrpDiagnosticsGetResponse = serde_json::from_value(response).unwrap();

        assert_eq!(response.diagnostics.len(), 1);
        let diagnostic = &response.diagnostics[0];
        assert_eq!(diagnostic.path, "a/b");
        assert_eq!(diagnostic.value, Some(4.0));
        assert_eq!(diagnostic.suffix, "ms");
        assert_eq!(diagnostic.history_len, 1);
    }

    #[test]
    fn diagnostics_get_without_paths_returns_all() {
        let world = diagnostics_world();

        let response = process_remote_diagnostics_get_request(In(None), &world).unwrap();
        let response: BrpDiagnosticsGetResponse = serde_json::from_value(response).unwrap();

        assert_eq!(response.diagnostics.len(), 2);
        assert_eq!(response.diagnostics[1].path, "c/d");
        assert_eq!(response.diagnostics[1].value, None);
    }

    #[test]
    fn diagnostics_get_skips_unknown_paths() {
        let world = diagnostics_world();
        let params = serde_json::json!({ "paths": ["a/b", "nope/nope"] });

        let response = process_remote_diagnostics_get_request(In(Some(params)), &world).unwrap();
        let response: BrpDiagnosticsGetResponse = serde_json::from_value(response).unwrap();

        assert_eq!(response.diagnostics.len(), 1);
        assert_eq!(response.diagnostics[0].path, "a/b");
    }

    fn query_name_path(world: &mut World, path: Value) -> BrpResult<Vec<Entity>> {
        let params = serde_json::json!({ "data": {}, "filter": { "name_path": path } });
        let response = process_remote_query_request(In(Some(params)), world)?;
        let response: BrpQueryResponse = serde_json::from_value(response).unwrap();
        let mut entities: Vec<Entity> = response.into_iter().map(|row| row.entity).collect();
        entities.sort();
        Ok(entities)
    }

    struct SettingsScreen {
        jump_rebind: Entity,
        move_rebind: Entity,
        row: Entity,
    }

    // Settings
    // ├── (unnamed row)
    // │   └── Jump
    // │       └── Rebind
    // └── Move
    //     └── Rebind
    fn settings_screen(world: &mut World) -> SettingsScreen {
        world.init_resource::<AppTypeRegistry>();
        let settings = world.spawn(Name::new("Settings")).id();
        let row = world.spawn(ChildOf(settings)).id();
        let jump = world.spawn((Name::new("Jump"), ChildOf(row))).id();
        let jump_rebind = world.spawn((Name::new("Rebind"), ChildOf(jump))).id();
        let walk = world.spawn((Name::new("Move"), ChildOf(settings))).id();
        let move_rebind = world.spawn((Name::new("Rebind"), ChildOf(walk))).id();
        SettingsScreen {
            jump_rebind,
            move_rebind,
            row,
        }
    }

    #[test]
    fn name_path_skips_unnamed_entities() {
        let mut world = World::new();
        let screen = settings_screen(&mut world);

        let found = query_name_path(
            &mut world,
            serde_json::json!(["Settings", "Jump", "Rebind"]),
        );
        assert_eq!(found.unwrap(), [screen.jump_rebind]);
        let found = query_name_path(&mut world, serde_json::json!(["Jump", "Rebind"]));
        assert_eq!(found.unwrap(), [screen.jump_rebind]);
    }

    #[test]
    fn name_path_matches_every_entity_it_fits() {
        let mut world = World::new();
        let screen = settings_screen(&mut world);
        let mut both = [screen.jump_rebind, screen.move_rebind];
        both.sort();

        let found = query_name_path(&mut world, serde_json::json!(["Rebind"]));
        assert_eq!(found.unwrap(), both);
        let found = query_name_path(&mut world, serde_json::json!(["Settings", "Rebind"]));
        assert_eq!(found.unwrap(), both);
    }

    #[test]
    fn name_path_ancestors_must_appear_in_order() {
        let mut world = World::new();
        settings_screen(&mut world);

        let found = query_name_path(
            &mut world,
            serde_json::json!(["Jump", "Settings", "Rebind"]),
        );
        assert!(found.unwrap().is_empty());
        let found = query_name_path(&mut world, serde_json::json!(["Pause", "Rebind"]));
        assert!(found.unwrap().is_empty());
    }

    #[test]
    fn name_path_index_selects_a_direct_child() {
        let mut world = World::new();
        let screen = settings_screen(&mut world);

        let found = query_name_path(&mut world, serde_json::json!(["Settings", 0]));
        assert_eq!(found.unwrap(), [screen.row]);
        let found = query_name_path(&mut world, serde_json::json!(["Settings", 0, "Rebind"]));
        assert_eq!(found.unwrap(), [screen.jump_rebind]);
        let found = query_name_path(&mut world, serde_json::json!(["Settings", 1, "Rebind"]));
        assert_eq!(found.unwrap(), [screen.move_rebind]);
        let found = query_name_path(&mut world, serde_json::json!(["Settings", 0, 0, 0]));
        assert_eq!(found.unwrap(), [screen.jump_rebind]);
        let found = query_name_path(&mut world, serde_json::json!(["Settings", 2]));
        assert!(found.unwrap().is_empty());
    }

    #[test]
    fn name_path_index_tries_every_ancestor() {
        let mut world = World::new();
        world.init_resource::<AppTypeRegistry>();
        // A > X > Y > B, each an only child. Y is the nearest ancestor of B that is
        // child 0, but only X is child 0 of A.
        let a = world.spawn(Name::new("A")).id();
        let x = world.spawn(ChildOf(a)).id();
        let y = world.spawn(ChildOf(x)).id();
        let b = world.spawn((Name::new("B"), ChildOf(y))).id();

        let found = query_name_path(&mut world, serde_json::json!(["A", 0, "B"]));
        assert_eq!(found.unwrap(), [b]);
    }

    #[test]
    fn name_path_combines_with_other_filters() {
        #[derive(Component, Reflect)]
        struct Marker;

        let mut world = World::new();
        let screen = settings_screen(&mut world);
        world
            .resource_mut::<AppTypeRegistry>()
            .write()
            .register::<Marker>();
        world.entity_mut(screen.move_rebind).insert(Marker);

        let params = serde_json::json!({
            "data": {},
            "filter": {
                "with": [<Marker as bevy_reflect::TypePath>::type_path()],
                "name_path": ["Rebind"],
            }
        });
        let response = process_remote_query_request(In(Some(params)), &mut world).unwrap();
        let response: BrpQueryResponse = serde_json::from_value(response).unwrap();
        assert_eq!(response.len(), 1);
        assert_eq!(response[0].entity, screen.move_rebind);
    }

    #[test]
    fn name_path_may_not_start_with_an_index() {
        let mut world = World::new();
        settings_screen(&mut world);

        let err = query_name_path(&mut world, serde_json::json!([0, "Rebind"])).unwrap_err();
        assert_eq!(err.code, error_codes::INVALID_PARAMS);
    }

    #[test]
    fn mutate_component() {
        #[derive(Reflect, Component)]
        #[reflect(Component)]
        struct Player {
            health: u32,
        }

        let atr = AppTypeRegistry::default();
        {
            let mut register = atr.write();
            register.register::<Player>();
        }

        let mut world = World::new();
        world.insert_resource(atr);

        let entity = world.spawn(Player { health: 50 }).id();

        let params = serde_json::to_value(BrpMutateComponentsParams {
            entity,
            component: <Player as bevy_reflect::TypePath>::type_path().to_owned(),
            path: "health".to_owned(),
            value: serde_json::json!(75),
        })
        .expect("Failed to serialize mutate_components parameters");

        process_remote_mutate_components_request(In(Some(params.clone())), &mut world)
            .expect("mutate_components should succeed while the entity exists");

        world.despawn(entity);

        let error = process_remote_mutate_components_request(In(Some(params)), &mut world)
            .expect_err("mutate_components should fail after the entity is despawned");

        assert_eq!(error.code, error_codes::ENTITY_NOT_FOUND);
    }
}
