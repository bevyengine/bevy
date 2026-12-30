use crate::{Image, ImageSampler};
use alloc::sync::Arc;
use bevy_asset::{io::Reader, Asset, AssetLoader, LoadContext, RenderAssetUsages};
use bevy_ecs::error::ErrorChain;
use bevy_math::{Affine2, Mat2, UVec2, Vec2};
use bevy_reflect::TypePath;
use derive_more::derive::From;
use resvg::{tiny_skia, usvg};
use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;
use tracing::warn;
use wgpu_types::{Extent3d, TextureDataOrder, TextureDimension, TextureFormat};

/// The largest width or height, in pixels, that an SVG is rasterized at.
///
/// Guards against mistakes such as a huge `viewBox` or scale factor.
const MAX_DIMENSION: u32 = 8192;

/// A parsed SVG document. Use this if you want to control rasterization yourself.
///
/// To load an `.svg` file as an `Svg` document instead of an `Image`,
/// specify [`SvgDocumentLoader`] in a `.meta` file alongside
/// the asset (for example, `icons.svg.meta`):
///
/// ```ron
/// (
///     meta_format_version: "1.0",
///     asset: Load(
///         loader: "bevy_image::svg::SvgDocumentLoader",
///         settings: (),
///     ),
/// )
/// ```
///
/// Then load it as an `Svg` from the asset server:
///
/// ```no_run
/// # use bevy_asset::{AssetServer, Handle};
/// # use bevy_image::Svg;
/// # fn f(asset_server: &AssetServer) {
/// let icons: Handle<Svg> = asset_server.load("icons.svg");
/// # }
/// ```
#[derive(Asset, TypePath, Clone)]
pub struct Svg {
    // Keep private: do not expose `usvg` types in the public API.
    tree: Arc<usvg::Tree>,
}

impl Svg {
    /// Rasterize an [`Image`] from this svg.
    /// Uses [`SvgImageOptions`] for settings.
    pub fn to_image(&self, options: SvgImageOptions) -> Result<Image, SvgError> {
        if options.generate_mipmaps {
            self.to_mipmapped_image(options)
        } else {
            self.to_single_image(options)
        }
    }

