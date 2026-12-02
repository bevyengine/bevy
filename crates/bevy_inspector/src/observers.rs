//! The observers of a world, read into the records the observer list shows.
//!
//! Only watched entities that still exist count: the ECS keeps a despawned entity in an
//! observer's watched list, and a record leaves it out.
//!
//! System names, and the names of events other than the lifecycle events, come from
//! [`DebugName`], which is only filled in with the `debug` cargo feature. Without it they are
//! `None`, and no observer is told apart as [`ObserverOrigin::Engine`].

use alloc::{
    string::{String, ToString},
    vec::Vec,
};

use bevy_dev_tools::inspection::label_resolution::LabelResolutionRegistry;
use bevy_ecs::{
    component::{ComponentId, ComponentInfo},
    entity::Entity,
    event::EventKey,
    lifecycle::{ADD, DESPAWN, DISCARD, INSERT, REMOVE},
    observer::Observer,
    reflect::AppTypeRegistry,
    world::World,
};
use bevy_utils::{prelude::ShortName, DebugName};

use crate::entity_tree::{entity_label, is_inspector_ui};

/// The most watched entities an [`ObserverRecord`] lists with their labels.
pub const MAX_LISTED_TARGETS: usize = 10;

/// What an [`Observer`] of a world watches and runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObserverRecord {
    /// The observer entity.
    pub entity: Entity,
    /// The short name of the observer's system, keeping the function a closure is in.
    pub system: Option<String>,
    /// The short names of the events the observer watches.
    pub events: Vec<Option<String>>,
    /// The short names of the components the observer is scoped to, empty when it runs for any.
    pub components: Vec<Option<String>>,
    /// The number of watched entities that still exist, or `None` for a global observer.
    pub live_targets: Option<usize>,
    /// The first [`MAX_LISTED_TARGETS`] live watched entities, with the labels the entity tree
    /// shows for them.
    pub listed_targets: Vec<(Entity, String)>,
    /// Whether the observer is the app's, the engine's or the inspector's own.
    pub origin: ObserverOrigin,
}

/// Whose an observer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObserverOrigin {
    /// An observer of the app.
    App,
    /// An observer whose system is in the `bevy` crate or a crate whose name starts with `bevy_`,
    /// other than one made with [`Observer::with_dynamic_runner`].
    Engine,
    /// An observer on an entity of the inspector's UI, or one watching only such entities.
    Inspector,
}

/// Reads the observers of `world` whose origin `keep` accepts. The origin is found first, from
/// the system name and the ancestors of the observer and of its live watched entities.
pub fn observer_records(
    world: &World,
    keep: impl FnMut(ObserverOrigin) -> bool,
) -> Vec<ObserverRecord> {
    records(world, DebugName::ENABLED, keep)
}

fn records(
    world: &World,
    names: bool,
    mut keep: impl FnMut(ObserverOrigin) -> bool,
) -> Vec<ObserverRecord> {
    let Some(mut query) = world.try_query::<(Entity, &Observer)>() else {
        return Vec::new();
    };
    let priorities = world.get_resource::<LabelResolutionRegistry>();
    query
        .iter(world)
        .filter_map(|(entity, observer)| {
            let origin = origin(world, names, entity, observer);
            keep(origin).then(|| {
                let descriptor = observer.descriptor();
                let live: Vec<Entity> = live_targets(world, observer).collect();
                ObserverRecord {
                    entity,
                    system: names.then(|| system_short_name(&observer.system_name())),
                    events: descriptor
                        .event_keys()
                        .iter()
                        .map(|key| event_name(world, names, *key))
                        .collect(),
                    components: descriptor
                        .components()
                        .iter()
                        .map(|id| component_name(world, names, *id))
                        .collect(),
                    live_targets: (!descriptor.entities().is_empty()).then_some(live.len()),
                    listed_targets: live
                        .iter()
                        .take(MAX_LISTED_TARGETS)
                        .map(|target| (*target, entity_label(world, priorities, *target)))
                        .collect(),
                    origin,
                }
            })
        })
        .collect()
}

fn live_targets<'a>(world: &'a World, observer: &'a Observer) -> impl Iterator<Item = Entity> + 'a {
    observer
        .descriptor()
        .entities()
        .iter()
        .copied()
        .filter(|target| world.get_entity(*target).is_ok())
}

fn origin(world: &World, names: bool, entity: Entity, observer: &Observer) -> ObserverOrigin {
    let mut live = live_targets(world, observer).peekable();
    let watches_live = live.peek().is_some();
    if is_inspector_ui(world, entity)
        || (watches_live && live.all(|target| is_inspector_ui(world, target)))
    {
        ObserverOrigin::Inspector
    } else if names && is_engine_system(&observer.system_name()) {
        ObserverOrigin::Engine
    } else {
        ObserverOrigin::App
    }
}

