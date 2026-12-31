//! The color of the last frame.

use bevy_ecs::component::Component;
use bevy_render::render_resource::TextureView;

/// What a view looked like in the last frame, after temporal antialiasing and
/// before post-processing.
///
/// Temporal antialiasing inserts this in the render world, in
/// [`RenderSystems::PrepareResources`](bevy_render::RenderSystems::PrepareResources).
#[derive(Component, Clone)]
pub struct ViewColorHistory {
    /// Alpha is 0 in new textures and outside of the camera's viewport.
    /// Elsewhere it's at least 1, and isn't an opacity.
    pub texture: TextureView,
    /// Whether the colors are tonemapped as `color / (1.0 + max3(color))`.
    pub tonemapped: bool,
    /// False if the view was reset, such as after a camera cut, which makes the
    /// contents meaningless. A resize doesn't change this, but clears the texture.
    pub is_valid: bool,
}