    fn to_single_image(&self, options: SvgImageOptions) -> Result<Image, SvgError> {
        let layout = self.raster_layout(&options.selector, options.size)?;
        let raster = self.rasterize(&layout)?;
        let mut image = Image::new(
            Extent3d {
                width: raster.size.x,
                height: raster.size.y,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            raster.data,
            TextureFormat::Rgba8UnormSrgb,
            options.asset_usage,
        );
        image.sampler = options.sampler;
        Ok(image)
    }

    fn to_mipmapped_image(&self, options: SvgImageOptions) -> Result<Image, SvgError> {
        let layout = self.raster_layout(&options.selector, options.size)?;
        let size = Extent3d {
            width: layout.width,
            height: layout.height,
            depth_or_array_layers: 1,
        };
        let max_mips = size.max_mips(TextureDimension::D2);
        let sizes: Vec<_> = (0..max_mips)
            .map(|level| size.mip_level_size(level, TextureDimension::D2))
            .collect();

        let mut data = Vec::with_capacity(
            sizes
                .iter()
                .map(|s| s.width as usize * s.height as usize * 4)
                .sum(),
        );
        let layouts: Vec<SvgRasterLayout> = sizes
            .iter()
            .map(|s| layout.resize(s.width, s.height))
            .collect();

        for layout in layouts {
            let raster = self.rasterize(&layout)?;
            data.extend(raster.data);
        }

        let mut image = Image::new_uninit(
            size,
            TextureDimension::D2,
            TextureFormat::Rgba8UnormSrgb,
            options.asset_usage,
        );
        image.data = Some(data);
        image.data_order = TextureDataOrder::MipMajor;
        image.texture_descriptor.mip_level_count = max_mips;
        image.sampler = options.sampler;
        Ok(image)
    }

    /// Parses SVG buffer into an [`Svg`].
    ///
    /// `<image>` and `<text>` elements are skipped with a warning.
    ///
    /// # Errors
    ///
    /// Returns [`SvgError::Parse`] if `bytes` is not a valid SVG document.
    pub fn parse(bytes: &[u8]) -> Result<Self, SvgError> {
        Self::parse_at(bytes, None)
    }

    /// Like [`Svg::parse`], but names `path` in warnings when the SVG came from a file.
    fn parse_at(bytes: &[u8], path: Option<&Path>) -> Result<Self, SvgError> {
        let tree = usvg::Tree::from_data(bytes, &usvg::Options::default(), &usvg_resolvers(path))
            .map_err(|error| SvgError::Parse(error.to_string()))?;
        if contains_text_element(bytes) {
            warn!(
                "{}<text> elements in SVGs are not supported",
                path.map(|path| format!("{}: ", path.display()))
                    .unwrap_or_default()
            );
        }
        Ok(Self {
            tree: Arc::new(tree),
        })
    }

    /// Returns the document's intrinsic size in pixels.
    ///
    /// This is the root element's `width` and `height`,
    /// or its `viewBox` size if they're missing.
    pub fn size(&self) -> Vec2 {
        let size = self.tree.size();
        Vec2::new(size.width(), size.height())
    }

    /// Returns `true` if the document has a visible element with this `id`.
    ///
    /// Non-"visible" elements include:
    /// 1. Elements inside `<defs>` or `<symbol>`.
    /// 2. `<text>` and `<image>` elements.
    /// 3. Elements with `display="none"` or an empty bounding box.
    pub fn contains_element_by_id(&self, id: &str) -> bool {
        self.element(id).is_ok()
    }

    /// Plans the layout for a rasterization.
    /// The selected content is scaled uniformly to the `requested`
    /// size and centered.
    ///
    /// # Errors
    /// - [`SvgError::InvalidSize`] if `requested` is not valid (see [`SvgRasterSize::is_valid`]).
    /// - [`SvgError::NotFound`] if `selector` names a missing element, or one with an empty bounding box.
    pub fn raster_layout(
        &self,
        selector: &SvgSelector,
        requested: SvgRasterSize,
    ) -> Result<SvgRasterLayout, SvgError> {
        if !requested.is_valid() {
            return Err(SvgError::InvalidSize(requested));
        }

        // Resolve the intrinsic size and canvas-space origin of the selection.
        let (intrinsic, bounds_origin) = match selector {
            SvgSelector::Document => {
                let size = self.tree.size();
                (Vec2::new(size.width(), size.height()), Vec2::ZERO)
            }
            SvgSelector::ElementById(id) => {
                let (_, _, bounds) = self.element(id)?;
                (
                    Vec2::new(bounds.width(), bounds.height()),
                    Vec2::new(bounds.x(), bounds.y()),
                )
            }
        };

        let requested_scale = match requested {
            SvgRasterSize::Intrinsic => 1.0,
            SvgRasterSize::Scale(scale) => scale,
            SvgRasterSize::Width(width) => width as f32 / intrinsic.x,
            SvgRasterSize::Height(height) => height as f32 / intrinsic.y,
            SvgRasterSize::Fit { width, height } => {
                (width as f32 / intrinsic.x).min(height as f32 / intrinsic.y)
            }
        };

        let max_scale = MAX_DIMENSION as f32 / intrinsic.max_element();
        let clamped_scale = requested_scale.min(max_scale);
        let out = intrinsic * clamped_scale;
        let width = to_pixels(out.x);
        let height = to_pixels(out.y);

        let final_scale = (width as f32 / intrinsic.x).min(height as f32 / intrinsic.y);
        let offset = (Vec2::new(width as f32, height as f32) - intrinsic * final_scale) * 0.5;
        let fit =
            Affine2::from_mat2_translation(Mat2::from_diagonal(Vec2::splat(final_scale)), offset)
                * Affine2::from_translation(-bounds_origin);

        Ok(SvgRasterLayout {
            width,
            height,
            transform: fit,
            selector: selector.clone(),
        })
    }

    /// Draws this SVG into a new pixel buffer as described by `layout`.
    ///
    /// # Errors
    ///
    /// - [`SvgError::Allocation`] if a buffer can't be created.
    /// - [`SvgError::NotFound`] if `layout.selector` names a missing element.
    pub fn rasterize(&self, layout: &SvgRasterLayout) -> Result<SvgRaster, SvgError> {
        let (width, height) = (layout.width, layout.height);
        let mut pixmap =
            tiny_skia::Pixmap::new(width, height).ok_or(SvgError::Allocation { width, height })?;

        match &layout.selector {
            SvgSelector::Document => {
                let transform = affine2_to_tiny_skia(layout.transform);
                resvg::render(&self.tree, transform, &mut pixmap.as_mut());
            }
            SvgSelector::ElementById(id) => {
                let (node, parent_transform, bounds) = self.element(id)?;
                // `render_node` draws the node in its parent's coordinate space, then shifts it by
                // the negated canvas-space origin of its bounding box. Undo that shift and apply the
                // parent's transform, so `layout.transform` receives canvas coordinates.
                let origin = Vec2::new(bounds.x(), bounds.y());
                let transform = layout.transform
                    * tiny_skia_to_affine2(parent_transform)
                    * Affine2::from_translation(origin);
                resvg::render_node(node, affine2_to_tiny_skia(transform), &mut pixmap.as_mut());
            }
        }

        Ok(SvgRaster {
            size: (width, height).into(),
            data: bleed_edges(pixmap.take_demultiplied(), width as usize, height as usize),
        })
    }

    /// Finds the element with this `id`, its parent's transform, and its bounding box in canvas coordinates.
    // Keep private: do not expose `usvg` or `tiny_skia` types in the public API.
    fn element(
        &self,
        id: &str,
    ) -> Result<(&usvg::Node, tiny_skia::Transform, tiny_skia::NonZeroRect), SvgError> {
        let not_found = || SvgError::NotFound(id.to_owned());
        let (node, parent_transform) = find_node(self.tree.root(), id).ok_or_else(not_found)?;
        let bounds = node.abs_layer_bounding_box().ok_or_else(not_found)?;
        Ok((node, parent_transform, bounds))
    }
}

/// Options for [`Svg::to_image`].
///
/// By default, draws the whole document at its own size,
/// with mipmaps and linear filtering.
#[derive(Debug, Clone)]
pub struct SvgImageOptions {
    /// Requested pixel size of the image.
    pub size: SvgRasterSize,
    /// Requested selection of the SVG to rasterize.
    pub selector: SvgSelector,
    /// Whether to generate a full mip chain from the SVG.
    pub generate_mipmaps: bool,
    /// The [`ImageSampler`] to use when rendering.
    pub sampler: ImageSampler,
    /// Where the asset will be used. See [`RenderAssetUsages`] for details.
    pub asset_usage: RenderAssetUsages,
}

impl Default for SvgImageOptions {
    fn default() -> Self {
        Self {
            size: SvgRasterSize::default(),
            selector: SvgSelector::Document,
            generate_mipmaps: true,
            sampler: ImageSampler::linear(),
            asset_usage: RenderAssetUsages::default(),
        }
    }
}

/// The pixel size to rasterize an SVG at.
///
/// Sizes are in pixels of the resulting [`Image`].
/// The SVG's aspect ratio is kept, and fractional sizes from scaling
/// are rounded to the nearest pixel.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub enum SvgRasterSize {
    /// The size the SVG declares through its `width` and `height` attributes, or its `viewBox`
    /// when those are missing.
    ///
    /// This is the default.
    #[default]
    Intrinsic,
    /// The intrinsic size multiplied by this factor. Must be greater than zero.
    Scale(f32),
    /// This width, with the height following the aspect ratio.
    Width(u32),
    /// This height, with the width following the aspect ratio.
    Height(u32),
    /// The largest size that fits inside this box.
    Fit {
        /// The width of the box.
        width: u32,
        /// The height of the box.
        height: u32,
    },
}

