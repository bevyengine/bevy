extern crate std;

use alloc::{borrow::Cow, string::String, vec, vec::Vec};
use core::{
    cell::Cell,
    sync::atomic::{AtomicUsize, Ordering},
};
use std::sync::{Mutex, Once};

use bevy_app::App;
use bevy_ecs::{error::FallbackErrorHandler, prelude::*, system::RegisteredSystemError};

use crate::{prelude::*, ArgumentProblem, OperationError, OperationInfo, OperationRan, Operations};

#[derive(Resource, Default)]
struct Log(Vec<String>);

#[derive(Resource)]
struct Enabled(bool);

#[derive(Component)]
struct Marker;

struct Greet;

impl Operation for Greet {
    const ID: &'static str = "test.greet";
    const LABEL: &'static str = "Greet";
    const DESCRIPTION: &'static str = "Adds a greeting to the log";
    const PARAMETERS: &'static [OperationParam] = &[
        OperationParam::new("name", OperationValueKind::String, "Who to greet"),
        OperationParam::new("volume", OperationValueKind::Float, ""),
    ];

    fn run() -> OperationSystem {
        operation_system(|InRef(args): InRef<OperationArgs>, mut log: ResMut<Log>| {
            let name = args.get_str("name").unwrap_or("world");
            log.0.push(alloc::format!("hello {name}"));
            OperationResult::Finished
        })
    }

    fn availability() -> Option<AvailabilitySystem> {
        Some(availability_system(
            |_: InRef<OperationArgs>, enabled: Res<Enabled>| enabled.0,
        ))
    }
}

struct Decline;

impl Operation for Decline {
    const ID: &'static str = "test.decline";
    const LABEL: &'static str = "Decline";
    const UNDO: OperationUndo = OperationUndo::Skipped;

    fn run() -> OperationSystem {
        operation_system(|_: InRef<OperationArgs>| OperationResult::Canceled)
    }
}

struct GreetLoudly;

impl Operation for GreetLoudly {
    const ID: &'static str = Greet::ID;
    const LABEL: &'static str = "Greet Loudly";

    fn run() -> OperationSystem {
        operation_system(|_: InRef<OperationArgs>, mut log: ResMut<Log>| {
            log.0.push("HELLO".into());
            OperationResult::Finished
        })
    }
}

struct Scale;

impl Operation for Scale {
    const ID: &'static str = "test.scale";
    const LABEL: &'static str = "Scale";
    const PARAMETERS: &'static [OperationParam] =
        &[OperationParam::new("factor", OperationValueKind::Float, "").required()];

    fn run() -> OperationSystem {
        operation_system(|InRef(args): InRef<OperationArgs>, mut log: ResMut<Log>| {
            log.0.push(alloc::format!("{:?}", args.get_f64("factor")));
            OperationResult::Finished
        })
    }
}

struct UpTo;

#[derive(Resource)]
struct Ceiling(i64);

impl Operation for UpTo {
    const ID: &'static str = "test.up_to";
    const LABEL: &'static str = "Up To";
    const PARAMETERS: &'static [OperationParam] =
        &[OperationParam::new("limit", OperationValueKind::Int, "").required()];

    fn run() -> OperationSystem {
        operation_system(|InRef(args): InRef<OperationArgs>, mut log: ResMut<Log>| {
            log.0
                .push(alloc::format!("up to {:?}", args.get_i64("limit")));
            OperationResult::Finished
        })
    }

    fn availability() -> Option<AvailabilitySystem> {
        Some(availability_system(
            |InRef(args): InRef<OperationArgs>, ceiling: Res<Ceiling>| {
                args.get_i64("limit")
                    .is_some_and(|limit| limit >= ceiling.0)
            },
        ))
    }
}

struct NeedsMarker;

impl Operation for NeedsMarker {
    const ID: &'static str = "test.needs_marker";
    const LABEL: &'static str = "Needs Marker";

    fn run() -> OperationSystem {
        operation_system(|_: InRef<OperationArgs>, _marker: Single<&Marker>| {
            OperationResult::Finished
        })
    }
}

fn test_app() -> App {
    let mut app = App::new();
    app.add_plugins(OperationsPlugin)
        .init_resource::<Log>()
        .insert_resource(Enabled(true))
        .register_operation::<Greet>()
        .register_operation::<Decline>();
    app
}

fn log(app: &App) -> &[String] {
    &app.world().resource::<Log>().0
}

std::thread_local! {
    static FAILED: Cell<bool> = const { Cell::new(false) };
}

fn count_failures(app: &mut App) -> fn() -> bool {
    FAILED.set(false);
    app.insert_resource(FallbackErrorHandler(|_, _| FAILED.set(true)));
    || FAILED.get()
}

static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct WarningLog;

impl log::Log for WarningLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            WARNINGS
                .lock()
                .unwrap()
                .push(alloc::format!("{}", record.args()));
        }
    }

    fn flush(&self) {}
}

fn capture_warnings() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        log::set_logger(&WarningLog).unwrap();
        log::set_max_level(log::LevelFilter::Warn);
    });
}

fn warnings_naming(id: &str) -> usize {
    WARNINGS
        .lock()
        .unwrap()
        .iter()
        .filter(|warning| warning.contains(id))
        .count()
}

#[test]
fn registers_before_plugin_is_added() {
    let mut app = App::new();
    app.register_operation::<Decline>()
        .add_plugins(OperationsPlugin);
    assert!(app.world().resource::<Operations>().contains(Decline::ID));
    assert_eq!(
        app.world_mut().run_operation::<Decline>().unwrap(),
        OperationResult::Canceled
    );
}

