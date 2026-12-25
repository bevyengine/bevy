//! The pixels of aperture masks, read on the CPU for the kernels made from them.

use alloc::sync::Arc;

use bevy_asset::{AssetEvent, AssetId, Assets, Handle};
use bevy_color::Luminance;
use bevy_ecs::{
    message::MessageReader,
    resource::Resource,
    system::{Local, Query, Res, ResMut},
};
use bevy_image::Image;
use bevy_math::Vec2;
use bevy_platform::collections::{HashMap, HashSet};
use bevy_render::{extract_resource::ExtractResource, RenderApp};
use tracing::warn;

use crate::lens_flare::LensFlare;

/// How much of an aperture each pixel of its mask leaves open, from 0 to 1. This scales the light's
/// amplitude, as the open share of a partly covered spot does.
#[derive(Debug)]
pub(crate) struct MaskPixels {
    width: usize,
    height: usize,
    transmission: Vec<f32>,
}

impl MaskPixels {
    /// Reads an image's luminance times alpha. `None` if its pixels aren't on the CPU, or are in a
    /// format that [`Image::get_color_at`] can't read.
    pub fn from_image(image: &Image) -> Option<Self> {
        let (width, height) = (image.width(), image.height());
        if width == 0 || height == 0 {
            return None;
        }
        let mut transmission = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let color = image.get_color_at(x, y).ok()?.to_linear();
                let value = color.luminance() * color.alpha;
                // Float images can hold NaN, which is read as opaque.
                transmission.push(if value > 0.0 { value.min(1.0) } else { 0.0 });
            }
        }
        Some(Self {
            width: width as usize,
            height: height as usize,
            transmission,
        })
    }

    /// Bilinear transmission at `p` in aperture units, the image spanning `-1..1` on both axes.
    /// Outside it, opaque.
    pub fn sample(&self, p: Vec2) -> f32 {
        let (w, h) = (self.width as f32, self.height as f32);
        let fx = (p.x + 1.0) * 0.5 * w - 0.5;
        let fy = (1.0 - p.y) * 0.5 * h - 0.5;
        if fx < -0.5 || fy < -0.5 || fx > w - 0.5 || fy > h - 0.5 {
            return 0.0;
        }
        let at = |x: f32, y: f32| {
            let x = (x.max(0.0) as usize).min(self.width - 1);
            let y = (y.max(0.0) as usize).min(self.height - 1);
            self.transmission[y * self.width + x]
        };
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let top = at(x0, y0) * (1.0 - tx) + at(x0 + 1.0, y0) * tx;
        let bottom = at(x0, y0 + 1.0) * (1.0 - tx) + at(x0 + 1.0, y0 + 1.0) * tx;
        top * (1.0 - ty) + bottom * ty
    }
}

/// Each aperture mask's pixels, read on the CPU when its image loads or changes, for the
/// render world's kernel builds.
#[derive(Resource, Default, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub(crate) struct ApertureMasks(pub HashMap<AssetId<Image>, Arc<MaskPixels>>);

/// Reads the pixels of every [`Aperture::mask`](crate::lens_flare::Aperture::mask) in use, again when its image
/// changes, and forgets those no longer in use.
pub(crate) fn update_aperture_masks(
    mut events: MessageReader<AssetEvent<Image>>,
    images: Option<Res<Assets<Image>>>,
    flares: Query<&LensFlare>,
    mut masks: ResMut<ApertureMasks>,
    mut unreadable: Local<HashSet<AssetId<Image>>>,
) {
    let changed: HashSet<AssetId<Image>> = events
        .read()
        .filter_map(|event| match *event {
            AssetEvent::Added { id }
            | AssetEvent::Modified { id }
            | AssetEvent::LoadedWithDependencies { id } => Some(id),
            _ => None,
        })
        .collect();
    let wanted: HashSet<AssetId<Image>> = flares
        .iter()
        .filter_map(|flare| flare.aperture.mask.as_ref().map(Handle::id))
        .collect();
    if masks.0.keys().any(|id| !wanted.contains(id)) {
        masks.0.retain(|id, _| wanted.contains(id));
    }
    // An image that couldn't be read is tried again only when it changes.
    unreadable.retain(|id| wanted.contains(id) && !changed.contains(id));
    let Some(images) = images else { return };
    for id in wanted {
        if unreadable.contains(&id) || (masks.0.contains_key(&id) && !changed.contains(&id)) {
            continue;
        }
        let Some(image) = images.get(id) else {
            continue;
        };
        match MaskPixels::from_image(image) {
            Some(pixels) => {
                masks.0.insert(id, Arc::new(pixels));
            }
            None => {
                masks.0.remove(&id);
                unreadable.insert(id);
                warn!(
                    "lens flare: can't read the aperture mask's pixels; keep them on the CPU \
                     (RenderAssetUsages::MAIN_WORLD) and use an uncompressed format"
                );
            }
        }
    }
}

