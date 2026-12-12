use bevy_asset::AssetId;
use bevy_camera::visibility::InheritedVisibility;
use bevy_color::{Alpha, LinearRgba};
use bevy_ecs::prelude::*;
use bevy_input_focus::InputFocus;
use bevy_math::{Affine2, Rect, Vec2};
use bevy_render::Extract;
use bevy_sprite::BorderRect;
use bevy_text::{
    EditableText, Placeholder, PlaceholderColor, TextColor, TextCursorStyle, TextLayoutInfo,
    TextReadWriteMode,
};
use bevy_ui::{
    CalculatedClip, ComputedNode, ComputedStackIndex, ComputedUiTargetCamera, ResolvedBorderRadius,
    UiGlobalTransform,
};
use core::mem;

use crate::{
    paint_layers::{
        PaintOrder, TEXT_CURSOR_PAINT_LAYER, TEXT_PAINT_LAYER, TEXT_SELECTION_PAINT_LAYER,
        TEXT_STRIKETHROUGH_PAINT_LAYER,
    },
    ExtractedGlyph, ExtractedUiItem, ExtractedUiNode, ExtractedUiNodes, NodeType, UiCameraMap,
};

pub(crate) fn calculate_text_scroll_clip(
    editable_text: Option<&EditableText>,
    maybe_clip: Option<&CalculatedClip>,
    uinode: &ComputedNode,
    global_transform: &UiGlobalTransform,
) -> Option<CalculatedClip> {
    if editable_text.is_some() {
        Some(
            maybe_clip
                .cloned()
                .unwrap_or_default()
                .with_rect(uinode.content_box(), global_transform),
        )
    } else {
        maybe_clip.cloned()
    }
}

