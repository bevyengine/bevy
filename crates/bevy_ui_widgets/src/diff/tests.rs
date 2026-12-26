use super::*;
use alloc::{format, string::String, vec};
use bevy_app::{App, PostUpdate, TaskPoolPlugin, Update};
use bevy_asset::AssetPlugin;
use bevy_ecs::system::RunSystemOnce;
use bevy_platform::collections::HashMap;
use bevy_scene::ScenePlugin;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    id: u32,
    label: String,
}

impl Item {
    fn new(id: u32, label: &str) -> Self {
        Self {
            id,
            label: label.into(),
        }
    }
}

impl DiffItem for Item {
    type Id = u32;

    fn id(&self) -> &Self::Id {
        &self.id
    }

    fn content_eq(&self, other: &Self) -> bool {
        self.label == other.label
    }
}

#[derive(Resource, Default)]
struct ItemsA(Vec<Item>);

#[derive(Resource, Default)]
struct ItemsB(Vec<Item>);

#[derive(Component, Default, Clone)]
#[require(DiffSlot)]
struct SlotA;

#[derive(Component, Default, Clone)]
#[require(DiffSlot)]
struct SlotB;

#[derive(Component, Debug, PartialEq, Eq)]
struct Tag(&'static str);

#[derive(Component)]
struct Pinned;

fn item_scene(item: &Item) -> impl Scene + use<> {
    let name = format!("item-{}", item.id);
    bsn! {
        Name(name)
    }
}

fn test_app() -> App {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<ItemsA>()
    .add_systems(
        Update,
        (
            (|items: Res<ItemsA>| items.0.clone()).pipe(run_diff::<SlotA, Item>()),
            apply_diff::<SlotA>().with_scene(item_scene),
        )
            .chain(),
    );
    app
}

fn describe_children(world: &World, parent: Entity) -> Vec<String> {
    world
        .get::<Children>(parent)
        .map(|children| {
            children
                .iter()
                .map(|e| {
                    if let Some(tag) = world.get::<Tag>(e) {
                        tag.0.into()
                    } else if let Some(data) = world.get::<DiffData<Item>>(e) {
                        format!("{}:{}", data.id, data.label)
                    } else if world.get::<DiffSlot>(e).is_some() {
                        "slot".into()
                    } else {
                        "other".into()
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn preserves_static_header_and_footer_across_all_diff_ops() {
    let mut app = test_app();
    let container = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((Tag("header"), ChildOf(container)));
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();
    app.world_mut().spawn((Tag("footer"), ChildOf(container)));

    app.world_mut().resource_mut::<ItemsA>().0 =
        vec![Item::new(1, "a"), Item::new(2, "b"), Item::new(3, "c")];
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["header", "slot", "1:a", "2:b", "3:c", "footer"]
    );

    let rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    let (row2, row3) = (rows[1], rows[2]);
    app.world_mut().entity_mut(row2).insert(Pinned);
    app.world_mut().entity_mut(row3).insert(Pinned);

    // 1 removed, 3 moved (unchanged), 4 inserted, 2 updated.
    app.world_mut().resource_mut::<ItemsA>().0 =
        vec![Item::new(3, "c"), Item::new(4, "d"), Item::new(2, "B")];
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["header", "slot", "3:c", "4:d", "2:B", "footer"]
    );
    let rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();

    // Moved-but-unchanged rows keep their entity and state.
    assert_eq!(rows[0], row3);
    assert!(app.world().entity(row3).contains::<Pinned>());

    // Updated rows are respawned from the template, losing per-row state.
    assert_ne!(rows[2], row2);
    assert!(app.world().get_entity(row2).is_err());
    assert!(!app.world().entity(rows[2]).contains::<Pinned>());

    app.world_mut().resource_mut::<ItemsA>().0.clear();
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["header", "slot", "footer"]
    );

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(9, "z")];
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["header", "slot", "9:z", "footer"]
    );
}

#[test]
fn multiple_slots_in_one_container_stay_isolated() {
    let mut app = test_app();
    app.init_resource::<ItemsB>();
    let feed_b = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
    app.add_systems(
        Update,
        (
            (|items: Res<ItemsB>| items.0.clone()).pipe(run_diff_feed::<Item>(feed_b)),
            apply_diff::<SlotB>().with_scene(item_scene),
        )
            .chain(),
    );
    let container = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((Tag("header"), ChildOf(container)));
    app.world_mut().spawn((SlotA, ChildOf(container)));
    app.world_mut().spawn((Tag("divider"), ChildOf(container)));
    app.world_mut()
        .spawn((SlotB, DiffSource(feed_b), ChildOf(container)));
    app.world_mut().spawn((Tag("footer"), ChildOf(container)));

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a1"), Item::new(2, "a2")];
    app.world_mut().resource_mut::<ItemsB>().0 = vec![Item::new(10, "b1")];
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["header", "slot", "1:a1", "2:a2", "divider", "slot", "10:b1", "footer"]
    );

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(2, "a2"), Item::new(1, "a1")];
    app.world_mut().resource_mut::<ItemsB>().0 = vec![Item::new(11, "b2"), Item::new(10, "b1")];
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["header", "slot", "2:a2", "1:a1", "divider", "slot", "11:b2", "10:b1", "footer"]
    );
}

#[test]
fn despawning_slot_cleans_up_its_rows_only() {
    let mut app = test_app();
    let container = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((Tag("header"), ChildOf(container)));
    let slot_a = app.world_mut().spawn((SlotA, ChildOf(container))).id();
    app.world_mut().spawn((Tag("footer"), ChildOf(container)));

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["header", "slot", "1:a", "2:b", "footer"]
    );

    app.world_mut().despawn(slot_a);
    app.world_mut().flush();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["header", "footer"]
    );
}

#[test]
fn late_spawned_second_slot_populates_even_when_unchanged() {
    let mut app = test_app();
    let c1 = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((SlotA, ChildOf(c1)));

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
    app.update();
    assert_eq!(
        describe_children(app.world(), c1),
        vec!["slot", "1:a", "2:b"]
    );

    let c2 = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((Tag("h"), ChildOf(c2)));
    app.world_mut().spawn((SlotA, ChildOf(c2)));
    app.world_mut().spawn((Tag("f"), ChildOf(c2)));
    app.update();

    assert_eq!(
        describe_children(app.world(), c2),
        vec!["h", "slot", "1:a", "2:b", "f"]
    );
}

#[test]
fn reparenting_slot_resets_rows_into_new_container() {
    let mut app = test_app();
    let c1 = app.world_mut().spawn_empty().id();
    let c2 = app.world_mut().spawn_empty().id();
    let slot = app.world_mut().spawn((SlotA, ChildOf(c1))).id();
    app.world_mut().spawn((Tag("f"), ChildOf(c2)));

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
    app.update();
    assert_eq!(
        describe_children(app.world(), c1),
        vec!["slot", "1:a", "2:b"]
    );
    let before_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();

    app.world_mut().entity_mut(slot).insert(ChildOf(c2));
    app.update();
    assert!(describe_children(app.world(), c1).is_empty());
    assert_eq!(
        describe_children(app.world(), c2),
        vec!["f", "slot", "1:a", "2:b"]
    );
    // Reparenting performs a full reset: old rows are despawned and fresh rows populate `c2`.
    for row in before_rows {
        assert!(app.world().get_entity(row).is_err());
    }
}

