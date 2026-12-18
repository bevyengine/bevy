//! Queries for the entities that have, or do not have, a set of components named in text.
//!
//! In a text such as `Transform Camera3d !Visibility`, each word names a component an entity must
//! have, or after `!` one it must not have. A name is matched against the full type paths of the
//! world's components, first as the whole path, then as its last segments, then as the last
//! segments of a generic type without its arguments. Generic arguments are matched the same way.
//! At each step a match in the same ASCII case is preferred over one in any case.
//!
//! Names come from the type registry, or with the `debug` cargo feature from the component itself.
//! Resources are not components to query. Disabled entities match like any other.

use alloc::{
    collections::BinaryHeap,
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};

use bevy_ecs::{
    component::{ComponentId, ComponentInfo},
    entity::Entity,
    entity_disabling::DefaultQueryFilters,
    hierarchy::ChildOf,
    observer::Observer,
    query::{FilteredAccess, QueryBuilder, QueryState},
    reflect::AppTypeRegistry,
    resource::{IsResource, IS_RESOURCE},
    system::SystemIdMarker,
    world::World,
};
use bevy_platform::collections::{HashMap, HashSet};
use bevy_utils::{prelude::ShortName, DebugName};

use crate::entity_tree::InspectorUi;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct QueryComponents {
    pub(crate) with: Vec<ComponentId>,
    pub(crate) without: Vec<ComponentId>,
}

impl QueryComponents {
    pub(crate) fn parse(world: &World, text: &str) -> Result<Self, Vec<String>> {
        let names = ComponentNames::read(world);
        let mut components = Self::default();
        let mut required = Vec::new();
        let mut problems = Vec::new();
        let mut problem = |line: String| {
            if !problems.contains(&line) {
                problems.push(line);
            }
        };
        for word in words(text) {
            let (name, without) = match word.strip_prefix('!') {
                Some(name) => (name, true),
                None => (word.as_str(), false),
            };
            match names.find(name) {
                Ok(id) if without => components.without.push(id),
                Ok(id) => {
                    components.with.push(id);
                    required.push((id, word.clone()));
                }
                Err(found) if found.is_empty() => {
                    problem(format!("\"{word}\" matches no component"));
                }
                Err(found) => problem(format!("\"{word}\" matches {}", found.join(", "))),
            }
        }
        for (id, name) in required {
            if components.without.contains(&id) {
                problem(format!("\"{name}\" is both required and excluded"));
            }
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        for ids in [&mut components.with, &mut components.without] {
            ids.sort();
            ids.dedup();
        }
        Ok(components)
    }

    pub(crate) fn build(&self, world: &mut World) -> QueryState<Entity> {
        let internal = [
            world.register_component::<IsResource>(),
            world.register_component::<Observer>(),
            world.register_component::<SystemIdMarker>(),
        ];
        let disabling = disabling_components(world);
        let named = |id: &ComponentId| self.with.contains(id) || self.without.contains(id);
        let mut builder = QueryBuilder::<Entity>::new(world);
        for id in &self.with {
            builder.with_id(*id);
        }
        for id in &self.without {
            builder.without_id(*id);
        }
        for id in internal.iter().filter(|id| !named(id)) {
            builder.without_id(*id);
        }
        // Default query filters leave out a disabling component the query already accesses.
        // Accessing it here lists disabled entities unless the component is named.
        for id in disabling.iter().filter(|id| !named(id)) {
            let mut allowed = FilteredAccess::default();
            allowed.access_mut().add_archetypal(*id);
            builder.extend_access(allowed);
        }
        builder.build()
    }
}

pub(crate) fn disabling_components(world: &World) -> Vec<ComponentId> {
    world
        .get_resource::<DefaultQueryFilters>()
        .map(|filters| filters.disabling_ids().collect())
        .unwrap_or_default()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EntityMatches {
    pub(crate) entities: Vec<Entity>,
    pub(crate) total: usize,
}

pub(crate) fn matching_entities(
    world: &World,
    query: &mut QueryState<Entity>,
    limit: usize,
) -> EntityMatches {
    let mut parents = HashMap::default();
    let mut lowest = BinaryHeap::with_capacity(limit.min(world.entities().len() as usize));
    let mut total = 0;
    for entity in query.iter(world) {
        if is_inspector_ui(world, entity, &mut parents) {
            continue;
        }
        total += 1;
        let key = (entity.index_u32(), entity);
        if lowest.len() < limit {
            lowest.push(key);
        } else if lowest.peek().is_some_and(|highest| key < *highest) {
            lowest.pop();
            lowest.push(key);
        }
    }
    let entities = lowest.into_sorted_vec().into_iter();
    EntityMatches {
        entities: entities.map(|(_, entity)| entity).collect(),
        total,
    }
}

fn is_inspector_ui(world: &World, entity: Entity, parents: &mut HashMap<Entity, bool>) -> bool {
    let Ok(entity) = world.get_entity(entity) else {
        return false;
    };
    if entity.contains::<InspectorUi>() {
        return true;
    }
    let mut visited = Vec::new();
    let mut parent = entity.get::<ChildOf>().map(ChildOf::parent);
    let answer = loop {
        let Some(current) = parent else {
            break false;
        };
        if let Some(known) = parents.get(&current) {
            break *known;
        }
        visited.push(current);
        let Ok(current) = world.get_entity(current) else {
            break false;
        };
        if current.contains::<InspectorUi>() {
            break true;
        }
        parent = current.get::<ChildOf>().map(ChildOf::parent);
    };
    for entity in visited {
        parents.insert(entity, answer);
    }
    answer
}

fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut depth = 0usize;
    for c in text.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            c if c.is_whitespace() && depth == 0 => {
                if !word.is_empty() {
                    words.push(core::mem::take(&mut word));
                }
                continue;
            }
            _ => {}
        }
        word.push(c);
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

#[derive(Debug, PartialEq, Eq)]
struct TypeName {
    segments: Vec<String>,
    args: Vec<TypeName>,
}

impl TypeName {
    fn parse(text: &str) -> Option<Self> {
        let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        Self::parse_compact(&text)
    }

