use super::*;
use crate::details_panel::{
    entity_section::SECTION_KEY,
    ticks::{header_marked, marked_paths, name_color},
};
use bevy_app::Update;
use bevy_camera::visibility::Visibility;
use bevy_ecs::{change_detection::DetectChangesMut, system::Local};
use bevy_feathers::tokens;
use bevy_time::TimeUpdateStrategy;

fn ticks_shown(app: &App, component: &str) -> Option<String> {
    let world = app.world();
    let group = world.resource::<DetailsIndex>().groups.get(component)?;
    Some(world.get::<Text>(group.ticks?)?.0.clone())
}

fn ages_shown(app: &App, component: &str) -> Option<String> {
    let shown = ticks_shown(app, component)?;
    let (ages, _) = shown.split_once('\n')?;
    Some(ages.to_string())
}

fn ticks_line(app: &App, entity: Entity, id: ComponentId) -> String {
    let ticks = app
        .world()
        .entity(entity)
        .get_change_ticks_by_id(id)
        .unwrap();
    format!(
        "added tick {}, changed tick {}",
        ticks.added.get(),
        ticks.changed.get()
    )
}

fn shows_ticks_of(app: &App, component: &str, entity: Entity, id: ComponentId) -> bool {
    let expected = ticks_line(app, entity, id);
    ticks_shown(app, component)
        .and_then(|shown| Some(shown.split_once('\n')?.1.to_string()))
        .is_some_and(|line| line == expected)
}

fn timed_app(step: Duration) -> App {
    let mut app = test_app();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(step));
    app
}

fn run(app: &mut App, frames: usize) {
    for _ in 0..frames {
        app.update();
    }
}

fn marked(app: &App, component: &str) -> bool {
    header_marked(app.world(), component)
}

fn marked_rows(app: &App, component: &str) -> Vec<String> {
    marked_paths(app.world(), component)
}

fn speed_up(mut motions: Query<&mut Motion>) {
    for mut motion in &mut motions {
        motion.speed += 1.0;
    }
}

fn motion_app() -> (App, Entity) {
    let mut app = test_app();
    app.register_type::<Motion>();
    app.add_systems(Update, speed_up);
    let entity = inspect(&mut app, (Subject::default(), Motion::default()));
    (app, entity)
}

#[test]
fn a_component_card_shows_its_added_and_changed_ticks() {
    let mut app = test_app();
    let entity = inspect(&mut app, Subject::default());
    refresh(&mut app);

    let id = app.world().component_id::<Subject>().unwrap();
    assert!(shows_ticks_of(&app, Subject::type_path(), entity, id));
}

#[test]
fn the_shown_ticks_follow_a_write() {
    let mut app = test_app();
    let entity = inspect(&mut app, Subject::default());
    let before = ticks_shown(&app, Subject::type_path());

    app.world_mut().get_mut::<Subject>(entity).unwrap().scale = 3.0;
    refresh(&mut app);

    let id = app.world().component_id::<Subject>().unwrap();
    assert_ne!(ticks_shown(&app, Subject::type_path()), before);
    assert!(shows_ticks_of(&app, Subject::type_path(), entity, id));
}

#[test]
fn a_component_written_every_frame_stays_marked() {
    let (mut app, _) = motion_app();
    assert!(!marked(&app, Motion::type_path()));

    for _ in 0..3 {
        refresh(&mut app);
        assert!(marked(&app, Motion::type_path()));
        assert_eq!(marked_rows(&app, Motion::type_path()), ["speed"]);
    }
}

#[test]
fn an_idle_component_is_not_marked() {
    let (mut app, _) = motion_app();
    settle(&mut app);

    assert!(marked(&app, Motion::type_path()));
    assert!(!marked(&app, Subject::type_path()));
}

#[test]
fn the_marks_clear_after_a_refresh_without_a_write() {
    let mut app = test_app();
    let entity = inspect(&mut app, Subject::default());

    app.world_mut().get_mut::<Subject>(entity).unwrap().scale = 2.0;
    refresh(&mut app);
    assert!(marked(&app, Subject::type_path()));
    assert_eq!(marked_rows(&app, Subject::type_path()), ["scale"]);

    refresh(&mut app);
    assert!(!marked(&app, Subject::type_path()));
    assert!(marked_rows(&app, Subject::type_path()).is_empty());
}

