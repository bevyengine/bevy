use alloc::sync::{Arc, Weak};

use bevy_app::{Plugin, PostUpdate};
use bevy_asset::{Asset, AssetEvent, AssetEventSystems, AssetId, Assets, Handle, StrongHandle};
use bevy_color::ColorToComponents;
use bevy_ecs::{
    change_detection::DetectChangesMut,
    entity::Entity,
    message::MessageReader,
    query::{Added, Changed, Or},
    schedule::IntoScheduleConfigs,
    system::{Commands, Local, Query, Res, ResMut},
};

use bevy_image::{Image, ImageSampler, TextureAtlasLayout};
use bevy_math::{vec2, FloatOrd};
use bevy_mesh::{
    mark_2d_meshes_as_changed_if_their_assets_changed, Mesh, Mesh2d, MeshBuilder, Meshable,
};
use bevy_shape::Rectangle;

use bevy_platform::collections::{HashMap, HashSet};
use bevy_render::{
    render_asset::RenderAssetBytesPerFrame,
    render_resource::{TextureDescriptor, TextureUsages, TextureViewDescriptor},
};
use bevy_shader::load_shader_library;
use bevy_sprite::{prelude::Sprite, Anchor, SpriteAlphaMode};

mod sprite_extended_material;
pub use sprite_extended_material::*;

mod sprite_mesh_material;
pub use sprite_mesh_material::*;

use crate::{
    check_entities_needing_specialization, mark_2d_meshes_as_changed_if_their_materials_changed,
    Material2d, MeshMaterial2d,
};

/// Plugin used to render a Sprite using a [`Mesh2d`] and a [`SpriteMaterial`]
pub struct SpriteMeshPlugin;

impl Plugin for SpriteMeshPlugin {
    fn build(&self, app: &mut bevy_app::App) {
        load_shader_library!(app, "bindings.wesl");
        load_shader_library!(app, "functions.wesl");
        load_shader_library!(app, "types.wesl");

        app.add_plugins(SpriteMeshMaterialPlugin);

        app.add_systems(
            PostUpdate,
            (add_mesh, add_material)
                .chain()
                .before(check_entities_needing_specialization::<SpriteMeshMaterial>)
                .before(mark_2d_meshes_as_changed_if_their_materials_changed::<SpriteMeshMaterial>)
                .before(mark_2d_meshes_as_changed_if_their_assets_changed)
                .before(AssetEventSystems),
        )
        .add_systems(
            PostUpdate,
            mark_materials_as_changed_if_their_images_changed::<SpriteMeshMaterial>
                .after(AssetEventSystems),
        );
    }
}

// Insert a Mesh2d quad each time the Sprite component is added.
// The meshhandle is kept locally so they can be cloned.
fn add_mesh(
    sprites: Query<Entity, Added<Sprite>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut quad: Local<Option<Handle<Mesh>>>,
    mut commands: Commands,
) {
    let quad = quad.get_or_insert_with(|| {
        meshes.add({
            // Not compressed: this single 4-vertex quad is shared by every sprite, so
            // compression saves almost nothing, and compressed UVs have rendered every
            // sprite as one texel on Adreno with WebGL2 (ANGLE, OpenGL ES).
            Rectangle::from_size(vec2(1.0, 1.0))
                .mesh()
                .build()
                .with_removed_attribute(Mesh::ATTRIBUTE_NORMAL)
        })
    });
    for entity in sprites {
        commands.entity(entity).insert(Mesh2d(quad.clone()));
    }
}

/// Key used to determine in which bucket to cache the material for a [`Sprite`]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SpriteMeshMaterialBucketKey {
    image: AssetId<Image>,
    texture_atlas: Option<(AssetId<TextureAtlasLayout>, usize)>,
    color: [FloatOrd; 4],
    flip_x: bool,
    flip_y: bool,
    custom_size: Option<[FloatOrd; 2]>,
    rect: Option<([FloatOrd; 2], [FloatOrd; 2])>,
    alpha_mode: SpriteAlphaModeKey,
    anchor: [FloatOrd; 2],
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SpriteAlphaModeKey {
    Opaque,
    Mask(FloatOrd),
    Blend,
}

