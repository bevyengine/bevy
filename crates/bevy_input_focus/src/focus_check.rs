use bevy_camera::visibility::InheritedVisibility;
use bevy_ecs::{
    entity::Entity,
    query::With,
    system::{Query, SystemParam},
};

use crate::Focusable;

/// The shared rule for whether navigation and pointer input may focus an entity.
///
/// [`InputFocus::set`](crate::InputFocus::set) does not check it.
#[derive(SystemParam, Debug)]
pub struct FocusCheck<'w, 's> {
    focusable: Query<'w, 's, Option<&'static InheritedVisibility>, With<Focusable>>,
}

impl FocusCheck<'_, '_> {
    /// Whether `entity` is [`Focusable`] and not hidden.
    ///
    /// An entity without [`InheritedVisibility`] counts as visible.
    pub fn can_focus(&self, entity: Entity) -> bool {
        self.focusable
            .get(entity)
            .is_ok_and(|visibility| visibility.is_none_or(|v| v.get()))
    }
}
