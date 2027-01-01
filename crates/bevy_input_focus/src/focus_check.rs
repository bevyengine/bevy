use bevy_camera::visibility::InheritedVisibility;
use bevy_ecs::{
    entity::Entity,
    hierarchy::ChildOf,
    query::With,
    system::{Query, SystemParam},
};

use crate::Focusable;

/// Whether navigation and pointer input may focus an entity.
///
/// # What can be focused
///
/// | Entity | [`can_focus`](Self::can_focus) |
/// |---|---|
/// | not [`Focusable`] | no |
/// | visible, including a [`Visibility::Visible`] child of a hidden entity | yes |
/// | hidden | no |
/// | without [`InheritedVisibility`] | as its nearest ancestor with one, else yes |
/// | disabled, zero size, clipped or off screen | yes |
/// | under `Display::None` | yes, to be blocked in a follow-up (#26268) |
///
/// Visibility propagates in `PostUpdate`, so an entity spawned or shown this frame may still be hidden.
/// Without propagation (some headless apps), [`InheritedVisibility`] stays hidden.
///
/// # Who checks it
///
/// | Route | Checked | Also |
/// |---|---|---|
/// | [`TabNavigation`](crate::tab_navigation::TabNavigation) | yes | needs a tab group and tab index >= 0 |
/// | [`AcquireFocus`](crate::AcquireFocus), such as a click | yes | bubbles past rejected entities, the window clears focus |
/// | [`DirectionalNavigation`](crate::directional_navigation::DirectionalNavigation) | yes | manual edges only |
/// | `AutoDirectionalNavigator` | yes | skips zero size |
/// | [`AutoFocus`](crate::AutoFocus) | no | visibility may not be known at spawn |
/// | [`InputFocus::set`](crate::InputFocus::set) | no | |
///
/// # Focus that becomes hidden
///
/// It stays focused and keeps receiving input.
/// Tab restarts from the first tab stop.
/// `AutoDirectionalNavigator` follows a manual edge, else moves to an entity, preferably on the default UI camera,
/// even past a blocked edge.
///
/// # Web comparison
///
/// | Case | [HTML](https://html.spec.whatwg.org/multipage/interaction.html#data-model) | Here |
/// |---|---|---|
/// | `display: none` | not focusable | focusable, for now (#26268) |
/// | off screen | focusable | same |
/// | disabled | `disabled` isn't focusable, `aria-disabled` is | `InteractionDisabled` acts like `aria-disabled` |
/// | setting focus on a non-focusable element | ignored | [`InputFocus::set`](crate::InputFocus::set) doesn't check |
/// | autofocus | checked when focus is applied | [`AutoFocus`](crate::AutoFocus) doesn't check |
/// | focused element stops being focusable | focus moves to the document | focus stays |
/// | modal dialog | everything outside is inert | only Tab is contained |
///
/// [`Visibility::Visible`]: bevy_camera::visibility::Visibility::Visible
#[derive(SystemParam, Debug)]
pub struct FocusCheck<'w, 's> {
    focusable: Query<'w, 's, (), With<Focusable>>,
    visibility: Query<'w, 's, &'static InheritedVisibility>,
    parents: Query<'w, 's, &'static ChildOf>,
}

impl FocusCheck<'_, '_> {
    /// Whether `entity` is [`Focusable`] and not hidden.
    pub fn can_focus(&self, entity: Entity) -> bool {
        self.focusable.contains(entity) && !self.is_hidden(entity)
    }

    /// Whether `entity`, or its nearest ancestor with [`InheritedVisibility`], is hidden.
    pub fn is_hidden(&self, entity: Entity) -> bool {
        core::iter::once(entity)
            .chain(self.parents.iter_ancestors(entity))
            .find_map(|e| self.visibility.get(e).ok())
            .is_some_and(|visibility| !visibility.get())
    }
}
