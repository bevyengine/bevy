extern crate std;

use alloc::{borrow::Cow, boxed::Box, string::String, vec, vec::Vec};
use core::{
    any::TypeId,
    cell::Cell,
    sync::atomic::{AtomicUsize, Ordering},
};
use std::sync::{Mutex, Once};

use bevy_app::App;
use bevy_ecs::{error::FallbackErrorHandler, prelude::*, system::RegisteredSystemError};
use bevy_math::{Vec2, Vec3};
use bevy_reflect::{structs::DynamicStruct, PartialReflect, Reflect};

use crate::{
    args::ArgumentProblem,
    prelude::*,
    run::{DuplicateOperationError, OperationError},
};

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
        OperationParam::new::<String>("name", "Who to greet").optional(),
        OperationParam::new::<f32>("volume", "").optional(),
    ];

    fn system() -> OperationSystem {
        OperationSystem::new(|InRef(args): InRef<OperationArgs>, mut log: ResMut<Log>| {
            let name = args.get::<String>("name").map_or("world", String::as_str);
            log.0.push(alloc::format!("hello {name}"));
            OperationOutcome::Finished
        })
    }

    fn run_if() -> Option<AvailabilitySystem> {
        Some(AvailabilitySystem::new(
            |_: InRef<OperationArgs>, enabled: Res<Enabled>| enabled.0,
        ))
    }
}

struct Decline;

impl Operation for Decline {
    const ID: &'static str = "test.decline";
    const LABEL: &'static str = "Decline";

    fn system() -> OperationSystem {
        OperationSystem::new(|_: InRef<OperationArgs>| OperationOutcome::Canceled)
    }
}

struct GreetLoudly;

impl Operation for GreetLoudly {
    const ID: &'static str = Greet::ID;
    const LABEL: &'static str = "Greet Loudly";

    fn system() -> OperationSystem {
        OperationSystem::new(|_: InRef<OperationArgs>, mut log: ResMut<Log>| {
            log.0.push("HELLO".into());
            OperationOutcome::Finished
        })
    }
}

struct Scale;

impl Operation for Scale {
    const ID: &'static str = "test.scale";
    const LABEL: &'static str = "Scale";
    const PARAMETERS: &'static [OperationParam] = &[OperationParam::new::<f32>("factor", "")];

    fn system() -> OperationSystem {
        OperationSystem::new(|InRef(args): InRef<OperationArgs>, mut log: ResMut<Log>| {
            log.0
                .push(alloc::format!("{:?}", args.get::<f32>("factor")));
            OperationOutcome::Finished
        })
    }
}

struct UpTo;

#[derive(Resource)]
struct Ceiling(i64);

impl Operation for UpTo {
    const ID: &'static str = "test.up_to";
    const LABEL: &'static str = "Up To";
    const PARAMETERS: &'static [OperationParam] = &[OperationParam::new::<i64>("limit", "")];

    fn system() -> OperationSystem {
        OperationSystem::new(|InRef(args): InRef<OperationArgs>, mut log: ResMut<Log>| {
            log.0
                .push(alloc::format!("up to {:?}", args.get::<i64>("limit")));
            OperationOutcome::Finished
        })
    }

    fn run_if() -> Option<AvailabilitySystem> {
        Some(AvailabilitySystem::new(
            |InRef(args): InRef<OperationArgs>, ceiling: Res<Ceiling>| {
                args.get::<i64>("limit")
                    .is_some_and(|&limit| limit >= ceiling.0)
            },
        ))
    }
}

struct NeedsMarker;

impl Operation for NeedsMarker {
    const ID: &'static str = "test.needs_marker";
    const LABEL: &'static str = "Needs Marker";

    fn system() -> OperationSystem {
        OperationSystem::new(|_: InRef<OperationArgs>, _marker: Single<&Marker>| {
            OperationOutcome::Finished
        })
    }
}

struct DespawnTarget;