#[test]
fn randomized_transitions_match_expected_order_and_data() {
    let mut app = test_app();
    let container = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((Tag("header"), ChildOf(container)));
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();
    app.world_mut().spawn((Tag("footer"), ChildOf(container)));

    let mut seed: u64 = 0x1234_5678_9abc_def0;
    let mut next_rand = || -> u64 {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed >> 33
    };

    let mut prev_rows_by_id: HashMap<u32, (Entity, String)> = HashMap::new();

    for step in 0..80 {
        let len = (next_rand() % 16) as usize;
        let mut ids: Vec<u32> = (0..20).collect();
        for i in (1..ids.len()).rev() {
            let j = (next_rand() as usize) % (i + 1);
            ids.swap(i, j);
        }
        ids.truncate(len);

        let items: Vec<Item> = ids
            .into_iter()
            .map(|id| Item::new(id, &format!("v{}", (next_rand() % 4) + (step % 2))))
            .collect();

        app.world_mut().resource_mut::<ItemsA>().0 = items.clone();
        app.update();

        let mut expected = vec![String::from("header"), String::from("slot")];
        for item in &items {
            expected.push(format!("{}:{}", item.id, item.label));
        }
        expected.push(String::from("footer"));
        assert_eq!(describe_children(app.world(), container), expected);

        let rows = app.world().get::<DiffSlot>(slot).unwrap().rows();
        assert_eq!(rows.len(), items.len());
        let mut cur_rows_by_id = HashMap::new();
        for (item, &entity) in items.iter().zip(rows.iter()) {
            if let Some((prev_entity, prev_label)) = prev_rows_by_id.get(&item.id) {
                if *prev_label != item.label {
                    assert_ne!(entity, *prev_entity, "updated row should be respawned");
                    assert!(app.world().get_entity(*prev_entity).is_err());
                } else {
                    assert_eq!(entity, *prev_entity, "survivor entity should be preserved");
                }
            }
            cur_rows_by_id.insert(item.id, (entity, item.label.clone()));
        }
        prev_rows_by_id = cur_rows_by_id;
    }
}

#[derive(Component)]
#[relationship(relationship_target = Members)]
struct MemberOf(Entity);

#[derive(Component)]
#[relationship_target(relationship = MemberOf)]
struct Members(Vec<Entity>);

#[derive(Component, Default, Clone)]
#[require(DiffSlot<MemberOf>)]
struct CustomSlot;

#[test]
fn custom_relationship_slot_splices_and_cleans_up() {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<ItemsA>()
    .add_systems(
        Update,
        (
            (|items: Res<ItemsA>| items.0.clone()).pipe(run_diff::<CustomSlot, Item>()),
            apply_diff::<CustomSlot>()
                .with_related::<MemberOf>()
                .with_scene(item_scene),
        )
            .chain(),
    );

    let group = app.world_mut().spawn_empty().id();
    let header = app.world_mut().spawn((Tag("h"), MemberOf(group))).id();
    let slot = app.world_mut().spawn((CustomSlot, MemberOf(group))).id();
    let footer = app.world_mut().spawn((Tag("f"), MemberOf(group))).id();

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
    app.update();

    let members = app.world().get::<Members>(group).unwrap();
    let rows = app.world().get::<DiffSlot<MemberOf>>(slot).unwrap().rows();
    assert_eq!(
        members.collection(),
        &[header, slot, rows[0], rows[1], footer]
    );

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(2, "b"), Item::new(1, "a")];
    app.update();
    let members = app.world().get::<Members>(group).unwrap();
    let rows = app.world().get::<DiffSlot<MemberOf>>(slot).unwrap().rows();
    assert_eq!(
        members.collection(),
        &[header, slot, rows[0], rows[1], footer]
    );

    app.world_mut().despawn(slot);
    app.world_mut().flush();
    let members = app.world().get::<Members>(group).unwrap();
    assert_eq!(members.collection(), &[header, footer]);
}

#[test]
fn custom_handler_updates_and_tracks_moves() {
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Card {
        id: u32,
        value: u32,
    }

    impl DiffItem for Card {
        type Id = u32;
        fn id(&self) -> &u32 {
            &self.id
        }
        fn content_eq(&self, other: &Self) -> bool {
            self.value == other.value
        }
    }

    #[derive(Component)]
    struct MovedMarker;

    struct CardHandler;

    impl DiffHandler<Card> for CardHandler {
        fn apply(&mut self, world: &mut World, ctx: &mut DiffContext<'_, Card>) {
            let Some(ops) = ctx.ops else {
                world
                    .entity_mut(ctx.target)
                    .despawn_related_entities::<Children>(ctx.rows);
                ctx.rows.clear();
                for card in ctx.items {
                    let name = format!("card-{}-{}", card.id, card.value);
                    let e = world
                        .spawn((
                            Name::new(name),
                            ChildOf(ctx.target),
                            DiffData::new(card.clone()),
                        ))
                        .id();
                    ctx.rows.push(e);
                }
                splice_after_anchor::<ChildOf>(world, ctx.target, ctx.anchor, ctx.rows);
                return;
            };

            let old_rows = core::mem::take(ctx.rows);
            let mut old: Vec<Option<Entity>> = old_rows.into_iter().map(Some).collect();
            let mut next: Vec<Option<Entity>> = vec![None; ctx.items.len()];
            let mut to_remove = Vec::new();
            for &op in ops {
                match op {
                    DiffOp::Remove { old_index } => {
                        if let Some(e) = old[old_index].take() {
                            to_remove.push(e);
                        }
                    }
                    DiffOp::Move {
                        old_index,
                        new_index,
                    } => {
                        if let Some(e) = old[old_index].take() {
                            world.entity_mut(e).insert(MovedMarker);
                            next[new_index] = Some(e);
                        }
                    }
                    DiffOp::Insert { new_index } => {
                        let card = &ctx.items[new_index];
                        let name = format!("card-{}-{}", card.id, card.value);
                        let e = world
                            .spawn((
                                Name::new(name),
                                ChildOf(ctx.target),
                                DiffData::new(card.clone()),
                            ))
                            .id();
                        next[new_index] = Some(e);
                    }
                    DiffOp::Update { .. } => {}
                }
            }
            world
                .entity_mut(ctx.target)
                .despawn_related_entities::<Children>(&to_remove);

            let mut unmoved = old.into_iter().flatten();
            for entry in &mut next {
                if entry.is_none() {
                    *entry = unmoved.next();
                }
            }
            *ctx.rows = next.into_iter().flatten().collect();

            for &op in ops {
                if let DiffOp::Update { new_index } = op {
                    let entity = ctx.rows[new_index];
                    let card = &ctx.items[new_index];
                    let prev_name = world.get::<Name>(entity).map(Name::as_str).unwrap_or("");
                    let next_name = format!("{prev_name}->{}", card.value);
                    world.entity_mut(entity).insert(Name::new(next_name));
                    if let Some(mut data) = world.get_mut::<DiffData<Card>>(entity) {
                        data.set(card.clone());
                    }
                }
            }
            splice_after_anchor::<ChildOf>(world, ctx.target, ctx.anchor, ctx.rows);
        }
    }

    #[derive(Resource, Default)]
    struct Cards(Vec<Card>);

    #[derive(Component, Default, Clone)]
    #[require(DiffSlot)]
    struct CardSlot;

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<Cards>()
    .add_systems(
        Update,
        (
            from_resource(|c: &Cards| c.0.clone()).pipe(run_diff::<CardSlot, Card>()),
            apply_diff::<CardSlot>().with_handler(CardHandler),
        )
            .chain(),
    );

    let container = app.world_mut().spawn_empty().id();
    let slot = app.world_mut().spawn((CardSlot, ChildOf(container))).id();

    app.world_mut().resource_mut::<Cards>().0 = vec![
        Card { id: 1, value: 10 },
        Card { id: 2, value: 20 },
        Card { id: 3, value: 30 },
    ];
    app.update();
    let initial_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();

    // Update id=1 value in-place, move id=3 to front
    app.world_mut().resource_mut::<Cards>().0 = vec![
        Card { id: 3, value: 30 },
        Card { id: 1, value: 11 },
        Card { id: 2, value: 20 },
    ];
    app.update();
    let next_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();

    assert_eq!(next_rows[0], initial_rows[2]);
    assert!(app.world().entity(next_rows[0]).contains::<MovedMarker>());
    assert_eq!(next_rows[1], initial_rows[0]);
    assert_eq!(next_rows[2], initial_rows[1]);
    assert_eq!(
        app.world()
            .get::<DiffData<Card>>(next_rows[1])
            .unwrap()
            .value,
        11
    );
    assert_eq!(
        app.world().get::<Name>(next_rows[1]).unwrap().as_str(),
        "card-1-10->11"
    );
    assert_eq!(
        app.world()
            .get::<Children>(container)
            .unwrap()
            .iter()
            .collect::<Vec<_>>(),
        vec![slot, next_rows[0], next_rows[1], next_rows[2]]
    );
}