impl SpriteMeshMaterialBucketKey {
    fn new(sprite: &Sprite, anchor: &Anchor) -> Self {
        Self {
            image: sprite.image.id(),
            texture_atlas: sprite
                .texture_atlas
                .as_ref()
                .map(|a| (a.layout.id(), a.index)),
            color: sprite.color.to_linear().to_f32_array().map(FloatOrd),
            flip_x: sprite.flip_x,
            flip_y: sprite.flip_y,
            custom_size: sprite.custom_size.map(|v| v.to_array().map(FloatOrd)),
            rect: sprite.rect.map(|r| {
                (
                    r.min.to_array().map(FloatOrd),
                    r.max.to_array().map(FloatOrd),
                )
            }),
            alpha_mode: match sprite.alpha_mode {
                SpriteAlphaMode::Opaque => SpriteAlphaModeKey::Opaque,
                SpriteAlphaMode::Mask(mask) => SpriteAlphaModeKey::Mask(FloatOrd(mask)),
                SpriteAlphaMode::Blend => SpriteAlphaModeKey::Blend,
            },
            anchor: anchor.0.to_array().map(FloatOrd),
        }
    }
}

type SpriteMaterialCache = HashMap<SpriteMeshMaterialBucketKey, Vec<(Sprite, Weak<StrongHandle>)>>;

fn evict_unused_materials(cache: &mut SpriteMaterialCache) {
    cache.retain(|_, bucket| {
        bucket.retain(|(_, handle)| handle.upgrade().is_some());
        !bucket.is_empty()
    });
}

fn get_or_insert_material<M: Asset>(
    cache: &mut SpriteMaterialCache,
    sprite: &Sprite,
    anchor: Anchor,
    materials: &mut Assets<M>,
    get: impl FnOnce() -> M,
) -> Handle<M> {
    let bucket = cache
        .entry(SpriteMeshMaterialBucketKey::new(sprite, &anchor))
        .or_default();
    let found = bucket
        .iter()
        .position(|(cached_sprite, _)| cached_sprite == sprite);
    if let Some(handle) = found.and_then(|i| bucket[i].1.upgrade()) {
        return Handle::Strong(handle);
    }

    let handle = materials.add(get());
    let Handle::Strong(strong) = &handle else {
        unreachable!("`Assets::add` returns a strong handle");
    };
    let weak = Arc::downgrade(strong);
    match found {
        Some(i) => bucket[i].1 = weak,
        None => bucket.push((sprite.clone(), weak)),
    }
    handle
}

/// Change the material when [`Sprite`] is added / changed.
///
/// The materials are cached based on their [`Sprite`] and [`Anchor`].
///
/// Since not all fields of the [`Sprite`] are easy to hash, we keep multiple "buckets" keyed on
/// parts of the struct that are easy to hash.
///
/// NOTE: This also adds the [`TextureAtlasLayout`] into the [`SpriteMeshMaterial`],
/// but this should instead be read later, similar to the images, allowing
/// for hot reload.
fn add_material(
    mut commands: Commands,
    mut sprites: Query<
        (
            Entity,
            &Sprite,
            &Anchor,
            Option<&SpriteMaterialCount>,
            Option<&mut MeshMaterial2d<SpriteMeshMaterial>>,
        ),
        Or<(
            Changed<Sprite>,
            Changed<Anchor>,
            Added<Mesh2d>,
            Changed<SpriteMaterialCount>,
        )>,
    >,
    texture_atlas_layouts: Res<Assets<TextureAtlasLayout>>,
    mut cached_materials: Local<SpriteMaterialCache>,
    mut materials: ResMut<Assets<SpriteMeshMaterial>>,
) {
    evict_unused_materials(&mut cached_materials);

    for (entity, sprite, anchor, count, material) in &mut sprites {
        if count.is_some_and(|c| c.0 != 0) {
            continue;
        }

        let handle = get_or_insert_material(
            &mut cached_materials,
            sprite,
            *anchor,
            &mut materials,
            || make_sprite_mesh_material(&texture_atlas_layouts, sprite, *anchor),
        );

        if let Some(mut material) = material {
            material.set_if_neq(MeshMaterial2d(handle));
        } else {
            commands.entity(entity).insert(MeshMaterial2d(handle));
        }
    }
}

fn make_sprite_mesh_material(
    texture_atlas_layouts: &Assets<TextureAtlasLayout>,
    sprite: &Sprite,
    anchor: Anchor,
) -> SpriteMeshMaterial {
    let mut material = SpriteMeshMaterial::from_sprite(sprite.clone());
    material.anchor = *anchor;

    if let Some(texture_atlas) = &sprite.texture_atlas
        && let Some(texture_atlas_layout) = texture_atlas_layouts.get(texture_atlas.layout.id())
    {
        material.texture_atlas_layout = Some(texture_atlas_layout.clone());
        material.texture_atlas_index = texture_atlas.index;
    }

    material
}

