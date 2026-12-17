//! BSN Scenes for displaying icons drawn from SVG documents as [`ImageNode`]s.
use bevy_asset::{AssetEvent, AssetId, Assets, Handle, RenderAssetUsages};
use bevy_ecs::{
    change_detection::DetectChanges,
    component::Component,
    message::MessageReader,
    query::{Changed, With},
    reflect::ReflectComponent,
    resource::Resource,
    system::{Query, Res, ResMut},
    template::FromTemplate,
    world::Ref,
};
use bevy_image::{Image, Svg, SvgImageOptions, SvgRasterSize, TRANSPARENT_IMAGE_HANDLE};
use bevy_log::warn;
use bevy_platform::collections::{HashMap, HashSet};
use bevy_reflect::{prelude::ReflectDefault, Reflect};
use bevy_scene::{bsn, Scene};
use bevy_text::TextColor;
use bevy_ui::{px, widget::ImageNode, ComputedUiRenderTargetInfo, Node};

use crate::theme::ThemedText;

/// The width and height of an icon, in logical pixels.
const ICON_SIZE: f32 = 14.0;

/// Marker to tint an icon's `ImageNode` by the text color.
#[derive(Component, Default, Clone, Reflect)]
#[reflect(Component)]
#[require(ThemedText)]
pub struct ThemedIcon;

/// A 14 pixel icon drawn from an [`Svg`] document.
///
/// The document is rasterized at the icon's size in physical pixels
/// and rasterized again if the scale factor changes. Icons that
/// show the same document at the same size share one [`Image`].
///
/// The [`ImageNode`] is transparent until the document has loaded. This component does not
/// change the size of the [`Node`].
#[derive(Component, Clone, Debug, Default, Reflect, FromTemplate)]
#[reflect(Component, Default, Clone)]
#[require(ImageNode)]
pub struct SvgIcon {
    /// The SVG document to draw.
    pub svg: Handle<Svg>,
}

/// The rasters of every [`SvgIcon`], by document and height in physical pixels.
#[derive(Resource, Default)]
pub(crate) struct SvgIconRasters(HashMap<(AssetId<Svg>, u32), Handle<Image>>);

impl SvgIconRasters {
    /// The raster of `svg` at `height` physical pixels, drawn the first time it is asked for.
    ///
    /// Returns a transparent image while the document is loading, or if it cannot be drawn.
    fn get_or_rasterize(
        &mut self,
        svg: &Handle<Svg>,
        height: u32,
        svgs: &Assets<Svg>,
        images: &mut Assets<Image>,
    ) -> Handle<Image> {
        let key = (svg.id(), height);
        if let Some(raster) = self.0.get(&key) {
            return raster.clone();
        }

        let options = SvgImageOptions {
            size: SvgRasterSize::Height(height),
            // The raster is drawn at the size it is displayed at.
            generate_mipmaps: false,
            asset_usage: RenderAssetUsages::RENDER_WORLD,
            ..Default::default()
        };
        match svgs.get(svg).map(|document| document.to_image(options)) {
            None => TRANSPARENT_IMAGE_HANDLE,
            Some(Ok(image)) => {
                let raster = images.add(image);
                self.0.insert(key, raster.clone());
                raster
            }
            Some(Err(error)) => {
                warn!("failed to rasterize icon {:?}: {error}", svg.path());
                TRANSPARENT_IMAGE_HANDLE
            }
        }
    }

    /// Drops the rasters of `svg`, so they are drawn again from the document.
    fn forget(&mut self, svg: AssetId<Svg>) {
        self.0.retain(|(id, _), _| *id != svg);
    }
}

/// Template which displays an SVG icon, tinted by the text color.
///
/// `svg` is the asset path of an SVG document; see [`SvgIcon`].
pub fn icon(svg: &'static str) -> impl Scene {
    bsn! {
        Node {
            width: px(ICON_SIZE),
            height: px(ICON_SIZE),
        }
        SvgIcon {
            svg: svg,
        }
        ThemedIcon
    }
}

/// Template which displays an SVG icon and doesn't tint it by the text color.
///
/// `svg` is the asset path of an SVG document; see [`SvgIcon`].
pub fn icon_untinted(svg: &'static str) -> impl Scene {
    bsn! {
        Node {
            width: px(ICON_SIZE),
            height: px(ICON_SIZE),
        }
        SvgIcon {
            svg: svg,
        }
    }
}

/// Rasterizes each [`SvgIcon`] at its size in physical pixels.
pub(crate) fn rasterize_svg_icons(
    mut icons: Query<(
        Ref<SvgIcon>,
        Ref<ComputedUiRenderTargetInfo>,
        &mut ImageNode,
    )>,
    mut svg_events: MessageReader<AssetEvent<Svg>>,
    svgs: Res<Assets<Svg>>,
    mut images: ResMut<Assets<Image>>,
    mut rasters: ResMut<SvgIconRasters>,
) {
    // Svgs that have loaded, changed or disappeared since the last run.
    let mut updated_svgs = HashSet::new();
    for event in svg_events.read() {
        match *event {
            AssetEvent::LoadedWithDependencies { id } => {
                updated_svgs.insert(id);
            }
            AssetEvent::Modified { id } | AssetEvent::Removed { id } => {
                rasters.forget(id);
                updated_svgs.insert(id);
            }
            _ => {}
        }
    }

    for (icon, target, mut image_node) in &mut icons {
        let needs_raster =
            icon.is_changed() || target.is_changed() || updated_svgs.contains(&icon.svg.id());
        if needs_raster {
            let height = (ICON_SIZE * target.scale_factor()).round().max(1.0) as u32;
            let raster = rasters.get_or_rasterize(&icon.svg, height, &svgs, &mut images);
            if image_node.image != raster {
                image_node.image = raster;
            }
        }
    }
}

pub(crate) fn update_themed_icons(
    mut q_icons: Query<(&mut ImageNode, &TextColor), (With<ThemedIcon>, Changed<TextColor>)>,
) {
    for (mut image, color) in &mut q_icons {
        if image.color != color.0 {
            image.color = color.0;
        }
    }
}