#[test]
fn registers_after_plugin_is_added() {
    let mut app = App::new();
    app.add_plugins(OperationsPlugin)
        .register_operation::<Decline>();
    assert!(app.world().resource::<Operations>().contains(Decline::ID));
}

#[test]
fn lists_operations_in_registration_order() {
    let app = test_app();
    let operations = app.world().resource::<Operations>();
    let ids: Vec<_> = operations.iter().map(OperationInfo::id).collect();
    assert_eq!(ids, [Greet::ID, Decline::ID]);
    let greet = operations.get(Greet::ID).unwrap();
    assert_eq!(greet.label(), "Greet");
    assert_eq!(greet.description(), "Adds a greeting to the log");
    assert_eq!(greet.parameters()[0].name(), "name");
    assert_eq!(greet.parameters()[0].kind(), OperationValueKind::String);
    assert_eq!(greet.parameters()[0].description(), "Who to greet");
    assert!(!greet.parameters()[0].is_required());
}

#[test]
fn the_undo_declaration_is_read_from_the_registry_by_id() {
    struct Pan;

    impl Operation for Pan {
        const ID: &'static str = "test.pan";
        const LABEL: &'static str = "Pan";
        const UNDO: OperationUndo = OperationUndo::Skipped;

        fn run() -> OperationSystem {
            operation_system(|_: InRef<OperationArgs>| OperationResult::Finished)
        }
    }

    let mut app = test_app();
    app.register_operation::<Pan>()
        .register_operation_with(OperationRegistration::new(
            OperationInfo::new("test.zoom", "Zoom").with_undo(OperationUndo::Skipped),
            |_: InRef<OperationArgs>| OperationResult::Finished,
        ));
    let operations = app.world().resource::<Operations>();
    let undo = |id| operations.get(id).unwrap().undo();
    assert_eq!(undo(Greet::ID), OperationUndo::Recorded);
    assert_eq!(undo(Pan::ID), OperationUndo::Skipped);
    assert_eq!(undo("test.zoom"), OperationUndo::Skipped);
}

#[test]
fn runs_by_type_and_by_id() {
    let mut app = test_app();
    app.world_mut().run_operation::<Greet>().unwrap();
    app.world_mut().run_operation_by_id(Greet::ID).unwrap();
    assert_eq!(log(&app), ["hello world", "hello world"]);
}

#[test]
fn passes_args_to_run_system() {
    let mut app = test_app();
    let args = OperationArgs::new().with("name", "bevy");
    app.world_mut()
        .run_operation_with::<Greet>(args.clone())
        .unwrap();
    app.world_mut()
        .run_operation_by_id_with(Greet::ID, args)
        .unwrap();
    assert_eq!(log(&app), ["hello bevy", "hello bevy"]);
}

#[test]
fn returns_run_system_result() {
    let mut app = test_app();
    let world = app.world_mut();
    assert_eq!(
        world.run_operation::<Greet>().unwrap(),
        OperationResult::Finished
    );
    assert_eq!(
        world.run_operation::<Decline>().unwrap(),
        OperationResult::Canceled
    );
}

#[test]
fn unavailable_operation_does_not_run() {
    let mut app = test_app();
    app.insert_resource(Enabled(false));
    let world = app.world_mut();
    assert!(!world.is_operation_available(Greet::ID).unwrap());
    assert!(matches!(
        world.run_operation::<Greet>(),
        Err(OperationError::Unavailable(id)) if id == Greet::ID
    ));
    assert!(log(&app).is_empty());
}

#[test]
fn skipped_availability_means_unavailable() {
    let mut app = test_app();
    app.register_operation_with(
        OperationRegistration::new(
            OperationInfo::new("test.marked", "Marked"),
            |_: InRef<OperationArgs>| OperationResult::Finished,
        )
        .with_availability(|_: InRef<OperationArgs>, _marker: Single<&Marker>| true),
    );
    let world = app.world_mut();
    assert!(!world.is_operation_available("test.marked").unwrap());
    world.spawn(Marker);
    assert!(world.is_operation_available("test.marked").unwrap());
}

#[test]
fn failed_availability_reports_an_error() {
    let mut app = test_app();
    app.world_mut().remove_resource::<Enabled>();
    assert!(matches!(
        app.world_mut().run_operation::<Greet>(),
        Err(OperationError::Availability { id, .. }) if id == Greet::ID
    ));
    assert!(log(&app).is_empty());
}

#[test]
fn unknown_id_is_an_error() {
    let mut app = test_app();
    let world = app.world_mut();
    assert!(matches!(
        world.run_operation_by_id("test.missing"),
        Err(OperationError::Unknown(id)) if id == "test.missing"
    ));
    assert!(matches!(
        world.is_operation_available("test.missing"),
        Err(OperationError::Unknown(_))
    ));
}

#[test]
fn undeclared_argument_is_rejected() {
    let mut app = test_app();
    let result = app
        .world_mut()
        .run_operation_with::<Greet>(OperationArgs::new().with("shout", true));
    assert!(matches!(
        result,
        Err(OperationError::Argument { name, problem: ArgumentProblem::Undeclared, .. }) if name == "shout"
    ));
    assert!(log(&app).is_empty());
}