#[test]
fn decoupled_post_update_and_one_shot_coalescing() {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<ItemsA>()
    .add_systems(PostUpdate, apply_diff::<SlotA>().with_scene(item_scene));

    let container = app.world_mut().spawn_empty().id();
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();

    // First one-shot diff
    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
    app.world_mut()
        .run_system_once(
            from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<SlotA, Item>()),
        )
        .unwrap();
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "1:a", "2:b"]
    );
    let row2 = app.world().get::<DiffSlot>(slot).unwrap().rows()[1];

    // Two consecutive one-shot diffs before apply_diff runs in PostUpdate:
    // slot-level diffing diffs the slot's last applied snapshot ([1:a, 2:b]) against the
    // latest snapshot ([2:B, 4:d]). Item 2 is respawned because its content changed.
    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(3, "c")];
    app.world_mut()
        .run_system_once(
            from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<SlotA, Item>()),
        )
        .unwrap();
    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(2, "B"), Item::new(4, "d")];
    app.world_mut()
        .run_system_once(
            from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<SlotA, Item>()),
        )
        .unwrap();
    app.update();

    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "2:B", "4:d"]
    );
    let after_coalesce_row = app.world().get::<DiffSlot>(slot).unwrap().rows()[0];
    assert_ne!(after_coalesce_row, row2);
    assert!(app.world().get_entity(row2).is_err());

    // Explicit reset respawns rows cleanly on the same frame without re-running run_diff
    app.world_mut().get_mut::<DiffSlot>(slot).unwrap().reset();
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "2:B", "4:d"]
    );
    assert_ne!(
        app.world().get::<DiffSlot>(slot).unwrap().rows()[0],
        after_coalesce_row
    );
}

#[test]
fn late_parented_slot_populates_from_saved_feed() {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<ItemsA>()
    .add_systems(PostUpdate, apply_diff::<SlotA>().with_scene(item_scene));

    let container = app.world_mut().spawn_empty().id();
    let slot = app.world_mut().spawn(SlotA).id();
    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
    app.world_mut()
        .run_system_once(
            from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<SlotA, Item>()),
        )
        .unwrap();
    app.update();
    assert!(app.world().get::<DiffSlot>(slot).unwrap().rows().is_empty());

    // Parent slot on the next frame without re-running run_diff
    app.world_mut().entity_mut(slot).insert(ChildOf(container));
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "1:a", "2:b"]
    );
}

#[test]
fn shared_feed_drives_multiple_templates() {
    fn alt_scene(item: &Item) -> impl Scene + use<> {
        let name = format!("alt-{}", item.id);
        bsn! {
            Name(name)
        }
    }

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<ItemsA>();

    let feed = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
    app.add_systems(
        Update,
        from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff_feed::<Item>(feed)),
    )
    .add_systems(
        PostUpdate,
        (
            apply_diff::<SlotA>().with_scene(item_scene),
            apply_diff::<SlotB>().with_scene(alt_scene),
        ),
    );

    let c_a = app.world_mut().spawn_empty().id();
    let slot_a = app
        .world_mut()
        .spawn((SlotA, DiffSource(feed), ChildOf(c_a)))
        .id();
    let c_b = app.world_mut().spawn_empty().id();
    let slot_b = app
        .world_mut()
        .spawn((SlotB, DiffSource(feed), ChildOf(c_b)))
        .id();

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
    app.update();

    let rows_a = app.world().get::<DiffSlot>(slot_a).unwrap().rows();
    let rows_b = app.world().get::<DiffSlot>(slot_b).unwrap().rows();
    assert_eq!(rows_a.len(), 2);
    assert_eq!(rows_b.len(), 2);
    assert_eq!(
        app.world().get::<Name>(rows_a[0]).unwrap().as_str(),
        "item-1"
    );
    assert_eq!(
        app.world().get::<Name>(rows_b[0]).unwrap().as_str(),
        "alt-1"
    );
}

#[test]
fn dynamic_feed_subscription_and_switch() {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<ItemsA>()
    .init_resource::<ItemsB>()
    .add_systems(PostUpdate, apply_diff::<DiffSlot>().with_scene(item_scene));

    // Dynamically spawn two feeds mid-execution with zero marker types
    let feed_a = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
    let sys_a = app.world_mut().register_system(
        from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff_feed::<Item>(feed_a)),
    );

    let feed_b = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
    let sys_b = app.world_mut().register_system(
        from_resource(|items: &ItemsB| items.0.clone()).pipe(run_diff_feed::<Item>(feed_b)),
    );

    // Publish to both feeds BEFORE the slot even exists (tests late subscriber!)
    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a1"), Item::new(2, "a2")];
    app.world_mut().run_system(sys_a).unwrap();
    app.world_mut().resource_mut::<ItemsB>().0 = vec![Item::new(2, "b2"), Item::new(3, "b3")];
    app.world_mut().run_system(sys_b).unwrap();

    // Spawn slot subscribed to feed_a — populates immediately without re-running sys_a
    let container = app.world_mut().spawn_empty().id();
    let slot = app
        .world_mut()
        .spawn((
            DiffSlot::<ChildOf>::default(),
            DiffSource(feed_a),
            ChildOf(container),
        ))
        .id();
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "1:a1", "2:a2"]
    );
    let row2 = app.world().get::<DiffSlot>(slot).unwrap().rows()[1];

    // Switch subscription to feed_b at runtime: diffs feed_a's snapshot against feed_b's items.
    // Item 2 is respawned here because its content changed from "a2" to "b2".
    app.world_mut().entity_mut(slot).insert(DiffSource(feed_b));
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "2:b2", "3:b3"]
    );
    assert!(app.world().get_entity(row2).is_err());
}

