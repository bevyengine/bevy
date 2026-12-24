//! The color of the last frame, for effects that read it.

use bevy_ecs::component::Component;
use bevy_render::render_resource::TextureView;

/// What a view looked like in the last frame, after temporal antialiasing and
/// before post-processing.
///
/// Temporal antialiasing inserts this in the render world, in
/// [`RenderSystems::PrepareResources`](bevy_render::RenderSystems::PrepareResources).
#[derive(Component, Clone)]
pub struct ViewColorHistory {
    /// The color, or 0 in alpha where nothing was drawn.
    pub texture: TextureView,
    /// Whether the colors are tonemapped as `color / (1.0 + max3(color))`.
    pub tonemapped: bool,
    /// Whether the texture is of the last frame. If not, its contents are
    /// meaningless.
    pub is_valid: bool,
}