    fn parse_compact(text: &str) -> Option<Self> {
        let is_path_char = |c: char| c.is_alphanumeric() || c == '_' || c == ':';
        if text.is_empty() {
            return None;
        }
        if !text.starts_with(is_path_char) || text.starts_with(':') {
            let segments = vec![text.to_string()];
            return Some(Self {
                segments,
                args: Vec::new(),
            });
        }
        let (base, args) = match text.find('<') {
            Some(open) => (&text[..open], Some(text[open + 1..].strip_suffix('>')?)),
            None => (text, None),
        };
        if !base.chars().all(is_path_char) {
            return None;
        }
        let segments = base.split("::").map(|segment| {
            let segment = (!segment.is_empty()).then_some(segment)?;
            Some(segment.to_string())
        });
        let args = args.map_or(Vec::new(), split_args).into_iter();
        Some(Self {
            segments: segments.collect::<Option<_>>()?,
            args: args.map(Self::parse_compact).collect::<Option<_>>()?,
        })
    }

    fn matches(&self, full: &Self, tail: bool, fold: bool, base_only: bool) -> bool {
        let same = |a: &String, b: &String| match fold {
            true => a.eq_ignore_ascii_case(b),
            false => a == b,
        };
        let Some(skip) = full.segments.len().checked_sub(self.segments.len()) else {
            return false;
        };
        let segments_match = (tail || skip == 0)
            && self
                .segments
                .iter()
                .zip(&full.segments[skip..])
                .all(|(a, b)| same(a, b));
        let args_match = match base_only {
            true => self.args.is_empty() && !full.args.is_empty(),
            false => {
                self.args.len() == full.args.len()
                    && (self.args.iter().zip(&full.args))
                        .all(|(a, b)| a.matches(b, tail, fold, false))
            }
        };
        segments_match && args_match
    }
}

fn split_args(text: &str) -> Vec<&str> {
    let mut args = Vec::new();
    let (mut depth, mut start) = (0usize, 0);
    for (i, c) in text.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                args.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    args.push(&text[start..]);
    args
}

struct NamedComponent {
    id: ComponentId,
    path: String,
    name: TypeName,
}

struct ComponentNames(Vec<NamedComponent>);

impl ComponentNames {
    fn read(world: &World) -> Self {
        let components = world.components().iter_registered();
        Self(
            components
                .filter(|(_, info)| queryable(info))
                .filter_map(|(id, info)| {
                    let path = component_path(world, info)?;
                    let name = TypeName::parse(&path)?;
                    Some(NamedComponent { id, path, name })
                })
                .collect(),
        )
    }