impl SvgRasterSize {
    /// Returns `true` if this size can be rasterized.
    ///
    /// Every size must be greater than zero
    /// and [`SvgRasterSize::Scale`] must also be finite.
    ///
    /// When a size is invalid, [`Svg::raster_layout`] and [`Svg::to_image`]
    /// return [`SvgError::InvalidSize`].
    pub fn is_valid(self) -> bool {
        match self {
            SvgRasterSize::Intrinsic => true,
            SvgRasterSize::Scale(scale) => scale.is_finite() && scale > 0.0,
            SvgRasterSize::Width(width) => width > 0,
            SvgRasterSize::Height(height) => height > 0,
            SvgRasterSize::Fit { width, height } => width > 0 && height > 0,
        }
    }
}

/// Represents a selection of part of an SVG document.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum SvgSelector {
    /// The whole document. This is the default.
    #[default]
    Document,
    /// The element with the given ID.
    ElementById(String),
}

/// An error produced while turning SVG data into an [`Image`].
#[non_exhaustive]
#[derive(Debug, Error)]
pub enum SvgError {
    /// The data is not a valid SVG document.
    #[error("failed to parse SVG: {0}")]
    Parse(String),
    /// The [`SvgRasterSize`] used has an empty or non-finite size.
    #[error("invalid SVG raster size {0:?}: sizes must be finite and greater than zero")]
    InvalidSize(SvgRasterSize),
    /// The pixel buffer for the requested size could not be created.
    #[error("cannot allocate a {width}x{height} pixel buffer for the SVG")]
    Allocation {
        /// Requested width in pixels.
        width: u32,
        /// Requested height in pixels.
        height: u32,
    },
    /// The requested element could not be found.
    #[error("failed to find element with id \"{0}\"")]
    NotFound(String),
}

/// An error produced by [`SvgImageLoader`] or [`SvgDocumentLoader`].
#[non_exhaustive]
#[derive(Debug, Error, From)]
pub enum SvgLoaderError {
    /// The file could not be read.
    #[error("failed to read SVG file: {}", ErrorChain(.0))]
    #[from(std::io::Error)]
    Io(std::io::Error),
    /// The file could not be parsed or turned into an image.
    #[error("failed to load SVG file {path}: {error}")]
    Svg {
        /// The asset path of the file.
        path: String,
        /// What went wrong.
        error: SvgError,
    },
}

/// The output size and placement used to rasterize an SVG.
/// The width and height define the canvas for the final result, and the affine2
/// determines how the actual SVG is placed on that canvas.
/// Anything placed outside the `width` and `height` box by the affine `transform`
/// will get clipped.
#[derive(Clone, Debug, PartialEq)]
pub struct SvgRasterLayout {
    /// Output width in pixels.
    pub width: u32,
    /// Output height in pixels.
    pub height: u32,
    /// Maps document coordinates, at the document's intrinsic size, to output pixels.
    /// Both have their origin at the top left, with y pointing down.
    ///
    /// This is the same for every [`SvgSelector`]: an element is placed by where it sits in the
    /// whole document. To move or scale the result, pre-multiply, as in
    /// `Affine2::from_translation(offset) * transform`.
    pub transform: Affine2,
    /// Which part of the SVG to draw.
    pub selector: SvgSelector,
}

impl SvgRasterLayout {
    /// Returns a layout with the given `width` and `height` whose transform maps the
    /// same image content onto the new bounds (preserving normalized texture coordinates
    /// for mipmapping).
    fn resize(&self, width: u32, height: u32) -> Self {
        debug_assert!(self.width > 0 && self.height > 0);
        debug_assert!(width > 0 && height > 0);
        let scale = Vec2::new(
            width as f32 / self.width as f32,
            height as f32 / self.height as f32,
        );
        SvgRasterLayout {
            width,
            height,
            transform: Affine2::from_scale(scale) * self.transform,
            selector: self.selector.clone(),
        }
    }
}

/// Pixels produced by [`Svg::rasterize`].
#[derive(Clone, Debug)]
pub struct SvgRaster {
    /// Width and height of the raster in pixels.
    pub size: UVec2,
    /// RGBA pixels in sRGB with straight alpha.
    /// Ready for [`TextureFormat::Rgba8UnormSrgb`].
    pub data: Vec<u8>,
}