pub fn extract_text_cursor(
    mut commands: Commands,
    paint_order: Extract<Res<PaintOrder>>,
    extracted_uinodes: ResMut<ExtractedUiNodes>,
    text_node_query: Extract<
        Query<(
            Entity,
            &ComputedNode,
            &ComputedStackIndex,
            &UiGlobalTransform,
            &InheritedVisibility,
            Option<&CalculatedClip>,
            &ComputedUiTargetCamera,
            &TextLayoutInfo,
            &TextCursorStyle,
            &TextReadWriteMode,
            Option<&EditableText>,
        )>,
    >,
    camera_map: Extract<UiCameraMap>,
    input_focus: Extract<Option<Res<InputFocus>>>,
) {
    let selection_layer = paint_order.get_layer_index(TEXT_SELECTION_PAINT_LAYER);
    let cursor_layer = paint_order.get_layer_index(TEXT_CURSOR_PAINT_LAYER);

    let extracted_uinodes = extracted_uinodes.into_inner();
    let mut camera_mapper = camera_map.get_mapper();

    for (
        entity,
        uinode,
        stack_index,
        global_transform,
        inherited_visibility,
        maybe_clip,
        target_camera,
        text_layout_info,
        cursor_style,
        rwmode,
        editable_text,
    ) in extracted_uinodes
        .changed
        .iter()
        .flat_map(|main_entity| text_node_query.get(main_entity.entity()).ok())
    {
        let Some(stack_index) = stack_index.get() else {
            continue;
        };
        // Skip if not visible or if size is set to zero (e.g. when a parent is set to `Display::None`)
        if !inherited_visibility.get() || uinode.is_empty() {
            continue;
        }

        let Some(extracted_camera_entity) = camera_mapper.map(target_camera) else {
            continue;
        };

        let transform = Affine2::from(global_transform)
            * Affine2::from_translation(
                uinode.content_box().min
                    - editable_text.map_or(Vec2::ZERO, |editor| editor.viewport.offset),
            );

        let clip = calculate_text_scroll_clip(editable_text, maybe_clip, uinode, global_transform);

        let mut focused = false;

        if let Some(input_focus) = input_focus.as_ref()
            && Some(entity) == input_focus.get()
        {
            focused = true;
        }

        let sc = if focused && *rwmode == TextReadWriteMode::Editable {
            cursor_style.selection_color
        } else {
            cursor_style.unfocused_selection_color
        };

        if !text_layout_info.selection_rects.is_empty()
            && !sc.is_fully_transparent()
            && *rwmode != TextReadWriteMode::Static
            && let Ok(paint_layer) = selection_layer
        {
            let selection_color = sc.to_linear();
            let selection_radius = cursor_style.selection_radius.clamp(0.0, 0.5);

            for (prev, selection, next) in
                text_layout_info
                    .selection_rects
                    .iter()
                    .enumerate()
                    .map(|(i, current)| {
                        (
                            i.checked_sub(1)
                                .map(|i| text_layout_info.selection_rects[i]),
                            current,
                            text_layout_info.selection_rects.get(i + 1),
                        )
                    })
            {
                let radius = selection.height() * selection_radius;
                let mut border_radius = ResolvedBorderRadius {
                    top_left: Vec2::splat(radius),
                    top_right: Vec2::splat(radius),
                    bottom_right: Vec2::splat(radius),
                    bottom_left: Vec2::splat(radius),
                };

                if let Some(prev) = prev {
                    if selection.min.x <= prev.max.x {
                        border_radius.top_left.x = (prev.min.x - selection.min.x).clamp(0., radius);
                    }
                    if prev.min.x <= selection.max.x {
                        border_radius.top_right.x =
                            (selection.max.x - prev.max.x).clamp(0., radius);
                    }
                }

                if let Some(next) = next {
                    if selection.min.x <= next.max.x {
                        border_radius.bottom_left.x =
                            (next.min.x - selection.min.x).clamp(0., radius);
                    }
                    if next.min.x <= selection.max.x {
                        border_radius.bottom_right.x =
                            (selection.max.x - next.max.x).clamp(0., radius);
                    }
                }

                extracted_uinodes
                    .uinodes
                    .entry(entity.into())
                    .or_insert_with(|| (extracted_camera_entity, Default::default()))
                    .1
                    .insert(
                        commands.spawn_empty().id(),
                        ExtractedUiNode {
                            stack_index,
                            paint_layer,
                            clip: clip.clone(),
                            image: AssetId::default(),
                            transform: transform * Affine2::from_translation(selection.center()),
                            item: ExtractedUiItem::Node {
                                color: selection_color,
                                rect: Rect {
                                    min: Vec2::ZERO,
                                    max: selection.size(),
                                },
                                atlas_scaling: None,
                                flip_x: false,
                                flip_y: false,
                                border: BorderRect::default(),
                                border_radius,
                                node_type: NodeType::Rect,
                            },
                        },
                    );
            }
        }

        if let Some((true, cursor_rect)) = text_layout_info.cursor
            && !cursor_rect.is_empty()
            && !cursor_style.color.is_fully_transparent()
            && *rwmode != TextReadWriteMode::Static
            && let Ok(paint_layer) = cursor_layer
        {
            extracted_uinodes
                .uinodes
                .entry(entity.into())
                .or_insert_with(|| (extracted_camera_entity, Default::default()))
                .1
                .insert(
                    commands.spawn_empty().id(),
                    ExtractedUiNode {
                        stack_index,
                        paint_layer,
                        clip: clip.clone(),
                        image: AssetId::default(),
                        transform: transform * Affine2::from_translation(cursor_rect.center()),
                        item: ExtractedUiItem::Node {
                            color: cursor_style.color.to_linear(),
                            rect: Rect {
                                min: Vec2::ZERO,
                                max: cursor_rect.size(),
                            },
                            atlas_scaling: None,
                            flip_x: false,
                            flip_y: false,
                            border: BorderRect::default(),
                            border_radius: ResolvedBorderRadius::default(),
                            node_type: NodeType::Rect,
                        },
                    },
                );
        }
    }
}

pub fn extract_preedit_underlines(
    mut commands: Commands,
    paint_order: Extract<Res<PaintOrder>>,
    extracted_uinodes: ResMut<ExtractedUiNodes>,
    text_node_query: Extract<
        Query<
            (
                Entity,
                &ComputedNode,
                &TextColor,
                &TextLayoutInfo,
                &UiGlobalTransform,
                &InheritedVisibility,
                Option<&CalculatedClip>,
                &ComputedUiTargetCamera,
                &ComputedStackIndex,
                &EditableText,
            ),
            With<EditableText>,
        >,
    >,
    camera_map: Extract<UiCameraMap>,
) {
    let Ok(paint_layer) = paint_order.get_layer_index(TEXT_STRIKETHROUGH_PAINT_LAYER) else {
        return;
    };

    let extracted_uinodes = extracted_uinodes.into_inner();
    let mut camera_mapper = camera_map.get_mapper();

    for (
        entity,
        uinode,
        text_color,
        text_layout_info,
        global_transform,
        inherited_visibility,
        maybe_clip,
        target_camera,
        stack_index,
        editable_text,
    ) in extracted_uinodes
        .changed
        .iter()
        .flat_map(|main_entity| text_node_query.get(main_entity.entity()).ok())
    {
        let Some(stack_index) = stack_index.get() else {
            continue;
        };
        if !inherited_visibility.get()
            || uinode.is_empty()
            || text_layout_info.preedit_underline_rects.is_empty()
        {
            continue;
        }

        let Some(extracted_camera_entity) = camera_mapper.map(target_camera) else {
            continue;
        };

        let transform = Affine2::from(global_transform)
            * Affine2::from_translation(uinode.content_box().min - editable_text.viewport.offset);

        let clip =
            calculate_text_scroll_clip(Some(editable_text), maybe_clip, uinode, global_transform);

        let color = text_color.0.to_linear();

        for rect in text_layout_info.preedit_underline_rects.iter() {
            extracted_uinodes
                .uinodes
                .entry(entity.into())
                .or_insert_with(|| (extracted_camera_entity, Default::default()))
                .1
                .insert(
                    commands.spawn_empty().id(),
                    ExtractedUiNode {
                        stack_index,
                        paint_layer,
                        clip: clip.clone(),
                        image: AssetId::default(),
                        transform: transform * Affine2::from_translation(rect.center()),
                        item: ExtractedUiItem::Node {
                            color,
                            rect: Rect {
                                min: Vec2::ZERO,
                                max: rect.size(),
                            },
                            atlas_scaling: None,
                            flip_x: false,
                            flip_y: false,
                            border: BorderRect::default(),
                            border_radius: ResolvedBorderRadius::default(),
                            node_type: NodeType::Rect,
                        },
                    },
                );
        }
    }
}

