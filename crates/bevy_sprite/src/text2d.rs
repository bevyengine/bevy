use crate::{Anchor, Sprite};
use bevy_asset::Assets;
use bevy_camera::primitives::Aabb;
use bevy_camera::visibility::{self, NoFrustumCulling, RenderLayers, Visibility, VisibilityClass};
use bevy_camera::{Camera, Camera3d};
use bevy_color::Color;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::entity::EntityHashSet;
use bevy_ecs::query::With;
use bevy_ecs::system::Single;
use bevy_ecs::{
    change_detection::{DetectChanges, Ref},
    component::Component,
    entity::Entity,
    prelude::ReflectComponent,
    query::{Changed, Without},
    system::{Commands, Local, Query, Res, ResMut},
};
use bevy_image::prelude::*;
use bevy_math::{FloatOrd, Vec2, Vec3};
use bevy_reflect::{prelude::ReflectDefault, Reflect};
use bevy_text::{
    ComputedTextBlock, DefaultFontSource, Font, FontAtlasSet, FontCx, FontHinting, LayoutCx,
    LetterSpacing, LineBreak, LineHeight, RemSize, ScaleCx, TextBounds, TextColor, TextError,
    TextFont, TextLayout, TextLayoutInfo, TextPipeline, TextReader, TextSection, TextWriter,
};
use bevy_transform::components::Transform;
use bevy_window::{PrimaryWindow, Window};

/// The top-level 2D text component.
///
/// Adding `Text2d` to an entity will pull in required components for setting up 2d text.
/// [Example usage.](https://github.com/bevyengine/bevy/blob/latest/examples/2d/text2d.rs)
///
/// The string in this component is the first 'text span' in a hierarchy of text spans that are collected into
/// a [`ComputedTextBlock`]. See `TextSpan` for the component used by children of entities with [`Text2d`].
///
/// With `Text2d` the `justify` field of [`TextLayout`] only affects the internal alignment of a block of text and not its
/// relative position, which is controlled by the [`Anchor`] component.
/// This means that for a block of text consisting of only one line that doesn't wrap, the `justify` field will have no effect.
///
///
/// ```
/// # use bevy_asset::Handle;
/// # use bevy_color::Color;
/// # use bevy_color::palettes::basic::BLUE;
/// # use bevy_ecs::world::World;
/// # use bevy_text::{Font, FontSize, Justify, TextLayout, TextFont, TextColor, TextSpan};
/// # use bevy_sprite::Text2d;
/// #
/// # let font_handle: Handle<Font> = Default::default();
/// # let mut world = World::default();
/// #
/// // Basic usage.
/// world.spawn(Text2d::new("hello world!"));
///
/// // With non-default style.
/// world.spawn((
///     Text2d::new("hello world!"),
///     TextFont {
///         font: font_handle.clone().into(),
///         font_size: FontSize::Px(60.0),
///         ..Default::default()
///     },
///     TextColor(BLUE.into()),
/// ));
///
/// // With text justification.
/// world.spawn((
///     Text2d::new("hello world\nand bevy!"),
///     TextLayout::justify(Justify::Center)
/// ));
///
/// // With spans
/// world.spawn(Text2d::new("hello ")).with_children(|parent| {
///     parent.spawn(TextSpan::new("world"));
///     parent.spawn((TextSpan::new("!"), TextColor(BLUE.into())));
/// });
/// ```
///
/// Viewport-based `FontSize` variants for `Text2d` are resolved based on the primary window’s logical size.
#[derive(Component, Clone, Debug, Default, Deref, DerefMut, Reflect)]
#[reflect(Component, Default, Debug, Clone)]
#[require(
    TextLayout,
    TextFont,
    TextColor,
    LineHeight,
    LetterSpacing,
    TextBounds,
    Anchor,
    Visibility,
    VisibilityClass,
    Transform,
    // Disable hinting as `Text2d` text is not always pixel-aligned
    FontHinting::Disabled
)]
#[component(on_add = visibility::add_visibility_class::<Sprite>)]
pub struct Text2d(pub String);

impl Text2d {
    /// Makes a new 2d text component.
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }
}

impl TextSection for Text2d {
    fn get_text(&self) -> &str {
        self.as_str()
    }
    fn get_text_mut(&mut self) -> &mut String {
        &mut *self
    }
}

impl From<&str> for Text2d {
    fn from(value: &str) -> Self {
        Self(String::from(value))
    }
}