/// An aperture mask's pixels in the glare kernel's key, compared by identity: a changed image is a new
/// allocation.
#[derive(Clone, Default)]
pub(crate) struct MaskKey(pub Option<Arc<MaskPixels>>);

impl PartialEq for MaskKey {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::{App, PostUpdate};
    use bevy_asset::{AssetApp, AssetPlugin, RenderAssetUsages};
    use bevy_render::render_resource::{Extent3d, TextureDimension, TextureFormat};

    fn image(format: TextureFormat, texel: &[u8]) -> Image {
        let size = Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        };
        let usage = RenderAssetUsages::default();
        Image::new_fill(size, TextureDimension::D2, texel, format, usage)
    }

    /// A NaN texel in a mask is opaque, and no texel lets more than all the light through.
    #[test]
    fn masks_read_every_value() {
        let center = |value: f32| {
            let image = image(TextureFormat::R32Float, &value.to_le_bytes());
            MaskPixels::from_image(&image).unwrap().sample(Vec2::ZERO)
        };
        for (value, open) in [
            (0.5, 0.5),
            (2.0, 1.0),
            (f32::INFINITY, 1.0),
            (-1.0, 0.0),
            (f32::NAN, 0.0),
        ] {
            let read = center(value);
            assert!((read - open).abs() < 1e-6, "{value}: {read}");
        }
    }

    /// Bilinear between texels, with the image's top row at `+y`, and opaque outside it.
    #[test]
    fn masks_are_sampled_top_up() {
        let mask = MaskPixels {
            width: 2,
            height: 2,
            transmission: vec![1.0, 0.5, 0.0, 0.0],
        };
        assert_eq!(mask.sample(Vec2::new(-0.5, 0.5)), 1.0);
        assert_eq!(mask.sample(Vec2::new(0.5, 0.5)), 0.5);
        assert_eq!(mask.sample(Vec2::new(0.0, 0.5)), 0.75);
        assert_eq!(mask.sample(Vec2::new(-0.5, 0.0)), 0.5);
        assert_eq!(mask.sample(Vec2::new(-0.5, -0.5)), 0.0);
        assert_eq!(mask.sample(Vec2::new(-1.1, 0.5)), 0.0);
    }

    /// A mask that can't be read is tried once, and again when its image changes.
    #[test]
    fn unreadable_masks_are_tried_again_when_they_change() {
        let mut app = App::new();
        app.add_plugins((bevy_app::TaskPoolPlugin::default(), AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<ApertureMasks>()
            .add_systems(PostUpdate, update_aperture_masks);
        // A format whose pixels `Image` can't read.
        let unreadable = image(TextureFormat::Rgb9e5Ufloat, &[0; 4]);
        let mut images = app.world_mut().resource_mut::<Assets<Image>>();
        let handle = images.add(unreadable);
        let mut flare = LensFlare::default();
        flare.aperture.mask = Some(handle.clone());
        app.world_mut().spawn(flare);
        let masks = |app: &App| app.world().resource::<ApertureMasks>().0.len();
        for _ in 0..3 {
            app.update();
            assert_eq!(masks(&app), 0);
        }
        let mut images = app.world_mut().resource_mut::<Assets<Image>>();
        let readable = image(TextureFormat::R8Unorm, &[255]);
        images.insert(handle.id(), readable).unwrap();
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(masks(&app), 1);
    }
}
