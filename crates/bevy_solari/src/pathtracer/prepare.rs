use super::Pathtracer;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::With,
    system::{Commands, Query, Res},
};
use bevy_image::ToExtents;
use bevy_render::{
    camera::ExtractedCamera,
    render_resource::{
        TextureDescriptor, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor,
    },
    renderer::RenderDevice,
    texture::CachedTexture,
};

#[derive(Component)]
pub struct PathtracerAccumulationTexture(pub CachedTexture);

pub fn prepare_pathtracer_accumulation_texture(
    query: Query<
        (
            Entity,
            &ExtractedCamera,
            Option<&PathtracerAccumulationTexture>,
        ),
        With<Pathtracer>,
    >,
    render_device: Res<RenderDevice>,
    mut commands: Commands,
) {
    for (entity, camera, current) in &query {
        let Some(viewport) = camera.physical_viewport_size else {
            continue;
        };

        let size = viewport.to_extents();
        if current.is_some_and(|history| history.0.texture.size() == size) {
            continue;
        }
        // The accumulated samples belong to this camera across frames.
        let texture = render_device.create_texture(&TextureDescriptor {
            label: Some("pathtracer_accumulation_texture"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba32Float,
            usage: TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let default_view = texture.create_view(&TextureViewDescriptor::default());
        commands
            .entity(entity)
            .insert(PathtracerAccumulationTexture(CachedTexture {
                texture,
                default_view,
            }));
    }
}
