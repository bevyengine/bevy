//! Copying the value of a component of the inspected entity to the clipboard.

use alloc::string::String;

use bevy_clipboard::Clipboard;
use bevy_ecs::{
    component::Component,
    observer::On,
    reflect::{AppTypeRegistry, ReflectComponent},
    system::{Commands, Query},
    world::World,
};
use bevy_feathers::{
    controls::{ButtonVariant, FeathersButton},
    display::caption,
};
use bevy_log::warn;
use bevy_reflect::{serde::ReflectSerializer, Reflect};
use bevy_scene::{bsn, on, Scene};
use bevy_ui::{px, Node, UiRect};
use bevy_ui_widgets::Activate;
use ron::ser::PrettyConfig;

use super::{ComponentKey, DetailsIndex};

/// The button of a component group that copies the component's value to the clipboard.
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component, Debug, Clone)]
pub struct InspectorDetailsCopy(pub ComponentKey);

/// The value of the component with `key` on the entity the details panel shows, as RON text
/// holding a map from the component's type path to its value.
///
/// Returns `None` if the component's type is not registered or its value cannot be serialized.
pub(super) fn component_text(world: &World, key: &ComponentKey) -> Option<String> {
    let selection = world.get_resource::<DetailsIndex>()?.selection.clone()?;
    let inspected = crate::world_to_inspect(world, &selection.source);
    let registry = inspected.get_resource::<AppTypeRegistry>()?.read();
    let registration = registry.get_with_type_path(&key.0)?;
    let entity = inspected.get_entity(selection.entity).ok()?;
    let value = registration.data::<ReflectComponent>()?.reflect(entity)?;
    let serializer = ReflectSerializer::new(value.as_partial_reflect(), &registry);
    ron::ser::to_string_pretty(&serializer, PrettyConfig::default()).ok()
}

pub(super) fn copy_button() -> impl Scene {
    bsn! {
        @FeathersButton {
            @caption: bsn! { @caption("Copy") },
            @variant: ButtonVariant::Plain,
        }
        Node {
            height: px(20),
            padding: UiRect::horizontal(px(6)),
        }
        on(copy_component)
    }
}

fn copy_component(
    activate: On<Activate>,
    copies: Query<&InspectorDetailsCopy>,
    mut commands: Commands,
) {
    let Ok(copy) = copies.get(activate.entity) else {
        return;
    };
    let key = copy.0.clone();
    commands.queue(move |world: &mut World| {
        let Some(text) = component_text(world, &key) else {
            warn!("The value of {} could not be copied.", key.0);
            return;
        };
        let Some(mut clipboard) = world.get_resource_mut::<Clipboard>() else {
            warn!("The value of {} could not be copied: no clipboard.", key.0);
            return;
        };
        if let Err(error) = clipboard.set_text(text) {
            warn!("The value of {} could not be copied: {error}", key.0);
        }
    });
}