/// Loads `.svg` files as [`Image`]s.
///
/// Registered by [`ImagePlugin`](crate::ImagePlugin) when the `svg` feature is enabled.
///
/// An SVG is rasterized once at the size chosen by
/// [`SvgImageLoaderSettings::size`]. The result is an ordinary [`Image`] in
/// [`TextureFormat::Rgba8UnormSrgb`].
///
/// The whole document is always rasterized. To rasterize individual elements, load the file as an
/// [`Svg`] and call [`Svg::to_image`] with an [`SvgSelector::ElementById`].
///
/// Not supported:
/// - `<image>` elements, whether they point to a file, another SVG or embedded data. They are
///   skipped with a warning, and their targets are never read.
/// - `<text>`, which is skipped with a warning.
/// - Animation, scripting, and `<foreignObject>`.
#[derive(Clone, Debug, Default, TypePath)]
pub struct SvgImageLoader;

impl AssetLoader for SvgImageLoader {
    type Asset = Image;
    type Settings = SvgImageLoaderSettings;
    type Error = SvgLoaderError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        settings: &SvgImageLoaderSettings,
        load_context: &mut LoadContext<'_>,
    ) -> Result<Image, Self::Error> {
        let svg = SvgDocumentLoader.load(reader, &(), load_context).await?;

        svg.to_image(SvgImageOptions {
            size: settings.size,
            generate_mipmaps: settings.generate_mipmaps,
            selector: SvgSelector::Document,
            sampler: settings.sampler.clone(),
            asset_usage: settings.asset_usage,
        })
        .map_err(|e| SvgLoaderError::Svg {
            path: load_context.path().path().display().to_string(),
            error: e,
        })
    }

    fn extensions(&self) -> &[&str] {
        &["svg"]
    }
}

/// Settings for loading an SVG as an image with [`SvgImageLoader`].
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SvgImageLoaderSettings {
    /// The pixel size of the resulting [`Image`].
    pub size: SvgRasterSize,
    /// Whether to generate a full mip chain from the SVG.
    /// Defaults to `true`.
    /// Mipmaps prevent aliasing when textures are minified and improve GPU cache locality,
    /// so they are almost always wanted for material textures.
    pub generate_mipmaps: bool,
    /// The [`ImageSampler`] to use when rendering.
    pub sampler: ImageSampler,
    /// Where the asset will be used. See [`RenderAssetUsages`] for details.
    pub asset_usage: RenderAssetUsages,
}

impl Default for SvgImageLoaderSettings {
    fn default() -> Self {
        Self {
            size: SvgRasterSize::default(),
            generate_mipmaps: true,
            sampler: ImageSampler::linear(),
            asset_usage: RenderAssetUsages::default(),
        }
    }
}

/// Loads `.svg` files as [`Svg`] documents.
///
/// To load an `.svg` file as an [`Svg`] document, specify this loader
/// in a `.meta` file alongside the asset:
///
/// ```ron
/// (
///     meta_format_version: "1.0",
///     asset: Load(
///         loader: "bevy_image::svg::SvgDocumentLoader",
///         settings: (),
///     ),
/// )
/// ```
#[derive(Clone, Debug, Default, TypePath)]
pub struct SvgDocumentLoader;

impl AssetLoader for SvgDocumentLoader {
    type Asset = Svg;
    type Settings = ();
    type Error = SvgLoaderError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        load_context: &mut LoadContext<'_>,
    ) -> Result<Svg, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let path = load_context.path();
        Svg::parse_at(&bytes, Some(path.path())).map_err(|error| SvgLoaderError::Svg {
            path: path.path().display().to_string(),
            error,
        })
    }

    fn extensions(&self) -> &[&str] {
        &[]
    }
}

// Keep private: do not expose `tiny_skia` types in the public API.
fn tiny_skia_to_affine2(t: tiny_skia::Transform) -> Affine2 {
    Affine2::from_cols_array(&[t.sx, t.ky, t.kx, t.sy, t.tx, t.ty])
}

// Keep private: do not expose `tiny_skia` types in the public API.
fn affine2_to_tiny_skia(a: Affine2) -> tiny_skia::Transform {
    let [sx, ky, kx, sy, tx, ty] = a.to_cols_array();
    tiny_skia::Transform::from_row(sx, ky, kx, sy, tx, ty)
}

// Keep private: do not expose `usvg` types in the public API.
fn usvg_resolvers(path: Option<&Path>) -> usvg::Resolvers<'_> {
    let mut resolvers = usvg::Resolvers::default();

    let skip_image = move |href: &str| {
        let href: String = href.chars().take(64).collect();
        warn!(
            "{}skipping <image href=\"{href}\">; <image> elements in SVGs are not supported",
            path.map(|path| format!("{}: ", path.display()))
                .unwrap_or_default()
        );
        None
    };
    resolvers.image_href.resolve_string = Box::new(move |href, _, _| skip_image(href));
    resolvers.image_href.resolve_data =
        Box::new(move |mime, _, _, _| skip_image(&format!("data:{mime},...")));
    resolvers
}

/// Checks the SVG source for `<text>` elements, which are dropped without notice by the parser.
fn contains_text_element(bytes: &[u8]) -> bool {
    bytes.windows(5).any(|window| window == b"<text")
}

#[inline]
fn to_pixels(value: f32) -> u32 {
    (value.round() as u32).clamp(1, MAX_DIMENSION)
}