/// Extracts the glyphs of shown [`Placeholder`]s, with the field's own
/// transform, scroll offset, clip, camera and stack index.
pub fn extract_text_placeholder(
    mut commands: Commands,
    paint_order: Extract<Res<PaintOrder>>,
    extracted_uinodes: ResMut<ExtractedUiNodes>,
    text_node_query: Extract<
        Query<
            (
                Entity,
                &ComputedNode,
                &ComputedStackIndex,
                &UiGlobalTransform,
                &InheritedVisibility,
                Option<&CalculatedClip>,
                &ComputedUiTargetCamera,
                &TextColor,
                &TextLayoutInfo,
                &EditableText,
                Option<&PlaceholderColor>,
            ),
            With<Placeholder>,
        >,
    >,
    camera_map: Extract<UiCameraMap>,
) {
    let Ok(paint_layer) = paint_order.get_layer_index(TEXT_PAINT_LAYER) else {
        return;
    };

    let extracted_uinodes = extracted_uinodes.into_inner();
    let mut camera_mapper = camera_map.get_mapper();

    let mut glyphs = vec![];

    for (
        entity,
        uinode,
        stack_index,
        global_transform,
        inherited_visibility,
        maybe_clip,
        target_camera,
        text_color,
        text_layout_info,
        editable_text,
        placeholder_color,
    ) in extracted_uinodes
        .changed
        .iter()
        .flat_map(|main_entity| text_node_query.get(main_entity.entity()).ok())
    {
        let placeholder_glyphs = &text_layout_info.placeholder_glyphs;
        if !inherited_visibility.get() || uinode.is_empty() || placeholder_glyphs.is_empty() {
            continue;
        }

        let Some(stack_index) = stack_index.get() else {
            continue;
        };

        let Some(extracted_camera_entity) = camera_mapper.map(target_camera) else {
            continue;
        };

        let transform = Affine2::from(global_transform)
            * Affine2::from_translation(uinode.content_box().min - editable_text.viewport.offset);

        let clip =
            calculate_text_scroll_clip(Some(editable_text), maybe_clip, uinode, global_transform);

        let color = PlaceholderColor::resolve(placeholder_color, text_color.0).to_linear();
        // color glyphs (emoji) keep their colors but share the hint's alpha
        let color_glyph = LinearRgba::WHITE.with_alpha(color.alpha);

        for (i, glyph) in placeholder_glyphs.iter().enumerate() {
            glyphs.push(ExtractedGlyph {
                color: if glyph.atlas_info.is_alpha_mask {
                    color
                } else {
                    color_glyph
                },
                translation: glyph.position,
                rect: glyph.atlas_info.rect,
            });

            if placeholder_glyphs
                .get(i + 1)
                .is_none_or(|next| next.atlas_info.texture != glyph.atlas_info.texture)
            {
                extracted_uinodes
                    .uinodes
                    .entry(entity.into())
                    .or_insert_with(|| (extracted_camera_entity, Default::default()))
                    .1
                    .insert(
                        commands.spawn_empty().id(),
                        ExtractedUiNode {
                            stack_index,
                            paint_layer,
                            image: glyph.atlas_info.texture,
                            clip: clip.clone(),
                            item: ExtractedUiItem::Glyphs {
                                glyphs: mem::take(&mut glyphs),
                            },
                            transform,
                        },
                    );
            }
        }
    }
}
