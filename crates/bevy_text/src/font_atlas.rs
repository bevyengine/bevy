use bevy_asset::{Assets, Handle, RenderAssetUsages};
use bevy_image::{prelude::*, ImageSampler, ToExtents};
use bevy_math::{UVec2, Vec2};
use bevy_platform::collections::HashMap;
use swash::{scale::Scaler, zeno::Vector};
use wgpu_types::{Extent3d, TextureDimension, TextureFormat};

use crate::{FontSmoothing, GlyphAtlasInfo, GlyphAtlasLocation, TextError};

/// Padding in pixels between glyph textures and the font atlas edges.
const GLYPH_ATLAS_PADDING: u32 = 2;

/// Number of horizontal subpixel offsets a glyph can be rasterized at.
const SUBPIXEL_BINS: u8 = 4;

/// Key identifying a glyph
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct GlyphCacheKey {
    /// Id used to look up the glyph
    pub glyph_id: u16,
    /// Bin the horizontal fractional offset
    pub subpixel_bin: u8,
}

impl GlyphCacheKey {
    /// Quantizes a glyph's pixel position into a subpixel bin.
    ///
    /// Returns the cache key, and the whole-pixel position the rasterized glyph should be placed at.
    pub fn new(glyph_id: u16, position: Vec2, font_smoothing: FontSmoothing) -> (Self, Vec2) {
        match font_smoothing {
            FontSmoothing::None => (
                Self {
                    glyph_id,
                    subpixel_bin: 0,
                },
                position.round(),
            ),
            FontSmoothing::AntiAliased => {
                let bins = SUBPIXEL_BINS as f32;
                // Snap to the nearest 1 / SUBPIXEL_BINS
                let quantized_x: f32 = (position.x * bins).round() / bins;
                (
                    Self {
                        glyph_id,
                        subpixel_bin: (quantized_x.rem_euclid(1.) * bins) as u8,
                    },
                    Vec2::new(quantized_x.floor(), position.y.round()),
                )
            }
        }
    }

    /// Horizontal offset in pixels the glyph is rasterized at.
    pub fn subpixel_offset(self) -> f32 {
        self.subpixel_bin as f32 / SUBPIXEL_BINS as f32
    }
}

/// Rasterized glyphs are cached, stored in, and retrieved from, a `FontAtlas`.
///
/// A `FontAtlas` contains one or more textures, each of which contains one or more glyphs packed into them.
///
/// A [`FontAtlasSet`](crate::FontAtlasSet) contains a `FontAtlas` for each font size in the same font face.
///
/// For the same font face and font size, a glyph will be rasterized differently for different subpixel offsets.
/// In practice, ranges of subpixel offsets are grouped into subpixel bins to limit the number of rasterized glyphs,
/// providing a trade-off between visual quality and performance.
///
/// A [`GlyphCacheKey`] encodes all of the information of a subpixel-offset glyph and is used to
/// find that glyphs raster in a [`TextureAtlas`] through its corresponding [`GlyphAtlasLocation`].
pub struct FontAtlas {
    /// Used to update the [`TextureAtlasLayout`].
    pub dynamic_texture_atlas_builder: DynamicTextureAtlasBuilder,
    /// A mapping between subpixel-offset glyphs and their [`GlyphAtlasLocation`].
    pub glyph_to_atlas_index: HashMap<GlyphCacheKey, GlyphAtlasLocation>,
    /// The layout for the font atlas.
    pub texture_atlas: TextureAtlasLayout,
    /// The texture where this font atlas is located
    pub texture: Handle<Image>,
}