#[test]
fn only_the_rows_of_the_changed_fields_are_marked() {
    let mut app = test_app();
    let entity = inspect(&mut app, Subject::default());

    let mut subject = app.world_mut().get_mut::<Subject>(entity).unwrap();
    subject.enabled = true;
    subject.nested.depth = 3;
    refresh(&mut app);

    assert_eq!(
        marked_rows(&app, Subject::type_path()),
        ["enabled", "nested.depth"]
    );
}

#[test]
fn a_changed_variant_marks_its_row() {
    let mut app = test_app();
    let entity = inspect(&mut app, Subject::default());

    app.world_mut().get_mut::<Subject>(entity).unwrap().mode = Mode::Running;
    refresh(&mut app);

    assert!(marked(&app, Subject::type_path()));
    assert_eq!(marked_rows(&app, Subject::type_path()), ["mode"]);
}

#[test]
fn a_changed_vector_axis_marks_the_vector_row() {
    let mut app = test_app();
    app.register_type::<Motion>();
    let entity = inspect(&mut app, Motion::default());

    app.world_mut()
        .get_mut::<Motion>(entity)
        .unwrap()
        .velocity
        .y = 1.0;
    refresh(&mut app);

    let marked = marked_rows(&app, Motion::type_path());
    assert!(marked.contains(&"velocity.y".to_string()));
    assert!(!marked.contains(&"speed".to_string()));
}

#[test]
fn a_write_that_keeps_every_value_marks_only_the_header() {
    let mut app = test_app();
    let entity = inspect(&mut app, Subject::default());

    app.world_mut()
        .get_mut::<Subject>(entity)
        .unwrap()
        .set_changed();
    refresh(&mut app);

    assert!(marked(&app, Subject::type_path()));
    assert!(marked_rows(&app, Subject::type_path()).is_empty());
}

#[test]
fn a_written_component_keeps_the_color_of_its_name() {
    let mut app = test_app();
    let entity = inspect(&mut app, Subject::default());
    assert_eq!(
        name_color(app.world(), Subject::type_path()),
        Some(tokens::LISTROW_TEXT)
    );

    app.world_mut().get_mut::<Subject>(entity).unwrap().scale = 2.0;
    refresh(&mut app);

    assert!(marked(&app, Subject::type_path()));
    assert_eq!(
        name_color(app.world(), Subject::type_path()),
        Some(tokens::LISTROW_TEXT)
    );
}

#[test]
fn a_collapsed_component_is_marked_while_written_and_shows_no_ticks() {
    let mut app = test_app();
    app.world_mut()
        .resource_mut::<DetailsCollapsed>()
        .chosen
        .insert(Subject::type_path().into(), CollapseState::Collapsed);
    let entity = inspect(&mut app, Subject::default());

    app.world_mut()
        .get_mut::<Subject>(entity)
        .unwrap()
        .set_changed();
    refresh(&mut app);

    assert!(marked(&app, Subject::type_path()));
    assert!(marked_rows(&app, Subject::type_path()).is_empty());
    assert_eq!(ticks_shown(&app, Subject::type_path()), None);
}

#[test]
fn expanding_a_collapsed_component_shows_its_ticks() {
    let mut app = test_app();
    app.world_mut()
        .resource_mut::<DetailsCollapsed>()
        .chosen
        .insert(Subject::type_path().into(), CollapseState::Collapsed);
    let entity = inspect(&mut app, Subject::default());
    assert_eq!(ticks_shown(&app, Subject::type_path()), None);

    app.world_mut()
        .resource_mut::<DetailsCollapsed>()
        .chosen
        .clear();
    refresh(&mut app);

    let id = app.world().component_id::<Subject>().unwrap();
    assert!(shows_ticks_of(&app, Subject::type_path(), entity, id));
}

#[test]
fn an_edit_made_through_the_panel_marks_nothing() {
    let mut app = test_app();
    app.insert_resource(InspectorSources::local());
    let entity = inspect(&mut app, Subject::default());
    let before = ticks_shown(&app, Subject::type_path());

    edit(&mut app, entity, "scale", float(4.0));
    refresh(&mut app);

    assert_eq!(app.world().get::<Subject>(entity).unwrap().scale, 4.0);
    assert_ne!(ticks_shown(&app, Subject::type_path()), before);
    assert!(!marked(&app, Subject::type_path()));
    assert!(marked_rows(&app, Subject::type_path()).is_empty());
}