#[test]
fn removing_diff_source_or_relationship_reconciles_without_feed_changes() {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<ItemsA>()
    .init_resource::<ItemsB>()
    .add_systems(
        Update,
        (
            from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<SlotA, Item>()),
            apply_diff::<SlotA>().with_scene(item_scene),
        )
            .chain(),
    );

    let custom_feed = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
    let custom_sys = app.world_mut().register_system(
        from_resource(|items: &ItemsB| items.0.clone()).pipe(run_diff_feed::<Item>(custom_feed)),
    );

    let container = app.world_mut().spawn_empty().id();
    let slot = app
        .world_mut()
        .spawn((SlotA, ChildOf(container), DiffSource(custom_feed)))
        .id();

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "default")];
    app.world_mut().resource_mut::<ItemsB>().0 = vec![Item::new(2, "custom")];
    app.world_mut().run_system(custom_sys).unwrap();
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "2:custom"]
    );

    // 1. Removing DiffSource without any feed changing falls back to DefaultDiffFeed immediately
    app.world_mut().entity_mut(slot).remove::<DiffSource>();
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "1:default"]
    );

    // 2. Re-attach DiffSource, then despawn the subscribed feed without any feed changing
    app.world_mut()
        .entity_mut(slot)
        .insert(DiffSource(custom_feed));
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "2:custom"]
    );

    app.world_mut().despawn(custom_feed);
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "1:default"]
    );

    // 3. Removing ChildOf from the slot cleans up its managed rows without any feed changing
    app.world_mut().entity_mut(slot).remove::<ChildOf>();
    app.update();
    assert!(describe_children(app.world(), container).is_empty());
    assert!(!app.world().get::<DiffSlot>(slot).unwrap().is_initialized());
    assert!(app.world().get::<DiffSlot>(slot).unwrap().rows().is_empty());
}

#[test]
fn despawning_anchor_during_handler_apply_does_not_leak_rows() {
    #[derive(Component)]
    struct TriggerAnchorDespawn(Entity);

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<ItemsA>();

    let container = app.world_mut().spawn_empty().id();
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();

    app.add_observer(
        move |trigger: On<Add<TriggerAnchorDespawn>>,
              q: Query<&TriggerAnchorDespawn>,
              mut commands: Commands| {
            if let Ok(t) = q.get(trigger.entity) {
                commands.entity(t.0).try_despawn();
            }
        },
    );

    struct DespawningInsertHandler<H> {
        inner: H,
        slot: Entity,
        armed: bool,
    }

    impl<H: DiffHandler<Item>> DiffHandler<Item> for DespawningInsertHandler<H> {
        fn apply(&mut self, world: &mut World, ctx: &mut DiffContext<'_, Item>) {
            self.inner.apply(world, ctx);
            if self.armed {
                for &row in ctx.rows.iter() {
                    if let Ok(mut ent) = world.get_entity_mut(row) {
                        ent.insert(TriggerAnchorDespawn(self.slot));
                    }
                }
            }
        }
    }

    app.add_systems(
        Update,
        (
            from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<SlotA, Item>()),
            apply_diff::<SlotA>().with_handler(DespawningInsertHandler {
                inner: SceneDiffHandler::new(item_scene),
                slot,
                armed: true,
            }),
        )
            .chain(),
    );

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
    app.update();

    // Anchor was despawned during `handler.apply`, so `reconcile_slot` detaches any tracked
    // rows and nothing leaks into `container`.
    assert!(app.world().get_entity(slot).is_err());
    assert!(describe_children(app.world(), container).is_empty());
}

#[test]
fn external_row_despawn_preserves_surviving_rows() {
    let mut app = test_app();
    let container = app.world_mut().spawn_empty().id();
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();

    app.world_mut().resource_mut::<ItemsA>().0 =
        vec![Item::new(1, "a"), Item::new(2, "b"), Item::new(3, "c")];
    app.update();
    let initial_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();

    // Externally despawn the middle row, then trigger a feed update.
    app.world_mut().despawn(initial_rows[1]);
    app.world_mut().resource_mut::<ItemsA>().0 = vec![
        Item::new(1, "a"),
        Item::new(2, "B"),
        Item::new(3, "c"),
        Item::new(4, "d"),
    ];
    app.update();

    let after_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    assert_eq!(after_rows.len(), 4);
    assert_eq!(after_rows[0], initial_rows[0]);
    assert_ne!(after_rows[1], initial_rows[1]);
    assert_eq!(after_rows[2], initial_rows[2]);
    assert!(app.world().get_entity(initial_rows[1]).is_err());
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "1:a", "2:B", "3:c", "4:d"]
    );
}

#[test]
fn reconcile_does_not_mark_diff_slot_changed_next_frame() {
    #[derive(Resource, Default)]
    struct SlotChangedCount(usize);

    let mut app = test_app();
    app.init_resource::<SlotChangedCount>().add_systems(
        PostUpdate,
        |q: Query<(), Changed<DiffSlot>>, mut count: ResMut<SlotChangedCount>| {
            count.0 += q.iter().count();
        },
    );

    let container = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((SlotA, ChildOf(container)));
    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a")];

    // Frame 1: slot was just Added, so Changed<DiffSlot> fires once.
    app.update();
    assert_eq!(app.world().resource::<SlotChangedCount>().0, 1);

    // Frame 2: feed changes and slot reconciles; bypass_change_detection keeps Changed false.
    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
    app.update();
    assert_eq!(app.world().resource::<SlotChangedCount>().0, 1);

    // Frame 3: idle frame must still not trigger Changed<DiffSlot>.
    app.update();
    assert_eq!(app.world().resource::<SlotChangedCount>().0, 1);
}

#[test]
fn reset_then_detach_cleans_up_existing_rows() {
    let mut app = test_app();
    let container = app.world_mut().spawn_empty().id();
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "1:a", "2:b"]
    );

    // Call reset() (sets initialized = false while keeping rows) then detach before apply_diff
    app.world_mut().get_mut::<DiffSlot>(slot).unwrap().reset();
    app.world_mut().entity_mut(slot).remove::<ChildOf>();
    app.update();

    assert!(describe_children(app.world(), container).is_empty());
    assert!(app.world().get::<DiffSlot>(slot).unwrap().rows().is_empty());
}

