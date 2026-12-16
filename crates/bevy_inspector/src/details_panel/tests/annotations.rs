use super::*;
use crate::details_panel::walk::walk_entries;
use bevy_annotations::Precision;
use bevy_feathers::controls::NumberInputPrecision;

#[test]
fn reads_annotations_into_field_entries() {
    let entries = field_entries(&annotated(), &TypeRegistry::new());

    let speed = entry(&entries, "speed");
    assert_eq!(speed.limit, Some(NumericRange::F32(0.0..=10.0)));
    assert_eq!(speed.annotations.step, Some(0.5));
    assert_eq!(speed.annotations.unit, Some("m/s"));
    assert_eq!(entry(&entries, "jump").label, "Jump Height");
    assert_eq!(entry(&entries, "span.0").label, "Left");
    assert_eq!(entry(&entries, "span.1").label, "1");
    assert_eq!(
        entry(&entries, "level").limit,
        Some(NumericRange::I32(0..=255))
    );
    assert_eq!(
        entry(&entries, "count").limit,
        Some(NumericRange::I64(1..=10))
    );
    assert_eq!(entry(&entries, "height.0").annotations.unit, Some("m"));
    assert_eq!(
        entry(&entries, "gait.pace").limit,
        Some(NumericRange::F32(0.0..=1.0))
    );
}

#[test]
fn shows_annotated_fields_read_only() {
    let entries = field_entries(&annotated(), &TypeRegistry::new());

    let grounded = entry(&entries, "grounded");
    assert_eq!(grounded.value, FieldValue::Label("false".to_string()));
    assert!(grounded.annotations.read_only);
    assert_eq!(
        entry(&entries, "mass").value,
        FieldValue::Label("2.5 kg".to_string())
    );
    assert_eq!(
        entry(&entries, "nested.depth").value,
        FieldValue::Label("0".to_string())
    );
    assert_eq!(entry(&entries, "jump").value.kind(), FieldKind::Number);
}

#[test]
fn read_only_floats_are_formatted_like_number_inputs() {
    assert_eq!(
        read_only(FieldValue::Number(NumericValue::F32(f32::MAX))),
        FieldValue::Label("3.4028235e38".to_string())
    );
    assert_eq!(
        read_only(FieldValue::Number(NumericValue::F64(1.5e-9))),
        FieldValue::Label("1.5e-9".to_string())
    );

    let heavy = Annotated {
        mass: f32::MAX,
        ..annotated()
    };
    let entries = field_entries(&heavy, &TypeRegistry::new());
    assert_eq!(
        entry(&entries, "mass").value,
        FieldValue::Label("3.4028235e38 kg".to_string())
    );
}

#[test]
fn rejects_edits_to_read_only_fields() {
    let mut app = test_app();
    app.register_type::<Annotated>();
    let entity = app.world_mut().spawn(annotated()).id();

    edit_component::<Annotated>(&mut app, entity, "grounded", FieldValue::Bool(true));
    edit_component::<Annotated>(&mut app, entity, "nested.depth", int(4));
    edit_component::<Annotated>(&mut app, entity, "jump", float(1.5));

    let annotated = app.world().get::<Annotated>(entity).unwrap();
    assert!(!annotated.grounded);
    assert_eq!(annotated.nested.depth, 0);
    assert_eq!(annotated.jump, 1.5);
}

#[test]
fn clamps_edits_to_the_annotated_range() {
    let mut app = test_app();
    app.register_type::<Annotated>();
    let entity = app.world_mut().spawn(annotated()).id();

    edit_component::<Annotated>(&mut app, entity, "speed", float(25.0));
    edit_component::<Annotated>(&mut app, entity, "count", int(50));
    edit_component::<Annotated>(&mut app, entity, "gait.pace", float(-3.0));
    edit_component::<Annotated>(&mut app, entity, "height.0", float(-3.0));

    let annotated = app.world().get::<Annotated>(entity).unwrap();
    assert_eq!(annotated.speed, 10.0);
    assert_eq!(annotated.count, 10);
    assert!(matches!(annotated.gait, Gait::Walk { pace: 0.0 }));
    assert_eq!(annotated.height.0, -3.0);

    edit_component::<Annotated>(&mut app, entity, "speed", float(-1.0));
    assert_eq!(app.world().get::<Annotated>(entity).unwrap().speed, 0.0);
}

