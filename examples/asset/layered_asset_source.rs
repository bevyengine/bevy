//! Shows how to override embedded assets with files on disk using `LayeredAssetReader`.

use bevy::{
    asset::io::{
        embedded::EmbeddedAssetRegistry, layered::LayeredAssetReader, AssetSource,
        AssetSourceBuilder, AssetSourceId,
    },
    prelude::*,
};
use std::path::Path;

fn main() {
    let mut app = App::new();

    let embedded = app
        .world_mut()
        .get_resource_or_init::<EmbeddedAssetRegistry>();
    // Insert the assets directly so their paths match the files on disk.
    // `embedded_asset!` would prefix each path with the crate name.
    for path in ["bevy_pixel_light.png", "embedded_only.png"] {
        embedded.insert_asset(
            path.into(),
            Path::new(path),
            include_bytes!("files/bevy_pixel_dark.png"),
        );
    }
    let mut embedded = embedded.source_builder().reader;

    let dir = "examples/asset/files";
    let mut files = AssetSource::get_default_reader(dir.to_string());
    // Keep the default file writer and watcher.
    // Deleting an override doesn't bring the embedded file back until the asset is reloaded.
    let source = AssetSourceBuilder::platform_default(dir, None)
        .with_reader(move || Box::new(LayeredAssetReader::new(vec![files(), embedded()])));

    app
        // Register the source before `DefaultPlugins`, which adds `AssetPlugin`.
        .register_asset_source(AssetSourceId::Default, source)
        .add_plugins(DefaultPlugins.set(ImagePlugin::default_nearest()))
        .add_systems(Startup, setup)
        .run();
}

fn setup(mut commands: Commands, asset_server: Res<AssetServer>) {
    commands.spawn(Camera2d);

    // Draw both images at the same size.
    let size = Some(Vec2::new(256.0, 192.0));
    // The light image on disk overrides the embedded dark image.
    commands.spawn((
        Sprite {
            custom_size: size,
            ..Sprite::from_image(asset_server.load("bevy_pixel_light.png"))
        },
        Transform::from_xyz(-200.0, 0.0, 0.0),
    ));
    // There's no matching file on disk, so we get the embedded dark image.
    commands.spawn((
        Sprite {
            custom_size: size,
            ..Sprite::from_image(asset_server.load("embedded_only.png"))
        },
        Transform::from_xyz(200.0, 0.0, 0.0),
    ));
}