    fn find(&self, name: &str) -> Result<ComponentId, Vec<String>> {
        let Some(typed) = TypeName::parse(name) else {
            return Err(Vec::new());
        };
        for (tail, base_only) in [(false, false), (true, false), (true, true)] {
            for fold in [false, true] {
                let found: Vec<&NamedComponent> = (self.0.iter())
                    .filter(|component| typed.matches(&component.name, tail, fold, base_only))
                    .collect();
                match found[..] {
                    [] => {}
                    [component] => return Ok(component.id),
                    _ => return Err(display_names(&found)),
                }
            }
        }
        Err(Vec::new())
    }
}

fn display_names(found: &[&NamedComponent]) -> Vec<String> {
    let short: Vec<String> = (found.iter())
        .map(|component| ShortName(&component.path).to_string())
        .collect();
    let distinct = short.iter().collect::<HashSet<_>>().len() == short.len();
    let mut names = match distinct {
        true => short,
        false => found
            .iter()
            .map(|component| component.path.clone())
            .collect(),
    };
    names.sort();
    names.dedup();
    names
}

fn queryable(info: &ComponentInfo) -> bool {
    info.is_send_and_sync()
        && !info
            .required_components()
            .iter_ids()
            .any(|id| id == IS_RESOURCE)
}

fn component_path(world: &World, info: &ComponentInfo) -> Option<String> {
    let registered = info.type_id().and_then(|type_id| {
        let registry = world.get_resource::<AppTypeRegistry>()?.read();
        let path = registry.get(type_id)?.type_info().type_path_table().path();
        Some(path.to_string())
    });
    registered.or_else(|| DebugName::ENABLED.then(|| ComponentInfo::name(info).to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::{component::Component, entity_disabling::Disabled, resource::Resource};

    #[derive(Component)]
    struct Health;

    #[derive(Component)]
    struct Armor;

    #[derive(Component)]
    #[component(storage = "SparseSet")]
    struct Stunned;

    #[derive(Component)]
    struct Tagged<A: Send + Sync + 'static, B: Send + Sync + 'static>(A, B);

    #[derive(Component)]
    struct Wrap<T: Send + Sync + 'static>(T);

    #[derive(Component)]
    struct HPBar;

    #[derive(Component)]
    struct HpBar;

    mod probe {
        pub struct Inner;
    }

    mod other {
        #[derive(bevy_ecs::component::Component)]
        pub struct Health;
    }

    #[derive(Resource)]
    struct Score;

    fn parse(world: &World, text: &str) -> Result<QueryComponents, Vec<String>> {
        QueryComponents::parse(world, text)
    }

    fn with(world: &World, text: &str) -> Vec<ComponentId> {
        parse(world, text).unwrap().with
    }

    fn query(world: &mut World, text: &str, limit: usize) -> EntityMatches {
        let mut state = parse(world, text).unwrap().build(world);
        matching_entities(world, &mut state, limit)
    }

    #[test]
    fn words_split_on_whitespace_outside_angle_brackets() {
        let words = words("  Transform  !Visibility\tTagged<u8, u32> ");
        assert_eq!(words, ["Transform", "!Visibility", "Tagged<u8, u32>"]);
    }

    #[test]
    fn names_resolve_ignoring_case_and_spaces_and_a_bang_means_without() {
        let mut world = World::new();
        let health = world.register_component::<Health>();
        let armor = world.register_component::<Armor>();
        let tagged = world.register_component::<Tagged<u8, u32>>();
        let parsed = parse(&world, "hEALTH !armor tagged<u8,u32> Health").unwrap();
        let mut with = vec![health, tagged];
        with.sort();
        assert_eq!(parsed.with, with);
        assert_eq!(parsed.without, [armor]);
        assert_eq!(parse(&world, "").unwrap(), QueryComponents::default());
    }

    #[test]
    fn two_components_with_one_short_name_need_a_path() {
        let mut world = World::new();
        let health = world.register_component::<Health>();
        let other = world.register_component::<other::Health>();
        let Err(problems) = parse(&world, "health") else {
            panic!("expected the name to be ambiguous");
        };
        assert_eq!(problems.len(), 1);
        assert!(problems[0].starts_with("\"health\" matches "));
        assert!(problems[0].contains("tests::other::Health"));
        assert_eq!(with(&world, "other::Health"), [other]);
        assert_eq!(with(&world, "tests::Health"), [health]);
    }

    #[test]
    fn a_name_in_the_same_case_wins_over_one_in_another_case() {
        let mut world = World::new();
        let upper = world.register_component::<HPBar>();
        let mixed = world.register_component::<HpBar>();
        assert_eq!(with(&world, "HPBar"), [upper]);
        assert_eq!(with(&world, "HpBar"), [mixed]);
        let expected = "\"hpbar\" matches HPBar, HpBar";
        assert_eq!(parse(&world, "hpbar"), Err(vec![expected.into()]));
    }

    #[test]
    fn generic_arguments_match_by_short_name_or_path_and_a_base_name_lists_them() {
        let mut world = World::new();
        let inner = world.register_component::<Wrap<probe::Inner>>();
        let byte = world.register_component::<Wrap<u8>>();
        assert_eq!(with(&world, "Wrap<Inner>"), [inner]);
        assert_eq!(with(&world, "Wrap<probe::Inner>"), [inner]);
        assert_eq!(with(&world, "wrap<U8>"), [byte]);
        let expected = "\"Wrap\" matches Wrap<Inner>, Wrap<u8>";
        assert_eq!(parse(&world, "Wrap"), Err(vec![expected.into()]));
        let expected = "\"Inner>\" matches no component";
        assert_eq!(parse(&world, "Inner>"), Err(vec![expected.into()]));
        let expected = "\"Inner\" matches no component";
        assert_eq!(parse(&world, "Inner"), Err(vec![expected.into()]));
    }

    #[test]
    fn unknown_names_resources_and_contradictions_are_problems_listed_once() {
        let mut world = World::new();
        world.register_component::<Health>();
        world.insert_resource(Score);
        let problems = [
            "\"!Zebra\" matches no component",
            "\"Score\" matches no component",
            "\"!\" matches no component",
            "\"Health\" is both required and excluded",
        ];
        let text = "Health !Zebra Score !Zebra ! !health";
        assert_eq!(
            parse(&world, text),
            Err(problems.map(String::from).to_vec())
        );
    }

    #[test]
    fn the_query_keeps_entities_with_and_without_components_sorted_by_index() {
        let mut world = World::new();
        let a = world.spawn((Health, Armor)).id();
        let b = world.spawn(Health).id();
        let c = world.spawn((Health, Stunned)).id();
        world.spawn(Armor);
        let d = world.spawn((Health, Armor, Stunned)).id();

        assert_eq!(query(&mut world, "Health", 10).entities, [a, b, c, d]);
        assert_eq!(query(&mut world, "Health !Armor", 10).entities, [b, c]);
        assert_eq!(query(&mut world, "Stunned armor", 10).entities, [d]);
    }

    #[test]
    fn matches_past_the_limit_are_counted_and_the_lowest_indices_kept() {
        let mut world = World::new();
        let spawned: Vec<Entity> = (0..20).map(|_| world.spawn(Health).id()).collect();
        world.despawn(spawned[3]);
        let late = world.spawn((Health, Armor)).id();
        let matches = query(&mut world, "Health", 5);
        assert_eq!(matches.total, 20);
        let mut expected: Vec<Entity> = spawned.iter().copied().chain([late]).collect();
        expected.retain(|entity| *entity != spawned[3]);
        expected.sort_by_key(|entity| entity.index_u32());
        expected.truncate(5);
        assert_eq!(matches.entities, expected);
        assert_eq!(query(&mut world, "Health", 0).total, 20);
    }

    #[test]
    fn bookkeeping_and_inspector_entities_are_left_out_unless_named() {
        let mut world = World::new();
        world.register_component::<Armor>();
        let plain = world.spawn(Health).id();
        let panel = world.spawn(InspectorUi).id();
        let row = world.spawn((Health, ChildOf(panel))).id();
        world.spawn((Health, ChildOf(row)));
        let system = world.register_system(|| {}).entity();
        world.insert_resource(Score);
        let score = world.resource_entity::<Score>().unwrap();
        let observer = world
            .add_observer(|_: bevy_ecs::observer::On<bevy_ecs::lifecycle::Add<Armor>>| {})
            .id();
        world.flush();

        let matches = query(&mut world, "Health", 100);
        assert_eq!((matches.entities, matches.total), (vec![plain], 1));
        let listed = |world: &mut World, text| query(world, text, 100).entities;
        assert!(listed(&mut world, "IsResource").contains(&score));
        assert!(listed(&mut world, "Observer").contains(&observer));
        assert_eq!(listed(&mut world, "SystemIdMarker"), [system]);
    }

    #[test]
    fn disabled_entities_match_unless_excluded_by_name() {
        let mut world = World::new();
        let active = world.spawn(Health).id();
        let disabled = world.spawn((Health, Disabled)).id();
        assert_eq!(query(&mut world, "Health", 10).entities, [active, disabled]);
        assert_eq!(query(&mut world, "Health !Disabled", 10).entities, [active]);
        assert_eq!(
            query(&mut world, "Health Disabled", 10).entities,
            [disabled]
        );
    }

    #[test]
    fn a_query_built_once_follows_spawns_into_new_archetypes() {
        let mut world = World::new();
        let first = world.spawn(Health).id();
        let mut state = parse(&world, "Health").unwrap().build(&mut world);
        assert_eq!(matching_entities(&world, &mut state, 10).entities, [first]);
        let second = world.spawn((Health, Stunned)).id();
        let matches = matching_entities(&world, &mut state, 10);
        assert_eq!(matches.entities, [first, second]);
    }
}