#[test]
fn constrains_wrapped_values_with_their_field_annotations() {
    let entries = field_entries(&wrapped(), &TypeRegistry::new());

    let reach = entry(&entries, "reach.0");
    assert_eq!(reach.limit, Some(NumericRange::F32(0.0..=2.0)));
    assert_eq!(reach.annotations.step, Some(0.25));
    assert_eq!(reach.annotations.unit, Some("m"));
    assert_eq!(reach.label, "0");
    assert_eq!(entry(&entries, "reach").label, "Reach");
    assert_eq!(
        entry(&entries, "samples[0]").limit,
        Some(NumericRange::F32(0.0..=1.0))
    );
}

#[test]
fn clamps_edits_to_wrapped_values() {
    let mut app = test_app();
    app.register_type::<Wrapped>();
    let entity = app.world_mut().spawn(wrapped()).id();

    edit_component::<Wrapped>(&mut app, entity, "reach.0", float(5.0));
    edit_component::<Wrapped>(&mut app, entity, "samples[0]", float(-1.0));

    let wrapped = app.world().get::<Wrapped>(entity).unwrap();
    assert_eq!(wrapped.reach, Some(2.0));
    assert_eq!(wrapped.samples, vec![0.0]);
}

#[test]
fn configures_number_inputs_from_annotations() {
    let mut app = test_app();
    app.register_type::<Annotated>();
    inspect(&mut app, annotated());

    let speed = field_widget(&mut app, "speed");
    let world = app.world();
    assert_eq!(
        world.get::<HardLimit>(speed).map(|limit| limit.0.clone()),
        Some(NumericRange::F32(0.0..=10.0))
    );
    assert_eq!(
        world.get::<NumberInputStep>(speed).map(|step| step.0),
        Some(0.5)
    );
    assert!(world.get::<NumberInputSnapToStep>(speed).is_some());
    assert!(has_text(world, speed, "m/s"));

    let jump = widget_at(&app, "jump").unwrap();
    assert!(world.get::<NumberInputStep>(jump).is_none());
    assert!(world.get::<NumberInputSnapToStep>(jump).is_none());
    assert!(!has_text(world, jump, "m/s"));
    assert!(row_labels(&app).contains(&"Jump Height".to_string()));
    assert!(matches!(
        world
            .resource::<DetailsIndex>()
            .fields
            .iter()
            .find(|((_, path), _)| path == "grounded"),
        Some((
            _,
            FieldWidget {
                value: FieldValue::Label(_),
                ..
            }
        ))
    ));
}

#[test]
fn honors_component_annotations() {
    let mut app = test_app();
    app.register_type::<Annotated>();
    app.register_type::<Sealed>();
    let entity = inspect(&mut app, (annotated(), Sealed { value: 1.0 }));

    let names: Vec<String> = inspect_components(
        app.world(),
        Some(InspectableEntity::new(entity, InspectorSource::Local)),
        true,
    )
    .into_iter()
    .map(|component| component.name)
    .collect();
    assert!(
        names.contains(&"Movement Settings".to_string()),
        "{names:?}"
    );
    assert!(names.contains(&"Sealed".to_string()), "{names:?}");

    let value = widget_at(&app, "value").unwrap();
    assert!(app.world().get::<InspectorField>(value).is_none());
    edit_component::<Sealed>(&mut app, entity, "value", float(2.0));
    assert_eq!(app.world().get::<Sealed>(entity).unwrap().value, 1.0);
}

#[test]
fn honors_type_annotations_on_fields() {
    let entries = field_entries(&annotated(), &TypeRegistry::new());

    let caps = entry(&entries, "caps");
    assert_eq!(caps.label, "caps");
    assert!(caps.annotations.read_only);
    assert_eq!(
        entry(&entries, "caps.max").value,
        FieldValue::Label("0".to_string())
    );
    assert_eq!(entry(&entries, "tuning").label, "Custom Tuning");
    assert_eq!(
        entry(&entries, "tuning.gain").value.kind(),
        FieldKind::Number
    );

    let mut app = test_app();
    app.register_type::<Annotated>();
    let entity = app.world_mut().spawn(annotated()).id();
    edit_component::<Annotated>(&mut app, entity, "caps.max", float(4.0));
    assert_eq!(app.world().get::<Annotated>(entity).unwrap().caps.max, 0.0);
    assert!(inspect_components(
        app.world(),
        Some(InspectableEntity::new(entity, InspectorSource::Local)),
        true
    )
    .iter()
    .any(|component| component.name == "Movement Settings"));
}

