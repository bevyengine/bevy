use super::*;
use crate::details_panel::copy::{component_text, InspectorDetailsCopy};
use bevy_clipboard::{Clipboard, ClipboardRead};

fn copy_button(app: &mut App, component: &str) -> Option<Entity> {
    let world = app.world_mut();
    world
        .query::<(Entity, &InspectorDetailsCopy)>()
        .iter(world)
        .find(|(_, copy)| &*copy.0 .0 == component)
        .map(|(entity, _)| entity)
}

fn subject() -> Subject {
    Subject {
        enabled: true,
        scale: 1.5,
        name: "hero".into(),
        nested: Nested { depth: 2 },
        values: vec![1, 2],
        mode: Mode::Running,
    }
}

#[test]
fn copies_a_component_as_a_ron_map_from_its_type_path() {
    let mut app = test_app();
    inspect(&mut app, subject());

    let text = component_text(app.world(), &Subject::type_path().into()).unwrap();
    let expected = format!(
        "{{\n    \"{}\": (\n        enabled: true,\n        scale: 1.5,\n        name: \"hero\",\n        nested: (\n            depth: 2,\n        ),\n        values: [\n            1,\n            2,\n        ],\n        mode: Running,\n    ),\n}}",
        Subject::type_path()
    );
    assert_eq!(text, expected);
}

#[test]
fn clicking_the_copy_button_puts_the_value_on_the_clipboard() {
    let mut app = test_app();
    app.init_resource::<Clipboard>();
    inspect(&mut app, subject());

    let button = copy_button(&mut app, Subject::type_path()).unwrap();
    app.world_mut().trigger(Activate { entity: button });
    app.world_mut().flush();

    let ClipboardRead::Ready(Ok(text)) = app.world_mut().resource_mut::<Clipboard>().fetch_text()
    else {
        panic!("the clipboard holds no text");
    };
    assert_eq!(
        Some(text),
        component_text(app.world(), &Subject::type_path().into())
    );
}

#[test]
fn a_collapsed_component_has_a_copy_button() {
    let mut app = test_app();
    app.world_mut()
        .resource_mut::<DetailsCollapsed>()
        .by_default = CollapseState::Collapsed;
    inspect(&mut app, subject());

    assert!(copy_button(&mut app, Subject::type_path()).is_some());
}

#[test]
fn unreflected_components_and_the_entity_section_have_no_copy_button() {
    let mut app = test_app();
    inspect(&mut app, (subject(), Marker));

    let marker = ComponentKey::of(app.world(), app.world().component_id::<Marker>().unwrap());
    let section = super::super::entity_section::SECTION_KEY;
    assert!(app
        .world()
        .resource::<DetailsIndex>()
        .group(&marker.0)
        .is_some());
    assert!(copy_button(&mut app, &marker.0).is_none());
    assert!(copy_button(&mut app, section).is_none());
    assert_eq!(
        app.world_mut()
            .query::<&InspectorDetailsCopy>()
            .iter(app.world())
            .count(),
        1
    );
}