impl From<String> for Text2d {
    fn from(value: String) -> Self {
        Self(value)
    }
}

/// 2d alias for [`TextReader`].
pub type Text2dReader<'w, 's> = TextReader<'w, 's, Text2d>;

/// 2d alias for [`TextWriter`].
pub type Text2dWriter<'w, 's> = TextWriter<'w, 's, Text2d>;

/// Adds a shadow behind `Text2d` text
///
/// Use `TextShadow` for text drawn with `bevy_ui`
#[derive(Component, Copy, Clone, Debug, PartialEq, Reflect)]
#[reflect(Component, Default, Debug, Clone, PartialEq)]
pub struct Text2dShadow {
    /// Shadow displacement
    /// With a value of zero the shadow will be hidden directly behind the text
    pub offset: Vec2,
    /// Color of the shadow
    pub color: Color,
}

impl Default for Text2dShadow {
    fn default() -> Self {
        Self {
            offset: Vec2::new(4., -4.),
            color: Color::BLACK,
        }
    }
}

/// Updates the layout and size information whenever the text or style is changed.
/// This information is computed by the [`TextPipeline`] on insertion, then stored.
///
/// ## World Resources
///
/// [`ResMut<Assets<Image>>`](Assets<Image>) -- This system only adds new [`Image`] assets.
/// It does not modify or observe existing ones.
pub fn update_text2d_layout(
    mut last_logical_viewport_size: Local<Vec2>,
    mut target_scale_factors: Local<Vec<(f32, RenderLayers)>>,
    // Text2d entities from previous frames which need to be reprocessed, e.g. because the font hadn't loaded yet
    // or no active camera target was available when the text changed.
    mut reprocess_queue: Local<EntityHashSet>,
    mut textures: ResMut<Assets<Image>>,
    fonts: Res<Assets<Font>>,
    default_font_source: Res<DefaultFontSource>,
    // Exclude 3D cameras while supporting `Camera2d` and custom 2D render graph cameras.
    camera_query: Query<(&Camera, Option<&RenderLayers>), Without<Camera3d>>,
    mut font_atlas_set: ResMut<FontAtlasSet>,
    mut text_pipeline: ResMut<TextPipeline>,
    mut text_query: Query<(
        Entity,
        Ref<Text2d>,
        Option<&RenderLayers>,
        Ref<TextLayout>,
        Ref<TextBounds>,
        &mut TextLayoutInfo,
        &mut ComputedTextBlock,
        Ref<FontHinting>,
    )>,
    mut text_reader: Text2dReader,
    mut font_system: ResMut<FontCx>,
    mut layout_cx: ResMut<LayoutCx>,
    mut scale_cx: ResMut<ScaleCx>,
    rem_size: Res<RemSize>,
    primary_window: Option<Single<&Window, With<PrimaryWindow>>>,
) {
    let logical_viewport_size = primary_window
        .map(|window| window.resolution.size())
        .unwrap_or(Vec2::splat(1000.));

    let viewport_size_changed = *last_logical_viewport_size != logical_viewport_size;

    *last_logical_viewport_size = logical_viewport_size;

    target_scale_factors.clear();
    target_scale_factors.extend(
        camera_query
            .iter()
            .filter(|(camera, _)| camera.is_active)
            .filter_map(|(camera, maybe_camera_mask)| {
                camera.target_scaling_factor().map(|scale_factor| {
                    (scale_factor, maybe_camera_mask.cloned().unwrap_or_default())
                })
            }),
    );

    let mut previous_scale_factor: Option<(&RenderLayers, Option<f32>)> = None;

    for (
        entity,
        text2d,
        maybe_entity_mask,
        block,
        bounds,
        mut text_layout_info,
        mut computed,
        hinting,
    ) in &mut text_query
    {
        let entity_mask = maybe_entity_mask.unwrap_or_default();

        let scale_factor = match previous_scale_factor {
            Some((previous_mask, scale_factor)) if entity_mask == previous_mask => scale_factor,
            _ => {
                // `Text2d` only supports generating a single text layout per Text2d entity. If a `Text2d` entity has multiple
                // render targets with different scale factors, then we use the maximum of the scale factors.
                let scale_factor = target_scale_factors
                    .iter()
                    .filter(|(_, camera_mask)| camera_mask.intersects(entity_mask))
                    .map(|(scale_factor, _)| *scale_factor)
                    .max_by_key(|&scale_factor| FloatOrd(scale_factor));
                previous_scale_factor = Some((entity_mask, scale_factor));
                scale_factor
            }
        };

        let text_changed = text2d.is_changed()
            || block.is_changed()
            || computed.needs_rerender(viewport_size_changed, rem_size.is_changed());

        let Some(scale_factor) = scale_factor else {
            if text_changed || bounds.is_changed() || hinting.is_changed() {
                reprocess_queue.insert(entity);
            }
            continue;
        };

        let text_changed = text_changed
            || scale_factor != text_layout_info.scale_factor
            || (!reprocess_queue.is_empty() && reprocess_queue.remove(&entity));

        if !(text_changed || bounds.is_changed() || hinting.is_changed()) {
            continue;
        }

        let text_bounds = TextBounds {
            width: if block.linebreak == LineBreak::NoWrap {
                None
            } else {
                bounds.width.map(|width| width * scale_factor)
            },
            height: bounds.height.map(|height| height * scale_factor),
        };

        if text_changed {
            match text_pipeline.update_buffer(
                &fonts,
                text_reader.iter(entity),
                block.linebreak,
                block.justify,
                text_bounds,
                scale_factor,
                &mut computed,
                &mut font_system,
                &mut layout_cx,
                logical_viewport_size,
                *rem_size,
                &default_font_source.0,
            ) {
                Err(
                    TextError::NoSuchFont
                    | TextError::NoSuchFontFamily(_)
                    | TextError::DegenerateScaleFactor,
                ) => {
                    // There was an error processing the text layout.
                    // Add this entity to the queue and reprocess it in the following frame
                    reprocess_queue.insert(entity);
                    continue;
                }
                Err(e @ TextError::FailedToGetGlyphImage(_)) => {
                    bevy_log::warn_once!("{e}.");
                    text_layout_info.clear();
                }
                Err(
                    e @ (TextError::FailedToAddGlyph(_)
                    | TextError::MissingAtlasTexture
                    | TextError::InconsistentAtlasState),
                ) => {
                    panic!("Fatal error when processing text: {e}.");
                }
                Ok(()) => {}
            }
        }

        match text_pipeline.update_text_layout_info(
            &mut text_layout_info,
            &mut font_atlas_set,
            &mut textures,
            &mut computed,
            &mut scale_cx,
            text_bounds,
            block.justify,
            *hinting,
        ) {
            Err(TextError::NoSuchFont | TextError::NoSuchFontFamily(_)) => {
                // There was an error processing the text layout.
                // Add this entity to the queue and reprocess it in the following frame.
                reprocess_queue.insert(entity);
                continue;
            }
            Err(
                e @ (TextError::FailedToAddGlyph(_)
                | TextError::FailedToGetGlyphImage(_)
                | TextError::MissingAtlasTexture
                | TextError::InconsistentAtlasState
                | TextError::DegenerateScaleFactor),
            ) => {
                panic!("Fatal error when processing text: {e}.");
            }
            Ok(()) => {}
        }
    }

    if !reprocess_queue.is_empty() {
        reprocess_queue.retain(|&entity| text_query.contains(entity));
    }
}