#[test]
fn argument_of_wrong_kind_is_rejected() {
    let mut app = test_app();
    let result = app
        .world_mut()
        .run_operation_with::<Greet>(OperationArgs::new().with("name", 3));
    assert!(matches!(
        result,
        Err(OperationError::Argument {
            problem: ArgumentProblem::WrongKind {
                expected: OperationValueKind::String,
                found: OperationValueKind::Int
            },
            ..
        })
    ));
    assert!(log(&app).is_empty());
}

#[test]
fn int_argument_is_accepted_as_float() {
    let mut app = test_app();
    app.register_operation::<Scale>();
    app.world_mut()
        .run_operation_with::<Scale>(OperationArgs::new().with("factor", 2))
        .unwrap();
    assert_eq!(log(&app), ["Some(2.0)"]);
}

#[test]
fn missing_required_argument_is_rejected() {
    let mut app = test_app();
    app.register_operation::<Scale>();
    assert!(matches!(
        app.world_mut().run_operation::<Scale>(),
        Err(OperationError::Argument { name, problem: ArgumentProblem::Missing, .. }) if name == "factor"
    ));
    assert!(log(&app).is_empty());
}

#[test]
fn reregistering_replaces_entry_and_unregisters_old_systems() {
    let mut app = test_app();
    let operations = app.world().resource::<Operations>();
    let old = operations.entry(Greet::ID).unwrap();
    let (old_run, old_available) = (old.run, old.available.unwrap());

    app.register_operation::<GreetLoudly>();

    let operations = app.world().resource::<Operations>();
    assert_eq!(operations.len(), 2);
    assert_eq!(operations.iter().next().unwrap().label(), "Greet Loudly");

    let world = app.world_mut();
    assert!(matches!(
        world.run_system_with(old_run, &OperationArgs::new()),
        Err(RegisteredSystemError::SystemIdNotRegistered(_))
    ));
    assert!(matches!(
        world.run_system_with(old_available, &OperationArgs::new()),
        Err(RegisteredSystemError::SystemIdNotRegistered(_))
    ));

    world.run_operation_by_id(Greet::ID).unwrap();
    assert_eq!(log(&app), ["HELLO"]);
}

#[test]
fn runtime_operation_with_owned_id_runs_and_unregisters() {
    let mut app = test_app();
    let id = String::from("runtime.add");
    let info = OperationInfo::new(id.clone(), String::from("Add"))
        .with_description(String::from("Adds to the log"))
        .with_parameters(vec![OperationParam::owned(
            String::from("text"),
            OperationValueKind::String,
            "",
        )
        .required()]);
    app.register_operation_with(OperationRegistration::new(
        info,
        |InRef(args): InRef<OperationArgs>, mut log: ResMut<Log>| {
            log.0.push(args.get_str("text").unwrap().into());
            OperationResult::Finished
        },
    ));

    let world = app.world_mut();
    let run = world
        .resource::<Operations>()
        .entry(&id)
        .map(|entry| entry.run)
        .unwrap();
    world
        .run_operation_by_id_with(&id, OperationArgs::new().with("text", "runtime"))
        .unwrap();

    assert!(world.unregister_operation(&id));
    assert!(!world.unregister_operation(&id));
    assert!(!world.resource::<Operations>().contains(&id));
    assert!(matches!(
        world.run_system_with(run, &OperationArgs::new()),
        Err(RegisteredSystemError::SystemIdNotRegistered(_))
    ));
    assert!(matches!(
        world.run_operation_by_id(&id),
        Err(OperationError::Unknown(_))
    ));
    assert_eq!(log(&app), ["runtime"]);
}

#[test]
fn unregistering_keeps_order_of_the_rest() {
    let mut app = test_app();
    app.register_operation::<Scale>();
    assert!(app.world_mut().unregister_operation(Greet::ID));
    let operations = app.world().resource::<Operations>();
    let ids: Vec<_> = operations.iter().map(OperationInfo::id).collect();
    assert_eq!(ids, [Decline::ID, Scale::ID]);
    assert_eq!(operations.get(Scale::ID).unwrap().label(), "Scale");
}

#[test]
fn operation_runs_other_operations_directly_and_through_commands() {
    let mut app = test_app();
    app.register_operation_with(OperationRegistration::new(
        OperationInfo::new("test.both", "Both"),
        |_: InRef<OperationArgs>, world: &mut World| {
            world.run_operation::<Greet>().unwrap();
            world
                .commands()
                .run_operation_with::<Greet>(OperationArgs::new().with("name", "later"));
            world.resource_mut::<Log>().0.push("both".into());
            OperationResult::Finished
        },
    ));
    app.world_mut().run_operation_by_id("test.both").unwrap();
    assert_eq!(log(&app), ["hello world", "both", "hello later"]);
}

#[test]
fn operation_running_itself_directly_gets_an_error() {
    #[derive(Resource)]
    struct Nested(bool);

    let mut app = test_app();
    app.register_operation_with(OperationRegistration::new(
        OperationInfo::new("test.again", "Again"),
        |_: InRef<OperationArgs>, world: &mut World| {
            let nested = world.run_operation_by_id("test.again");
            world.insert_resource(Nested(matches!(nested, Err(OperationError::Recursive(_)))));
            OperationResult::Finished
        },
    ));
    app.world_mut().run_operation_by_id("test.again").unwrap();
    assert!(app.world().resource::<Nested>().0);
}