impl Operation for DespawnTarget {
    const ID: &'static str = "test.despawn_target";
    const LABEL: &'static str = "Despawn Target";
    const PARAMETERS: &'static [OperationParam] = &[OperationParam::new::<Entity>(
        "target",
        "The entity to despawn",
    )];

    fn system() -> OperationSystem {
        OperationSystem::new(
            |InRef(args): InRef<OperationArgs>, mut commands: Commands| {
                commands
                    .entity(*args.required::<Entity>("target"))
                    .despawn();
                OperationOutcome::Finished
            },
        )
    }
}

#[derive(Resource, Default)]
struct Position(Vec3);

struct Nudge;

impl Operation for Nudge {
    const ID: &'static str = "test.nudge";
    const LABEL: &'static str = "Nudge";
    const PARAMETERS: &'static [OperationParam] =
        &[OperationParam::new::<Vec3>("offset", "How far to move")];

    fn system() -> OperationSystem {
        OperationSystem::new(
            |InRef(args): InRef<OperationArgs>, mut position: ResMut<Position>| {
                position.0 += *args.required::<Vec3>("offset");
                OperationOutcome::Finished
            },
        )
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

fn name(name: &str) -> OperationArgs {
    OperationArgs::new().with("name", String::from(name))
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
        OperationOutcome::Canceled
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
    assert_eq!(
        greet.parameters()[0].type_info().type_id(),
        TypeId::of::<String>()
    );
    assert_eq!(greet.parameters()[0].description(), "Who to greet");
    assert!(!greet.parameters()[0].is_required());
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
    let args = name("bevy");
    app.world_mut()
        .run_operation_with::<Greet>(args.clone())
        .unwrap();
    app.world_mut()
        .run_operation_by_id_with(Greet::ID, args)
        .unwrap();
    assert_eq!(log(&app), ["hello bevy", "hello bevy"]);
}

#[test]
fn returns_run_system_outcome() {
    let mut app = test_app();
    let world = app.world_mut();
    assert_eq!(
        world.run_operation::<Greet>().unwrap(),
        OperationOutcome::Finished
    );
    assert_eq!(
        world.run_operation::<Decline>().unwrap(),
        OperationOutcome::Canceled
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
fn skipped_run_if_condition_means_unavailable() {
    let mut app = test_app();
    app.register_operation_with(
        OperationRegistration::new(
            OperationInfo::new("test.marked", "Marked"),
            |_: InRef<OperationArgs>| OperationOutcome::Finished,
        )
        .run_if(|_: InRef<OperationArgs>, _marker: Single<&Marker>| true),
    );
    let world = app.world_mut();
    assert!(!world.is_operation_available("test.marked").unwrap());
    world.spawn(Marker);
    assert!(world.is_operation_available("test.marked").unwrap());
}

#[test]
fn failed_run_if_condition_reports_an_error() {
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
fn argument_of_another_type_is_rejected() {
    let mut app = test_app();
    let result = app
        .world_mut()
        .run_operation_with::<Greet>(OperationArgs::new().with("name", 3_i64));
    assert!(matches!(
        result,
        Err(OperationError::Argument {
            problem: ArgumentProblem::WrongType { expected: "alloc::string::String", found },
            ..
        }) if found == "i64"
    ));
    assert!(log(&app).is_empty());
}

#[test]
fn integer_argument_is_not_accepted_as_float() {
    let mut app = test_app();
    app.register_operation::<Scale>();
    assert!(matches!(
        app.world_mut()
            .run_operation_with::<Scale>(OperationArgs::new().with("factor", 2_i64)),
        Err(OperationError::Argument {
            problem: ArgumentProblem::WrongType { .. },
            ..
        })
    ));
    assert!(log(&app).is_empty());
}

#[test]
fn entity_argument_reaches_the_run_system() {
    let mut app = test_app();
    app.register_operation::<DespawnTarget>();
    let world = app.world_mut();
    let target = world.spawn(Marker).id();
    world
        .run_operation_with::<DespawnTarget>(OperationArgs::new().with("target", target))
        .unwrap();
    assert!(world.get_entity(target).is_err());
}

#[test]
fn vec3_argument_reaches_the_run_system() {
    let mut app = test_app();
    app.init_resource::<Position>()
        .register_operation::<Nudge>();
    app.world_mut()
        .run_operation_with::<Nudge>(OperationArgs::new().with("offset", Vec3::new(1.0, 2.0, 3.0)))
        .unwrap();
    assert_eq!(
        app.world().resource::<Position>().0,
        Vec3::new(1.0, 2.0, 3.0)
    );
}

#[test]
fn dynamic_argument_is_turned_into_the_declared_type() {
    let mut app = test_app();
    app.init_resource::<Position>()
        .register_operation::<Nudge>();
    let offset = Vec3::X.to_dynamic().unwrap();
    assert!(offset.is_dynamic());

    #[derive(Resource, Default)]
    struct Seen(bool);
    app.init_resource::<Seen>()
        .add_observer(|ran: On<OperationRan>, mut seen: ResMut<Seen>| {
            seen.0 = ran.args.get::<Vec3>("offset") == Some(&Vec3::X);
        });
    let mut args = OperationArgs::new();
    args.set_reflect("offset", offset);
    app.world_mut()
        .run_operation_by_id_with(Nudge::ID, args)
        .unwrap();
    assert_eq!(app.world().resource::<Position>().0, Vec3::X);
    assert!(app.world().resource::<Seen>().0);
}

#[test]
fn concrete_value_of_another_type_is_rejected_even_with_matching_fields() {
    #[derive(Reflect)]
    struct Point {
        x: f32,
        y: f32,
        z: f32,
    }

    let mut app = test_app();
    app.init_resource::<Position>()
        .register_operation::<Nudge>();
    let world = app.world_mut();
    assert!(matches!(
        world.run_operation_with::<Nudge>(OperationArgs::new().with("offset", Vec2::ONE)),
        Err(OperationError::Argument {
            problem: ArgumentProblem::WrongType { expected: "glam::Vec3", found },
            ..
        }) if found == "glam::Vec2"
    ));
    let point = Point {
        x: 1.0,
        y: 2.0,
        z: 3.0,
    };
    assert!(matches!(
        world.run_operation_with::<Nudge>(OperationArgs::new().with("offset", point)),
        Err(OperationError::Argument {
            problem: ArgumentProblem::WrongType {
                expected: "glam::Vec3",
                ..
            },
            ..
        })
    ));
    assert_eq!(world.resource::<Position>().0, Vec3::ZERO);
}

#[test]
fn dynamic_struct_is_converted_and_missing_fields_take_defaults() {
    let mut app = test_app();
    app.init_resource::<Position>()
        .register_operation::<Nudge>();
    let mut offset = DynamicStruct::default();
    offset.insert("x", 1.0_f32);
    offset.insert("y", 2.0_f32);
    let mut args = OperationArgs::new();
    args.set_reflect("offset", Box::new(offset));
    app.world_mut().run_operation_with::<Nudge>(args).unwrap();
    assert_eq!(
        app.world().resource::<Position>().0,
        Vec3::new(1.0, 2.0, 0.0)
    );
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

struct Accelerate;

impl Operation for Accelerate {
    const ID: &'static str = "test.accelerate";
    const LABEL: &'static str = "Accelerate";
    const PARAMETERS: &'static [OperationParam] = &[
        OperationParam::new::<f32>("by", "How much to speed up"),
        OperationParam::new::<String>("note", "").optional(),
        OperationParam::with_default::<f32>("limit", "The highest speed", &|| 10.0),
    ];

    fn system() -> OperationSystem {
        OperationSystem::new(|InRef(args): InRef<OperationArgs>, mut log: ResMut<Log>| {
            log.0.push(alloc::format!(
                "{} up to {} {:?}",
                args.required::<f32>("by"),
                args.required::<f32>("limit"),
                args.get::<String>("note"),
            ));
            OperationOutcome::Finished
        })
    }

    fn run_if() -> Option<AvailabilitySystem> {
        Some(AvailabilitySystem::new(
            |InRef(args): InRef<OperationArgs>| *args.required::<f32>("limit") > 0.0,
        ))
    }
}

fn accelerate_app() -> App {
    let mut app = test_app();
    app.register_operation::<Accelerate>();
    app
}

#[test]
fn parameters_are_required_unless_optional_or_defaulted() {
    let [by, note, limit] = Accelerate::PARAMETERS else {
        panic!("expected three parameters");
    };
    assert!(by.is_required() && !by.is_optional() && !by.has_default());
    assert!(!note.is_required() && note.is_optional() && !note.has_default());
    assert!(!limit.is_required() && limit.is_optional() && limit.has_default());
    assert!(by.default_value().is_none());
    assert_eq!(
        limit.default_value().unwrap().downcast_ref::<f32>(),
        Some(&10.0)
    );
}

#[test]
fn missing_required_argument_with_others_present_is_rejected() {
    let mut app = accelerate_app();
    assert!(matches!(
        app.world_mut().run_operation_with::<Accelerate>(
            OperationArgs::new().with("note", String::from("n"))
        ),
        Err(OperationError::Argument { name, problem: ArgumentProblem::Missing, .. }) if name == "by"
    ));
    assert!(log(&app).is_empty());
}

#[test]
fn missing_optional_argument_without_default_stays_absent() {
    let mut app = accelerate_app();
    app.world_mut()
        .run_operation_with::<Accelerate>(OperationArgs::new().with("by", 2.0_f32))
        .unwrap();
    assert_eq!(log(&app), ["2 up to 10 None"]);
}

#[test]
fn missing_argument_with_default_is_filled_in() {
    let mut app = accelerate_app();
    app.add_observer(|event: On<OperationRan>, mut log: ResMut<Log>| {
        log.0.push(alloc::format!(
            "ran with limit {:?}",
            event.args.get::<f32>("limit")
        ));
    });
    let world = app.world_mut();
    assert!(world
        .is_operation_available_with(Accelerate::ID, OperationArgs::new().with("by", 1.0_f32))
        .unwrap());
    world
        .run_operation_with::<Accelerate>(OperationArgs::new().with("by", 2.0_f32))
        .unwrap();
    assert_eq!(log(&app), ["2 up to 10 None", "ran with limit Some(10.0)"]);
}

#[test]
fn supplied_argument_wins_over_default() {
    let mut app = accelerate_app();
    let world = app.world_mut();
    let args = OperationArgs::new()
        .with("limit", 3.0_f32)
        .with("by", 2.0_f32)
        .with("note", String::from("slow"));
    world.run_operation_with::<Accelerate>(args).unwrap();
    assert!(!world
        .is_operation_available_with(
            Accelerate::ID,
            OperationArgs::new()
                .with("by", 1.0_f32)
                .with("limit", 0.0_f32)
        )
        .unwrap());
    assert_eq!(log(&app), ["2 up to 3 Some(\"slow\")"]);
}

#[test]
fn parameters_compare_default_values() {
    const A: OperationParam = OperationParam::with_default::<f32>("limit", "", &|| 1.0);
    const B: OperationParam = OperationParam::with_default::<f32>("limit", "", &|| 1.0);
    const C: OperationParam = OperationParam::with_default::<f32>("limit", "", &|| 2.0);
    assert_eq!(A, B);
    assert_ne!(A, C);
    assert_ne!(A, OperationParam::new::<f32>("limit", "").optional());
}

#[test]
fn reregistering_replaces_entry_and_unregisters_old_systems() {
    let mut app = test_app();
    let operations = app.world().resource::<Operations>();
    let old = operations.entry(Greet::ID).unwrap();
    let (old_run, old_available) = (old.run, old.available.unwrap());

    app.replace_operation::<GreetLoudly>();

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
        .with_parameters(vec![OperationParam::owned::<String>(
            String::from("text"),
            "",
        )]);
    app.register_operation_with(OperationRegistration::new(
        info,
        |InRef(args): InRef<OperationArgs>, mut log: ResMut<Log>| {
            log.0.push(args.required::<String>("text").clone());
            OperationOutcome::Finished
        },
    ));

    let world = app.world_mut();
    let run = world
        .resource::<Operations>()
        .entry(&id)
        .map(|entry| entry.run)
        .unwrap();
    world
        .run_operation_by_id_with(
            &id,
            OperationArgs::new().with("text", String::from("runtime")),
        )
        .unwrap();

    assert_eq!(world.unregister_operation(&id).unwrap().label(), "Add");
    assert!(matches!(
        world.unregister_operation(&id),
        Err(OperationError::Unknown(_))
    ));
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
    assert!(app.world_mut().unregister_operation(Greet::ID).is_ok());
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
            world.commands().run_operation_with::<Greet>(name("later"));
            world.resource_mut::<Log>().0.push("both".into());
            OperationOutcome::Finished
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
            OperationOutcome::Finished
        },
    ));
    app.world_mut().run_operation_by_id("test.again").unwrap();
    assert!(app.world().resource::<Nested>().0);
    app.world_mut().remove_resource::<Nested>();
    app.world_mut().run_operation_by_id("test.again").unwrap();
    assert!(app.world().resource::<Nested>().0);
}

#[test]
fn operation_queues_itself_through_commands_and_both_runs_happen() {
    #[derive(Resource, Default)]
    struct Runs(usize);

    let mut app = test_app();
    let failed = count_failures(&mut app);
    app.init_resource::<Runs>()
        .register_operation_with(OperationRegistration::new(
            OperationInfo::new("test.twice", "Twice"),
            |_: InRef<OperationArgs>, mut runs: ResMut<Runs>, mut commands: Commands| {
                runs.0 += 1;
                if runs.0 == 1 {
                    commands.run_operation_by_id("test.twice");
                }
                OperationOutcome::Finished
            },
        ));
    app.world_mut().run_operation_by_id("test.twice").unwrap();
    assert_eq!(app.world().resource::<Runs>().0, 2);
    assert!(!failed());
    app.world_mut().run_operation_by_id("test.twice").unwrap();
    assert_eq!(app.world().resource::<Runs>().0, 3);
}

#[test]
fn observer_of_an_operation_command_can_run_the_operation_again() {
    #[derive(Event)]
    struct Again;

    #[derive(Resource, Default)]
    struct Runs(usize);

    let mut app = test_app();
    let failed = count_failures(&mut app);
    app.init_resource::<Runs>()
        .add_observer(|_: On<Again>, mut commands: Commands, runs: Res<Runs>| {
            if runs.0 == 1 {
                commands.run_operation_by_id("test.observed");
            }
        })
        .register_operation_with(OperationRegistration::new(
            OperationInfo::new("test.observed", "Observed"),
            |_: InRef<OperationArgs>, mut runs: ResMut<Runs>, mut commands: Commands| {
                runs.0 += 1;
                commands.trigger(Again);
                OperationOutcome::Finished
            },
        ));
    app.world_mut()
        .run_operation_by_id("test.observed")
        .unwrap();
    assert_eq!(app.world().resource::<Runs>().0, 2);
    assert!(!failed());
}

#[test]
fn operation_can_unregister_itself_while_running() {
    let mut app = test_app();
    app.register_operation_with(OperationRegistration::new(
        OperationInfo::new("test.once", "Once"),
        |_: InRef<OperationArgs>, world: &mut World| {
            assert!(world.unregister_operation("test.once").is_ok());
            OperationOutcome::Finished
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
        OperationOutcome::Finished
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
    app.replace_operation_with(OperationRegistration::new(
        OperationInfo::new(Greet::ID, "Replace"),
        |_: InRef<OperationArgs>, world: &mut World| {
            world.replace_operation::<GreetLoudly>();
            OperationOutcome::Finished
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
fn ran_event_reports_id_checked_args_and_outcome() {
    #[derive(Resource, Default)]
    struct Ran(Vec<OperationRan>);

    let mut app = test_app();
    app.init_resource::<Ran>()
        .add_observer(|ran: On<OperationRan>, mut seen: ResMut<Ran>| seen.0.push(ran.clone()));

    app.world_mut()
        .run_operation_with::<Greet>(OperationArgs::new().with("volume", 2.0_f32))
        .unwrap();
    app.world_mut().run_operation::<Decline>().unwrap();
    app.insert_resource(Enabled(false));
    app.world_mut().run_operation::<Greet>().ok();

    assert_eq!(
        app.world().resource::<Ran>().0,
        vec![
            OperationRan {
                id: Cow::Borrowed(Greet::ID),
                args: OperationArgs::new().with("volume", 2.0_f32),
                outcome: OperationOutcome::Finished
            },
            OperationRan {
                id: Cow::Borrowed(Decline::ID),
                args: OperationArgs::new(),
                outcome: OperationOutcome::Canceled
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
                OperationOutcome::Finished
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
    commands.run_operation_with::<Greet>(name("a"));
    commands.run_operation_by_id(Greet::ID);
    commands.run_operation_by_id_with(Greet::ID, name("b"));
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
        |_: InRef<OperationArgs>, _marker: Single<&Marker>| OperationOutcome::Finished,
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
    let mut args = OperationArgs::new().with("a", 1_i64).with("b", true);
    args.set("a", 2.5_f64);
    let names: Vec<_> = args.iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["a", "b"]);
    assert_eq!(args.get::<i64>("a"), None);
    assert_eq!(args.get::<f64>("a"), Some(&2.5));
    assert!(args.get_reflect("missing").is_none());
}

#[test]
fn args_compare_by_reflected_value() {
    let args = OperationArgs::new().with("a", 1_i64);
    assert_eq!(args, args.clone());
    assert_eq!(args, OperationArgs::new().with("a", 1_i64));
    assert_ne!(args, OperationArgs::new().with("a", 2_i64));
    assert_ne!(args, OperationArgs::new().with("a", 1_i32));
}

#[test]
fn args_with_the_same_values_in_another_order_are_equal() {
    let args = OperationArgs::new().with("a", 1_i64).with("b", true);
    assert_eq!(args, OperationArgs::new().with("b", true).with("a", 1_i64));
    assert_ne!(args, OperationArgs::new().with("b", false).with("a", 1_i64));
    assert_ne!(args, OperationArgs::new().with("b", true).with("c", 1_i64));
    assert_ne!(args, OperationArgs::new().with("a", 1_i64));
}

#[test]
fn run_if_condition_receives_the_arguments_of_the_run() {
    let mut app = test_app();
    app.insert_resource(Ceiling(5)).register_operation::<UpTo>();
    let world = app.world_mut();

    assert!(world
        .is_operation_available_with(UpTo::ID, OperationArgs::new().with("limit", 7_i64))
        .unwrap());
    assert!(!world
        .is_operation_available_with(UpTo::ID, OperationArgs::new().with("limit", 2_i64))
        .unwrap());
    assert!(matches!(
        world.run_operation_with::<UpTo>(OperationArgs::new().with("limit", 2_i64)),
        Err(OperationError::Unavailable(_))
    ));
    world
        .run_operation_with::<UpTo>(OperationArgs::new().with("limit", 7_i64))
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
    const PARAMETERS: &'static [OperationParam] = &[OperationParam::new::<i64>("limit", "")];

    fn system() -> OperationSystem {
        UpTo::system()
    }

    fn run_if() -> Option<AvailabilitySystem> {
        UpTo::run_if()
    }

    fn unavailable_reason() -> Option<ReasonSystem> {
        Some(ReasonSystem::new(
            |InRef(args): InRef<OperationArgs>, ceiling: Res<Ceiling>, asked: Res<ReasonsAsked>| {
                asked.0.fetch_add(1, Ordering::Relaxed);
                let limit = args.get::<i64>("limit")?;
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
    app.replace_operation::<UpToWithReason>();
    let second = reason_of(&app);
    assert_ne!(first, second);
    assert!(matches!(
        app.world_mut()
            .run_system_with(first, &OperationArgs::new()),
        Err(RegisteredSystemError::SystemIdNotRegistered(_))
    ));

    assert!(app
        .world_mut()
        .unregister_operation(UpToWithReason::ID)
        .is_ok());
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
            |_: InRef<OperationArgs>| OperationOutcome::Finished,
        )
        .run_if(|_: InRef<OperationArgs>, enabled: Res<Enabled>| enabled.0)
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
    assert!(world.unregister_operation("runtime.gated").is_ok());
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
                OperationOutcome::Finished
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
        |_: InRef<OperationArgs>| -> OperationOutcome { panic!("expected panic in a test") },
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
    world.run_operation::<Greet>().unwrap();
    assert_eq!(log(&app), ["hello world"]);
}

#[test]
fn operation_whose_run_if_condition_panicked_reports_it_until_replaced() {
    let mut app = test_app();
    app.register_operation_with(
        OperationRegistration::new(
            OperationInfo::new("test.check_panics", "Check Panics"),
            |_: InRef<OperationArgs>| OperationOutcome::Finished,
        )
        .run_if(|_: InRef<OperationArgs>| -> bool { panic!("expected panic in a test") }),
    );
    let world = app.world_mut();
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        world.is_operation_available("test.check_panics").ok();
    }));
    assert!(unwound.is_err());
    assert!(matches!(
        world.run_operation_by_id("test.check_panics"),
        Err(OperationError::Poisoned(id)) if id == "test.check_panics"
    ));
    assert!(matches!(
        world.is_operation_available("test.check_panics"),
        Err(OperationError::Poisoned(_))
    ));
    world.replace_operation_with(OperationRegistration::new(
        OperationInfo::new("test.check_panics", "Check Panics"),
        |_: InRef<OperationArgs>| OperationOutcome::Finished,
    ));
    assert_eq!(
        world.run_operation_by_id("test.check_panics").unwrap(),
        OperationOutcome::Finished
    );
}

#[test]
fn operation_whose_reason_panicked_reports_it() {
    let mut app = test_app();
    app.register_operation_with(
        OperationRegistration::new(
            OperationInfo::new("test.reason_panics", "Reason Panics"),
            |_: InRef<OperationArgs>| OperationOutcome::Finished,
        )
        .run_if(|_: InRef<OperationArgs>| false)
        .with_reason(|_: InRef<OperationArgs>| -> Option<String> {
            panic!("expected panic in a test")
        }),
    );
    let world = app.world_mut();
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        world
            .operation_unavailable_reason("test.reason_panics", OperationArgs::new())
            .ok();
    }));
    assert!(unwound.is_err());
    assert!(matches!(
        world.operation_unavailable_reason("test.reason_panics", OperationArgs::new()),
        Err(OperationError::Poisoned(id)) if id == "test.reason_panics"
    ));
}

#[test]
fn operation_without_run_if_or_reason_registers_no_system_for_them() {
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
#[should_panic(expected = "an operation is already registered with id `test.greet`")]
fn registering_a_taken_id_from_app_panics() {
    test_app().register_operation::<GreetLoudly>();
}

#[test]
#[should_panic(expected = "an operation is already registered with id `test.decline`")]
fn registering_the_same_operation_twice_from_app_panics() {
    test_app().register_operation::<Decline>();
}

#[test]
fn registering_a_taken_id_from_world_is_an_error_and_keeps_the_first() {
    let mut app = test_app();
    let world = app.world_mut();
    assert_eq!(
        world.register_operation::<GreetLoudly>(),
        Err(DuplicateOperationError {
            id: Cow::Borrowed(Greet::ID)
        })
    );
    assert_eq!(
        world
            .resource::<Operations>()
            .get(Greet::ID)
            .unwrap()
            .label(),
        "Greet"
    );
    world.run_operation::<Greet>().unwrap();
    assert_eq!(log(&app), ["hello world"]);
}

#[test]
fn replacing_from_world_returns_the_replaced_operation() {
    let mut app = test_app();
    let world = app.world_mut();
    assert_eq!(world.replace_operation::<Scale>(), None);
    let replaced = world.replace_operation::<GreetLoudly>().unwrap();
    assert_eq!(replaced.label(), "Greet");
    let ids: Vec<_> = world
        .resource::<Operations>()
        .iter()
        .map(OperationInfo::id)
        .collect();
    assert_eq!(ids, [Greet::ID, Decline::ID, Scale::ID]);
}

#[test]
fn required_argument_is_read_by_type() {
    let entity = Entity::from_raw_u32(7).unwrap();
    let args = OperationArgs::new()
        .with("on", true)
        .with("count", 3_i64)
        .with("scale", 0.5_f32)
        .with("name", String::from("a"))
        .with("target", entity)
        .with("offset", Vec3::Y);
    assert!(*args.required::<bool>("on"));
    assert_eq!(*args.required::<i64>("count"), 3);
    assert_eq!(*args.required::<f32>("scale"), 0.5);
    assert_eq!(args.required::<String>("name"), "a");
    assert_eq!(*args.required::<Entity>("target"), entity);
    assert_eq!(*args.required::<Vec3>("offset"), Vec3::Y);
}

#[test]
#[should_panic(expected = "argument `count` is missing or is not a `f64`")]
fn required_argument_of_another_type_panics() {
    OperationArgs::new()
        .with("count", 3_i64)
        .required::<f64>("count");
}

#[cfg(feature = "ui")]
mod ui {
    use bevy_ui::InteractionDisabled;
    use bevy_ui_widgets::{Activate, MenuItemCheckbox, ValueChange};

    use super::*;
    use crate::ui::OperationUnavailableReason;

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
        let binding = RunOperation::new::<Greet>().with_args(name("button"));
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
        let binding = RunOperation::new::<Greet>().with_args(name("item"));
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
            |_: InRef<OperationArgs>| OperationOutcome::Finished,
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
    fn disable_the_app_inserts_in_the_same_flush_as_the_binding_stays() {
        let mut app = test_app();
        app.insert_resource(Enabled(false));
        let world = app.world_mut();
        let widget = world.spawn_empty().id();
        world
            .commands()
            .entity(widget)
            .insert(RunOperation::new::<Greet>());
        world.commands().queue(move |world: &mut World| {
            world.flush();
            world.entity_mut(widget).insert(InteractionDisabled);
        });
        world.flush();
        app.update();
        assert!(disabled(&app, widget));

        app.insert_resource(Enabled(true));
        app.update();
        assert!(disabled(&app, widget));
    }

    #[test]
    fn widget_whose_reason_system_panicked_warns_once_and_stays_disabled() {
        capture_warnings();
        let mut app = test_app();
        app.register_operation_with(
            OperationRegistration::new(
                OperationInfo::new("test.widget_reason_panics", "Reason Panics"),
                |_: InRef<OperationArgs>| OperationOutcome::Finished,
            )
            .run_if(|_: InRef<OperationArgs>| false)
            .with_reason(|_: InRef<OperationArgs>| -> Option<String> {
                panic!("expected panic in a test")
            }),
        );
        let world = app.world_mut();
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            world
                .operation_unavailable_reason("test.widget_reason_panics", OperationArgs::new())
                .ok();
        }));
        assert!(unwound.is_err());
        let widget = world
            .spawn(RunOperation::by_id("test.widget_reason_panics"))
            .id();
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(warnings_naming("test.widget_reason_panics"), 1);
        assert!(disabled(&app, widget));
        assert_eq!(reason_of(&app, widget), None);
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
                    |_: InRef<OperationArgs>| OperationOutcome::Finished,
                )
                .run_if(move |_: InRef<OperationArgs>, checks: Res<Checks>| {
                    checks.0[index].fetch_add(1, Ordering::Relaxed);
                    true
                }),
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

    #[test]
    fn bindings_with_the_same_args_in_another_order_share_one_check() {
        #[derive(Resource, Default)]
        struct Checks(AtomicUsize);

        let mut app = test_app();
        app.init_resource::<Checks>().register_operation_with(
            OperationRegistration::new(
                OperationInfo::new("test.ordered", "Ordered").with_parameters(vec![
                    OperationParam::new::<i64>("a", ""),
                    OperationParam::new::<bool>("b", ""),
                ]),
                |_: InRef<OperationArgs>| OperationOutcome::Finished,
            )
            .run_if(|_: InRef<OperationArgs>, checks: Res<Checks>| {
                checks.0.fetch_add(1, Ordering::Relaxed);
                true
            }),
        );
        let world = app.world_mut();
        world.spawn(
            RunOperation::by_id("test.ordered")
                .with_args(OperationArgs::new().with("a", 1_i64).with("b", true)),
        );
        world.spawn(
            RunOperation::by_id("test.ordered")
                .with_args(OperationArgs::new().with("b", true).with("a", 1_i64)),
        );
        app.update();
        let checks = |app: &App| app.world().resource::<Checks>().0.load(Ordering::Relaxed);
        let before = checks(&app);
        app.update();
        assert_eq!(checks(&app) - before, 1);
    }
}