/// Gives fully transparent pixels the average color of their visible neighbors.
///
/// Transparent pixels rasterize with color channels set to zero,
/// and filters read that as black. Here we use a 3x3 sample to blend
/// the color channels into transparent pixels to prevent that.
fn bleed_edges<T: AsMut<[u8]>>(mut data: T, width: usize, height: usize) -> T {
    let slice = data.as_mut();
    // Works in place: only transparent texels are written, and they carry no weight when read.
    for y in 0..height {
        for x in 0..width {
            let index = (y * width + x) * 4;
            if slice[index + 3] != 0 {
                // Skip the pixel if it isn't fully transparent.
                continue;
            }
            // Sum of the sample's channels
            let mut sum = [0u32; 3];
            // Weight of the sample's alpha
            let mut weight = 0;
            let (prev_row, next_row_end) = (y.saturating_sub(1), (y + 2).min(height));
            for tex_y in prev_row..next_row_end {
                let (prev_column, next_column_end) = (x.saturating_sub(1), (x + 2).min(width));
                for tex_x in prev_column..next_column_end {
                    // Iterate the 3x3 sample
                    let texel = &slice[(tex_y * width + tex_x) * 4..][..4];
                    let alpha = u32::from(texel[3]);
                    for (sum, channel) in sum.iter_mut().zip(texel) {
                        *sum += u32::from(*channel) * alpha;
                    }
                    weight += alpha;
                }
            }
            // Skip writing for fully transparent 3x3 samples
            if weight == 0 {
                continue;
            }
            // Write out channel averages
            for (channel, sum) in slice[index..index + 3].iter_mut().zip(sum) {
                *channel = (sum / weight) as u8;
            }
        }
    }
    data
}