#[test]
fn operation_can_unregister_itself_while_running() {
    let mut app = test_app();
    app.register_operation_with(OperationRegistration::new(
        OperationInfo::new("test.once", "Once"),
        |_: InRef<OperationArgs>, world: &mut World| {
            assert!(world.unregister_operation("test.once"));
            OperationResult::Finished
        },
    ));
    let world = app.world_mut();
    let run = world
        .resource::<Operations>()
        .entry("test.once")
        .unwrap()
        .run;
    assert_eq!(
        world.run_operation_by_id("test.once").unwrap(),
        OperationResult::Finished
    );
    assert!(!world.resource::<Operations>().contains("test.once"));
    assert!(matches!(
        world.run_system_with(run, &OperationArgs::new()),
        Err(RegisteredSystemError::SystemIdNotRegistered(_))
    ));
}

#[test]
fn operation_can_replace_itself_while_running() {
    let mut app = test_app();
    app.register_operation_with(OperationRegistration::new(
        OperationInfo::new(Greet::ID, "Replace"),
        |_: InRef<OperationArgs>, world: &mut World| {
            world.register_operation::<GreetLoudly>();
            OperationResult::Finished
        },
    ));
    let world = app.world_mut();
    world.run_operation_by_id(Greet::ID).unwrap();
    world.run_operation_by_id(Greet::ID).unwrap();
    assert_eq!(log(&app), ["HELLO"]);
}

#[test]
fn skipped_run_system_is_reported_from_world() {
    let mut app = test_app();
    app.register_operation::<NeedsMarker>();
    assert!(matches!(
        app.world_mut().run_operation::<NeedsMarker>(),
        Err(OperationError::Skipped { id, .. }) if id == NeedsMarker::ID
    ));
}

#[test]
fn ran_event_reports_id_checked_args_undo_and_result() {
    #[derive(Resource, Default)]
    struct Ran(Vec<OperationRan>);

    let mut app = test_app();
    app.init_resource::<Ran>()
        .add_observer(|ran: On<OperationRan>, mut seen: ResMut<Ran>| seen.0.push(ran.clone()));

    app.world_mut()
        .run_operation_with::<Greet>(OperationArgs::new().with("volume", 2))
        .unwrap();
    app.world_mut().run_operation::<Decline>().unwrap();
    app.insert_resource(Enabled(false));
    app.world_mut().run_operation::<Greet>().ok();

    assert_eq!(
        app.world().resource::<Ran>().0,
        vec![
            OperationRan {
                id: Cow::Borrowed(Greet::ID),
                args: OperationArgs::new().with("volume", 2.0),
                undo: OperationUndo::Recorded,
                result: OperationResult::Finished
            },
            OperationRan {
                id: Cow::Borrowed(Decline::ID),
                args: OperationArgs::new(),
                undo: OperationUndo::Skipped,
                result: OperationResult::Canceled
            },
        ]
    );
}

#[test]
fn ran_event_sees_commands_of_the_operation() {
    #[derive(Resource, Default)]
    struct MarkersSeen(usize);

    let mut app = test_app();
    app.init_resource::<MarkersSeen>()
        .register_operation_with(OperationRegistration::new(
            OperationInfo::new("test.spawn", "Spawn"),
            |_: InRef<OperationArgs>, mut commands: Commands| {
                commands.spawn(Marker);
                OperationResult::Finished
            },
        ))
        .add_observer(
            |_ran: On<OperationRan>, markers: Query<&Marker>, mut seen: ResMut<MarkersSeen>| {
                seen.0 = markers.iter().count();
            },
        );
    app.world_mut().run_operation_by_id("test.spawn").unwrap();
    assert_eq!(app.world().resource::<MarkersSeen>().0, 1);
}

#[test]
fn commands_run_operations_by_type_and_by_id() {
    let mut app = test_app();
    let world = app.world_mut();
    let mut commands = world.commands();
    commands.run_operation::<Greet>();
    commands.run_operation_with::<Greet>(OperationArgs::new().with("name", "a"));
    commands.run_operation_by_id(Greet::ID);
    commands.run_operation_by_id_with(Greet::ID, OperationArgs::new().with("name", "b"));
    world.flush();
    assert_eq!(
        log(&app),
        ["hello world", "hello a", "hello world", "hello b"]
    );
}

#[test]
fn commands_skip_unavailable_operation_without_error() {
    let mut app = test_app();
    let failed = count_failures(&mut app);
    app.insert_resource(Enabled(false));
    let world = app.world_mut();
    world.commands().run_operation::<Greet>();
    world.flush();
    assert!(log(&app).is_empty());
    assert!(!failed());
}

#[test]
fn commands_warn_on_skipped_run_without_error() {
    capture_warnings();
    let mut app = test_app();
    let failed = count_failures(&mut app);
    app.register_operation_with(OperationRegistration::new(
        OperationInfo::new("test.skipped_from_commands", "Skipped"),
        |_: InRef<OperationArgs>, _marker: Single<&Marker>| OperationResult::Finished,
    ));
    let world = app.world_mut();
    world
        .commands()
        .run_operation_by_id("test.skipped_from_commands");
    world.flush();
    assert!(!failed());
    assert_eq!(warnings_naming("test.skipped_from_commands"), 1);
}

#[test]
fn commands_warn_on_unknown_id_without_error() {
    capture_warnings();
    let mut app = test_app();
    let failed = count_failures(&mut app);
    let world = app.world_mut();
    world
        .commands()
        .run_operation_by_id("test.missing_from_commands");
    world.flush();
    assert!(!failed());
    assert_eq!(warnings_naming("test.missing_from_commands"), 1);
}

