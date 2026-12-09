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
fn the_copy_text_is_the_component_type_path() {
    let mut app = test_app();
    inspect(&mut app, subject());

    let text = component_text(app.world(), &Subject::type_path().into()).unwrap();
    assert_eq!(text, Subject::type_path());
}

#[test]
fn clicking_the_copy_button_puts_the_type_path_on_the_clipboard() {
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
    assert_eq!(text, Subject::type_path());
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
fn a_component_that_does_not_serialize_has_a_copy_button() {
    let mut app = test_app();
    app.register_type::<Holder>();
    inspect(&mut app, Holder(Arc::new(StrongHandle)));

    assert!(copy_button(&mut app, Holder::type_path()).is_some());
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
