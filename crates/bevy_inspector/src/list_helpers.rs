//! Text lines and lookups shared by the inspector's list panels.

use alloc::string::{String, ToString};

use bevy_app::PropagateOver;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    hierarchy::{ChildOf, Children},
    world::World,
};
use bevy_feathers::{constants::fonts, theme::ThemeTextColor, tokens};
use bevy_scene::{bsn, Scene};
use bevy_text::{FontSize, FontSourceTemplate, FontWeight, TextFont};
use bevy_ui::{widget::Text, Display, Node};

pub(crate) fn status_text() -> impl Scene {
    bsn! {
        Text(String::new())
        TextFont {
            font: FontSourceTemplate::Families(fonts::SANS),
            font_size: FontSize::Px(13.0),
            weight: FontWeight::NORMAL,
        }
        PropagateOver<TextFont>
        ThemeTextColor(tokens::LISTROW_TEXT_DISABLED)
    }
}

pub(crate) fn show_text<C: Component>(world: &mut World, list: Entity, text: Option<&str>) {
    let Some(body) = world.get::<ChildOf>(list).map(ChildOf::parent) else {
        return;
    };
    let Some(entity) = find_with::<C>(world, body, Some(list)) else {
        return;
    };
    let display = if text.is_some() {
        Display::Flex
    } else {
        Display::None
    };
    if let Some(mut node) = world.get_mut::<Node>(entity)
        && node.display != display
    {
        node.display = display;
    }
    if let Some(text) = text
        && let Some(mut shown) = world.get_mut::<Text>(entity)
        && shown.0 != text
    {
        shown.0 = text.to_string();
    }
}

pub(crate) fn find_with<C: Component>(
    world: &World,
    root: Entity,
    skip: Option<Entity>,
) -> Option<Entity> {
    let mut stack = alloc::vec![root];
    while let Some(entity) = stack.pop() {
        if Some(entity) == skip {
            continue;
        }
        if world.get::<C>(entity).is_some() {
            return Some(entity);
        }
        stack.extend(world.get::<Children>(entity).into_iter().flatten());
    }
    None
}