#[test]
fn args_keep_order_and_replace_in_place() {
    let mut args = OperationArgs::new().with("a", 1).with("b", true);
    args.set("a", 2.5);
    let entries: Vec<_> = args
        .iter()
        .map(|(name, value)| (name, value.clone()))
        .collect();
    assert_eq!(
        entries,
        [
            ("a", crate::OperationValue::Float(2.5)),
            ("b", crate::OperationValue::Bool(true))
        ]
    );
    assert_eq!(args.get_i64("a"), None);
    assert_eq!(args.get_f64("a"), Some(2.5));
    assert_eq!(args.get("missing"), None);
}

#[test]
fn availability_receives_the_arguments_of_the_run() {
    let mut app = test_app();
    app.insert_resource(Ceiling(5)).register_operation::<UpTo>();
    let world = app.world_mut();

    assert!(world
        .is_operation_available_with(UpTo::ID, OperationArgs::new().with("limit", 7))
        .unwrap());
    assert!(!world
        .is_operation_available_with(UpTo::ID, OperationArgs::new().with("limit", 2))
        .unwrap());
    assert!(matches!(
        world.run_operation_with::<UpTo>(OperationArgs::new().with("limit", 2)),
        Err(OperationError::Unavailable(_))
    ));
    world
        .run_operation_with::<UpTo>(OperationArgs::new().with("limit", 7))
        .unwrap();
    assert_eq!(log(&app), ["up to Some(7)"]);
}

#[test]
fn availability_with_rejected_arguments_is_an_error() {
    let mut app = test_app();
    app.insert_resource(Ceiling(5)).register_operation::<UpTo>();

    assert!(matches!(
        app.world_mut().is_operation_available(UpTo::ID),
        Err(OperationError::Argument { .. })
    ));
}

struct UpToWithReason;

#[derive(Resource, Default)]
struct ReasonsAsked(AtomicUsize);

impl Operation for UpToWithReason {
    const ID: &'static str = "test.up_to_with_reason";
    const LABEL: &'static str = "Up To";
    const DESCRIPTION: &'static str = "Runs up to a limit";
    const PARAMETERS: &'static [OperationParam] =
        &[OperationParam::new("limit", OperationValueKind::Int, "").required()];

    fn run() -> OperationSystem {
        UpTo::run()
    }

    fn availability() -> Option<AvailabilitySystem> {
        UpTo::availability()
    }

    fn unavailable_reason() -> Option<ReasonSystem> {
        Some(reason_system(
            |InRef(args): InRef<OperationArgs>, ceiling: Res<Ceiling>, asked: Res<ReasonsAsked>| {
                asked.0.fetch_add(1, Ordering::Relaxed);
                let limit = args.get_i64("limit")?;
                Some(alloc::format!("{} short", ceiling.0 - limit))
            },
        ))
    }
}

fn reason_app() -> App {
    let mut app = test_app();
    app.insert_resource(Ceiling(5))
        .init_resource::<ReasonsAsked>()
        .register_operation::<UpToWithReason>();
    app
}

fn reasons_asked(app: &App) -> usize {
    app.world()
        .resource::<ReasonsAsked>()
        .0
        .load(Ordering::Relaxed)
}

fn reason(app: &mut App, limit: i64) -> Option<String> {
    app.world_mut()
        .operation_unavailable_reason(
            UpToWithReason::ID,
            OperationArgs::new().with("limit", limit),
        )
        .unwrap()
}

#[test]
fn reason_is_given_only_while_unavailable_and_receives_the_arguments() {
    let mut app = reason_app();
    assert_eq!(reason(&mut app, 2).as_deref(), Some("3 short"));
    assert_eq!(reason(&mut app, 4).as_deref(), Some("1 short"));
    assert_eq!(reasons_asked(&app), 2);
    assert_eq!(reason(&mut app, 5), None);
    assert_eq!(reason(&mut app, 9), None);
    assert_eq!(reasons_asked(&app), 2);
}

#[test]
fn operation_without_a_reason_gives_none_while_unavailable() {
    let mut app = test_app();
    app.insert_resource(Enabled(false));
    assert_eq!(
        app.world_mut()
            .operation_unavailable_reason(Greet::ID, OperationArgs::new())
            .unwrap(),
        None
    );
}

#[test]
fn reason_with_rejected_arguments_or_unknown_id_is_an_error() {
    let mut app = reason_app();
    let world = app.world_mut();
    assert!(matches!(
        world.operation_unavailable_reason(UpToWithReason::ID, OperationArgs::new()),
        Err(OperationError::Argument { .. })
    ));
    assert!(matches!(
        world.operation_unavailable_reason("test.missing", OperationArgs::new()),
        Err(OperationError::Unknown(_))
    ));
}

#[test]
fn reason_system_is_freed_on_replace_and_unregister() {
    let mut app = reason_app();
    let reason_of = |app: &App| {
        app.world()
            .resource::<Operations>()
            .entry(UpToWithReason::ID)
            .and_then(|entry| entry.reason)
            .unwrap()
    };
    let first = reason_of(&app);
    app.register_operation::<UpToWithReason>();
    let second = reason_of(&app);
    assert_ne!(first, second);
    assert!(matches!(
        app.world_mut()
            .run_system_with(first, &OperationArgs::new()),
        Err(RegisteredSystemError::SystemIdNotRegistered(_))
    ));

    assert!(app.world_mut().unregister_operation(UpToWithReason::ID));
    assert!(matches!(
        app.world_mut()
            .run_system_with(second, &OperationArgs::new()),
        Err(RegisteredSystemError::SystemIdNotRegistered(_))
    ));
}