#[test]
fn an_app_write_after_a_panel_edit_is_marked() {
    let mut app = test_app();
    app.insert_resource(InspectorSources::local());
    let entity = inspect(&mut app, Subject::default());

    edit(&mut app, entity, "scale", float(4.0));
    app.update();
    app.world_mut().get_mut::<Subject>(entity).unwrap().scale = 5.0;
    refresh(&mut app);

    assert!(marked(&app, Subject::type_path()));
    assert_eq!(marked_rows(&app, Subject::type_path()), ["scale"]);
}

#[test]
fn selecting_another_entity_does_not_mark_its_components() {
    let mut app = test_app();
    inspect(&mut app, Subject::default());
    let other = app.world_mut().spawn(Subject::default()).id();
    app.world_mut()
        .get_mut::<Subject>(other)
        .unwrap()
        .set_changed();

    select(
        &mut app,
        Some(InspectableEntity::new(other, InspectorSource::Local)),
    );

    assert!(!marked(&app, Subject::type_path()));
    let id = app.world().component_id::<Subject>().unwrap();
    assert!(shows_ticks_of(&app, Subject::type_path(), other, id));
}

#[test]
fn the_entity_section_has_no_ticks_or_marks() {
    let (mut app, _) = motion_app();
    settle(&mut app);

    assert!(app
        .world()
        .resource::<DetailsIndex>()
        .group(SECTION_KEY)
        .is_some());
    assert_eq!(ticks_shown(&app, SECTION_KEY), None);
    assert!(!marked(&app, SECTION_KEY));
}

#[test]
fn a_resource_written_between_refreshes_is_marked() {
    #[derive(Resource, Reflect, Default)]
    #[reflect(Resource)]
    struct Gauge {
        level: f32,
    }

    let mut app = test_app();
    app.register_type::<Gauge>();
    app.world_mut().spawn((InspectorUi, InspectorDetailsBody));
    app.init_resource::<Gauge>();
    let id = app.world().component_id::<Gauge>().unwrap();
    let gauge = app.world().resource_entities().get(id).unwrap();
    select(
        &mut app,
        Some(InspectableEntity::new(gauge, InspectorSource::Local)),
    );
    assert!(shows_ticks_of(&app, Gauge::type_path(), gauge, id));
    assert!(!marked(&app, Gauge::type_path()));

    app.world_mut().resource_mut::<Gauge>().level = 1.0;
    refresh(&mut app);
    assert!(marked(&app, Gauge::type_path()));

    refresh(&mut app);
    assert!(!marked(&app, Gauge::type_path()));
}

#[test]
fn the_ages_grow_in_frames_and_then_in_time() {
    let mut app = timed_app(Duration::from_secs(1));
    app.update();
    inspect(&mut app, Subject::default());
    assert_eq!(
        ages_shown(&app, Subject::type_path()).as_deref(),
        Some("added 1 frame ago, changed 1 frame ago")
    );

    run(&mut app, 10);
    assert_eq!(
        ages_shown(&app, Subject::type_path()).as_deref(),
        Some("added 11 frames ago, changed 11 frames ago")
    );

    run(&mut app, 30);
    assert_eq!(
        ages_shown(&app, Subject::type_path()).as_deref(),
        Some("added 40s ago, changed 40s ago")
    );
}

#[test]
fn a_component_written_every_frame_reads_this_frame() {
    let mut app = timed_app(Duration::from_secs(1));
    app.register_type::<Motion>();
    app.add_systems(Update, speed_up);
    app.update();
    inspect(&mut app, (Subject::default(), Motion::default()));

    run(&mut app, 5);

    assert_eq!(
        ages_shown(&app, Motion::type_path()).as_deref(),
        Some("added 6 frames ago, changed this frame")
    );
    assert_eq!(
        ages_shown(&app, Subject::type_path()).as_deref(),
        Some("added 6 frames ago, changed 6 frames ago")
    );
}

#[test]
fn a_component_written_once_reads_the_frames_since_the_write_at_a_later_refresh() {
    fn write_on_third_run(mut runs: Local<u32>, mut motions: Query<&mut Motion>) {
        *runs += 1;
        if *runs == 3 {
            for mut motion in &mut motions {
                motion.speed += 1.0;
            }
        }
    }

    let mut app = timed_app(Duration::from_millis(100));
    app.register_type::<Motion>();
    app.add_systems(Update, write_on_third_run);
    app.update();
    inspect(&mut app, Motion::default());
    app.update();
    run(&mut app, 4);

    refresh(&mut app);

    assert_eq!(
        ages_shown(&app, Motion::type_path()).as_deref(),
        Some("added 7 frames ago, changed 5 frames ago")
    );
}