/// System calculating and inserting an [`Aabb`] component to entities with some
/// [`TextLayoutInfo`] and [`Anchor`] components, and without a [`NoFrustumCulling`] component.
///
/// Used in system set [`VisibilitySystems::CalculateBounds`](bevy_camera::visibility::VisibilitySystems::CalculateBounds).
pub fn calculate_bounds_text2d(
    mut commands: Commands,
    mut text_to_update_aabb: Query<
        (
            Entity,
            &TextLayoutInfo,
            &Anchor,
            &TextBounds,
            Option<&mut Aabb>,
        ),
        (Changed<TextLayoutInfo>, Without<NoFrustumCulling>),
    >,
) {
    for (entity, layout_info, anchor, text_bounds, aabb) in &mut text_to_update_aabb {
        let inverse_scale_factor = layout_info.scale_factor.recip();
        let size = Vec2::new(
            text_bounds
                .width
                .unwrap_or(layout_info.size.x * inverse_scale_factor),
            text_bounds
                .height
                .unwrap_or(layout_info.size.y * inverse_scale_factor),
        );

        let x1 = (Anchor::TOP_LEFT.0.x - anchor.as_vec().x) * size.x;
        let x2 = (Anchor::TOP_LEFT.0.x - anchor.as_vec().x + 1.) * size.x;
        let y1 = (Anchor::TOP_LEFT.0.y - anchor.as_vec().y - 1.) * size.y;
        let y2 = (Anchor::TOP_LEFT.0.y - anchor.as_vec().y) * size.y;
        let new_aabb = Aabb::from_min_max(Vec3::new(x1, y1, 0.), Vec3::new(x2, y2, 0.));

        if let Some(mut aabb) = aabb {
            *aabb = new_aabb;
        } else {
            commands.entity(entity).try_insert(new_aabb);
        }
    }
}