#[test]
fn runtime_operation_with_a_reason_gives_it_while_unavailable() {
    let mut app = test_app();
    app.register_operation_with(
        OperationRegistration::new(
            OperationInfo::new("runtime.gated", "Gated"),
            |_: InRef<OperationArgs>| OperationResult::Finished,
        )
        .with_availability(|_: InRef<OperationArgs>, enabled: Res<Enabled>| enabled.0)
        .with_reason(|_: InRef<OperationArgs>| Some(String::from("Switched off"))),
    );
    let world = app.world_mut();
    assert_eq!(
        world
            .operation_unavailable_reason("runtime.gated", OperationArgs::new())
            .unwrap(),
        None
    );
    world.insert_resource(Enabled(false));
    assert_eq!(
        world
            .operation_unavailable_reason("runtime.gated", OperationArgs::new())
            .unwrap()
            .as_deref(),
        Some("Switched off")
    );
    assert!(world.unregister_operation("runtime.gated"));
}

#[test]
fn ran_event_of_an_operation_fires_after_those_it_runs() {
    #[derive(Resource, Default)]
    struct Ran(Vec<String>);

    let mut app = test_app();
    app.init_resource::<Ran>()
        .add_observer(|ran: On<OperationRan>, mut seen: ResMut<Ran>| {
            seen.0.push(ran.id.clone().into_owned());
        })
        .register_operation_with(OperationRegistration::new(
            OperationInfo::new("test.outer", "Outer"),
            |_: InRef<OperationArgs>, world: &mut World| {
                world.run_operation::<Decline>().unwrap();
                world.commands().run_operation::<Greet>();
                OperationResult::Finished
            },
        ));
    app.world_mut().run_operation_by_id("test.outer").unwrap();
    assert_eq!(
        app.world().resource::<Ran>().0,
        [Decline::ID, Greet::ID, "test.outer"]
    );
}

#[test]
fn operation_that_panicked_reports_it_on_later_runs() {
    let mut app = test_app();
    app.register_operation_with(OperationRegistration::new(
        OperationInfo::new("test.panics", "Panics"),
        |_: InRef<OperationArgs>| -> OperationResult { panic!("expected panic in a test") },
    ));
    let world = app.world_mut();
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        world.run_operation_by_id("test.panics").ok();
    }));
    assert!(unwound.is_err());
    assert!(matches!(
        world.run_operation_by_id("test.panics"),
        Err(OperationError::Poisoned(id)) if id == "test.panics"
    ));
}

#[test]
fn operation_without_availability_or_reason_registers_no_system_for_them() {
    let app = test_app();
    let operations = app.world().resource::<Operations>();
    let decline = operations.entry(Decline::ID).unwrap();
    assert!(decline.available.is_none());
    assert!(decline.reason.is_none());
    let greet = operations.entry(Greet::ID).unwrap();
    assert!(greet.available.is_some());
    assert!(greet.reason.is_none());
}

#[test]
fn registering_over_another_operation_from_app_warns() {
    capture_warnings();
    let mut app = test_app();
    app.register_operation_with(OperationRegistration::new(
        OperationInfo::new("test.warned", "First"),
        |_: InRef<OperationArgs>| OperationResult::Finished,
    ))
    .register_operation_with(OperationRegistration::new(
        OperationInfo::new("test.warned", "Second"),
        |_: InRef<OperationArgs>| OperationResult::Finished,
    ));
    assert_eq!(warnings_naming("test.warned"), 1);
}

#[test]
fn registering_the_same_operation_again_does_not_warn() {
    capture_warnings();
    let mut app = test_app();
    app.register_operation::<Scale>()
        .register_operation::<Scale>();
    assert_eq!(warnings_naming(Scale::ID), 0);
}

#[test]
fn registering_from_world_returns_the_replaced_operation() {
    let mut app = test_app();
    let world = app.world_mut();
    assert_eq!(world.register_operation::<Scale>(), None);
    let replaced = world.register_operation::<GreetLoudly>().unwrap();
    assert_eq!(replaced.label(), "Greet");
}

#[test]
fn required_argument_is_read_by_kind() {
    let entity = Entity::from_raw_u32(7).unwrap();
    let args = OperationArgs::new()
        .with("on", true)
        .with("count", 3)
        .with("scale", 0.5)
        .with("name", "a")
        .with("target", entity);
    assert!(args.required::<bool>("on"));
    assert_eq!(args.required::<i64>("count"), 3);
    assert_eq!(args.required::<f64>("scale"), 0.5);
    assert_eq!(args.required::<&str>("name"), "a");
    assert_eq!(args.required::<Entity>("target"), entity);
}

#[test]
#[should_panic(expected = "argument `count` is missing or holds another kind of value")]
fn required_argument_of_another_kind_panics() {
    OperationArgs::new()
        .with("count", 3)
        .required::<f64>("count");
}

#[cfg(feature = "ui")]
mod ui {
    use bevy_ui::InteractionDisabled;
    use bevy_ui_widgets::{Activate, MenuItemCheckbox, ValueChange};

    use super::*;
    use crate::OperationUnavailableReason;

    fn disabled(app: &App, widget: Entity) -> bool {
        app.world().entity(widget).contains::<InteractionDisabled>()
    }

    fn reason_of(app: &App, widget: Entity) -> Option<&OperationUnavailableReason> {
        app.world().get::<OperationUnavailableReason>(widget)
    }

    fn given(reason: &str) -> Option<OperationUnavailableReason> {
        Some(OperationUnavailableReason::Given(reason.into()))
    }