#[test]
fn paused_apply_diff_detects_removed_source_and_relationship() {
    #[derive(Resource)]
    struct ApplyEnabled(bool);

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<ItemsA>()
    .init_resource::<ItemsB>()
    .insert_resource(ApplyEnabled(true));

    let custom_feed = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
    app.add_systems(
        Update,
        (
            from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<SlotA, Item>()),
            from_resource(|items: &ItemsB| items.0.clone())
                .pipe(run_diff_feed::<Item>(custom_feed)),
            apply_diff::<SlotA>()
                .with_scene(item_scene)
                .run_if(|enabled: Res<ApplyEnabled>| enabled.0),
        )
            .chain(),
    );

    let container = app.world_mut().spawn_empty().id();
    let slot = app
        .world_mut()
        .spawn((SlotA, ChildOf(container), DiffSource(custom_feed)))
        .id();

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "default")];
    app.world_mut().resource_mut::<ItemsB>().0 = vec![Item::new(2, "custom")];
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "2:custom"]
    );

    // Pause `apply_diff`, remove `DiffSource`, advance 3 frames past RemovedComponents window.
    app.world_mut().resource_mut::<ApplyEnabled>().0 = false;
    app.world_mut().entity_mut(slot).remove::<DiffSource>();
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "2:custom"]
    );

    // Resume `apply_diff`: slot detects fallback to `DefaultDiffFeed<SlotA, Item>` without feed change.
    app.world_mut().resource_mut::<ApplyEnabled>().0 = true;
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "1:default"]
    );

    // Pause `apply_diff`, remove `ChildOf`, advance 3 frames, then resume -> rows detach cleanly.
    app.world_mut().resource_mut::<ApplyEnabled>().0 = false;
    app.world_mut().entity_mut(slot).remove::<ChildOf>();
    for _ in 0..3 {
        app.update();
    }
    app.world_mut().resource_mut::<ApplyEnabled>().0 = true;
    app.update();
    assert!(describe_children(app.world(), container).is_empty());
    assert!(!app.world().get::<DiffSlot>(slot).unwrap().is_initialized());
    assert!(app.world().get::<DiffSlot>(slot).unwrap().rows().is_empty());
}

#[test]
fn explicit_feeds_update_only_respawns_one_row() {
    #[derive(Resource, Default)]
    struct ChangedRows(usize);

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<ItemsA>()
    .init_resource::<ItemsB>()
    .init_resource::<ChangedRows>();

    let feed_alpha = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
    let feed_beta = app.world_mut().spawn(DiffFeed::<Item>::default()).id();

    app.add_systems(
        Update,
        (
            from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff_feed::<Item>(feed_alpha)),
            from_resource(|items: &ItemsB| items.0.clone()).pipe(run_diff_feed::<Item>(feed_beta)),
            apply_diff::<SlotA>().with_scene(item_scene),
            apply_diff::<SlotB>().with_scene(item_scene),
        )
            .chain(),
    )
    .add_systems(
        PostUpdate,
        |q: Query<(), Changed<DiffData<Item>>>, mut count: ResMut<ChangedRows>| {
            count.0 = q.iter().count();
        },
    );

    let c1 = app.world_mut().spawn_empty().id();
    let c2 = app.world_mut().spawn_empty().id();
    let slot_a = app
        .world_mut()
        .spawn((SlotA, DiffSource(feed_alpha), ChildOf(c1)))
        .id();
    app.world_mut()
        .spawn((SlotB, DiffSource(feed_beta), ChildOf(c2)));

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a1"), Item::new(2, "a2")];
    app.world_mut().resource_mut::<ItemsB>().0 = vec![Item::new(10, "b1")];
    app.update();
    assert_eq!(
        describe_children(app.world(), c1),
        vec!["slot", "1:a1", "2:a2"]
    );
    assert_eq!(describe_children(app.world(), c2), vec!["slot", "10:b1"]);
    let rows_before = app.world().get::<DiffSlot>(slot_a).unwrap().rows().to_vec();

    // Update-only change on feed_alpha: only the updated row is respawned, feed_beta untouched.
    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a1"), Item::new(2, "A2")];
    app.update();
    assert_eq!(
        describe_children(app.world(), c1),
        vec!["slot", "1:a1", "2:A2"]
    );
    let rows_after = app.world().get::<DiffSlot>(slot_a).unwrap().rows().to_vec();
    assert_eq!(rows_after[0], rows_before[0]);
    assert_ne!(rows_after[1], rows_before[1]);
    assert!(app.world().get_entity(rows_before[1]).is_err());
    // Only the respawned row's `DiffData<Item>` is new this frame.
    assert_eq!(app.world().resource::<ChangedRows>().0, 1);
    assert_eq!(describe_children(app.world(), c2), vec!["slot", "10:b1"]);
}

#[test]
fn two_run_diff_systems_share_default_feed_without_freezing() {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<ItemsA>()
    .init_resource::<ItemsB>()
    .add_systems(
        Update,
        (
            (|items: Res<ItemsA>| items.0.clone()).pipe(run_diff::<SlotA, Item>()),
            (|items: Res<ItemsB>| items.0.clone()).pipe(run_diff::<SlotA, Item>()),
            apply_diff::<SlotA>().with_scene(item_scene),
        )
            .chain(),
    );

    let container = app.world_mut().spawn_empty().id();
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a")];
    app.world_mut().resource_mut::<ItemsB>().0 = vec![Item::new(2, "b")];
    app.update();

    // Only a single DefaultDiffFeed<SlotA, Item> entity must exist across both `run_diff` systems.
    let feed_count = app
        .world_mut()
        .query::<&DiffFeed<Item>>()
        .iter(app.world())
        .count();
    assert_eq!(feed_count, 1);
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "2:b"]
    );

    // Constant inputs across both producers must not respawn the slot's rows every frame.
    let steady_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    for _ in 0..5 {
        app.update();
        assert_eq!(
            app.world().get::<DiffSlot>(slot).unwrap().rows(),
            steady_rows.as_slice()
        );
    }

    // Subsequent frames continue updating cleanly without freezing.
    app.world_mut().resource_mut::<ItemsB>().0 = vec![Item::new(3, "c")];
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "3:c"]
    );
}

#[test]
fn two_slots_of_same_item_type_have_independent_default_feeds() {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .insert_resource(ItemsA(vec![Item::new(1, "a")]))
    .insert_resource(ItemsB(vec![Item::new(2, "b")]))
    .add_systems(
        Update,
        (
            from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<SlotA, _>()),
            from_resource(|items: &ItemsB| items.0.clone()).pipe(run_diff::<SlotB, _>()),
            apply_diff::<SlotA>().with_scene(item_scene),
            apply_diff::<SlotB>().with_scene(item_scene),
        )
            .chain(),
    );

    let container_a = app.world_mut().spawn_empty().id();
    let slot_a = app.world_mut().spawn((SlotA, ChildOf(container_a))).id();
    let container_b = app.world_mut().spawn_empty().id();
    let slot_b = app.world_mut().spawn((SlotB, ChildOf(container_b))).id();
    app.update();

    let feed_count = app
        .world_mut()
        .query::<&DiffFeed<Item>>()
        .iter(app.world())
        .count();
    assert_eq!(feed_count, 2);
    assert_eq!(
        describe_children(app.world(), container_a),
        vec!["slot", "1:a"]
    );
    assert_eq!(
        describe_children(app.world(), container_b),
        vec!["slot", "2:b"]
    );

    let rows_a_before = app.world().get::<DiffSlot>(slot_a).unwrap().rows().to_vec();
    let rows_b_before = app.world().get::<DiffSlot>(slot_b).unwrap().rows().to_vec();
    for _ in 0..5 {
        app.update();
        assert_eq!(
            app.world().get::<DiffSlot>(slot_a).unwrap().rows(),
            rows_a_before.as_slice()
        );
        assert_eq!(
            app.world().get::<DiffSlot>(slot_b).unwrap().rows(),
            rows_b_before.as_slice()
        );
    }
}