fn event_name(world: &World, names: bool, key: EventKey) -> Option<String> {
    if let Some(name) = lifecycle_name(key) {
        return Some(name.to_string());
    }
    let info = world.components().get_info(key.component_id())?;
    names.then(|| ShortName(event_type_path(&ComponentInfo::name(info))).to_string())
}

fn component_name(world: &World, names: bool, id: ComponentId) -> Option<String> {
    let info = world.components().get_info(id)?;
    let registered = info.type_id().and_then(|type_id| {
        let registry = world.get_resource::<AppTypeRegistry>()?.read();
        let short = registry
            .get(type_id)?
            .type_info()
            .type_path_table()
            .short_path();
        Some(short.to_string())
    });
    registered.or_else(|| names.then(|| ComponentInfo::name(info).shortname().to_string()))
}

fn lifecycle_name(key: EventKey) -> Option<&'static str> {
    [
        (ADD, "Add"),
        (INSERT, "Insert"),
        (DISCARD, "Discard"),
        (REMOVE, "Remove"),
        (DESPAWN, "Despawn"),
    ]
    .into_iter()
    .find_map(|(lifecycle, name)| (lifecycle == key).then_some(name))
}

fn is_engine_system(path: &str) -> bool {
    let system_crate = crate_of(path);
    (system_crate == "bevy" || system_crate.starts_with("bevy_")) && !is_dynamic_runner(path)
}

/// Whether `path` is the closure [`Observer::with_dynamic_runner`] gives every dynamic observer,
/// whatever code made it.
fn is_dynamic_runner(path: &str) -> bool {
    crate_of(path) == "bevy_ecs" && path.contains("::Observer::with_dynamic_runner::")
}

/// The event type inside the name of the component an event key is registered as, or `name`
/// itself for a key registered some other way.
fn event_type_path(name: &str) -> &str {
    name.split_once("EventWrapperComponent<")
        .filter(|(prefix, _)| prefix.is_empty() || prefix.ends_with("::"))
        .and_then(|(_, rest)| rest.strip_suffix('>'))
        .unwrap_or(name)
}

fn system_short_name(path: &str) -> String {
    const CLOSURE: &str = "::{{closure}}";
    let mut base = path;
    let mut closures = 0;
    while let Some(rest) = base.strip_suffix(CLOSURE) {
        base = rest;
        closures += 1;
    }
    let mut short = ShortName(base).to_string();
    for _ in 0..closures {
        short.push_str(CLOSURE);
    }
    short
}