    fn up_to(limit: i64) -> RunOperation {
        RunOperation::new::<UpToWithReason>().with_args(OperationArgs::new().with("limit", limit))
    }

    #[test]
    fn activating_bound_widget_runs_operation_with_args() {
        let mut app = test_app();
        let binding =
            RunOperation::new::<Greet>().with_args(OperationArgs::new().with("name", "button"));
        let widget = app.world_mut().spawn(binding).id();
        let other = app.world_mut().spawn_empty().id();

        app.world_mut().trigger(Activate { entity: widget });
        app.world_mut().trigger(Activate { entity: other });
        app.world_mut().flush();

        assert_eq!(log(&app), ["hello button"]);
    }

    #[test]
    fn toggling_a_bound_checkbox_menu_item_runs_the_operation_either_way() {
        let mut app = test_app();
        let binding =
            RunOperation::new::<Greet>().with_args(OperationArgs::new().with("name", "item"));
        let item = app
            .world_mut()
            .spawn((MenuItemCheckbox, binding.clone()))
            .id();
        let plain = app.world_mut().spawn(binding).id();

        for (source, value) in [(item, true), (item, false), (plain, true)] {
            app.world_mut().trigger(ValueChange {
                source,
                value,
                is_final: true,
            });
        }
        app.world_mut().flush();

        assert_eq!(log(&app), ["hello item", "hello item"]);
    }

    #[test]
    fn activating_widget_with_skipped_run_does_not_reach_error_handler() {
        let mut app = test_app();
        let failed = count_failures(&mut app);
        app.register_operation::<NeedsMarker>();
        let widget = app
            .world_mut()
            .spawn(RunOperation::new::<NeedsMarker>())
            .id();
        app.world_mut().trigger(Activate { entity: widget });
        app.world_mut().flush();
        assert!(!failed());
    }

    #[test]
    fn widget_is_disabled_while_operation_is_unavailable() {
        let mut app = test_app();
        let widget = app.world_mut().spawn(RunOperation::by_id(Greet::ID)).id();

        app.update();
        assert!(!disabled(&app, widget));

        app.insert_resource(Enabled(false));
        app.update();
        assert!(disabled(&app, widget));

        app.insert_resource(Enabled(true));
        app.update();
        assert!(!disabled(&app, widget));
    }

    #[test]
    fn widgets_bound_to_one_operation_with_different_args_get_their_own_disabled_state() {
        let mut app = test_app();
        app.insert_resource(Ceiling(5)).register_operation::<UpTo>();
        let bind = |limit: i64| {
            RunOperation::new::<UpTo>().with_args(OperationArgs::new().with("limit", limit))
        };
        let low = app.world_mut().spawn(bind(2)).id();
        let high = app.world_mut().spawn(bind(7)).id();
        let high_again = app.world_mut().spawn(bind(7)).id();

        app.update();
        assert!(disabled(&app, low));
        assert!(!disabled(&app, high));
        assert!(!disabled(&app, high_again));

        app.insert_resource(Ceiling(1));
        app.update();
        assert!(!disabled(&app, low));
        assert!(!disabled(&app, high));

        app.insert_resource(Ceiling(10));
        app.update();
        for widget in [low, high, high_again] {
            assert!(disabled(&app, widget));
        }
    }

    #[test]
    fn widget_with_rejected_args_is_disabled_with_the_problem() {
        let mut app = test_app();
        let widget = app
            .world_mut()
            .spawn(RunOperation::new::<Greet>().with_args(OperationArgs::new().with("unknown", 1)))
            .id();
        app.update();
        assert!(disabled(&app, widget));
        assert!(matches!(
            reason_of(&app, widget),
            Some(OperationUnavailableReason::InvalidArguments(_))
        ));
    }

    #[test]
    fn widget_bound_to_an_unavailable_operation_is_disabled_before_the_next_update() {
        let mut app = test_app();
        let world = app.world_mut();
        let widget = world.spawn(RunOperation::by_id("test.missing")).id();
        world.flush();
        assert!(world.entity(widget).contains::<InteractionDisabled>());
    }

    #[test]
    fn widget_bound_to_unknown_id_warns_once_and_recovers_when_registered() {
        capture_warnings();
        let mut app = test_app();
        let first = app
            .world_mut()
            .spawn(RunOperation::by_id("test.registered_later"))
            .id();
        let second = app
            .world_mut()
            .spawn(RunOperation::by_id("test.registered_later"))
            .id();
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(warnings_naming("test.registered_later"), 1);
        for widget in [first, second] {
            assert!(disabled(&app, widget));
            assert_eq!(
                reason_of(&app, widget),
                Some(&OperationUnavailableReason::UnknownOperation)
            );
        }

        app.register_operation_with(OperationRegistration::new(
            OperationInfo::new("test.registered_later", "Later"),
            |_: InRef<OperationArgs>| OperationResult::Finished,
        ));
        app.update();
        for widget in [first, second] {
            assert!(!disabled(&app, widget));
            assert_eq!(reason_of(&app, widget), None);
        }
    }

    #[test]
    fn disable_the_app_added_before_binding_stays() {
        let mut app = test_app();
        let widget = app
            .world_mut()
            .spawn((RunOperation::new::<Greet>(), InteractionDisabled))
            .id();
        app.update();
        assert!(disabled(&app, widget));

        app.insert_resource(Enabled(false));
        app.update();
        app.insert_resource(Enabled(true));
        app.update();
        assert!(disabled(&app, widget));

        app.world_mut().entity_mut(widget).remove::<RunOperation>();
        app.world_mut().flush();
        assert!(disabled(&app, widget));
    }