#[test]
fn observer_spawned_nested_slot_is_reconciled_next_frame() {
    #[derive(Component)]
    struct SpawnNestedSlot(Entity);

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<ItemsA>();

    let outer_container = app.world_mut().spawn_empty().id();
    let nested_container = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((SlotA, ChildOf(outer_container)));

    app.add_observer(
        |trigger: On<Add<SpawnNestedSlot>>, q: Query<&SpawnNestedSlot>, mut commands: Commands| {
            if let Ok(target) = q.get(trigger.entity) {
                commands.spawn((SlotA, ChildOf(target.0)));
            }
        },
    );

    struct SpawningNestedHandler<H> {
        inner: H,
        nested_container: Entity,
        spawned: bool,
    }

    impl<H: DiffHandler<Item>> DiffHandler<Item> for SpawningNestedHandler<H> {
        fn apply(&mut self, world: &mut World, ctx: &mut DiffContext<'_, Item>) {
            self.inner.apply(world, ctx);
            if !self.spawned
                && let Some(&first) = ctx.rows.first()
            {
                self.spawned = true;
                world
                    .entity_mut(first)
                    .insert(SpawnNestedSlot(self.nested_container));
            }
        }
    }

    app.add_systems(
        Update,
        (
            from_resource(|items: &ItemsA| items.0.clone()).pipe(run_diff::<SlotA, Item>()),
            apply_diff::<SlotA>().with_handler(SpawningNestedHandler {
                inner: SceneDiffHandler::new(item_scene),
                nested_container,
                spawned: false,
            }),
        )
            .chain(),
    );

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a")];
    // Frame 1: outer slot reconciles and its observer spawns the nested SlotA
    app.update();
    assert_eq!(
        describe_children(app.world(), outer_container),
        vec!["slot", "1:a"]
    );

    // Frame 2: feed does NOT change, yet the nested SlotA must still be detected & populated
    app.update();
    assert_eq!(
        describe_children(app.world(), nested_container),
        vec!["slot", "1:a"]
    );
}

#[test]
fn reinserting_same_parent_resplices_rows_after_slot() {
    let mut app = test_app();
    let container = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((Tag("header"), ChildOf(container)));
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();
    app.world_mut().spawn((Tag("footer"), ChildOf(container)));

    app.world_mut().resource_mut::<ItemsA>().0 = vec![Item::new(1, "a"), Item::new(2, "b")];
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["header", "slot", "1:a", "2:b", "footer"]
    );

    // Re-inserting ChildOf(container) moves `slot` to the end of `container`'s Children
    app.world_mut().entity_mut(slot).insert(ChildOf(container));
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["header", "footer", "slot", "1:a", "2:b"]
    );
}

#[test]
fn bulk_removal_preserves_static_siblings_and_cleans_children() {
    let mut app = test_app();
    let container = app.world_mut().spawn_empty().id();
    let header = app
        .world_mut()
        .spawn((Tag("header"), ChildOf(container)))
        .id();
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();
    let footer = app
        .world_mut()
        .spawn((Tag("footer"), ChildOf(container)))
        .id();

    app.world_mut().resource_mut::<ItemsA>().0 =
        (0..200).map(|i| Item::new(i, &format!("v{i}"))).collect();
    app.update();
    let rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    assert_eq!(rows.len(), 200);
    assert_eq!(app.world().get::<Children>(container).unwrap().len(), 203);

    // Remove all 200 rows at once via incremental batch removal
    app.world_mut().resource_mut::<ItemsA>().0.clear();
    app.update();
    assert!(app.world().get::<DiffSlot>(slot).unwrap().rows().is_empty());
    assert_eq!(
        app.world()
            .get::<Children>(container)
            .unwrap()
            .iter()
            .collect::<Vec<_>>(),
        vec![header, slot, footer]
    );
    for row in rows {
        assert!(app.world().get_entity(row).is_err());
    }

    // Repopulate a container with no static siblings, then despawn slot -> Children removed cleanly
    let bare = app.world_mut().spawn_empty().id();
    let bare_slot = app.world_mut().spawn((SlotA, ChildOf(bare))).id();
    app.world_mut().resource_mut::<ItemsA>().0 =
        (0..50).map(|i| Item::new(i, &format!("b{i}"))).collect();
    app.update();
    assert_eq!(app.world().get::<Children>(bare).unwrap().len(), 51);

    app.world_mut().despawn(bare_slot);
    app.world_mut().flush();
    assert!(app.world().get::<Children>(bare).is_none());
}

#[test]
fn partial_bulk_removal_preserves_children_without_false_remove_hook() {
    #[derive(Resource, Default)]
    struct ChildrenRemoved(usize);

    let mut app = test_app();
    app.init_resource::<ChildrenRemoved>();
    app.add_observer(
        |_trigger: On<Remove<Children>>, mut count: ResMut<ChildrenRemoved>| {
            count.0 += 1;
        },
    );

    let container = app.world_mut().spawn_empty().id();
    let header = app
        .world_mut()
        .spawn((Tag("header"), ChildOf(container)))
        .id();
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();
    let footer = app
        .world_mut()
        .spawn((Tag("footer"), ChildOf(container)))
        .id();

    app.world_mut().resource_mut::<ItemsA>().0 =
        (0..100).map(|i| Item::new(i, &format!("v{i}"))).collect();
    app.update();
    let initial_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    assert_eq!(app.world().resource::<ChildrenRemoved>().0, 0);

    // Remove half the rows (every odd item) while keeping header, slot, even rows, and footer.
    app.world_mut().resource_mut::<ItemsA>().0 = (0..100)
        .step_by(2)
        .map(|i| Item::new(i, &format!("v{i}")))
        .collect();
    app.update();

    // `Children` was never removed from `container` during partial bulk removal.
    assert_eq!(app.world().resource::<ChildrenRemoved>().0, 0);
    let mut expected = vec![header, slot];
    expected.extend(initial_rows.iter().step_by(2).copied());
    expected.push(footer);
    assert_eq!(
        app.world()
            .get::<Children>(container)
            .unwrap()
            .iter()
            .collect::<Vec<_>>(),
        expected
    );
    for &removed in initial_rows.iter().skip(1).step_by(2) {
        assert!(app.world().get_entity(removed).is_err());
    }
}

#[test]
fn respawn_update_only_replaces_row_and_its_descendants() {
    let mut app = test_app();
    let container = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((Tag("header"), ChildOf(container)));
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();
    app.world_mut().spawn((Tag("footer"), ChildOf(container)));

    app.world_mut().resource_mut::<ItemsA>().0 =
        vec![Item::new(1, "a"), Item::new(2, "b"), Item::new(3, "c")];
    app.update();
    let before = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    let row2_child = app.world_mut().spawn(ChildOf(before[1])).id();

    // Update-only diff: only item 2's content changes.
    app.world_mut().resource_mut::<ItemsA>().0 =
        vec![Item::new(1, "a"), Item::new(2, "B"), Item::new(3, "c")];
    app.update();

    assert_eq!(
        describe_children(app.world(), container),
        vec!["header", "slot", "1:a", "2:B", "3:c", "footer"]
    );
    let after = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    assert_eq!(after[0], before[0]);
    assert_eq!(after[2], before[2]);
    assert_ne!(after[1], before[1]);
    assert!(app.world().get_entity(before[1]).is_err());
    assert!(app.world().get_entity(row2_child).is_err());
    assert_eq!(
        app.world().get::<Name>(after[1]).unwrap().as_str(),
        "item-2"
    );
}

