use bevy_ecs::component::Component;
use bevy_math::Vec2;

/// A box to be laid out inline with text.
///
/// Inline boxes are leaf nodes in the text tree, `TextSection` children of an inline box won't be added to the text layout.
#[derive(Copy, Component, Debug, Clone, Default, PartialEq)]
pub struct InlineBox {
    /// The size of the box in logical pixels
    pub size: Vec2,
}