/// Walks `group` to find the node with `id` alongside its parent's absolute transform.
// Keep private: do not expose `usvg` or `tiny_skia` types in the public API.
fn find_node<'a>(
    group: &'a usvg::Group,
    id: &str,
) -> Option<(&'a usvg::Node, tiny_skia::Transform)> {
    if id.is_empty() {
        return None;
    }
    for child in group.children() {
        if child.id() == id {
            return Some((child, group.abs_transform()));
        }
        if let usvg::Node::Group(sub) = child
            && let Some(found) = find_node(sub, id)
        {
            return Some(found);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_color::{Color, ColorToComponents};

    fn load(bytes: &str, settings: &SvgImageLoaderSettings) -> Result<Image, SvgError> {
        let svg = Svg::parse(bytes.as_bytes())?;
        svg.to_image(SvgImageOptions {
            size: settings.size,
            generate_mipmaps: settings.generate_mipmaps,
            selector: SvgSelector::Document,
            sampler: settings.sampler.clone(),
            asset_usage: settings.asset_usage,
        })
    }

    fn load_default(svg: &str) -> Image {
        load(svg, &SvgImageLoaderSettings::default()).unwrap()
    }

    fn rgba(image: &Image, x: u32, y: u32) -> [u8; 4] {
        let bytes = image.pixel_bytes((x, y, 0).into()).unwrap();
        bytes.try_into().unwrap()
    }

    /// A 10x20 SVG with the top half red and the bottom half transparent.
    const HALF_RED: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="20">
        <rect width="10" height="10" fill="red"/>
    </svg>"#;

    #[test]
    fn intrinsic_size_and_pixels() {
        let image = load_default(HALF_RED);
        assert_eq!(image.width(), 10);
        assert_eq!(image.height(), 20);
        assert_eq!(
            image.texture_descriptor.format,
            TextureFormat::Rgba8UnormSrgb
        );
        assert_eq!(rgba(&image, 5, 2), [255, 0, 0, 255]);
        assert_eq!(rgba(&image, 5, 17), [0, 0, 0, 0]);
    }

    #[test]
    fn full_mip_chain_by_default() {
        let image = load_default(HALF_RED);
        assert_eq!(image.data_order, TextureDataOrder::MipMajor);
        // 10x20, 5x10, 2x5, 1x2, 1x1
        assert_eq!(image.texture_descriptor.mip_level_count, 5);
        assert_eq!(
            image.data.as_ref().unwrap().len(),
            (200 + 50 + 10 + 2 + 1) * 4
        );
    }

    #[test]
    fn mip_level_count_follows_settings() {
        for (mipmap, expected) in [(false, 1), (true, 5)] {
            let settings = SvgImageLoaderSettings {
                generate_mipmaps: mipmap,
                ..Default::default()
            };
            let image = load(HALF_RED, &settings).unwrap();
            assert_eq!(
                image.texture_descriptor.mip_level_count, expected,
                "{mipmap:?}"
            );
        }
        let settings = SvgImageLoaderSettings {
            generate_mipmaps: false,
            ..Default::default()
        };
        assert_eq!(
            load(HALF_RED, &settings).unwrap().data.unwrap().len(),
            10 * 20 * 4
        );
    }

    #[test]
    fn mip_levels_hold_the_whole_image() {
        // 8x8 image with a red 4x8 rectangle on the left side.
        // Mip level 2 starts after level 0 (offset 64) and level 1 (offset 16)
        // Its top row should have an opaque red pixel and a transparent pixel with red bled into it.
        let image = load_default(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8">
                <rect width="4" height="8" fill="red"/>
            </svg>"#,
        );
        let level_2 = &image.data.as_ref().unwrap()[(64 + 16) * 4..][..2 * 2 * 4];
        assert_eq!(&level_2[..4], &[255, 0, 0, 255]);
        assert_eq!(&level_2[4..8], &[255, 0, 0, 0]);
    }

    #[test]
    fn transparent_edges_take_neighbor_color() {
        let image = load_default(HALF_RED);
        assert_eq!(rgba(&image, 5, 10), [255, 0, 0, 0]);
        assert_eq!(rgba(&image, 5, 11), [0, 0, 0, 0]);
    }

    #[test]
    fn view_box_only_uses_view_box_size() {
        let image =
            load_default(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 12"></svg>"#);
        assert_eq!((image.width(), image.height()), (24, 12));
    }

    #[test]
    fn requested_sizes_keep_aspect_ratio() {
        let cases = [
            (SvgRasterSize::Scale(2.0), (20, 40)),
            (SvgRasterSize::Width(5), (5, 10)),
            (SvgRasterSize::Height(40), (20, 40)),
            (
                SvgRasterSize::Fit {
                    width: 100,
                    height: 30,
                },
                (15, 30),
            ),
        ];
        for (size, expected) in cases {
            let settings = SvgImageLoaderSettings {
                size,
                ..Default::default()
            };
            let image = load(HALF_RED, &settings).unwrap();
            assert_eq!((image.width(), image.height()), expected, "{size:?}");
        }
    }

    #[test]
    fn scaled_content_fills_the_image() {
        let settings = SvgImageLoaderSettings {
            size: SvgRasterSize::Scale(3.0),
            ..Default::default()
        };
        let image = load(HALF_RED, &settings).unwrap();
        assert_eq!(rgba(&image, 29, 28), [255, 0, 0, 255]);
        assert_eq!(rgba(&image, 29, 31), [0, 0, 0, 0]);
    }

    #[test]
    fn invalid_sizes_are_rejected() {
        for size in [
            SvgRasterSize::Scale(0.0),
            SvgRasterSize::Scale(-1.0),
            SvgRasterSize::Scale(f32::NAN),
            SvgRasterSize::Scale(f32::INFINITY),
            SvgRasterSize::Width(0),
            SvgRasterSize::Height(0),
            SvgRasterSize::Fit {
                width: 0,
                height: 10,
            },
        ] {
            let settings = SvgImageLoaderSettings {
                size,
                ..Default::default()
            };
            assert!(
                matches!(load(HALF_RED, &settings), Err(SvgError::InvalidSize(_))),
                "{size:?}"
            );
        }
    }

    #[test]
    fn oversized_requests_are_clamped() {
        let layout = svg(HALF_RED)
            .raster_layout(&SvgSelector::Document, SvgRasterSize::Height(100_000))
            .unwrap();
        assert_eq!((layout.width, layout.height), (4096, 8192));

        let wide =
            svg(r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000000" height="1"></svg>"#);
        let layout = wide
            .raster_layout(&SvgSelector::Document, SvgRasterSize::Intrinsic)
            .unwrap();
        assert_eq!((layout.width, layout.height), (8192, 1));
    }

    #[test]
    fn fit_stays_within_box_for_huge_svgs() {
        let huge =
            svg(r#"<svg xmlns="http://www.w3.org/2000/svg" width="100000" height="100000"></svg>"#);
        let layout = huge
            .raster_layout(
                &SvgSelector::Document,
                SvgRasterSize::Fit {
                    width: 10,
                    height: 10,
                },
            )
            .unwrap();
        assert_eq!((layout.width, layout.height), (10, 10));
    }

    #[test]
    fn malformed_input_is_an_error() {
        let settings = SvgImageLoaderSettings::default();
        assert!(matches!(
            load("not svg", &settings),
            Err(SvgError::Parse(_))
        ));
        assert!(matches!(
            load(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><rect"#,
                &settings
            ),
            Err(SvgError::Parse(_))
        ));
    }

    #[test]
    fn edges_are_straight_alpha() {
        // A half-covered pixel of an opaque white shape must stay white with partial alpha.
        // With premultiplied data it would come out grey.
        let image = load_default(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4">
                <rect width="2.5" height="4" fill="white"/>
            </svg>"#,
        );
        let [r, g, b, a] = rgba(&image, 2, 1);
        assert!(
            a > 64 && a < 192,
            "expected partial coverage, got alpha {a}"
        );
        assert!(r >= 254 && g >= 254 && b >= 254, "got {r} {g} {b}");
    }

    #[test]
    fn drawn_as_authored() {
        // `currentColor` with no `color` set is black, as in a browser.
        let image = load_default(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2">
                <rect width="2" height="2" fill="currentColor"/>
            </svg>"#,
        );
        assert_eq!(rgba(&image, 0, 0), [0, 0, 0, 255]);

        // The file's own `color` and CSS apply.
        let image = load_default(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1" color="red">
                <style>.green { fill: #00ff00 }</style>
                <rect width="1" height="1" fill="currentColor"/>
                <rect x="1" width="1" height="1" class="green"/>
            </svg>"#,
        );
        assert_eq!(rgba(&image, 0, 0), [255, 0, 0, 255]);
        assert_eq!(rgba(&image, 1, 0), [0, 255, 0, 255]);
    }

    #[test]
    fn colors_are_srgb() {
        let image = load_default(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1">
                <rect width="1" height="1" fill="#808080"/>
            </svg>"##,
        );
        assert_eq!(rgba(&image, 0, 0), [128, 128, 128, 255]);
        let color = image.get_color_at(0, 0).unwrap();
        let expected = Color::srgb_u8(128, 128, 128).to_linear().to_f32_array();
        let actual = color.to_linear().to_f32_array();
        for (actual, expected) in actual.iter().zip(expected) {
            assert!((actual - expected).abs() < 1e-3);
        }
    }

    #[test]
    fn default_sampler_is_linear() {
        assert!(matches!(
            load_default(HALF_RED).sampler,
            ImageSampler::Descriptor(descriptor)
                if descriptor.mipmap_filter == crate::ImageFilterMode::Linear
        ));
    }

    #[test]
    fn settings_apply_sampler_and_asset_usage() {
        for generate_mipmaps in [false, true] {
            let settings = SvgImageLoaderSettings {
                generate_mipmaps,
                sampler: ImageSampler::nearest(),
                asset_usage: RenderAssetUsages::RENDER_WORLD,
                ..Default::default()
            };
            let image = load(HALF_RED, &settings).unwrap();
            assert!(
                matches!(
                    &image.sampler,
                    ImageSampler::Descriptor(descriptor)
                        if descriptor.mag_filter == crate::ImageFilterMode::Nearest
                ),
                "{generate_mipmaps:?}"
            );
            assert_eq!(
                image.asset_usage,
                RenderAssetUsages::RENDER_WORLD,
                "{generate_mipmaps:?}"
            );
        }
    }

    #[test]
    fn image_elements_are_not_resolved() {
        // A real, readable PNG on disk, which the default resolver would read.
        let mut red = tiny_skia::Pixmap::new(2, 2).unwrap();
        red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let png_path = std::env::temp_dir().join(format!(
            "bevy_image_svg_external_{}.png",
            std::process::id()
        ));
        red.save_png(&png_path).unwrap();

        let href = png_path.to_str().unwrap();
        let options = usvg::Options::default();
        let resolvers = usvg_resolvers(Some(Path::new("test.svg")));
        let resolved = (resolvers.image_href.resolve_string)(href, &options, &resolvers);
        let default_resolved =
            usvg::ImageHrefResolver::default_string_resolver()(href, &options, &resolvers);
        std::fs::remove_file(&png_path).ok();

        // The default resolver would have read the file; ours must not.
        assert!(default_resolved.is_some());
        assert!(resolved.is_none());

        // Embedded data, including nested SVGs, is not resolved either.
        for mime in ["image/png", "image/svg+xml"] {
            let resolved_data = (resolvers.image_href.resolve_data)(
                mime,
                Arc::new(Vec::new()),
                &options,
                &resolvers,
            );
            assert!(resolved_data.is_none(), "{mime}");
        }
    }

    #[test]
    fn image_elements_draw_nothing() {
        let image = load_default(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2">
                <image href="data:image/svg+xml;utf8,&lt;svg xmlns='http://www.w3.org/2000/svg' width='2' height='2'&gt;&lt;rect width='2' height='2' fill='red'/&gt;&lt;/svg&gt;" width="2" height="2"/>
            </svg>"#,
        );
        assert_eq!(rgba(&image, 0, 0), [0, 0, 0, 0]);
    }

    #[test]
    fn settings_round_trip_through_serde() {
        let settings = SvgImageLoaderSettings {
            size: SvgRasterSize::Fit {
                width: 32,
                height: 16,
            },
            generate_mipmaps: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        let back: SvgImageLoaderSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.size, settings.size);
        assert_eq!(back.generate_mipmaps, settings.generate_mipmaps);
    }

    // SVG document tests

    fn svg(source: &str) -> Svg {
        Svg::parse(source.as_bytes()).unwrap()
    }

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];

    /// A 20x10 document: a blue square on the left, and a red one moved right by its parent.
    const TWO_SQUARES: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
        <rect id="blue" width="10" height="10" fill="blue"/>
        <g id="moved" transform="translate(10 0)">
            <rect id="red" width="10" height="10" fill="red"/>
        </g>
    </svg>"#;

    #[test]
    fn element_is_cropped_to_its_bounds() {
        let svg = svg(TWO_SQUARES);
        let image = svg
            .to_image(SvgImageOptions {
                selector: SvgSelector::ElementById("blue".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!((image.width(), image.height()), (10, 10));
        assert_eq!(rgba(&image, 0, 0), BLUE);
        assert_eq!(rgba(&image, 9, 9), BLUE);
    }

    #[test]
    fn ancestor_transforms_apply() {
        let svg = svg(TWO_SQUARES);
        for id in ["red", "moved"] {
            let image = svg
                .to_image(SvgImageOptions {
                    selector: SvgSelector::ElementById(id.into()),
                    size: SvgRasterSize::Intrinsic,
                    ..Default::default()
                })
                .unwrap();
            assert_eq!((image.width(), image.height()), (10, 10), "{id}");
            assert_eq!(rgba(&image, 0, 0), RED, "{id}");
            assert_eq!(rgba(&image, 9, 9), RED, "{id}");
        }

        let scaled = svg_with_scaled_parent();
        let image = scaled
            .to_image(SvgImageOptions {
                selector: SvgSelector::ElementById("dot".into()),
                size: SvgRasterSize::Intrinsic,
                ..Default::default()
            })
            .unwrap();
        assert_eq!((image.width(), image.height()), (8, 8));
        assert_eq!(rgba(&image, 0, 0), RED);
        assert_eq!(rgba(&image, 7, 7), RED);
    }

    fn svg_with_scaled_parent() -> Svg {
        svg(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
            <g transform="translate(4 4) scale(2)">
                <rect id="dot" width="4" height="4" fill="red"/>
            </g>
        </svg>"#,
        )
    }

    #[test]
    fn nested_group_transforms_apply() {
        // Non-zero viewBox origin, scaled/translated outer group, and translated/rotated inner
        // group. In local coords the inner group is 6x4 (red top, blue bottom); rotating 90 deg
        // makes it 4x6 (blue left, red right), and the parent scale(2) makes it 8x12.
        let doc = svg(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40" viewBox="10 20 40 40">
            <g transform="translate(15 25) scale(2)">
                <g id="nested" transform="translate(5 3) rotate(90)">
                    <rect x="0" y="0" width="6" height="2" fill="red"/>
                    <rect x="0" y="2" width="6" height="2" fill="blue"/>
                </g>
            </g>
        </svg>"#,
        );
        let image = doc
            .to_image(SvgImageOptions {
                selector: SvgSelector::ElementById("nested".into()),
                size: SvgRasterSize::Intrinsic,
                ..Default::default()
            })
            .unwrap();
        assert_eq!((image.width(), image.height()), (8, 12));
        assert_eq!(rgba(&image, 0, 0), BLUE);
        assert_eq!(rgba(&image, 3, 11), BLUE);
        assert_eq!(rgba(&image, 4, 0), RED);
        assert_eq!(rgba(&image, 7, 11), RED);
    }

    #[test]
    fn element_sizes_follow_the_request() {
        let image = svg(TWO_SQUARES)
            .to_image(SvgImageOptions {
                selector: SvgSelector::ElementById("red".into()),
                size: SvgRasterSize::Height(32),
                ..Default::default()
            })
            .unwrap();
        assert_eq!((image.width(), image.height()), (32, 32));
        assert_eq!(rgba(&image, 31, 31), RED);
    }

    #[test]
    fn element_layouts_map_document_coordinates() {
        // `red` covers (10, 0) to (20, 10) in the document, through its parent's translation.
        let layout = svg(TWO_SQUARES)
            .raster_layout(
                &SvgSelector::ElementById("red".into()),
                SvgRasterSize::Scale(2.0),
            )
            .unwrap();
        assert_eq!((layout.width, layout.height), (20, 20));
        assert_eq!(
            layout.transform.transform_point2(Vec2::new(10.0, 0.0)),
            Vec2::ZERO
        );
        assert_eq!(
            layout.transform.transform_point2(Vec2::new(20.0, 10.0)),
            Vec2::new(20.0, 20.0)
        );
    }

    #[test]
    fn element_layouts_can_be_moved() {
        // Pad the 10x10 `red` element by 2 pixels on each side.
        let svg = svg(TWO_SQUARES);
        let mut layout = svg
            .raster_layout(
                &SvgSelector::ElementById("red".into()),
                SvgRasterSize::Intrinsic,
            )
            .unwrap();
        layout.width += 4;
        layout.height += 4;
        layout.transform = Affine2::from_translation(Vec2::splat(2.0)) * layout.transform;

        let raster = svg.rasterize(&layout).unwrap();
        let width = raster.size.x as usize;
        let pixel = |x: usize, y: usize| &raster.data[(y * width + x) * 4..][..4];
        assert_eq!(pixel(1, 1)[3], 0);
        assert_eq!(pixel(2, 2), &RED);
        assert_eq!(pixel(11, 11), &RED);
        assert_eq!(pixel(12, 12)[3], 0);
    }

    #[test]
    fn missing_elements_are_an_error() {
        let svg = svg(TWO_SQUARES);
        assert!(svg.contains_element_by_id("red"));
        assert!(!svg.contains_element_by_id("green"));
        assert!(!svg.contains_element_by_id(""));
        assert!(matches!(
            svg.to_image(SvgImageOptions {
                selector: SvgSelector::ElementById("green".into()),
                ..Default::default()
            }),
            Err(SvgError::NotFound(id)) if id == "green"
        ));
    }

    #[test]
    fn non_visible_elements_are_not_selectable_but_use_is() {
        let doc = svg(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">
            <defs>
                <rect id="in_defs" width="4" height="4" fill="red"/>
                <symbol id="sym" viewBox="0 0 4 4">
                    <rect width="4" height="4" fill="blue"/>
                </symbol>
            </defs>
            <g id="hidden" display="none">
                <rect width="4" height="4" fill="red"/>
            </g>
            <g id="empty"/>
            <text id="label">hi</text>
            <image id="img" href="missing.png" width="4" height="4"/>
            <use id="used" href="#sym" x="2" y="2" width="4" height="4"/>
        </svg>"##,
        );

        for id in ["in_defs", "sym", "hidden", "empty", "label", "img"] {
            assert!(!doc.contains_element_by_id(id), "{id}");
            assert!(
                matches!(
                    doc.to_image(SvgImageOptions {
                        selector: SvgSelector::ElementById(id.into()),
                        ..Default::default()
                    }),
                    Err(SvgError::NotFound(missing)) if missing == id
                ),
                "{id}"
            );
        }

        assert!(doc.contains_element_by_id("used"));
        let image = doc
            .to_image(SvgImageOptions {
                selector: SvgSelector::ElementById("used".into()),
                size: SvgRasterSize::Intrinsic,
                ..Default::default()
            })
            .unwrap();
        assert_eq!((image.width(), image.height()), (4, 4));
        assert_eq!(rgba(&image, 0, 0), BLUE);
        assert_eq!(rgba(&image, 3, 3), BLUE);
    }

    #[test]
    fn size_is_the_declared_size() {
        assert_eq!(svg(TWO_SQUARES).size(), Vec2::new(20.0, 10.0));
    }
}