impl FontAtlas {
    /// Create a new [`FontAtlas`] with the given size, adding it to the appropriate asset collections.
    pub fn new(
        textures: &mut Assets<Image>,
        size: UVec2,
        font_smoothing: FontSmoothing,
    ) -> FontAtlas {
        let mut image = Image::new_fill(
            size.to_extents(),
            TextureDimension::D2,
            &[0, 0, 0, 0],
            TextureFormat::Rgba8UnormSrgb,
            // Need to keep this image CPU persistent in order to add additional glyphs later on
            RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
        );
        if font_smoothing == FontSmoothing::None {
            image.sampler = ImageSampler::nearest();
        }
        let texture = textures.add(image);
        Self {
            texture_atlas: TextureAtlasLayout::new_empty(size),
            glyph_to_atlas_index: HashMap::default(),
            dynamic_texture_atlas_builder: DynamicTextureAtlasBuilder::new(
                size,
                GLYPH_ATLAS_PADDING,
            ),
            texture,
        }
    }

    /// Get the [`GlyphAtlasLocation`] for a subpixel-offset glyph.
    pub fn get_glyph_index(&self, cache_key: GlyphCacheKey) -> Option<GlyphAtlasLocation> {
        self.glyph_to_atlas_index.get(&cache_key).copied()
    }

    /// Checks if the given subpixel-offset glyph is contained in this [`FontAtlas`].
    pub fn has_glyph(&self, cache_key: GlyphCacheKey) -> bool {
        self.glyph_to_atlas_index.contains_key(&cache_key)
    }

    /// Add a glyph to the atlas, updating both its texture and layout.
    ///
    /// The glyph is represented by `glyph`, and its image content is `glyph_texture`.
    /// This content is copied into the atlas texture, and the atlas layout is updated
    /// to store the location of that glyph into the atlas.
    ///
    /// # Returns
    ///
    /// Returns `()` if the glyph is successfully added, or [`TextError::FailedToAddGlyph`] otherwise.
    /// In that case, neither the atlas texture nor the atlas layout are
    /// modified.
    pub fn add_glyph(
        &mut self,
        textures: &mut Assets<Image>,
        key: GlyphCacheKey,
        texture: &Image,
        offset: Vec2,
        is_alpha_mask: bool,
    ) -> Result<(), TextError> {
        let mut atlas_texture = textures
            .get_mut(&self.texture)
            .ok_or(TextError::MissingAtlasTexture)?;

        if let Ok(glyph_index) = self.dynamic_texture_atlas_builder.add_texture(
            &mut self.texture_atlas,
            texture,
            atlas_texture.bypass_change_detection(),
        ) {
            // The glyph was added successfully, mark the texture changed so it's reuploaded to the GPU.
            atlas_texture.into_inner();
            self.glyph_to_atlas_index.insert(
                key,
                GlyphAtlasLocation {
                    glyph_index,
                    offset,
                    is_alpha_mask,
                },
            );
            Ok(())
        } else {
            Err(TextError::FailedToAddGlyph(key.glyph_id))
        }
    }
}

impl core::fmt::Debug for FontAtlas {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FontAtlas")
            .field("glyph_to_atlas_index", &self.glyph_to_atlas_index)
            .field("texture_atlas", &self.texture_atlas)
            .field("texture", &self.texture)
            .field("dynamic_texture_atlas_builder", &"[...]")
            .finish()
    }
}

/// Adds the given subpixel-offset glyph to the given font atlases
pub fn add_glyph_to_atlas(
    font_atlases: &mut Vec<FontAtlas>,
    textures: &mut Assets<Image>,
    scaler: &mut Scaler,
    font_smoothing: FontSmoothing,
    synthetic_skew: Option<f32>,
    key: GlyphCacheKey,
) -> Result<GlyphAtlasInfo, TextError> {
    let (glyph_texture, offset, is_alpha_mask) =
        get_outlined_glyph_texture(scaler, key, font_smoothing, synthetic_skew)?;
    let mut add_char_to_font_atlas = |atlas: &mut FontAtlas| -> Result<(), TextError> {
        atlas.add_glyph(textures, key, &glyph_texture, offset, is_alpha_mask)
    };
    if !font_atlases
        .iter_mut()
        .any(|atlas| add_char_to_font_atlas(atlas).is_ok())
    {
        // Find the largest dimension of the glyph, either its width or its height
        let glyph_max_size: u32 = glyph_texture
            .texture_descriptor
            .size
            .height
            .max(glyph_texture.width());
        // Returns the smallest power-of-two atlas size that fits the glyph and its
        // required padding, with a minimum size of 512 pixels.
        let containing = glyph_max_size
            .saturating_add(GLYPH_ATLAS_PADDING * 2)
            .next_power_of_two()
            .max(512);

        let mut new_atlas = FontAtlas::new(textures, UVec2::splat(containing), font_smoothing);

        new_atlas.add_glyph(textures, key, &glyph_texture, offset, is_alpha_mask)?;

        font_atlases.push(new_atlas);
    }

    get_glyph_atlas_info(font_atlases, key).ok_or(TextError::InconsistentAtlasState)
}