#[test]
fn respawn_update_of_moved_item() {
    let mut app = test_app();
    let container = app.world_mut().spawn_empty().id();
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();

    app.world_mut().resource_mut::<ItemsA>().0 =
        vec![Item::new(1, "a"), Item::new(2, "b"), Item::new(3, "c")];
    app.update();
    let before = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();

    // Item 3 both moves to the front and changes content.
    app.world_mut().resource_mut::<ItemsA>().0 =
        vec![Item::new(3, "C"), Item::new(1, "a"), Item::new(2, "b")];
    app.update();

    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "3:C", "1:a", "2:b"]
    );
    let after = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    assert_ne!(after[0], before[2]);
    assert!(app.world().get_entity(before[2]).is_err());
    assert_eq!(after[1], before[0]);
    assert_eq!(after[2], before[1]);
}

#[test]
fn publishing_into_a_feed_directly_drives_its_slots() {
    let mut app = test_app();
    let container = app.world_mut().spawn_empty().id();
    let feed = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
    app.world_mut()
        .spawn((SlotA, DiffSource(feed), ChildOf(container)));

    let publish = |app: &mut App, items: Vec<Item>| {
        let mut feed = app.world_mut().get_mut::<DiffFeed<Item>>(feed).unwrap();
        feed.publish(items)
    };
    assert!(publish(
        &mut app,
        vec![Item::new(1, "a"), Item::new(2, "b")]
    ));
    assert!(!publish(
        &mut app,
        vec![Item::new(1, "a"), Item::new(2, "b")]
    ));
    assert_eq!(
        app.world().get::<DiffFeed<Item>>(feed).unwrap().revision(),
        1
    );
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "1:a", "2:b"]
    );

    assert!(publish(&mut app, vec![Item::new(2, "B")]));
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "2:B"]
    );
}

#[test]
fn multiple_publishes_before_apply_keep_unchanged_rows() {
    let mut app = test_app();
    let container = app.world_mut().spawn_empty().id();
    let feed = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
    let slot = app
        .world_mut()
        .spawn((SlotA, DiffSource(feed), ChildOf(container)))
        .id();

    let publish = |app: &mut App, items: Vec<Item>| {
        app.world_mut()
            .get_mut::<DiffFeed<Item>>(feed)
            .unwrap()
            .publish(items)
    };

    publish(&mut app, vec![Item::new(1, "a")]);
    app.update();
    let row1 = app.world().get::<DiffSlot>(slot).unwrap().rows()[0];

    // Two publishes before apply: row 1 never changed so its entity survives.
    publish(&mut app, vec![Item::new(1, "a"), Item::new(2, "b")]);
    publish(
        &mut app,
        vec![Item::new(1, "a"), Item::new(2, "b"), Item::new(3, "c")],
    );
    app.update();
    let rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    assert_eq!(rows[0], row1);
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "1:a", "2:b", "3:c"]
    );

    // A -> B -> A before apply is a no-op for the slot: all row entities stay identical.
    publish(&mut app, vec![Item::new(9, "z")]);
    publish(
        &mut app,
        vec![Item::new(1, "a"), Item::new(2, "b"), Item::new(3, "c")],
    );
    app.update();
    assert_eq!(
        app.world().get::<DiffSlot>(slot).unwrap().rows(),
        rows.as_slice()
    );
}

#[test]
fn publish_during_apply_sees_live_feed_and_is_not_lost() {
    let mut app = test_app();
    let container = app.world_mut().spawn_empty().id();
    let feed = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
    let slot = app
        .world_mut()
        .spawn((SlotA, DiffSource(feed), ChildOf(container)))
        .id();

    app.add_observer(
        move |_: On<Add<DiffData<Item>>>,
              mut feeds: Query<&mut DiffFeed<Item>>,
              mut done: Local<bool>| {
            if !*done {
                *done = true;
                let mut feed = feeds.get_mut(feed).unwrap();
                assert_eq!(feed.items().len(), 2);
                assert!(feed.publish(vec![
                    Item::new(1, "a"),
                    Item::new(2, "b"),
                    Item::new(9, "z"),
                ]));
            }
        },
    );

    app.world_mut()
        .get_mut::<DiffFeed<Item>>(feed)
        .unwrap()
        .publish(vec![Item::new(1, "a"), Item::new(2, "b")]);
    app.update();
    let initial_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    assert_eq!(initial_rows.len(), 2);

    for _ in 0..3 {
        app.update();
    }
    assert_eq!(
        describe_children(app.world(), container),
        vec!["slot", "1:a", "2:b", "9:z"]
    );
    let final_rows = app.world().get::<DiffSlot>(slot).unwrap().rows();
    assert_eq!(final_rows[0], initial_rows[0]);
    assert_eq!(final_rows[1], initial_rows[1]);
}

#[test]
fn losing_feed_without_default_feed_cleans_up_rows() {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .add_systems(Update, apply_diff::<SlotA>().with_scene(item_scene));

    let container = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((Tag("header"), ChildOf(container)));
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();
    app.world_mut().spawn((Tag("footer"), ChildOf(container)));

    let populate = |app: &mut App, feed: Entity, items: Vec<Item>| {
        app.world_mut()
            .get_mut::<DiffFeed<Item>>(feed)
            .unwrap()
            .publish(items);
        app.world_mut().entity_mut(slot).insert(DiffSource(feed));
        app.update();
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "slot", "1:a", "2:b", "footer"]
        );
        app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec()
    };

    let assert_cleaned = |app: &App, old_rows: &[Entity]| {
        assert_eq!(
            describe_children(app.world(), container),
            vec!["header", "slot", "footer"]
        );
        let s = app.world().get::<DiffSlot>(slot).unwrap();
        assert!(!s.is_initialized());
        assert!(s.rows().is_empty());
        for &row in old_rows {
            assert!(app.world().get_entity(row).is_err());
        }
    };

    // 1. Removing DiffSource when no DefaultDiffFeed exists cleans up managed rows.
    let feed_a = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
    let rows = populate(&mut app, feed_a, vec![Item::new(1, "a"), Item::new(2, "b")]);
    app.world_mut().entity_mut(slot).remove::<DiffSource>();
    app.update();
    assert_cleaned(&app, &rows);

    // 2. Despawning the subscribed feed entity cleans up managed rows.
    let rows = populate(&mut app, feed_a, vec![Item::new(1, "a"), Item::new(2, "b")]);
    app.world_mut().despawn(feed_a);
    app.update();
    assert_cleaned(&app, &rows);

    // 3. Removing DiffFeed<Item> from a live subscribed feed cleans up managed rows,
    //    and re-inserting it repopulates cleanly.
    let feed_b = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
    let rows = populate(&mut app, feed_b, vec![Item::new(1, "a"), Item::new(2, "b")]);
    app.world_mut()
        .entity_mut(feed_b)
        .remove::<DiffFeed<Item>>();
    app.update();
    assert_cleaned(&app, &rows);

    let mut new_feed = DiffFeed::<Item>::default();
    new_feed.publish(vec![Item::new(3, "c")]);
    app.world_mut().entity_mut(feed_b).insert(new_feed);
    app.update();
    assert_eq!(
        describe_children(app.world(), container),
        vec!["header", "slot", "3:c", "footer"]
    );

    // 4. Switching DiffSource to an entity without DiffFeed<Item> cleans up managed rows.
    let rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    let not_a_feed = app.world_mut().spawn_empty().id();
    app.world_mut()
        .entity_mut(slot)
        .insert(DiffSource(not_a_feed));
    app.update();
    assert_cleaned(&app, &rows);
}