#[cfg(test)]
mod tests {

    use bevy_app::{App, PostUpdate};
    use bevy_asset::{load_internal_binary_asset, AssetEventSystems, Handle};
    use bevy_camera::{
        visibility::{ViewVisibility, VisibilityPlugin, VisibilitySystems, VisibleEntities},
        Camera2d, CameraProjection, ComputedCameraValues, OrthographicProjection, Projection,
        RenderTargetInfo,
    };
    use bevy_ecs::{
        bundle::Bundle, hierarchy::ChildOf, schedule::IntoScheduleConfigs, system::RunSystemOnce,
        world::World,
    };
    use bevy_math::UVec2;
    use bevy_text::{
        detect_text_needs_rerender, FontSize, InlineBox, InlineBoxKind, TextElement,
        TextIterScratch, TextSpan,
    };
    use bevy_transform::{components::GlobalTransform, TransformPlugin};
    use core::any::TypeId;

    use super::*;

    #[test]
    fn inline_boxes_are_accessible_through_text_access() {
        let mut world = World::new();
        world.init_resource::<TextIterScratch>();
        let root = world.spawn(Text2d::new("root")).id();
        let span = world.spawn((TextSpan::new("span"), ChildOf(root))).id();
        let inline_box = world
            .spawn((
                InlineBox {
                    kind: InlineBoxKind::InFlow,
                    size: Vec2::new(20.0, 10.0),
                },
                ChildOf(span),
            ))
            .id();
        world.spawn((TextSpan::new("not accessible"), ChildOf(inline_box)));
        let tail = world.spawn((TextSpan::new("tail"), ChildOf(root))).id();

        world
            .run_system_once(move |mut reader: Text2dReader| {
                assert!(matches!(
                    reader.get(root, 2),
                    Some((_, 2, TextElement::Box(_)))
                ));
                assert!(matches!(
                    reader.get(root, 3),
                    Some((_, 1, TextElement::Text { text: "tail", .. }))
                ));
                let items = reader.iter(root).collect::<Vec<_>>();
                assert_eq!(
                    items.iter().map(|(e, d, _)| (*e, *d)).collect::<Vec<_>>(),
                    [(root, 0), (span, 1), (inline_box, 2), (tail, 1)]
                );
                assert!(
                    matches!(&items[2].2, TextElement::Box(b) if b.size == Vec2::new(20.0, 10.0))
                );
            })
            .unwrap();
    }

    const FIRST_TEXT: &str = "Sample text.";
    const SECOND_TEXT: &str = "Another, longer sample text.";