#[test]
fn an_entity_inspected_long_after_it_was_spawned_shows_hours_and_minutes() {
    let mut app = timed_app(Duration::from_secs(60));
    app.update();
    let entity = app.world_mut().spawn(Subject::default()).id();
    run(&mut app, 70);

    app.world_mut().spawn((InspectorUi, InspectorDetailsBody));
    select(
        &mut app,
        Some(InspectableEntity::new(entity, InspectorSource::Local)),
    );

    assert_eq!(
        ages_shown(&app, Subject::type_path()).as_deref(),
        Some("added 1h 10m ago, changed 1h 10m ago")
    );
}

#[test]
fn a_component_added_before_the_first_frame_dates_from_app_start() {
    let mut app = timed_app(Duration::from_secs(60));
    inspect(&mut app, Subject::default());

    run(&mut app, 3);

    assert_eq!(
        ages_shown(&app, Subject::type_path()).as_deref(),
        Some("added 3m 0s ago, changed 3m 0s ago")
    );
}

#[test]
fn without_real_time_only_the_ticks_line_shows() {
    let mut app = untimed_app();
    let entity = inspect(&mut app, Subject::default());

    let id = app.world().component_id::<Subject>().unwrap();
    assert_eq!(
        ticks_shown(&app, Subject::type_path()),
        Some(ticks_line(&app, entity, id))
    );
}

#[test]
fn the_log_is_recorded_while_the_inspector_is_hidden() {
    let mut app = timed_app(Duration::from_secs(1));
    let body = app
        .world_mut()
        .spawn((InspectorUi, InspectorDetailsBody, Visibility::Hidden))
        .id();
    app.update();
    let entity = app.world_mut().spawn(Subject::default()).id();
    select(
        &mut app,
        Some(InspectableEntity::new(entity, InspectorSource::Local)),
    );
    run(&mut app, 4);
    assert_eq!(ticks_shown(&app, Subject::type_path()), None);

    app.world_mut()
        .entity_mut(body)
        .insert(Visibility::Inherited);
    app.update();

    assert_eq!(
        ages_shown(&app, Subject::type_path()).as_deref(),
        Some("added 6 frames ago, changed 6 frames ago")
    );
}

#[test]
fn the_entity_section_shows_how_long_ago_the_entity_was_spawned() {
    let mut app = timed_app(Duration::from_secs(1));
    app.world_mut()
        .resource_mut::<DetailsCollapsed>()
        .chosen
        .insert(SECTION_KEY.into(), CollapseState::Expanded);
    app.update();
    let entity = inspect(&mut app, Subject::default());

    run(&mut app, 3);

    let spawn_tick = app.world().entity(entity).spawn_tick().get();
    let index = app.world().resource::<DetailsIndex>();
    let widget = &index.fields[&(SECTION_KEY.into(), "spawn_tick".to_string())];
    let expected = format!("{spawn_tick} (4 frames ago)");
    assert_eq!(displayed(&widget.value), expected);
    assert!(has_text(app.world(), widget.entity, &expected));
}

#[cfg(feature = "remote")]
#[test]
fn a_remote_selection_shows_no_ticks() {
    use crate::{
        remote::{world::RemoteWorlds, RemoteSource},
        WorldKind,
    };

    let mut app = test_app();
    app.world_mut().spawn((InspectorUi, InspectorDetailsBody));
    app.insert_resource(InspectorSources::remote_main("localhost", 1));
    app.update();
    let remote = Entity::from_raw_u32(7).unwrap();
    let write = |app: &mut App, name: &str| {
        let mut worlds = app.world_mut().resource_mut::<RemoteWorlds>();
        let mirror = worlds.get_mut(WorldKind::Main);
        mirror.write(
            remote,
            crate::remote::world::TreeComponents {
                name: Some(name.to_string()),
                ..Default::default()
            },
        );
    };
    app.world_mut()
        .resource_mut::<RemoteWorlds>()
        .get_mut(WorldKind::Main)
        .spawn(remote)
        .unwrap();
    write(&mut app, "remote");
    let source = InspectorSource::Remote(RemoteSource::new("localhost", 1, WorldKind::Main));
    select(&mut app, Some(InspectableEntity::new(remote, source)));

    write(&mut app, "renamed");
    refresh(&mut app);

    let index = app.world().resource::<DetailsIndex>();
    assert!(index.group(Name::type_path()).is_some());
    assert_eq!(ticks_shown(&app, Name::type_path()), None);
    assert!(!marked(&app, Name::type_path()));
}