#[test]
fn untyped_diff_slot_systems_of_different_item_types_stay_isolated() {
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct OtherItem {
        id: u32,
    }

    impl DiffItem for OtherItem {
        type Id = u32;
        fn id(&self) -> &Self::Id {
            &self.id
        }
        fn content_eq(&self, other: &Self) -> bool {
            self.id == other.id
        }
    }

    fn other_scene(item: &OtherItem) -> impl Scene + use<> {
        let name = format!("other-{}", item.id);
        bsn! {
            Name(name)
        }
    }

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .add_systems(
        Update,
        (
            apply_diff::<DiffSlot>().with_scene(item_scene),
            apply_diff::<DiffSlot>().with_scene(other_scene),
        ),
    );

    let feed_a = app.world_mut().spawn(DiffFeed::<Item>::default()).id();
    let feed_b = app.world_mut().spawn(DiffFeed::<OtherItem>::default()).id();

    let c_a = app.world_mut().spawn_empty().id();
    let slot_a = app
        .world_mut()
        .spawn((
            DiffSlot::<ChildOf>::default(),
            DiffSource(feed_a),
            ChildOf(c_a),
        ))
        .id();
    let c_b = app.world_mut().spawn_empty().id();
    let slot_b = app
        .world_mut()
        .spawn((
            DiffSlot::<ChildOf>::default(),
            DiffSource(feed_b),
            ChildOf(c_b),
        ))
        .id();

    app.world_mut()
        .get_mut::<DiffFeed<Item>>(feed_a)
        .unwrap()
        .publish(vec![Item::new(1, "a")]);
    app.world_mut()
        .get_mut::<DiffFeed<OtherItem>>(feed_b)
        .unwrap()
        .publish(vec![OtherItem { id: 10 }]);
    app.update();

    let rows_a = app.world().get::<DiffSlot>(slot_a).unwrap().rows().to_vec();
    let rows_b = app.world().get::<DiffSlot>(slot_b).unwrap().rows().to_vec();
    assert_eq!(rows_a.len(), 1);
    assert_eq!(rows_b.len(), 1);

    // Neither system should detach the other's rows across subsequent frames.
    for _ in 0..3 {
        app.update();
        assert_eq!(
            app.world().get::<DiffSlot>(slot_a).unwrap().rows(),
            rows_a.as_slice()
        );
        assert_eq!(
            app.world().get::<DiffSlot>(slot_b).unwrap().rows(),
            rows_b.as_slice()
        );
    }

    // Despawning feed_a cleans up only slot_a; slot_b stays untouched.
    app.world_mut().despawn(feed_a);
    app.update();
    assert!(app
        .world()
        .get::<DiffSlot>(slot_a)
        .unwrap()
        .rows()
        .is_empty());
    assert!(!app
        .world()
        .get::<DiffSlot>(slot_a)
        .unwrap()
        .is_initialized());
    assert_eq!(
        app.world().get::<DiffSlot>(slot_b).unwrap().rows(),
        rows_b.as_slice()
    );
}

#[test]
fn scene_with_update_preserves_row_entity_and_state() {
    use bevy_platform::sync::atomic::{AtomicUsize, Ordering};

    let update_calls = Arc::new(AtomicUsize::new(0));
    let update_calls_clone = Arc::clone(&update_calls);

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        ScenePlugin,
    ))
    .init_resource::<ItemsA>()
    .add_systems(
        Update,
        (
            (|items: Res<ItemsA>| items.0.clone()).pipe(run_diff::<SlotA, Item>()),
            apply_diff::<SlotA>()
                .with_scene(item_scene)
                .with_update(move |row, item| {
                    update_calls_clone.fetch_add(1, Ordering::Relaxed);
                    if let Some(mut name) = row.get_mut::<Name>() {
                        name.set(format!("updated-{}", item.label));
                    }
                }),
        )
            .chain(),
    );

    let container = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((Tag("header"), ChildOf(container)));
    let slot = app.world_mut().spawn((SlotA, ChildOf(container))).id();
    app.world_mut().spawn((Tag("footer"), ChildOf(container)));

    app.world_mut().resource_mut::<ItemsA>().0 =
        vec![Item::new(1, "a"), Item::new(2, "b"), Item::new(3, "c")];
    app.update();
    let before = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    assert_eq!(update_calls.load(Ordering::Relaxed), 0);

    app.world_mut().entity_mut(before[1]).insert(Pinned);
    let row2_child = app.world_mut().spawn(ChildOf(before[1])).id();

    // Item 3 moves and updates, item 2 updates in place, item 1 is unchanged, item 4 is inserted.
    app.world_mut().resource_mut::<ItemsA>().0 = vec![
        Item::new(3, "C"),
        Item::new(1, "a"),
        Item::new(2, "B"),
        Item::new(4, "d"),
    ];
    app.update();

    let after = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    assert_eq!(after[0], before[2]);
    assert_eq!(after[1], before[0]);
    assert_eq!(after[2], before[1]);
    assert!(app.world().entity(after[2]).contains::<Pinned>());
    assert!(app.world().get_entity(row2_child).is_ok());
    assert_eq!(
        app.world()
            .get::<DiffData<Item>>(after[0])
            .unwrap()
            .label
            .as_str(),
        "C"
    );
    assert_eq!(
        app.world()
            .get::<DiffData<Item>>(after[2])
            .unwrap()
            .label
            .as_str(),
        "B"
    );
    assert_eq!(
        app.world().get::<Name>(after[0]).unwrap().as_str(),
        "updated-C"
    );
    assert_eq!(
        app.world().get::<Name>(after[2]).unwrap().as_str(),
        "updated-B"
    );
    assert_eq!(update_calls.load(Ordering::Relaxed), 2);
    assert_eq!(
        describe_children(app.world(), container),
        vec!["header", "slot", "3:C", "1:a", "2:B", "4:d", "footer"]
    );

    // Full reset respawns all rows without invoking `update`.
    app.world_mut().get_mut::<DiffSlot>(slot).unwrap().reset();
    app.update();
    let reset_rows = app.world().get::<DiffSlot>(slot).unwrap().rows().to_vec();
    assert_ne!(reset_rows[2], after[2]);
    assert!(app.world().get_entity(row2_child).is_err());
    assert_eq!(update_calls.load(Ordering::Relaxed), 2);
}