trait SpriteImageMaterial: Material2d {
    fn image(&self) -> AssetId<Image>;
}

impl SpriteImageMaterial for SpriteMeshMaterial {
    fn image(&self) -> AssetId<Image> {
        self.image.id()
    }
}

type ImageBindings = HashMap<
    AssetId<Image>,
    (
        TextureDescriptor<'static>,
        Option<TextureViewDescriptor<'static>>,
        ImageSampler,
    ),
>;

fn mark_materials_as_changed_if_their_images_changed<M: SpriteImageMaterial>(
    mut image_events: MessageReader<AssetEvent<Image>>,
    images: Res<Assets<Image>>,
    bytes_per_frame: Option<Res<RenderAssetBytesPerFrame>>,
    mut bindings: Local<ImageBindings>,
    mut materials: ResMut<Assets<M>>,
) {
    let uploads_deferred =
        bytes_per_frame.is_some_and(|bytes_per_frame| bytes_per_frame.max_bytes.is_some());
    let mut changed_images = HashSet::new();
    for event in image_events.read() {
        match event {
            AssetEvent::Modified { id } => {
                let Some(image) = images.get(*id) else {
                    continue;
                };
                let binding = (
                    image.texture_descriptor.clone(),
                    image.texture_view_descriptor.clone(),
                    image.sampler.clone(),
                );
                let texture_reused = image.data.is_none()
                    || (!uploads_deferred
                        && image
                            .texture_descriptor
                            .usage
                            .contains(TextureUsages::COPY_DST));
                if !texture_reused || bindings.get(id) != Some(&binding) {
                    bindings.insert(*id, binding);
                    changed_images.insert(*id);
                }
            }
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                bindings.remove(id);
            }
            _ => {}
        }
    }
    if changed_images.is_empty() {
        return;
    }

    let modified_materials: Vec<AssetId<M>> = materials
        .iter()
        .filter(|(_, material)| changed_images.contains(&material.image()))
        .map(|(id, _)| id)
        .collect();
    for material in modified_materials {
        let _ = materials.get_mut(material).as_deref_mut();
    }
}

#[cfg(test)]
mod tests {
    use bevy_app::App;
    use bevy_asset::{AssetApp, DirectAssetAccessExt};
    use bevy_ecs::{bundle::Bundle, entity_disabling::Disabled, message::Messages};
    use bevy_render::render_resource::Extent3d;

    use super::*;

    fn modified_materials<M: Asset>(
        app: &mut App,
        image: &Handle<Image>,
        modify: impl FnOnce(&mut Image),
    ) -> Vec<AssetId<M>> {
        app.world_mut()
            .resource_mut::<Messages<AssetEvent<M>>>()
            .clear();

        modify(
            &mut app
                .world_mut()
                .resource_mut::<Assets<Image>>()
                .get_mut(image)
                .unwrap(),
        );

        let mut modified_materials = Vec::new();
        for _ in 0..2 {
            app.update();
            modified_materials.extend(
                app.world_mut()
                    .resource_mut::<Messages<AssetEvent<M>>>()
                    .drain()
                    .filter_map(|event| match event {
                        AssetEvent::Modified { id } => Some(id),
                        _ => None,
                    }),
            );
        }
        modified_materials
    }

    pub(super) fn assert_modified_image_marks_material_as_changed<M: SpriteImageMaterial>(
        app: &mut App,
        components: impl Bundle + Clone,
    ) {
        let image = app.world_mut().add_asset(Image::default());
        let other_image = app.world_mut().add_asset(Image::default());
        let sprite = app
            .world_mut()
            .spawn((Sprite::from_image(image.clone()), components.clone()))
            .id();
        app.world_mut()
            .spawn((Sprite::from_image(other_image), components));

        app.update();
        app.update();

        let material = app.world().entity(sprite).get::<MeshMaterial2d<M>>();
        let marked = [material.unwrap().id()];
        let unmarked: [AssetId<M>; 0] = [];
        let write_pixels = |image: &mut Image| image.data.as_mut().unwrap()[0] ^= 0xff;
        let resize = |image: &mut Image| {
            let size = image.texture_descriptor.size.width + 1;
            image.resize(Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            });
        };