#[test]
fn shows_variant_display_names() {
    let entries = field_entries(&annotated(), &TypeRegistry::new());
    let stance = entry(&entries, "stance");
    assert_eq!(stance.value, variant(&["Idle", "Crouched"], 0));
    assert_eq!(stance.annotations.variant_label("Idle"), "Standing Still");
    assert_eq!(
        stance.clone().into_read_only().value,
        FieldValue::Label("Standing Still".to_string())
    );

    let mut app = test_app();
    app.add_plugins(bevy_text::TextPlugin);
    app.register_type::<Annotated>();
    let entity = inspect(
        &mut app,
        Annotated {
            stance: Stance::Crouched,
            ..annotated()
        },
    );
    let segments = field_widget(&mut app, "stance");
    assert!(has_text(app.world(), segments, "Standing Still"));
    assert!(!has_text(app.world(), segments, "Idle"));

    let idle = app.world().get::<Children>(segments).unwrap()[0];
    app.world_mut().trigger(Activate { entity: idle });
    app.update();
    assert_eq!(
        app.world().get::<Annotated>(entity).unwrap().stance,
        Stance::Idle
    );
}

#[test]
fn resolves_edit_annotations_like_the_panel() {
    let value = annotated();
    let registry = TypeRegistry::new();
    for full in field_entries(&value, &registry) {
        let targeted = walk_entries(&value, &registry, Some(&full.path));
        let found = entry(&targeted, &full.path);
        assert_eq!(found.annotations, full.annotations, "{}", full.path);
        assert!(targeted.len() < 10, "{}: {targeted:?}", full.path);
    }
}

#[derive(Component, Reflect, Debug, Default)]
#[reflect(Component, Default)]
struct Rounded {
    #[reflect(@Precision(4))]
    ratio: f32,
    #[reflect(@Precision(1))]
    samples: Vec<f32>,
}

fn rounded() -> Rounded {
    Rounded {
        samples: vec![0.5],
        ..Default::default()
    }
}

fn precision_of(app: &mut App, path: &str) -> Option<i32> {
    let widget = field_widget(app, path);
    app.world()
        .get::<NumberInputPrecision>(widget)
        .map(|precision| precision.0)
}

#[test]
fn annotated_precision_sets_the_input_precision() {
    let mut app = test_app();
    app.register_type::<Rounded>();
    inspect(&mut app, rounded());

    assert_eq!(precision_of(&mut app, "ratio"), Some(4));
}

#[test]
fn precision_applies_to_collection_items() {
    let entries = field_entries(&rounded(), &TypeRegistry::new());

    assert_eq!(entry(&entries, "ratio").annotations.precision, Some(4));
    assert_eq!(entry(&entries, "samples[0]").annotations.precision, Some(1));
}

#[derive(Component, Reflect, Debug, Default)]
#[reflect(Component, Default)]
struct Aim {
    #[reflect(
        @DisplayName("Aim Point"),
        @ValueRange(-1.0..=1.0),
        @Step(0.01),
        @Precision(3),
        @Unit("m"),
    )]
    point: bevy_math::Vec3,
    plain: bevy_math::Vec3,
}

#[derive(Reflect, Debug, Default)]
struct Inheritance {
    #[reflect(@Step(0.01))]
    offset: Offset,
    #[reflect(@Unit("rad"), @Step(0.1))]
    look: Angles,
    #[reflect(@ValueRange(0.0..=1.0), @Step(0.5))]
    mixed: Mixed,
    #[reflect(@Step(0.25))]
    target: Option<bevy_math::Vec3>,
    #[reflect(@Step(0.5))]
    shape: Shape,
}

#[derive(Reflect, Debug, Default)]
struct Offset {
    #[reflect(@Step(0.5))]
    coarse: f32,
    fine: f32,
}

#[derive(Reflect, Debug, Default)]
struct Angles {
    yaw: Degrees,
    pitch: Degrees,
}

#[derive(Reflect, Debug, Default)]
#[reflect(@Unit("deg"))]
struct Degrees(f32);

#[derive(Reflect, Debug, Default)]
struct Mixed {
    weight: f32,
    count: u32,
    enabled: bool,
}

#[derive(Reflect, Debug)]
enum Shape {
    Circle { radius: f32 },
}

impl Default for Shape {
    fn default() -> Self {
        Self::Circle { radius: 1.0 }
    }
}

fn inheritance() -> Inheritance {
    Inheritance {
        target: Some(bevy_math::Vec3::ZERO),
        ..Default::default()
    }
}

const AXES: [&str; 3] = ["x", "y", "z"];