/// The crate of a type or function path: its first path segment, past any leading `<` or `&`.
fn crate_of(path: &str) -> &str {
    let path = path.trim_start_matches(['<', '&', '*', '(', ' ']);
    let end = path
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(path.len());
    &path[..end]
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::entity_tree::InspectorUi;
    use alloc::format;
    use bevy_ecs::{
        component::Component,
        event::{EntityEvent, Event},
        hierarchy::ChildOf,
        lifecycle::Add,
        name::Name,
        observer::{ObservedBy, On},
    };

    #[derive(Event)]
    pub(crate) struct Explode;

    #[derive(EntityEvent)]
    struct Ping {
        entity: Entity,
    }

    #[derive(Component)]
    struct Health;

    pub(crate) fn on_explode(_: On<Explode>) {}

    fn on_health_added(_: On<Add<Health>>) {}

    fn on_ping(_: On<Ping>) {}

    /// The records of every observer of `world`, read as with or without the `debug` feature.
    pub(crate) fn all_records(world: &World, names: bool) -> Vec<ObserverRecord> {
        records(world, names, |_| true)
    }

    fn record_of(world: &World, names: bool, entity: Entity) -> ObserverRecord {
        let mut records = all_records(world, names);
        records.retain(|record| record.entity == entity);
        records.pop().unwrap()
    }

    /// Spawns a global observer of `Explode`, an observer of `Add<Health>` on an entity named
    /// `Player`, and an observer of `Ping` on three entities named `Bell`, in their sorted order.
    pub(crate) fn spawn_observed(world: &mut World) -> [Entity; 3] {
        let explode = world.add_observer(on_explode).id();
        let player = world.spawn(Name::new("Player")).id();
        world.entity_mut(player).observe(on_health_added);
        let health = world.get::<ObservedBy>(player).unwrap().get()[0];
        let bells: Vec<Entity> = (0..3)
            .map(|i| world.spawn(Name::new(format!("Bell {i}"))).id())
            .collect();
        [explode, health, spawn_watching(world, &bells)]
    }

    fn spawn_watching(world: &mut World, targets: &[Entity]) -> Entity {
        let observer = Observer::new(on_ping).with_entities(targets.iter().copied());
        let observer = world.spawn(observer).id();
        world.flush();
        observer
    }

    #[test]
    fn records_name_the_system_events_component_scope_and_targets() {
        let mut world = World::new();
        let [explode, health, _] = spawn_observed(&mut world);
        let record = record_of(&world, true, explode);
        assert_eq!(record.system.as_deref(), Some("on_explode"));
        assert_eq!(record.events, [Some("Explode".into())]);
        assert!(record.components.is_empty());
        assert_eq!(record.live_targets, None);

        let record = record_of(&world, true, health);
        assert_eq!(record.events, [Some("Add".into())]);
        assert_eq!(record.components, [Some("Health".into())]);
        assert_eq!(record.live_targets, Some(1));
        assert_eq!(record.listed_targets[0].1, "Player");
    }

    #[test]
    fn without_names_only_lifecycle_events_and_labels_are_named() {
        let mut world = World::new();
        let [explode, health, _] = spawn_observed(&mut world);
        let record = record_of(&world, false, health);
        assert_eq!(record.system, None);
        assert_eq!(record.events, [Some("Add".into())]);
        assert_eq!(record.components, [None]);
        assert_eq!(record.listed_targets[0].1, "Player");
        assert_eq!(record.origin, ObserverOrigin::App);
        let record = record_of(&world, false, explode);
        assert_eq!(record.events, [None]);
        assert_eq!(record.origin, ObserverOrigin::App);
    }

    #[test]
    fn only_live_targets_count_and_a_reused_index_does_not() {
        let mut world = World::new();
        let bells: Vec<Entity> = (0..3)
            .map(|i| world.spawn(Name::new(format!("Bell {i}"))).id())
            .collect();
        let observer = spawn_watching(&mut world, &bells);
        let next = Entity::from_index_and_generation(
            bells[1].index(),
            bells[1].generation().after_versions(1),
        );
        world.despawn_no_free(bells[1]).unwrap();
        world.spawn_empty_at(next).unwrap();

        let record = record_of(&world, true, observer);
        assert_eq!(record.live_targets, Some(2));
        let listed: Vec<Entity> = record.listed_targets.iter().map(|(e, _)| *e).collect();
        assert_eq!(listed, [bells[0], bells[2]]);

        let targets: Vec<Entity> = (0..1000).map(|_| world.spawn_empty().id()).collect();
        let observer = spawn_watching(&mut world, &targets);
        let record = record_of(&world, true, observer);
        assert_eq!(record.live_targets, Some(1000));
        assert_eq!(record.listed_targets.len(), MAX_LISTED_TARGETS);
    }

    #[test]
    fn observers_on_or_watching_only_the_inspectors_ui_are_the_inspectors_own() {
        let mut world = World::new();
        let panel = world.spawn(InspectorUi).id();
        let button = world.spawn(ChildOf(panel)).id();
        let app_entity = world.spawn_empty().id();
        let mixed = spawn_watching(&mut world, &[button, app_entity]);
        let on_panel = world.spawn((Observer::new(on_ping), ChildOf(panel))).id();
        world.flush();
        let origin = |world: &World, entity| record_of(world, true, entity).origin;

        assert_eq!(origin(&world, on_panel), ObserverOrigin::Inspector);
        assert_ne!(origin(&world, mixed), ObserverOrigin::Inspector);
        world.despawn(app_entity);
        assert_eq!(origin(&world, mixed), ObserverOrigin::Inspector);
    }

    #[test]
    fn systems_in_bevy_crates_are_the_engines_but_dynamic_observers_are_the_apps() {
        assert!(is_engine_system("bevy::prelude::thing"));
        assert!(is_engine_system(
            "<bevy_app::App as Foo>::build::{{closure}}"
        ));
        assert!(!is_engine_system("bevyish::on_hit"));
        let mut world = World::new();
        let engine = world.add_observer(on_ping).id();
        let dynamic = Observer::with_dynamic_runner(|_, _, _, _, _| {});
        let dynamic = world.spawn(dynamic).id();
        world.flush();
        assert_eq!(
            record_of(&world, true, engine).origin,
            ObserverOrigin::Engine
        );
        assert_eq!(record_of(&world, true, dynamic).origin, ObserverOrigin::App);
    }

    #[test]
    fn names_keep_closures_and_unwrap_registered_event_components() {
        let closure = system_short_name("app::setup::{{closure}}");
        assert_eq!(closure, "setup::{{closure}}");
        let wrapped = "bevy_ecs::event::EventWrapperComponent<app::Explode>";
        assert_eq!(event_type_path(wrapped), "app::Explode");
        let lookalike = "app::MyEventWrapperComponent<Explode>";
        assert_eq!(event_type_path(lookalike), lookalike);
    }
}