/// Get the texture of the glyph as a rendered image, and its offset
#[expect(
    clippy::identity_op,
    reason = "Alignment improves clarity during RGBA operations."
)]
pub fn get_outlined_glyph_texture(
    scaler: &mut Scaler,
    key: GlyphCacheKey,
    font_smoothing: FontSmoothing,
    synthetic_skew: Option<f32>,
) -> Result<(Image, Vec2, bool), TextError> {
    let mut renderer = swash::scale::Render::new(&[
        swash::scale::Source::ColorOutline(0),
        swash::scale::Source::ColorBitmap(swash::scale::StrikeWith::BestFit),
        swash::scale::Source::Outline,
    ]);
    renderer
        .format(swash::zeno::Format::Alpha)
        .offset(Vector::new(key.subpixel_offset(), 0.))
        .transform(synthetic_skew_transform(synthetic_skew));
    let image = renderer
        .render(scaler, key.glyph_id)
        .ok_or(TextError::FailedToGetGlyphImage(key.glyph_id))?;

    let left = image.placement.left;
    let top = image.placement.top;
    let width = image.placement.width;
    let height = image.placement.height;

    let px = (width * height) as usize;
    let rgba = match image.content {
        swash::scale::image::Content::Mask => {
            let mut rgba = vec![0u8; px * 4];
            match font_smoothing {
                FontSmoothing::AntiAliased => {
                    for i in 0..px {
                        let a = image.data[i];
                        rgba[i * 4 + 0] = 255; // R
                        rgba[i * 4 + 1] = 255; // G
                        rgba[i * 4 + 2] = 255; // B
                        rgba[i * 4 + 3] = a; // A from swash
                    }
                }
                FontSmoothing::None => {
                    for i in 0..px {
                        let a = image.data[i];
                        rgba[i * 4 + 0] = 255; // R
                        rgba[i * 4 + 1] = 255; // G
                        rgba[i * 4 + 2] = 255; // B
                        rgba[i * 4 + 3] = if 127 < a { 255 } else { 0 }; // A from swash
                    }
                }
            }
            rgba
        }
        swash::scale::image::Content::Color | swash::scale::image::Content::SubpixelMask => {
            image.data
        }
    };

    Ok((
        Image::new(
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            rgba,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::MAIN_WORLD,
        ),
        Vec2::new(left as f32, -top as f32),
        image.content == swash::scale::image::Content::Mask,
    ))
}

fn synthetic_skew_transform(degrees: Option<f32>) -> Option<swash::zeno::Transform> {
    degrees.map(|degrees| {
        swash::zeno::Transform::skew(
            swash::zeno::Angle::from_degrees(degrees),
            swash::zeno::Angle::ZERO,
        )
    })
}

/// Generates the [`GlyphAtlasInfo`] for the given subpixel-offset glyph.
pub fn get_glyph_atlas_info(
    font_atlases: &mut [FontAtlas],
    cache_key: GlyphCacheKey,
) -> Option<GlyphAtlasInfo> {
    font_atlases.iter().find_map(|atlas| {
        atlas
            .get_glyph_index(cache_key)
            .map(|location| GlyphAtlasInfo {
                offset: location.offset,
                rect: atlas.texture_atlas.textures[location.glyph_index].as_rect(),
                texture: atlas.texture.id(),
                is_alpha_mask: location.is_alpha_mask,
            })
    })
}