    fn setup(scale_factor: f32, text_bundle: impl Bundle) -> (App, Entity, Entity) {
        let mut app = App::new();
        app.add_plugins((TransformPlugin, VisibilityPlugin))
            .init_resource::<Assets<bevy_mesh::Mesh>>()
            .init_resource::<Assets<bevy_mesh::skinning::SkinnedMeshInverseBindposes>>()
            .init_resource::<Assets<Font>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<FontAtlasSet>()
            .init_resource::<TextPipeline>()
            .init_resource::<FontCx>()
            .init_resource::<LayoutCx>()
            .init_resource::<ScaleCx>()
            .init_resource::<TextIterScratch>()
            .init_resource::<RemSize>()
            .init_resource::<DefaultFontSource>()
            .add_systems(
                PostUpdate,
                (detect_text_needs_rerender, update_text2d_layout)
                    .chain()
                    .before(AssetEventSystems)
                    .before(VisibilitySystems::CalculateBounds),
            )
            .add_systems(
                PostUpdate,
                calculate_bounds_text2d
                    .in_set(VisibilitySystems::CalculateBounds)
                    .after(update_text2d_layout),
            );

        // A font is needed to ensure the text is laid out with an actual size.
        load_internal_binary_asset!(
            app,
            Handle::default(),
            "../../bevy_text/src/FiraMono-subset.ttf",
            |bytes: &[u8], _path: String| { Font::from_bytes(bytes.to_vec()) }
        );

        let world = app.world_mut();
        let mut fonts = world.resource_mut::<Assets<Font>>();
        let mut font = fonts.get_mut(bevy_asset::AssetId::default()).unwrap();
        font.alias = "Fira Mono".into();
        let data = font.into_inner().data.clone();
        world
            .resource_mut::<FontCx>()
            .collection
            .register_fonts(data, None);

        let mut projection = OrthographicProjection::default_2d();
        projection.update(1000.0 / scale_factor, 1000.0 / scale_factor);
        let frustum = projection.compute_frustum(&GlobalTransform::default());

        let camera = world
            .spawn((
                Camera2d,
                Camera {
                    computed: ComputedCameraValues {
                        target_info: Some(RenderTargetInfo {
                            physical_size: UVec2::splat(1000),
                            scale_factor,
                        }),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Projection::Orthographic(projection),
                frustum,
            ))
            .id();

        let text_entity = world.spawn(text_bundle).id();

        (app, camera, text_entity)
    }

    #[test]
    fn calculate_bounds_text2d_create_aabb() {
        let (mut app, _, entity) = setup(1.0, Text2d::new(FIRST_TEXT));

        assert!(!app
            .world()
            .get_entity(entity)
            .expect("Could not find entity")
            .contains::<Aabb>());

        // Creates the AABB after text layouting.
        app.update();

        let aabb = app
            .world()
            .get_entity(entity)
            .expect("Could not find entity")
            .get::<Aabb>()
            .expect("Text should have an AABB");

        // Text2D AABB does not have a depth.
        assert_eq!(aabb.center.z, 0.0);
        assert_eq!(aabb.half_extents.z, 0.0);

        // AABB has an actual size.
        assert!(aabb.half_extents.x > 0.0 && aabb.half_extents.y > 0.0);
    }

    #[test]
    fn calculate_bounds_text2d_update_aabb() {
        let (mut app, _, entity) = setup(1.0, Text2d::new(FIRST_TEXT));

        // Creates the initial AABB after text layouting.
        app.update();

        let first_aabb = *app
            .world()
            .get_entity(entity)
            .expect("Could not find entity")
            .get::<Aabb>()
            .expect("Could not find initial AABB");

        let mut entity_ref = app
            .world_mut()
            .get_entity_mut(entity)
            .expect("Could not find entity");
        *entity_ref
            .get_mut::<Text2d>()
            .expect("Missing Text2d on entity") = Text2d::new(SECOND_TEXT);

        // Recomputes the AABB.
        app.update();

        let second_aabb = *app
            .world()
            .get_entity(entity)
            .expect("Could not find entity")
            .get::<Aabb>()
            .expect("Could not find second AABB");

        // Check that the height is the same, but the width is greater.
        approx::assert_abs_diff_eq!(first_aabb.half_extents.y, second_aabb.half_extents.y);
        assert!(FIRST_TEXT.len() < SECOND_TEXT.len());
        assert!(first_aabb.half_extents.x < second_aabb.half_extents.x);
    }

    #[test]
    fn calculate_bounds_text2d_uses_logical_size() {
        let (mut app, _, entity) = setup(2.0, Text2d::new(FIRST_TEXT));

        app.update();

        let entity_ref = app
            .world()
            .get_entity(entity)
            .expect("Could not find entity");
        let layout_info = entity_ref
            .get::<TextLayoutInfo>()
            .expect("Text should have layout info");
        let aabb = entity_ref.get::<Aabb>().expect("Text should have an AABB");

        approx::assert_abs_diff_eq!(
            aabb.half_extents.x * 2.,
            layout_info.size.x / layout_info.scale_factor
        );
        approx::assert_abs_diff_eq!(
            aabb.half_extents.y * 2.,
            layout_info.size.y / layout_info.scale_factor
        );
    }

    // Regression test for https://github.com/bevyengine/bevy/issues/26968
    #[test]
    fn text2d_updates_while_off_screen() {
        let (mut app, camera, entity) = setup(1.0, Text2d::new(FIRST_TEXT));

        // 1. Initial on-screen update.
        app.update();

        assert!(app.world().get::<ViewVisibility>(entity).unwrap().get());
        assert!(!app
            .world()
            .get::<VisibleEntities>(camera)
            .unwrap()
            .get(TypeId::of::<Sprite>())
            .is_empty());
        let first_layout = app.world().get::<TextLayoutInfo>(entity).unwrap();
        let first_size = first_layout.size;
        let first_glyph_count = first_layout.glyphs.len();
        let first_glyph_rect = first_layout.glyphs[0].atlas_info.rect;
        let first_aabb = *app.world().get::<Aabb>(entity).unwrap();
        assert!(first_size.x > 0.0);
        assert!(first_glyph_count > 0);

        // 2. Move Text2d off screen so it is no longer visible.
        app.world_mut()
            .get_mut::<Transform>(entity)
            .unwrap()
            .translation
            .x = 10_000.0;
        app.update();

        assert!(!app.world().get::<ViewVisibility>(entity).unwrap().get());
        assert!(app
            .world()
            .get::<VisibleEntities>(camera)
            .unwrap()
            .get(TypeId::of::<Sprite>())
            .is_empty());

        // 3. Change its text while off screen and verify glyphs, size, and AABB update immediately.
        *app.world_mut().get_mut::<Text2d>(entity).unwrap() = Text2d::new(SECOND_TEXT);
        app.update();

        assert!(!app.world().get::<ViewVisibility>(entity).unwrap().get());
        let second_layout = app.world().get::<TextLayoutInfo>(entity).unwrap();
        let second_size = second_layout.size;
        let second_glyph_count = second_layout.glyphs.len();
        let second_glyph_rect = second_layout.glyphs[0].atlas_info.rect;
        let second_aabb = *app.world().get::<Aabb>(entity).unwrap();
        assert!(first_glyph_count < second_glyph_count);
        assert_ne!(first_glyph_rect, second_glyph_rect);
        assert!(first_size.x < second_size.x);
        assert!(first_aabb.half_extents.x < second_aabb.half_extents.x);

        // Advance an extra frame while off screen so change detection clears.
        app.update();
        assert!(!app.world().get::<ViewVisibility>(entity).unwrap().get());

        // 4. Move the text back on screen and verify ViewVisibility flips back to true.
        app.world_mut()
            .get_mut::<Transform>(entity)
            .unwrap()
            .translation
            .x = 0.0;
        app.update();

        assert!(app.world().get::<ViewVisibility>(entity).unwrap().get());
        assert_eq!(
            app.world().get::<TextLayoutInfo>(entity).unwrap().size,
            second_size
        );
        assert_eq!(*app.world().get::<Aabb>(entity).unwrap(), second_aabb);
    }

    #[test]
    fn text2d_updates_child_span_while_hidden() {
        let (mut app, camera, entity) = setup(1.0, (Text2d::new("Score: "), Visibility::Hidden));
        let span = app
            .world_mut()
            .spawn((TextSpan::new("aaa"), ChildOf(entity)))
            .id();

        app.update();
        assert!(!app.world().get::<ViewVisibility>(entity).unwrap().get());
        assert!(app
            .world()
            .get::<VisibleEntities>(camera)
            .unwrap()
            .get(TypeId::of::<Sprite>())
            .is_empty());

        let initial_layout = app.world().get::<TextLayoutInfo>(entity).unwrap();
        let initial_size = initial_layout.size;
        let initial_glyph_count = initial_layout.glyphs.len();
        let initial_last_glyph_rect = initial_layout.glyphs.last().unwrap().atlas_info.rect;
        let initial_aabb = *app.world().get::<Aabb>(entity).unwrap();
        assert!(initial_size.x > 0.0);

        // Same-length monospace child TextSpan mutation updates glyphs immediately while hidden.
        *app.world_mut().get_mut::<TextSpan>(span).unwrap() = TextSpan::new("zzz");
        app.update();

        let same_len_layout = app.world().get::<TextLayoutInfo>(entity).unwrap();
        assert_eq!(same_len_layout.glyphs.len(), initial_glyph_count);
        assert_ne!(
            same_len_layout.glyphs.last().unwrap().atlas_info.rect,
            initial_last_glyph_rect
        );

        // Longer child TextSpan mutation updates glyphs, size, and AABB while hidden.
        *app.world_mut().get_mut::<TextSpan>(span).unwrap() = TextSpan::new("zzzzzz");
        app.update();
        app.update();

        assert!(!app.world().get::<ViewVisibility>(entity).unwrap().get());
        let updated_layout = app.world().get::<TextLayoutInfo>(entity).unwrap();
        let updated_aabb = *app.world().get::<Aabb>(entity).unwrap();
        assert!(initial_glyph_count < updated_layout.glyphs.len());
        assert!(initial_size.x < updated_layout.size.x);
        assert!(initial_aabb.half_extents.x < updated_aabb.half_extents.x);

        // Unhiding makes the entity visible with the updated layout.
        *app.world_mut().get_mut::<Visibility>(entity).unwrap() = Visibility::Visible;
        app.update();

        assert!(app.world().get::<ViewVisibility>(entity).unwrap().get());
    }

    #[test]
    fn off_screen_text2d_growth_becomes_visible() {
        // Camera frustum spans [-500, 500] on X. Place a 1-character left-anchored text at x = -550.
        let (mut app, camera, entity) = setup(
            1.0,
            (
                Text2d::new("A"),
                Anchor::CENTER_LEFT,
                Transform::from_xyz(-550.0, 0.0, 0.0),
            ),
        );

        app.update();
        assert!(!app.world().get::<ViewVisibility>(entity).unwrap().get());
        assert!(app
            .world()
            .get::<VisibleEntities>(camera)
            .unwrap()
            .get(TypeId::of::<Sprite>())
            .is_empty());

        // Grow the text without moving it so its new AABB extends past -500 into the frustum.
        *app.world_mut().get_mut::<Text2d>(entity).unwrap() =
            Text2d::new("A very long line of text that extends well into the camera frustum");
        app.update();

        assert!(app.world().get::<ViewVisibility>(entity).unwrap().get());
    }

    #[test]
    fn text2d_updates_when_changed_while_camera_inactive() {
        let (mut app, camera, entity) = setup(1.0, Text2d::new(FIRST_TEXT));
        app.update();

        let first_size = app.world().get::<TextLayoutInfo>(entity).unwrap().size;

        // Deactivate camera.
        app.world_mut().get_mut::<Camera>(camera).unwrap().is_active = false;
        app.update();

        // Mutate text while no active camera is available, then run an extra frame so `Changed<Text2d>` expires.
        *app.world_mut().get_mut::<Text2d>(entity).unwrap() = Text2d::new(SECOND_TEXT);
        app.update();
        app.update();

        // Reactivate camera and verify the queued text change is processed.
        app.world_mut().get_mut::<Camera>(camera).unwrap().is_active = true;
        app.update();

        let second_size = app.world().get::<TextLayoutInfo>(entity).unwrap().size;
        assert!(first_size.x < second_size.x);
    }

    #[test]
    fn multi_layer_scale_factor_cache_uses_entity_mask() {
        let (mut app, camera, first_entity) =
            setup(2.0, (Text2d::new(FIRST_TEXT), RenderLayers::layer(0)));

        // Give the existing scale=2.0 camera layers [0, 1], and spawn a scale=3.0 camera on layer [1].
        app.world_mut()
            .entity_mut(camera)
            .insert(RenderLayers::from_layers(&[0, 1]));

        app.world_mut().spawn((
            Camera {
                computed: ComputedCameraValues {
                    target_info: Some(RenderTargetInfo {
                        physical_size: UVec2::splat(1000),
                        scale_factor: 3.0,
                    }),
                    ..Default::default()
                },
                ..Default::default()
            },
            RenderLayers::layer(1),
        ));

        let second_entity = app
            .world_mut()
            .spawn((Text2d::new(FIRST_TEXT), RenderLayers::from_layers(&[0, 1])))
            .id();

        app.update();

        assert_eq!(
            app.world()
                .get::<TextLayoutInfo>(first_entity)
                .unwrap()
                .scale_factor,
            2.0
        );
        assert_eq!(
            app.world()
                .get::<TextLayoutInfo>(second_entity)
                .unwrap()
                .scale_factor,
            3.0
        );
    }

    #[test]
    fn text2d_ignores_camera3d_scale_factor() {
        let (mut app, camera_2d, entity) = setup(2.0, Text2d::new(FIRST_TEXT));

        app.world_mut().spawn((
            Camera3d::default(),
            Camera {
                computed: ComputedCameraValues {
                    target_info: Some(RenderTargetInfo {
                        physical_size: UVec2::splat(1000),
                        scale_factor: 4.0,
                    }),
                    ..Default::default()
                },
                ..Default::default()
            },
        ));

        app.update();

        let first_layout = app.world().get::<TextLayoutInfo>(entity).unwrap();
        let first_size = first_layout.size;
        assert_eq!(first_layout.scale_factor, 2.0);

        // Deactivate the 2D camera so only the active Camera3d remains.
        app.world_mut()
            .get_mut::<Camera>(camera_2d)
            .unwrap()
            .is_active = false;
        *app.world_mut().get_mut::<Text2d>(entity).unwrap() = Text2d::new(SECOND_TEXT);
        app.update();
        app.update();

        let inactive_layout = app.world().get::<TextLayoutInfo>(entity).unwrap();
        assert_eq!(inactive_layout.scale_factor, 2.0);
        assert_eq!(inactive_layout.size, first_size);

        // Reactivating the 2D camera processes the queued text change at the 2D scale factor.
        app.world_mut()
            .get_mut::<Camera>(camera_2d)
            .unwrap()
            .is_active = true;
        app.update();

        let updated_layout = app.world().get::<TextLayoutInfo>(entity).unwrap();
        assert_eq!(updated_layout.scale_factor, 2.0);
        assert!(first_size.x < updated_layout.size.x);
    }

    #[test]
    fn text2d_reprocess_queue_prunes_despawned_entities() {
        let (mut app, camera, surviving_entity) = setup(1.0, Text2d::new(FIRST_TEXT));
        let despawned_entity = app.world_mut().spawn(Text2d::new(FIRST_TEXT)).id();
        app.update();

        let first_size = app
            .world()
            .get::<TextLayoutInfo>(surviving_entity)
            .unwrap()
            .size;

        // Deactivate camera and mutate both Text2d entities so both enter `reprocess_queue`.
        app.world_mut().get_mut::<Camera>(camera).unwrap().is_active = false;
        *app.world_mut().get_mut::<Text2d>(surviving_entity).unwrap() = Text2d::new(SECOND_TEXT);
        *app.world_mut().get_mut::<Text2d>(despawned_entity).unwrap() = Text2d::new(SECOND_TEXT);
        app.update();

        // Despawn one queued entity and advance frames while the camera remains inactive.
        app.world_mut().despawn(despawned_entity);
        app.update();
        app.update();

        // Reactivate camera and verify the surviving entity updates cleanly.
        app.world_mut().get_mut::<Camera>(camera).unwrap().is_active = true;
        app.update();

        assert!(app.world().get_entity(despawned_entity).is_err());
        let second_size = app
            .world()
            .get::<TextLayoutInfo>(surviving_entity)
            .unwrap()
            .size;
        assert!(first_size.x < second_size.x);

        // Stationary subsequent frames must not re-run layout on the surviving entity.
        app.update();
        let mut changed_query = app
            .world_mut()
            .query_filtered::<Entity, Changed<TextLayoutInfo>>();
        assert!(changed_query.iter(app.world()).next().is_none());
    }

    #[test]
    fn text2d_viewport_font_size_updates_on_window_resize() {
        let (mut app, _, entity) = setup(
            1.0,
            (
                Text2d::new(FIRST_TEXT),
                TextFont::from_font_size(FontSize::Vw(5.0)),
            ),
        );
        let vh_entity = app
            .world_mut()
            .spawn((
                Text2d::new(FIRST_TEXT),
                TextFont::from_font_size(FontSize::Vh(5.0)),
            ))
            .id();
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        app.update();

        let first_size = app.world().get::<TextLayoutInfo>(entity).unwrap().size;
        let first_vh_size = app.world().get::<TextLayoutInfo>(vh_entity).unwrap().size;

        let layout_changed_tick = |app: &App, entity: Entity| {
            app.world()
                .entity(entity)
                .get_change_ticks::<TextLayoutInfo>()
                .unwrap()
                .changed
        };
        let first_tick = layout_changed_tick(&app, entity);
        let first_vh_tick = layout_changed_tick(&app, vh_entity);
        app.update();
        assert_eq!(first_tick, layout_changed_tick(&app, entity));
        assert_eq!(first_vh_tick, layout_changed_tick(&app, vh_entity));

        app.world_mut()
            .get_mut::<Window>(window)
            .unwrap()
            .resolution
            .set(777., 1111.);
        app.update();

        let second_size = app.world().get::<TextLayoutInfo>(entity).unwrap().size;
        assert!(first_size.x > second_size.x);
        let second_vh_size = app.world().get::<TextLayoutInfo>(vh_entity).unwrap().size;
        assert!(first_vh_size.x < second_vh_size.x);
    }
}