#[test]
fn vector_fields_pass_their_annotations_to_each_axis() {
    let mut app = test_app();
    app.register_type::<Aim>();
    let entity = inspect(&mut app, Aim::default());

    for axis in AXES {
        let path = format!("point.{axis}");
        let input = field_widget(&mut app, &path);
        let world = app.world();
        assert_eq!(
            world.get::<HardLimit>(input).map(|limit| limit.0.clone()),
            Some(NumericRange::F32(-1.0..=1.0)),
            "{axis}"
        );
        assert_eq!(
            world.get::<NumberInputStep>(input).map(|step| step.0),
            Some(0.01),
            "{axis}"
        );
        assert!(
            world.get::<NumberInputSnapToStep>(input).is_some(),
            "{axis}"
        );
        assert!(has_text(world, input, "m"), "{axis}");
        assert_eq!(precision_of(&mut app, &path), Some(3), "{axis}");
    }

    edit_component::<Aim>(&mut app, entity, "point.y", float(5.0));
    assert_eq!(app.world().get::<Aim>(entity).unwrap().point.y, 1.0);
}

#[test]
fn vector_axes_keep_their_own_labels() {
    let entries = field_entries(&Aim::default(), &TypeRegistry::new());

    assert_eq!(entry(&entries, "point").label, "Aim Point");
    for axis in AXES {
        assert_eq!(entry(&entries, &format!("point.{axis}")).label, axis);
    }
}

#[test]
fn nested_field_annotations_win_over_inherited_ones() {
    let entries = field_entries(&inheritance(), &TypeRegistry::new());

    assert_eq!(entry(&entries, "offset.coarse").annotations.step, Some(0.5));
    assert_eq!(entry(&entries, "offset.fine").annotations.step, Some(0.01));
}

#[test]
fn nested_type_annotations_win_over_inherited_ones() {
    let entries = field_entries(&inheritance(), &TypeRegistry::new());

    let yaw = entry(&entries, "look.yaw.0");
    assert_eq!(yaw.annotations.unit, Some("deg"));
    assert_eq!(yaw.annotations.step, Some(0.1));
}

#[test]
fn fields_of_mixed_types_do_not_inherit_annotations() {
    let entries = field_entries(&inheritance(), &TypeRegistry::new());

    let weight = entry(&entries, "mixed.weight");
    assert_eq!(weight.annotations, FieldAnnotations::default());
    assert_eq!(weight.limit, None);
    let count = entry(&entries, "mixed.count");
    assert_eq!(count.annotations.step, None);
    assert_eq!(
        count.limit,
        Some(NumericRange::I64(0..=i64::from(u32::MAX)))
    );
}

#[derive(Component, Reflect, Debug, Default)]
#[reflect(Component, Default, @Precision(2))]
struct Gauge {
    level: f32,
    axis: bevy_math::Vec3,
}

#[test]
fn component_type_annotations_do_not_reach_its_fields() {
    let entries = field_entries(&Gauge::default(), &TypeRegistry::new());

    assert_eq!(entry(&entries, "level").annotations.precision, None);
    assert_eq!(entry(&entries, "axis.x").annotations.precision, None);
}

#[test]
fn optional_vectors_pass_their_annotations_to_each_axis() {
    let entries = field_entries(&inheritance(), &TypeRegistry::new());

    for axis in AXES {
        let axis = entry(&entries, &format!("target.0.{axis}"));
        assert_eq!(axis.annotations.step, Some(0.25), "{}", axis.path);
    }
}

#[test]
fn enum_variant_fields_do_not_inherit_annotations() {
    let entries = field_entries(&inheritance(), &TypeRegistry::new());

    assert_eq!(entry(&entries, "shape.radius").annotations.step, None);
}

#[test]
fn unannotated_vectors_have_no_constraints() {
    let entries = field_entries(&Aim::default(), &TypeRegistry::new());
    for axis in AXES {
        let entry = entry(&entries, &format!("plain.{axis}"));
        assert_eq!(entry.annotations, FieldAnnotations::default(), "{axis}");
        assert_eq!(entry.limit, None, "{axis}");
    }

    let mut app = test_app();
    app.register_type::<Aim>();
    inspect(&mut app, Aim::default());
    for axis in AXES {
        let input = field_widget(&mut app, &format!("plain.{axis}"));
        let world = app.world();
        assert!(world.get::<HardLimit>(input).is_none(), "{axis}");
        assert!(world.get::<NumberInputStep>(input).is_none(), "{axis}");
        assert!(world.get::<NumberInputPrecision>(input).is_none(), "{axis}");
    }
}