#[cfg(test)]
mod allocation_regression_tests {
    use super::*;
    use swash::{scale::ScaleContext, FontRef};

    // Regression test for https://github.com/bevyengine/bevy/issues/25224.
    // Atlas sizing must account for the padding used when constructing the atlas.
    #[test]
    fn new_atlas_fits_boundary_sized_glyph_with_padding() {
        let font =
            FontRef::from_index(include_bytes!("FiraMono-subset.ttf"), 0).expect("valid test font");
        let key = GlyphCacheKey {
            glyph_id: font.charmap().map('M'),
            subpixel_bin: 0,
        };
        let mut scale_context = ScaleContext::new();
        let mut measurement_scaler = scale_context.builder(font).size(1479.0).build();
        let (glyph_texture, _, _) = get_outlined_glyph_texture(
            &mut measurement_scaler,
            key,
            FontSmoothing::AntiAliased,
            None,
        )
        .expect("glyph should rasterize");
        assert_eq!(
            glyph_texture.width().max(glyph_texture.height()),
            1021,
            "test font no longer reproduces the atlas boundary"
        );

        let mut scaler = scale_context.builder(font).size(1479.0).build();
        let mut font_atlases = Vec::new();
        let mut textures = Assets::default();

        add_glyph_to_atlas(
            &mut font_atlases,
            &mut textures,
            &mut scaler,
            FontSmoothing::AntiAliased,
            None,
            key,
        )
        .expect("a newly created atlas should fit the glyph that requested it");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use swash::{scale::ScaleContext, FontRef};

    /// Alpha-weighted horizontal centroid of the ink on one image row.
    fn ink_centroid_x(image: &Image, row: u32) -> Option<f32> {
        let data = image.data.as_ref()?;
        let width = image.width();
        let mut sum = 0.0;
        let mut weight = 0.0;
        for x in 0..width {
            let alpha = data[((row * width + x) * 4 + 3) as usize] as f32;
            sum += alpha * x as f32;
            weight += alpha;
        }
        (weight > 0.0).then_some(sum / weight)
    }

    /// Horizontal ink centroids of the topmost and bottommost rows that have ink.
    fn top_and_bottom_x(image: &Image) -> (f32, f32) {
        let rows: Vec<u32> = (0..image.height())
            .filter(|row| ink_centroid_x(image, *row).is_some())
            .collect();
        let top = *rows.first().expect("glyph should have ink");
        let bottom = *rows.last().expect("glyph should have ink");
        (
            ink_centroid_x(image, top).unwrap(),
            ink_centroid_x(image, bottom).unwrap(),
        )
    }

    // Layout gives a font with no italic face a synthetic skew. It has to reach
    // the rasterizer, or italic text is drawn upright (#25569).
    #[test]
    fn synthetic_italic_skews_the_glyph_top_to_the_right() {
        let font =
            FontRef::from_index(include_bytes!("FiraMono-subset.ttf"), 0).expect("valid test font");
        let key = GlyphCacheKey {
            glyph_id: font.charmap().map('I'),
            subpixel_bin: 0,
        };
        let mut scale_context = ScaleContext::new();

        let mut scaler = scale_context.builder(font).size(64.0).build();
        let (upright, _, _) =
            get_outlined_glyph_texture(&mut scaler, key, FontSmoothing::AntiAliased, None)
                .expect("glyph should rasterize");

        let mut scaler = scale_context.builder(font).size(64.0).build();
        let (skewed, _, _) =
            get_outlined_glyph_texture(&mut scaler, key, FontSmoothing::AntiAliased, Some(14.0))
                .expect("glyph should rasterize");

        let (upright_top, upright_bottom) = top_and_bottom_x(&upright);
        let (skewed_top, skewed_bottom) = top_and_bottom_x(&skewed);

        assert!(
            skewed_top > upright_top + 5.0,
            "skewed top row should move right: {skewed_top} vs {upright_top}"
        );
        assert!(
            (skewed_bottom - upright_bottom).abs() < 1.0,
            "skewed bottom row should stay put: {skewed_bottom} vs {upright_bottom}"
        );
    }
}