        assert_eq!(modified_materials(app, &image, write_pixels), marked);
        assert_eq!(modified_materials(app, &image, write_pixels), unmarked);
        assert_eq!(modified_materials(app, &image, resize), marked);
        assert_eq!(
            modified_materials(app, &image, |image| {
                image.texture_view_descriptor = Some(TextureViewDescriptor::default());
            }),
            marked
        );
        assert_eq!(
            modified_materials(app, &image, |image| {
                image.sampler = ImageSampler::nearest();
            }),
            marked
        );
        assert_eq!(modified_materials(app, &image, write_pixels), unmarked);

        app.world_mut().entity_mut(sprite).insert(Disabled);
        assert_eq!(modified_materials(app, &image, resize), marked);

        app.insert_resource(RenderAssetBytesPerFrame::new(1));
        assert_eq!(modified_materials(app, &image, write_pixels), marked);
        app.world_mut()
            .remove_resource::<RenderAssetBytesPerFrame>();
        assert_eq!(modified_materials(app, &image, write_pixels), unmarked);

        assert_eq!(
            modified_materials(app, &image, |image| {
                image.texture_descriptor.usage -= TextureUsages::COPY_DST;
            }),
            marked
        );
        assert_eq!(modified_materials(app, &image, write_pixels), marked);
        assert_eq!(
            modified_materials(app, &image, |image| image.data = None),
            unmarked
        );
    }

    #[test]
    fn modified_image_marks_material_as_changed() {
        let mut app = App::new();
        app.add_plugins(bevy_asset::AssetPlugin::default())
            .init_asset::<bevy_shader::Shader>()
            .init_asset::<Image>()
            .add_plugins((
                bevy_app::TaskPoolPlugin::default(),
                bevy_mesh::MeshPlugin,
                bevy_image::TextureAtlasPlugin,
                SpriteMeshPlugin,
            ));

        assert_modified_image_marks_material_as_changed::<SpriteMeshMaterial>(&mut app, ());
    }

    #[derive(Default)]
    struct Fixture {
        cache: SpriteMaterialCache,
        assets: Assets<SpriteMeshMaterial>,
    }

    impl Fixture {
        fn get(
            &mut self,
            anchor: Anchor,
            material: &SpriteMeshMaterial,
        ) -> Handle<SpriteMeshMaterial> {
            get_or_insert_material(
                &mut self.cache,
                &Sprite::default(),
                anchor,
                &mut self.assets,
                || material.clone(),
            )
        }
    }

    #[test]
    fn sprite_material_cache() {
        let mut fx = Fixture::default();
        let default = SpriteMeshMaterial::default();
        let flipped = SpriteMeshMaterial {
            flip_x: true,
            ..Default::default()
        };

        let handle = fx.get(Anchor::default(), &default);
        assert_eq!(fx.cache.len(), 1);
        assert_eq!(fx.assets.get(&handle), Some(&default));

        let handle2 = fx.get(Anchor::default(), &default);
        assert_eq!(handle, handle2);
        assert_eq!(fx.cache.len(), 1);

        let handle3 = fx.get(Anchor::BOTTOM_LEFT, &flipped);
        assert_ne!(handle, handle3);
        assert_eq!(fx.cache.len(), 2);
        assert_eq!(fx.assets.get(&handle3), Some(&flipped));

        let handle4 = fx.get(Anchor::BOTTOM_LEFT, &flipped);
        assert_eq!(handle3, handle4);
        assert_eq!(fx.cache.len(), 2);

        evict_unused_materials(&mut fx.cache);
        assert_eq!(fx.cache.len(), 2);

        drop((handle, handle2));
        evict_unused_materials(&mut fx.cache);
        assert_eq!(fx.cache.len(), 1);

        drop((handle3, handle4));
        evict_unused_materials(&mut fx.cache);
        assert_eq!(fx.cache.len(), 0);
    }

    #[test]
    fn sprite_material_cache_replaces_dropped_material() {
        let mut fx = Fixture::default();
        let default = SpriteMeshMaterial::default();

        let id = fx.get(Anchor::default(), &default).id();
        let id2 = fx.get(Anchor::default(), &default).id();
        assert_ne!(id, id2);
        assert_eq!(fx.cache.values().map(Vec::len).sum::<usize>(), 1);
    }
}
