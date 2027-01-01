//! Reads the pixels of aperture masks on the CPU.

use alloc::sync::Arc;

use bevy_asset::{AssetEvent, AssetId, Assets, Handle};
use bevy_color::Luminance;
use bevy_ecs::{
    message::MessageReader,
    resource::Resource,
    system::{Query, Res, ResMut},
};
use bevy_image::Image;
use bevy_math::Vec2;
use bevy_platform::collections::{HashMap, HashSet};
use bevy_render::{extract_resource::ExtractResource, RenderApp};
use tracing::warn;

use crate::lens_flare::{psf::bilinear, LensFlare};

#[derive(Debug)]
pub(crate) struct MaskPixels {
    width: usize,
    height: usize,
    /// Of the light's amplitude, from 0 to 1.
    transmission: Vec<f32>,
}

/// Changed images are new allocations, so comparing pointers is enough.
impl PartialEq for MaskPixels {
    fn eq(&self, other: &Self) -> bool {
        core::ptr::eq(self, other)
    }
}

impl MaskPixels {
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
                // `clamp` would keep NaN.
                transmission.push(if value > 0.0 { value.min(1.0) } else { 0.0 });
            }
        }
        Some(Self {
            width: width as usize,
            height: height as usize,
            transmission,
        })
    }

    /// The image spans -1 to 1, with `+y` up.
    pub fn sample(&self, p: Vec2) -> f32 {
        let size = Vec2::new(self.width as f32, self.height as f32);
        let texel = Vec2::new(p.x + 1.0, 1.0 - p.y) * 0.5 * size - 0.5;
        if texel.cmplt(Vec2::splat(-0.5)).any() || texel.cmpgt(size - 0.5).any() {
            return 0.0;
        }
        bilinear(texel, |x, y| {
            let x = (x.max(0.0) as usize).min(self.width - 1);
            let y = (y.max(0.0) as usize).min(self.height - 1);
            self.transmission[y * self.width + x]
        })
    }
}

/// `None` if the image can't be read.
#[derive(Resource, Default, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub(crate) struct ApertureMasks(pub HashMap<AssetId<Image>, Option<Arc<MaskPixels>>>);

pub(crate) fn update_aperture_masks(
    mut events: MessageReader<AssetEvent<Image>>,
    images: Option<Res<Assets<Image>>>,
    flares: Query<&LensFlare>,
    mut masks: ResMut<ApertureMasks>,
) {
    let changed: HashSet<AssetId<Image>> = events
        .read()
        .filter_map(|event| match *event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => Some(id),
            _ => None,
        })
        .collect();
    let wanted: HashSet<AssetId<Image>> = flares
        .iter()
        .filter_map(|flare| flare.aperture.mask.as_ref().map(Handle::id))
        .collect();
    // `retain` alone would mark the masks as changed, and extract them again every frame.
    if masks.0.keys().any(|id| !wanted.contains(id)) {
        masks.0.retain(|id, _| wanted.contains(id));
    }
    let Some(images) = images else { return };
    for id in wanted {
        if masks.0.contains_key(&id) && !changed.contains(&id) {
            continue;
        }
        let Some(image) = images.get(id) else {
            continue;
        };
        let pixels = MaskPixels::from_image(image).map(Arc::new);
        if pixels.is_none() {
            warn!(
                "lens flare: can't read the aperture mask's pixels; keep them on the CPU \
                 (RenderAssetUsages::MAIN_WORLD) and use an uncompressed format"
            );
        }
        masks.0.insert(id, pixels);
    }
}