    #[test]
    fn disable_the_app_adds_while_the_binding_disabled_stays_when_available() {
        let mut app = test_app();
        app.insert_resource(Enabled(false));
        let widget = app.world_mut().spawn(RunOperation::new::<Greet>()).id();
        app.update();
        assert!(disabled(&app, widget));

        app.world_mut()
            .entity_mut(widget)
            .insert(InteractionDisabled);
        app.update();
        app.insert_resource(Enabled(true));
        app.update();
        assert!(disabled(&app, widget));

        app.world_mut().entity_mut(widget).remove::<RunOperation>();
        app.world_mut().flush();
        assert!(disabled(&app, widget));
    }

    #[test]
    fn removing_the_apps_disable_while_unavailable_leaves_the_binding_disabling() {
        let mut app = test_app();
        app.insert_resource(Enabled(false));
        let widget = app
            .world_mut()
            .spawn((RunOperation::new::<Greet>(), InteractionDisabled))
            .id();
        app.update();

        app.world_mut()
            .entity_mut(widget)
            .remove::<InteractionDisabled>();
        app.update();
        assert!(disabled(&app, widget));

        app.insert_resource(Enabled(true));
        app.update();
        assert!(!disabled(&app, widget));
    }

    #[test]
    fn unbinding_removes_only_the_disable_the_binding_added() {
        let mut app = test_app();
        app.insert_resource(Enabled(false));
        let widget = app.world_mut().spawn(RunOperation::new::<Greet>()).id();
        app.update();
        assert!(disabled(&app, widget));

        app.world_mut().entity_mut(widget).remove::<RunOperation>();
        app.world_mut().flush();
        assert!(!disabled(&app, widget));
    }

    #[test]
    fn reason_is_on_the_widget_while_unavailable_and_goes_when_available() {
        let mut app = reason_app();
        let widget = app.world_mut().spawn(up_to(3)).id();
        app.update();
        assert_eq!(reason_of(&app, widget).cloned(), given("2 short"));

        app.insert_resource(Ceiling(4));
        app.update();
        assert_eq!(reason_of(&app, widget).cloned(), given("1 short"));

        app.insert_resource(Ceiling(1));
        app.update();
        assert_eq!(reason_of(&app, widget), None);
    }

    #[test]
    fn reason_is_asked_once_a_frame_for_each_unavailable_pair_and_never_while_available() {
        let mut app = reason_app();
        for limit in [3, 3, 9] {
            app.world_mut().spawn(up_to(limit));
        }
        app.update();
        assert_eq!(reasons_asked(&app), 1);
        app.update();
        app.update();
        assert_eq!(reasons_asked(&app), 3);

        app.insert_resource(Ceiling(1));
        app.update();
        app.update();
        assert_eq!(reasons_asked(&app), 3);
    }

    #[test]
    fn widgets_bound_with_different_args_get_their_own_reasons() {
        let mut app = reason_app();
        let low = app.world_mut().spawn(up_to(1)).id();
        let lower = app.world_mut().spawn(up_to(0)).id();
        let enough = app.world_mut().spawn(up_to(6)).id();
        app.update();
        assert_eq!(reason_of(&app, low).cloned(), given("4 short"));
        assert_eq!(reason_of(&app, lower).cloned(), given("5 short"));
        assert_eq!(reason_of(&app, enough), None);
    }

    #[test]
    fn unchanged_reason_is_not_written_again() {
        let mut app = reason_app();
        let widget = app.world_mut().spawn(up_to(3)).id();
        app.update();
        let written = |app: &App| {
            app.world()
                .entity(widget)
                .get_ref::<OperationUnavailableReason>()
                .unwrap()
                .last_changed()
        };
        let first = written(&app);
        app.update();
        app.update();
        assert_eq!(written(&app), first);
    }

    #[test]
    fn removing_binding_removes_the_reason() {
        let mut app = reason_app();
        let widget = app.world_mut().spawn(up_to(3)).id();
        app.update();
        app.world_mut().entity_mut(widget).remove::<RunOperation>();
        app.world_mut().flush();
        assert_eq!(reason_of(&app, widget), None);
        assert!(!disabled(&app, widget));
    }

    #[test]
    fn many_bindings_check_each_operation_once_a_frame() {
        #[derive(Resource, Default)]
        struct Checks([AtomicUsize; 5]);

        let mut app = test_app();
        app.init_resource::<Checks>();
        for index in 0..5 {
            app.register_operation_with(
                OperationRegistration::new(
                    OperationInfo::new(alloc::format!("test.many.{index}"), "Many"),
                    |_: InRef<OperationArgs>| OperationResult::Finished,
                )
                .with_availability(
                    move |_: InRef<OperationArgs>, checks: Res<Checks>| {
                        checks.0[index].fetch_add(1, Ordering::Relaxed);
                        true
                    },
                ),
            );
        }
        for binding in 0..500 {
            app.world_mut().spawn(RunOperation::by_id(alloc::format!(
                "test.many.{}",
                binding % 5
            )));
        }
        app.update();
        let counts = |app: &App| {
            app.world()
                .resource::<Checks>()
                .0
                .iter()
                .map(|count| count.load(Ordering::Relaxed))
                .collect::<Vec<_>>()
        };
        let before = counts(&app);
        app.update();
        app.update();
        let after = counts(&app);
        for (before, after) in before.iter().zip(after) {
            assert_eq!(after - before, 2);
        }
    }
}
