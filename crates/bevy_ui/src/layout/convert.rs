use alloc::borrow::Cow;
use core::num::NonZero;
use std::sync::LazyLock;

use bevy_ecs::component::Component;
use bevy_log::warn_once;
use taffy::style_helpers;

use crate::{
    resolve_calc, AlignContent, AlignItems, AlignSelf, BoxSizing, CalcContext, Display,
    FitTolerance, FlexDirection, FlexWrap, GridAutoFlow, GridPlacement, GridTemplateArea,
    GridTemplateAreas, GridTrack, GridTrackPlacement, GridTrackRepetition, InlineDirection,
    JustifyContent, JustifyItems, JustifySelf, MaxTrackSizingFunction, MinTrackSizingFunction,
    Node, OverflowAxis, PositionType, RepeatedGridTrack, UiRect, Val, ValContext,
};

/// A calc function and the context needed to resolve it during layout.
#[repr(align(8))]
pub(crate) struct StyleCalc {
    pub(crate) function: fn(&CalcContext) -> f32,
    pub(crate) scalar: f32,
    pub(crate) context: ValContext,
}

/// Owns the `StyleCalc`s referenced by raw pointers in `style`.
/// Boxing keeps their addresses stable when the vector reallocates.
#[derive(Default)]
pub(crate) struct StyleCalcs(
    #[expect(
        clippy::vec_box,
        reason = "`CompactLength`s hold raw pointers to the `StyleCalc`s, boxing keeps their addresses stable if the `Vec` reallocates"
    )]
    pub(crate) Vec<Box<StyleCalc>>,
);

impl StyleCalcs {
    /// Store a `Box<StyleCalc>` and return a handle pointing to its inner value.
    fn store(&mut self, style_calc: Box<StyleCalc>) -> taffy::CalcHandle {
        // To respect Rust's aliasing rules we need to push onto the vec before getting the raw pointer.
        self.0.push(style_calc);
        taffy::CalcHandle::from_ptr(core::ptr::from_ref(&**self.0.last().unwrap()).cast())
    }

    /// Invalidates all the handles returned by `store`.
    /// Every field of the corresponding `Style` must be overwritten or dropped.
    fn clear(&mut self) {
        self.0.clear();
    }
}

#[expect(
    unsafe_code,
    reason = "`TaffyStyle` uses raw pointers to its `StyleCalc` values."
)]
// SAFETY: `Style` is `!Send` because of its raw calc pointers. `StyleCalc` is `Send + Sync`.
unsafe impl Send for TaffyStyle {}

#[expect(
    unsafe_code,
    reason = "`TaffyStyle` owns the `StyleCalc`s that its `Style` points to."
)]
// SAFETY: `Style` is `!Send` because of its raw calc pointers. `StyleCalc` is `Send + Sync`.
unsafe impl Sync for TaffyStyle {}

/// Cached Taffy `Style`, updated from an entity's `Node` component on changes.
#[derive(Default, Component)]
pub struct TaffyStyle {
    /// Taffy `Style` converted from a `Node`.
    pub(crate) style: taffy::Style,
    /// Owns the `StyleCalc`s referenced by raw pointers in `style`.
    pub(crate) calcs: StyleCalcs,
}

/// Resolves a calc handle that taffy read back out of a [`TaffyStyle`] against the
/// percentage `basis`.
#[expect(
    unsafe_code,
    reason = "Taffy hands back the handle it was given, which points into a `Box<StyleCalc>` owned by the same `TaffyStyle`"
)]
pub(crate) fn resolve_taffy_calc(handle: taffy::CalcHandle, basis: f32) -> f32 {
    // SAFETY: Taffy hands back the handle it was given, which points into a `Box<StyleCalc>` owned by the same `TaffyStyle`
    let calc = unsafe { &*handle.ptr().cast::<StyleCalc>() };
    resolve_calc(calc.function, &calc.context, basis).0 * calc.scalar
}

impl TaffyStyle {
    pub fn viewport_node() -> &'static TaffyStyle {
        &VIEWPORT_NODE_TAFFY_STYLE
    }
}

static VIEWPORT_NODE_TAFFY_STYLE: LazyLock<TaffyStyle> = LazyLock::new(|| TaffyStyle {
    style: taffy::Style {
        dummy: core::marker::PhantomData,
        display: taffy::Display::Grid,
        item_is_table: false,
        item_is_replaced: false,
        item_is_compressible_replaced: false,
        box_sizing: taffy::BoxSizing::BorderBox,
        direction: taffy::Direction::Ltr,
        overflow: taffy::Point {
            x: taffy::Overflow::Visible,
            y: taffy::Overflow::Visible,
        },
        scrollbar_width: 0.0,
        contain: taffy::Contain::NONE,
        position: taffy::Position::Relative,
        inset: taffy::Rect::auto(),
        size: taffy::Size {
            width: taffy::Dimension::percent(1.0),
            height: taffy::Dimension::percent(1.0),
        },
        min_size: taffy::Size::auto(),
        max_size: taffy::Size::auto(),
        aspect_ratio: None,
        margin: taffy::Rect::zero(),
        padding: taffy::Rect::zero(),
        border: taffy::Rect::zero(),
        align_items: taffy::AlignItems::START,
        align_self: None,
        justify_items: taffy::JustifyItems::START,
        justify_self: None,
        align_content: taffy::AlignContent::NORMAL,
        justify_content: taffy::AlignContent::NORMAL,
        gap: taffy::Size::zero(),
        text_align: taffy::TextAlign::Auto,
        flex_direction: taffy::FlexDirection::Row,
        flex_wrap: taffy::FlexWrap::NoWrap,
        flex_basis: taffy::Dimension::auto(),
        flex_grow: 0.0,
        flex_shrink: 1.0,
        grid_template_rows: vec![style_helpers::minmax(
            style_helpers::length(0.0),
            style_helpers::fr(1.0),
        )],
        grid_template_columns: vec![style_helpers::minmax(
            style_helpers::length(0.0),
            style_helpers::fr(1.0),
        )],
        grid_auto_rows: Vec::new(),
        grid_auto_columns: Vec::new(),
        grid_auto_flow: taffy::GridAutoFlow::Row,
        grid_lanes_direction: taffy::GridLanesDirection::Normal,
        fit_tolerance: taffy::FitTolerance::ZERO,
        grid_template_areas: None,
        grid_template_column_names: Vec::new(),
        grid_template_row_names: Vec::new(),
        grid_row: taffy::Line {
            start: taffy::GridPlacement::Span(1),
            end: taffy::GridPlacement::Auto,
        },
        grid_column: taffy::Line {
            start: taffy::GridPlacement::Span(1),
            end: taffy::GridPlacement::Auto,
        },
    },
    calcs: StyleCalcs::default(),
});

impl Val {
    pub(super) fn into_length_percentage_auto(
        self,
        context: &ValContext,
        calcs: &mut StyleCalcs,
    ) -> taffy::style::LengthPercentageAuto {
        match self {
            Val::Calc { .. } => self.into_length_percentage(context, calcs).into(),
            Val::Auto
            | Val::MinContent
            | Val::MaxContent
            | Val::FitContent
            | Val::Stretch
            | Val::Content => style_helpers::auto(),
            Val::Percent(value) => style_helpers::percent(value / 100.),
            Val::Px(value) => style_helpers::length(context.scale_factor * value),
            Val::VMin(value) => {
                style_helpers::length(context.physical_size.min_element() * value / 100.)
            }
            Val::VMax(value) => {
                style_helpers::length(context.physical_size.max_element() * value / 100.)
            }
            Val::Vw(value) => style_helpers::length(context.physical_size.x * value / 100.),
            Val::Vh(value) => style_helpers::length(context.physical_size.y * value / 100.),
            Val::Em(value) => style_helpers::length(context.scale_factor * value * context.em_size),
            Val::Rem(value) => {
                style_helpers::length(context.scale_factor * value * context.rem_size)
            }
        }
    }

    pub(super) fn into_length_percentage(
        self,
        context: &ValContext,
        calcs: &mut StyleCalcs,
    ) -> taffy::style::LengthPercentage {
        match self {
            // Only a calc using a percentage is left for layout to resolve.
            Val::Calc { calc, scalar } => match calc.resolve(context, 0.) {
                (_, true) => {
                    taffy::style::LengthPercentage::calc(calcs.store(Box::new(StyleCalc {
                        function: calc.get(),
                        scalar,
                        context: *context,
                    })))
                }
                (value, false) => style_helpers::length(value * scalar),
            },
            Val::Auto
            | Val::MinContent
            | Val::MaxContent
            | Val::FitContent
            | Val::Stretch
            | Val::Content => style_helpers::length(0.0_f32),
            Val::Percent(value) => style_helpers::percent(value / 100.),
            Val::Px(value) => style_helpers::length(context.scale_factor * value),
            Val::VMin(value) => {
                style_helpers::length(context.physical_size.min_element() * value / 100.)
            }
            Val::VMax(value) => {
                style_helpers::length(context.physical_size.max_element() * value / 100.)
            }
            Val::Vw(value) => style_helpers::length(context.physical_size.x * value / 100.),
            Val::Vh(value) => style_helpers::length(context.physical_size.y * value / 100.),
            Val::Em(value) => style_helpers::length(context.scale_factor * value * context.em_size),
            Val::Rem(value) => {
                style_helpers::length(context.scale_factor * value * context.rem_size)
            }
        }
    }

    // Only used for border values in `from_node` below. Floors length-based borders
    // to a whole number of physical pixels, following the CSS "snap a length as a
    // border width" algorithm used by browsers:
    // https://www.w3.org/TR/css-values-4/#snap-a-length-as-a-border-width
    //
    // * A non-zero border smaller than one physical pixel is rounded up to one pixel.
    // * A border larger than one physical pixel is rounded down to a whole pixel.
    fn into_length_percentage_for_border(
        self,
        context: &ValContext,
        calcs: &mut StyleCalcs,
    ) -> taffy::style::LengthPercentage {
        let length = self.into_length_percentage(context, calcs);
        let raw = length.into_raw();
        // we're only snapping if sized in non-zero px
        if raw.tag() == taffy::style::CompactLength::LENGTH_TAG && raw.value() > 0.0 {
            taffy::style::LengthPercentage::length(raw.value().floor().max(1.0))
        } else {
            length
        }
    }

    fn into_dimension(self, context: &ValContext, calcs: &mut StyleCalcs) -> taffy::Dimension {
        match self {
            Val::Calc { .. } => self.into_length_percentage(context, calcs).into(),
            Val::Auto => style_helpers::auto(),
            Val::MinContent => taffy::Dimension::min_content(),
            Val::MaxContent => taffy::Dimension::max_content(),
            Val::FitContent => taffy::Dimension::fit_content(),
            Val::Stretch => taffy::Dimension::stretch(),
            Val::Content => taffy::Dimension::content(),
            Val::Percent(value) => style_helpers::percent(value / 100.),
            Val::Px(value) => style_helpers::length(context.scale_factor * value),
            Val::VMin(value) => {
                style_helpers::length(context.physical_size.min_element() * value / 100.)
            }
            Val::VMax(value) => {
                style_helpers::length(context.physical_size.max_element() * value / 100.)
            }
            Val::Vw(value) => style_helpers::length(context.physical_size.x * value / 100.),
            Val::Vh(value) => style_helpers::length(context.physical_size.y * value / 100.),
            Val::Em(value) => style_helpers::length(context.scale_factor * value * context.em_size),
            Val::Rem(value) => {
                style_helpers::length(context.scale_factor * value * context.rem_size)
            }
        }
    }
}

impl UiRect {
    pub(super) fn map_to_taffy_rect<T>(
        self,
        mut map_fn: impl FnMut(Val) -> T,
    ) -> taffy::geometry::Rect<T> {
        taffy::geometry::Rect {
            left: map_fn(self.left),
            right: map_fn(self.right),
            top: map_fn(self.top),
            bottom: map_fn(self.bottom),
        }
    }
}

// Update taffy style in place from the given `Node` and context
pub fn update_taffy_style_from_node(
    node: &Node,
    context: &ValContext,
    taffy_style: &mut TaffyStyle,
) {
    let TaffyStyle { style, calcs } = taffy_style;
    calcs.clear();

    style.display = node.display.into();
    style.box_sizing = node.box_sizing.into();
    style.item_is_table = false;
    style.text_align = taffy::TextAlign::Auto;
    style.overflow = taffy::Point {
        x: node.overflow.x.into(),
        y: node.overflow.y.into(),
    };
    style.scrollbar_width = node.scrollbar_width * context.scale_factor;
    style.position = node.position_type.into();
    style.flex_direction = node.flex_direction.into();
    style.flex_wrap = node.flex_wrap.into();
    style.align_items = node.align_items.into();
    style.justify_items = node.justify_items.into();
    style.align_self = node.align_self.into();
    style.justify_self = node.justify_self.into();
    style.align_content = node.align_content.into();
    style.justify_content = node.justify_content.into();
    style.direction = node.direction.into();
    style.inset = taffy::Rect {
        left: node.left.into_length_percentage_auto(context, calcs),
        right: node.right.into_length_percentage_auto(context, calcs),
        top: node.top.into_length_percentage_auto(context, calcs),
        bottom: node.bottom.into_length_percentage_auto(context, calcs),
    };
    style.margin = node
        .margin
        .map_to_taffy_rect(|m| m.into_length_percentage_auto(context, calcs));
    style.padding = node
        .padding
        .map_to_taffy_rect(|m| m.into_length_percentage(context, calcs));
    // border floors >=1px sized to nearest (>=1) real pixel size, see `into_length_percentage_for_border`.
    style.border = node
        .border
        .map_to_taffy_rect(|m| m.into_length_percentage_for_border(context, calcs));
    style.flex_grow = node.flex_grow;
    style.flex_shrink = node.flex_shrink;
    style.flex_basis = node.flex_basis.into_dimension(context, calcs);
    style.size = taffy::Size {
        width: node.width.into_dimension(context, calcs),
        height: node.height.into_dimension(context, calcs),
    };
    style.min_size = taffy::Size {
        width: node.min_width.into_length_percentage_auto(context, calcs),
        height: node.min_height.into_length_percentage_auto(context, calcs),
    };
    style.max_size = taffy::Size {
        width: node.max_width.into_length_percentage_auto(context, calcs),
        height: node.max_height.into_length_percentage_auto(context, calcs),
    };
    style.aspect_ratio = node.aspect_ratio;
    style.gap = taffy::Size {
        width: node.column_gap.into_length_percentage(context, calcs),
        height: node.row_gap.into_length_percentage(context, calcs),
    };
    style.grid_auto_flow = node.grid_auto_flow.into();
    style.grid_lanes_direction = taffy::GridLanesDirection::Normal;
    style.fit_tolerance = node.fit_tolerance.into_taffy(context, calcs);
    style.grid_template_rows.clear();
    style.grid_template_rows.extend(
        node.grid_template_rows
            .iter()
            .map(|track| track.clone_into_repeated_taffy_track(context, calcs)),
    );
    style.grid_template_columns.clear();
    style.grid_template_columns.extend(
        node.grid_template_columns
            .iter()
            .map(|track| track.clone_into_repeated_taffy_track(context, calcs)),
    );
    style.grid_template_areas = node.grid_template_areas.as_ref().map(Into::into);
    sync_template_line_names(
        &node.grid_template_column_names,
        &node.grid_template_columns,
        &mut style.grid_template_column_names,
    );
    sync_template_line_names(
        &node.grid_template_row_names,
        &node.grid_template_rows,
        &mut style.grid_template_row_names,
    );
    style.grid_auto_rows.clear();
    style.grid_auto_rows.extend(
        node.grid_auto_rows
            .iter()
            .map(|track| track.into_taffy_track(context, calcs)),
    );
    style.grid_auto_columns.clear();
    style.grid_auto_columns.extend(
        node.grid_auto_columns
            .iter()
            .map(|track| track.into_taffy_track(context, calcs)),
    );
    style.grid_row = (&node.grid_row).into();
    style.grid_column = (&node.grid_column).into();
}

fn sync_template_line_names(
    source_names: &[Vec<Cow<'static, str>>],
    tracks: &[RepeatedGridTrack],
    target_names: &mut Vec<Vec<String>>,
) {
    target_names.clear();
    let has_repeat_line_names = tracks.iter().any(|track| !track.line_names.is_empty());
    if source_names.is_empty() && !has_repeat_line_names {
        return;
    }

    target_names.extend(
        source_names
            .iter()
            .map(|set| set.iter().map(|name| name.as_ref().to_owned()).collect()),
    );

    // Taffy's NamedLineResolver only visits repeated track `line_names` while iterating
    // `grid_template_{column,row}_names`, so pad with empty line-name sets when any
    // repeated track carries line names.
    if has_repeat_line_names {
        let min_len = tracks.len() + 1;
        if target_names.len() < min_len {
            target_names.resize_with(min_len, Vec::new);
        }
    }
}

impl From<AlignItems> for taffy::style::AlignItems {
    fn from(value: AlignItems) -> Self {
        match value {
            AlignItems::Normal => taffy::style::AlignItems::NORMAL,
            AlignItems::Start => taffy::style::AlignItems::START,
            AlignItems::StartSafe => taffy::style::AlignItems::SAFE_START,
            AlignItems::End => taffy::style::AlignItems::END,
            AlignItems::EndSafe => taffy::style::AlignItems::SAFE_END,
            AlignItems::FlexStart => taffy::style::AlignItems::FLEX_START,
            AlignItems::FlexStartSafe => taffy::style::AlignItems::SAFE_FLEX_START,
            AlignItems::FlexEnd => taffy::style::AlignItems::FLEX_END,
            AlignItems::FlexEndSafe => taffy::style::AlignItems::SAFE_FLEX_END,
            AlignItems::Center => taffy::style::AlignItems::CENTER,
            AlignItems::CenterSafe => taffy::style::AlignItems::SAFE_CENTER,
            AlignItems::Baseline => taffy::style::AlignItems::BASELINE,
            AlignItems::Stretch => taffy::style::AlignItems::STRETCH,
        }
    }
}

impl From<JustifyItems> for taffy::style::JustifyItems {
    fn from(value: JustifyItems) -> Self {
        match value {
            JustifyItems::Normal => taffy::style::JustifyItems::NORMAL,
            JustifyItems::Start => taffy::style::JustifyItems::START,
            JustifyItems::StartSafe => taffy::style::JustifyItems::SAFE_START,
            JustifyItems::End => taffy::style::JustifyItems::END,
            JustifyItems::EndSafe => taffy::style::JustifyItems::SAFE_END,
            JustifyItems::Center => taffy::style::JustifyItems::CENTER,
            JustifyItems::CenterSafe => taffy::style::JustifyItems::SAFE_CENTER,
            JustifyItems::Baseline => taffy::style::JustifyItems::BASELINE,
            JustifyItems::Stretch => taffy::style::JustifyItems::STRETCH,
        }
    }
}

impl From<AlignSelf> for Option<taffy::style::AlignSelf> {
    fn from(value: AlignSelf) -> Self {
        match value {
            AlignSelf::Auto => None,
            AlignSelf::Start => taffy::style::AlignSelf::START.into(),
            AlignSelf::StartSafe => taffy::style::AlignSelf::SAFE_START.into(),
            AlignSelf::End => taffy::style::AlignSelf::END.into(),
            AlignSelf::EndSafe => taffy::style::AlignSelf::SAFE_END.into(),
            AlignSelf::FlexStart => taffy::style::AlignSelf::FLEX_START.into(),
            AlignSelf::FlexStartSafe => taffy::style::AlignSelf::SAFE_FLEX_START.into(),
            AlignSelf::FlexEnd => taffy::style::AlignSelf::FLEX_END.into(),
            AlignSelf::FlexEndSafe => taffy::style::AlignSelf::SAFE_FLEX_END.into(),
            AlignSelf::Center => taffy::style::AlignSelf::CENTER.into(),
            AlignSelf::CenterSafe => taffy::style::AlignSelf::SAFE_CENTER.into(),
            AlignSelf::Baseline => taffy::style::AlignSelf::BASELINE.into(),
            AlignSelf::Stretch => taffy::style::AlignSelf::STRETCH.into(),
        }
    }
}

impl From<JustifySelf> for Option<taffy::style::JustifySelf> {
    fn from(value: JustifySelf) -> Self {
        match value {
            JustifySelf::Auto => None,
            JustifySelf::Start => taffy::style::JustifySelf::START.into(),
            JustifySelf::StartSafe => taffy::style::JustifySelf::SAFE_START.into(),
            JustifySelf::End => taffy::style::JustifySelf::END.into(),
            JustifySelf::EndSafe => taffy::style::JustifySelf::SAFE_END.into(),
            JustifySelf::Center => taffy::style::JustifySelf::CENTER.into(),
            JustifySelf::CenterSafe => taffy::style::JustifySelf::SAFE_CENTER.into(),
            JustifySelf::Baseline => taffy::style::JustifySelf::BASELINE.into(),
            JustifySelf::Stretch => taffy::style::JustifySelf::STRETCH.into(),
        }
    }
}

impl From<AlignContent> for taffy::style::AlignContent {
    fn from(value: AlignContent) -> Self {
        match value {
            AlignContent::Normal => taffy::style::AlignContent::NORMAL,
            AlignContent::Start => taffy::style::AlignContent::START,
            AlignContent::StartSafe => taffy::style::AlignContent::SAFE_START,
            AlignContent::End => taffy::style::AlignContent::END,
            AlignContent::EndSafe => taffy::style::AlignContent::SAFE_END,
            AlignContent::FlexStart => taffy::style::AlignContent::FLEX_START,
            AlignContent::FlexStartSafe => taffy::style::AlignContent::SAFE_FLEX_START,
            AlignContent::FlexEnd => taffy::style::AlignContent::FLEX_END,
            AlignContent::FlexEndSafe => taffy::style::AlignContent::SAFE_FLEX_END,
            AlignContent::Center => taffy::style::AlignContent::CENTER,
            AlignContent::CenterSafe => taffy::style::AlignContent::SAFE_CENTER,
            AlignContent::Stretch => taffy::style::AlignContent::STRETCH,
            AlignContent::SpaceBetween => taffy::style::AlignContent::SPACE_BETWEEN,
            AlignContent::SpaceAround => taffy::style::AlignContent::SPACE_AROUND,
            AlignContent::SpaceEvenly => taffy::style::AlignContent::SPACE_EVENLY,
        }
    }
}

impl From<JustifyContent> for taffy::style::JustifyContent {
    fn from(value: JustifyContent) -> Self {
        match value {
            JustifyContent::Normal => taffy::style::JustifyContent::NORMAL,
            JustifyContent::Start => taffy::style::JustifyContent::START,
            JustifyContent::StartSafe => taffy::style::JustifyContent::SAFE_START,
            JustifyContent::End => taffy::style::JustifyContent::END,
            JustifyContent::EndSafe => taffy::style::JustifyContent::SAFE_END,
            JustifyContent::FlexStart => taffy::style::JustifyContent::FLEX_START,
            JustifyContent::FlexStartSafe => taffy::style::JustifyContent::SAFE_FLEX_START,
            JustifyContent::FlexEnd => taffy::style::JustifyContent::FLEX_END,
            JustifyContent::FlexEndSafe => taffy::style::JustifyContent::SAFE_FLEX_END,
            JustifyContent::Center => taffy::style::JustifyContent::CENTER,
            JustifyContent::CenterSafe => taffy::style::JustifyContent::SAFE_CENTER,
            JustifyContent::Stretch => taffy::style::JustifyContent::STRETCH,
            JustifyContent::SpaceBetween => taffy::style::JustifyContent::SPACE_BETWEEN,
            JustifyContent::SpaceAround => taffy::style::JustifyContent::SPACE_AROUND,
            JustifyContent::SpaceEvenly => taffy::style::JustifyContent::SPACE_EVENLY,
        }
    }
}

impl From<InlineDirection> for taffy::style::Direction {
    fn from(direction: InlineDirection) -> Self {
        match direction {
            InlineDirection::Ltr => taffy::style::Direction::Ltr,
            InlineDirection::Rtl => taffy::style::Direction::Rtl,
        }
    }
}

impl From<Display> for taffy::style::Display {
    fn from(value: Display) -> Self {
        match value {
            Display::Flex => taffy::style::Display::Flex,
            Display::Grid => taffy::style::Display::Grid,
            Display::GridLanes => taffy::style::Display::GridLanes,
            Display::Block => taffy::style::Display::Block,
            Display::None => taffy::style::Display::None,
        }
    }
}

impl From<BoxSizing> for taffy::style::BoxSizing {
    fn from(value: BoxSizing) -> Self {
        match value {
            BoxSizing::BorderBox => taffy::style::BoxSizing::BorderBox,
            BoxSizing::ContentBox => taffy::style::BoxSizing::ContentBox,
        }
    }
}

impl From<OverflowAxis> for taffy::style::Overflow {
    fn from(value: OverflowAxis) -> Self {
        match value {
            OverflowAxis::Visible => taffy::style::Overflow::Visible,
            OverflowAxis::Clip => taffy::style::Overflow::Clip,
            OverflowAxis::Hidden => taffy::style::Overflow::Hidden,
            OverflowAxis::Scroll => taffy::style::Overflow::Scroll,
        }
    }
}

impl From<FlexDirection> for taffy::style::FlexDirection {
    fn from(value: FlexDirection) -> Self {
        match value {
            FlexDirection::Row => taffy::style::FlexDirection::Row,
            FlexDirection::Column => taffy::style::FlexDirection::Column,
            FlexDirection::RowReverse => taffy::style::FlexDirection::RowReverse,
            FlexDirection::ColumnReverse => taffy::style::FlexDirection::ColumnReverse,
        }
    }
}

impl From<PositionType> for taffy::style::Position {
    fn from(value: PositionType) -> Self {
        match value {
            PositionType::Relative => taffy::style::Position::Relative,
            PositionType::Absolute => taffy::style::Position::Absolute,
        }
    }
}

impl From<FlexWrap> for taffy::style::FlexWrap {
    fn from(value: FlexWrap) -> Self {
        match value {
            FlexWrap::NoWrap => taffy::style::FlexWrap::NoWrap,
            FlexWrap::Wrap => taffy::style::FlexWrap::Wrap,
            FlexWrap::WrapReverse => taffy::style::FlexWrap::WrapReverse,
        }
    }
}

impl From<GridAutoFlow> for taffy::style::GridAutoFlow {
    fn from(value: GridAutoFlow) -> Self {
        match value {
            GridAutoFlow::Row => taffy::style::GridAutoFlow::Row,
            GridAutoFlow::RowDense => taffy::style::GridAutoFlow::RowDense,
            GridAutoFlow::Column => taffy::style::GridAutoFlow::Column,
            GridAutoFlow::ColumnDense => taffy::style::GridAutoFlow::ColumnDense,
        }
    }
}

impl FitTolerance {
    pub(super) fn into_taffy(
        self,
        context: &ValContext,
        calcs: &mut StyleCalcs,
    ) -> taffy::style::FitTolerance {
        match self {
            FitTolerance::Normal => taffy::style::FitTolerance::length(
                (context.scale_factor * context.em_size).max(0.0),
            ),
            FitTolerance::Infinite => taffy::style::FitTolerance::INFINITE,
            FitTolerance::Val(val) => {
                let length = val.into_length_percentage(context, calcs);
                let raw = length.into_raw();
                if matches!(
                    raw.tag(),
                    taffy::style::CompactLength::LENGTH_TAG
                        | taffy::style::CompactLength::PERCENT_TAG
                ) && raw.value() < 0.0
                {
                    warn_once!(
                        "Negative `FitTolerance` values are not supported and will be treated as zero."
                    );
                    return taffy::style::FitTolerance::ZERO;
                }
                taffy::style::FitTolerance(length)
            }
        }
    }
}

impl From<&GridTemplateArea> for taffy::style::GridTemplateArea<String> {
    fn from(value: &GridTemplateArea) -> Self {
        Self {
            name: value.name.as_ref().to_owned(),
            row_start: value.row_start,
            row_end: value.row_end,
            column_start: value.column_start,
            column_end: value.column_end,
        }
    }
}

impl From<&GridTemplateAreas> for taffy::style::GridTemplateAreas<String> {
    fn from(value: &GridTemplateAreas) -> Self {
        Self {
            areas: value.areas.iter().map(Into::into).collect(),
            row_count: value.row_count,
            column_count: value.column_count,
        }
    }
}

impl From<&GridTrackPlacement> for taffy::style::GridPlacement<String> {
    fn from(value: &GridTrackPlacement) -> Self {
        match value {
            GridTrackPlacement::Auto => taffy::style::GridPlacement::Auto,
            GridTrackPlacement::Line(line) => style_helpers::line(line.get()),
            GridTrackPlacement::NamedLine(name, index) => taffy::style::GridPlacement::NamedLine(
                name.as_ref().to_owned(),
                index.map_or(0, NonZero::get),
            ),
            GridTrackPlacement::Span(span) => style_helpers::span(span.get()),
            GridTrackPlacement::NamedSpan(name, span) => {
                taffy::style::GridPlacement::NamedSpan(name.as_ref().to_owned(), span.get())
            }
        }
    }
}

impl From<&GridPlacement> for taffy::geometry::Line<taffy::style::GridPlacement<String>> {
    fn from(value: &GridPlacement) -> Self {
        taffy::geometry::Line {
            start: (&value.start).into(),
            end: (&value.end).into(),
        }
    }
}
impl From<GridPlacement> for taffy::geometry::Line<taffy::style::GridPlacement<String>> {
    fn from(value: GridPlacement) -> Self {
        (&value).into()
    }
}

impl MinTrackSizingFunction {
    fn into_taffy(
        self,
        context: &ValContext,
        calcs: &mut StyleCalcs,
    ) -> taffy::style::MinTrackSizingFunction {
        match self {
            MinTrackSizingFunction::Calc(calc) => Val::Calc { calc, scalar: 1. }
                .into_length_percentage(context, calcs)
                .into(),
            MinTrackSizingFunction::Px(val) => {
                Val::Px(val).into_length_percentage(context, calcs).into()
            }
            MinTrackSizingFunction::Percent(val) => Val::Percent(val)
                .into_length_percentage(context, calcs)
                .into(),
            MinTrackSizingFunction::Em(val) => {
                Val::Em(val).into_length_percentage(context, calcs).into()
            }
            MinTrackSizingFunction::Rem(val) => {
                Val::Rem(val).into_length_percentage(context, calcs).into()
            }
            MinTrackSizingFunction::Auto => taffy::style::MinTrackSizingFunction::auto(),
            MinTrackSizingFunction::MinContent => {
                taffy::style::MinTrackSizingFunction::min_content()
            }
            MinTrackSizingFunction::MaxContent => {
                taffy::style::MinTrackSizingFunction::max_content()
            }
            MinTrackSizingFunction::VMin(val) => {
                Val::VMin(val).into_length_percentage(context, calcs).into()
            }
            MinTrackSizingFunction::VMax(val) => {
                Val::VMax(val).into_length_percentage(context, calcs).into()
            }
            MinTrackSizingFunction::Vh(val) => {
                Val::Vh(val).into_length_percentage(context, calcs).into()
            }
            MinTrackSizingFunction::Vw(val) => {
                Val::Vw(val).into_length_percentage(context, calcs).into()
            }
        }
    }
}

impl MaxTrackSizingFunction {
    fn into_taffy(
        self,
        context: &ValContext,
        calcs: &mut StyleCalcs,
    ) -> taffy::style::MaxTrackSizingFunction {
        match self {
            MaxTrackSizingFunction::Calc(calc) => Val::Calc { calc, scalar: 1. }
                .into_length_percentage(context, calcs)
                .into(),
            MaxTrackSizingFunction::Px(val) => {
                Val::Px(val).into_length_percentage(context, calcs).into()
            }
            MaxTrackSizingFunction::Percent(val) => Val::Percent(val)
                .into_length_percentage(context, calcs)
                .into(),
            MaxTrackSizingFunction::Em(val) => {
                Val::Em(val).into_length_percentage(context, calcs).into()
            }
            MaxTrackSizingFunction::Rem(val) => {
                Val::Rem(val).into_length_percentage(context, calcs).into()
            }
            MaxTrackSizingFunction::Auto => taffy::style::MaxTrackSizingFunction::auto(),
            MaxTrackSizingFunction::MinContent => {
                taffy::style::MaxTrackSizingFunction::min_content()
            }
            MaxTrackSizingFunction::MaxContent => {
                taffy::style::MaxTrackSizingFunction::max_content()
            }
            MaxTrackSizingFunction::FitContentPx(val) => {
                taffy::style::MaxTrackSizingFunction::fit_content_px(
                    Val::Px(val)
                        .into_length_percentage(context, calcs)
                        .into_raw()
                        .value(),
                )
            }
            MaxTrackSizingFunction::FitContentPercent(val) => {
                taffy::style::MaxTrackSizingFunction::fit_content_percent(
                    Val::Percent(val)
                        .into_length_percentage(context, calcs)
                        .into_raw()
                        .value(),
                )
            }
            MaxTrackSizingFunction::Fraction(fraction) => {
                taffy::style::MaxTrackSizingFunction::fr(fraction)
            }
            MaxTrackSizingFunction::VMin(val) => {
                Val::VMin(val).into_length_percentage(context, calcs).into()
            }
            MaxTrackSizingFunction::VMax(val) => {
                Val::VMax(val).into_length_percentage(context, calcs).into()
            }
            MaxTrackSizingFunction::Vh(val) => {
                Val::Vh(val).into_length_percentage(context, calcs).into()
            }
            MaxTrackSizingFunction::Vw(val) => {
                Val::Vw(val).into_length_percentage(context, calcs).into()
            }
        }
    }
}

impl GridTrack {
    pub(super) fn into_taffy_track(
        self,
        context: &ValContext,
        calcs: &mut StyleCalcs,
    ) -> taffy::style::TrackSizingFunction {
        let min = self.min_sizing_function.into_taffy(context, calcs);
        let max = self.max_sizing_function.into_taffy(context, calcs);
        style_helpers::minmax(min, max)
    }
}

impl RepeatedGridTrack {
    pub(super) fn clone_into_repeated_taffy_track(
        &self,
        context: &ValContext,
        calcs: &mut StyleCalcs,
    ) -> taffy::style::GridTemplateComponent<String> {
        if self.tracks.len() == 1
            && self.repetition == GridTrackRepetition::Count(1)
            && self.line_names.is_empty()
        {
            let min = self.tracks[0]
                .min_sizing_function
                .into_taffy(context, calcs);
            let max = self.tracks[0]
                .max_sizing_function
                .into_taffy(context, calcs);
            let taffy_track = style_helpers::minmax(min, max);
            taffy::GridTemplateComponent::Single(taffy_track)
        } else {
            let taffy_tracks: Vec<_> = self
                .tracks
                .iter()
                .map(|track| {
                    let min = track.min_sizing_function.into_taffy(context, calcs);
                    let max = track.max_sizing_function.into_taffy(context, calcs);
                    style_helpers::minmax(min, max)
                })
                .collect();

            let count = match self.repetition {
                GridTrackRepetition::Count(count) => taffy::style::RepetitionCount::Count(count),
                GridTrackRepetition::AutoFit => taffy::style::RepetitionCount::AutoFit,
                GridTrackRepetition::AutoFill => taffy::style::RepetitionCount::AutoFill,
            };

            let mut line_names: Vec<Vec<String>> = self
                .line_names
                .iter()
                .map(|set| set.iter().map(|name| name.as_ref().to_owned()).collect())
                .collect();

            let expected_len = taffy_tracks.len() + 1;
            if !line_names.is_empty() && line_names.len() != expected_len {
                warn_once!(
                    "RepeatedGridTrack has {} tracks but {} line name sets (expected 0 or {}); normalizing to avoid layout panic",
                    taffy_tracks.len(),
                    line_names.len(),
                    expected_len
                );
                line_names.resize_with(expected_len, Vec::new);
            }

            taffy::GridTemplateComponent::Repeat(taffy::style::GridTemplateRepetition {
                count,
                tracks: taffy_tracks,
                line_names,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy_math::Vec2;
    use bevy_text::{EmSize, RemSize, DEFAULT_REM_SIZE_PX};

    use crate::BorderRadius;

    use super::*;

    #[test]
    fn calc_without_percent_is_resolved_before_layout() {
        let context = ValContext::new(2.0, Vec2::new(1000.0, 500.0), EmSize(12.0), RemSize(20.0));
        let mut calcs = StyleCalcs::default();
        let length =
            (Val::calc(|ctx| 1.0 + ctx.em(1.)) * 2.).into_length_percentage(&context, &mut calcs);
        assert_eq!(length, taffy::style::LengthPercentage::length(52.0));
        assert!(calcs.0.is_empty());

        let length = (Val::calc(|ctx| (ctx.em(1.) + ctx.percent(10.0)).min(ctx.rem(1.))) * 2.)
            .into_length_percentage(&context, &mut calcs);
        assert_eq!(calcs.0.len(), 1);
        assert_eq!(
            resolve_taffy_calc(length.into_raw().calc_value(), 100.0),
            68.0
        );
    }

    #[test]
    fn test_convert_from() {
        use sh::TaffyZero;
        use taffy::style_helpers as sh;

        let node = Node {
            display: Display::Flex,
            box_sizing: BoxSizing::ContentBox,
            position_type: PositionType::Absolute,
            left: Val::ZERO,
            right: Val::Percent(50.),
            top: Val::Px(12.),
            bottom: Val::Auto,
            flex_direction: FlexDirection::ColumnReverse,
            flex_wrap: FlexWrap::WrapReverse,
            align_items: AlignItems::Baseline,
            align_self: AlignSelf::Start,
            align_content: AlignContent::SpaceAround,
            justify_items: JustifyItems::Normal,
            justify_self: JustifySelf::Center,
            justify_content: JustifyContent::SpaceEvenly,
            direction: InlineDirection::Ltr,
            margin: UiRect {
                left: Val::ZERO,
                right: Val::Px(10.),
                top: Val::Percent(15.),
                bottom: Val::Auto,
            },
            padding: UiRect {
                left: Val::Percent(13.),
                right: Val::Px(21.),
                top: Val::Auto,
                bottom: Val::ZERO,
            },
            border: UiRect {
                left: Val::Px(14.),
                right: Val::ZERO,
                top: Val::Auto,
                bottom: Val::Percent(31.),
            },
            border_radius: BorderRadius::DEFAULT,
            flex_grow: 1.,
            flex_shrink: 0.,
            flex_basis: Val::ZERO,
            width: Val::ZERO,
            height: Val::Auto,
            min_width: Val::ZERO,
            min_height: Val::ZERO,
            max_width: Val::Auto,
            max_height: Val::ZERO,
            aspect_ratio: None,
            overflow: crate::Overflow::clip(),
            overflow_clip_margin: crate::OverflowClipMargin::default(),
            scrollbar_width: 7.,
            column_gap: Val::ZERO,
            row_gap: Val::ZERO,
            grid_auto_flow: GridAutoFlow::ColumnDense,
            fit_tolerance: FitTolerance::Val(Val::Px(15.0)),
            grid_template_rows: vec![
                GridTrack::px(10.0),
                GridTrack::percent(50.0),
                GridTrack::fr(1.0),
            ],
            grid_template_columns: RepeatedGridTrack::px(5, 10.0),
            grid_template_areas: None,
            grid_template_column_names: Vec::new(),
            grid_template_row_names: Vec::new(),
            grid_auto_rows: vec![
                GridTrack::fit_content_px(10.0),
                GridTrack::fit_content_percent(25.0),
                GridTrack::flex(2.0),
            ],
            grid_auto_columns: vec![
                GridTrack::auto(),
                GridTrack::min_content(),
                GridTrack::max_content(),
            ],
            grid_column: GridPlacement::start(4),
            grid_row: GridPlacement::span(3),
        };
        let viewport_values = ValContext::new(
            1.0,
            Vec2::new(800., 600.),
            EmSize(DEFAULT_REM_SIZE_PX),
            RemSize(DEFAULT_REM_SIZE_PX),
        );
        let mut taffy_style = TaffyStyle::default();
        update_taffy_style_from_node(&node, &viewport_values, &mut taffy_style);
        let taffy_style = taffy_style.style;
        assert_eq!(taffy_style.display, taffy::style::Display::Flex);
        assert_eq!(taffy_style.box_sizing, taffy::style::BoxSizing::ContentBox);
        assert_eq!(taffy_style.position, taffy::style::Position::Absolute);
        assert_eq!(taffy_style.direction, taffy::style::Direction::Ltr);
        assert_eq!(
            taffy_style.inset.left,
            taffy::style::LengthPercentageAuto::ZERO
        );
        assert_eq!(
            taffy_style.inset.right,
            taffy::style::LengthPercentageAuto::percent(0.5)
        );
        assert_eq!(
            taffy_style.inset.top,
            taffy::style::LengthPercentageAuto::length(12.)
        );
        assert_eq!(
            taffy_style.inset.bottom,
            taffy::style::LengthPercentageAuto::auto()
        );
        assert_eq!(
            taffy_style.flex_direction,
            taffy::style::FlexDirection::ColumnReverse
        );
        assert_eq!(taffy_style.flex_wrap, taffy::style::FlexWrap::WrapReverse);
        assert_eq!(taffy_style.align_items, taffy::style::AlignItems::BASELINE);
        assert_eq!(taffy_style.align_self, Some(taffy::style::AlignSelf::START));
        assert_eq!(
            taffy_style.align_content,
            taffy::style::AlignContent::SPACE_AROUND
        );
        assert_eq!(
            taffy_style.justify_content,
            taffy::style::JustifyContent::SPACE_EVENLY
        );
        assert_eq!(
            taffy_style.justify_items,
            taffy::style::JustifyItems::NORMAL
        );
        assert_eq!(
            taffy_style.justify_self,
            Some(taffy::style::JustifySelf::CENTER)
        );
        assert_eq!(
            taffy_style.margin.left,
            taffy::style::LengthPercentageAuto::ZERO
        );
        assert_eq!(
            taffy_style.margin.right,
            taffy::style::LengthPercentageAuto::length(10.)
        );
        assert_eq!(
            taffy_style.margin.top,
            taffy::style::LengthPercentageAuto::percent(0.15)
        );
        assert_eq!(
            taffy_style.margin.bottom,
            taffy::style::LengthPercentageAuto::auto()
        );
        assert_eq!(
            taffy_style.padding.left,
            taffy::style::LengthPercentage::percent(0.13)
        );
        assert_eq!(
            taffy_style.padding.right,
            taffy::style::LengthPercentage::length(21.)
        );
        assert_eq!(
            taffy_style.padding.top,
            taffy::style::LengthPercentage::ZERO
        );
        assert_eq!(
            taffy_style.padding.bottom,
            taffy::style::LengthPercentage::ZERO
        );
        assert_eq!(
            taffy_style.border.left,
            taffy::style::LengthPercentage::length(14.)
        );
        assert_eq!(
            taffy_style.border.right,
            taffy::style::LengthPercentage::ZERO
        );
        assert_eq!(taffy_style.border.top, taffy::style::LengthPercentage::ZERO);
        assert_eq!(
            taffy_style.border.bottom,
            taffy::style::LengthPercentage::percent(0.31)
        );
        assert_eq!(taffy_style.flex_grow, 1.);
        assert_eq!(taffy_style.flex_shrink, 0.);
        assert_eq!(taffy_style.flex_basis, taffy::Dimension::ZERO);
        assert_eq!(taffy_style.size.width, taffy::Dimension::ZERO);
        assert_eq!(taffy_style.size.height, taffy::Dimension::auto());
        assert_eq!(
            taffy_style.min_size.width,
            taffy::style::LengthPercentageAuto::ZERO
        );
        assert_eq!(
            taffy_style.min_size.height,
            taffy::style::LengthPercentageAuto::ZERO
        );
        assert_eq!(
            taffy_style.max_size.width,
            taffy::style::LengthPercentageAuto::auto()
        );
        assert_eq!(
            taffy_style.max_size.height,
            taffy::style::LengthPercentageAuto::ZERO
        );
        assert_eq!(
            taffy_style.min_size.width,
            taffy::style::LengthPercentageAuto::ZERO
        );
        assert_eq!(
            taffy_style.min_size.height,
            taffy::style::LengthPercentageAuto::ZERO
        );
        assert_eq!(
            taffy_style.max_size.width,
            taffy::style::LengthPercentageAuto::auto()
        );
        assert_eq!(
            taffy_style.max_size.height,
            taffy::style::LengthPercentageAuto::ZERO
        );
        assert_eq!(taffy_style.aspect_ratio, None);
        assert_eq!(taffy_style.scrollbar_width, 7.);
        assert_eq!(taffy_style.gap.width, taffy::style::LengthPercentage::ZERO);
        assert_eq!(taffy_style.gap.height, taffy::style::LengthPercentage::ZERO);
        assert_eq!(
            taffy_style.grid_auto_flow,
            taffy::style::GridAutoFlow::ColumnDense
        );
        assert_eq!(
            taffy_style.grid_lanes_direction,
            taffy::style::GridLanesDirection::Normal
        );
        assert_eq!(
            taffy_style.fit_tolerance,
            taffy::style::FitTolerance::length(15.0)
        );
        assert_eq!(
            taffy_style.grid_template_rows,
            vec![sh::length(10_f32), sh::percent(0.5_f32), sh::fr(1_f32)]
        );
        assert_eq!(
            taffy_style.grid_template_columns,
            vec![sh::repeat(5, vec![sh::length(10_f32)])]
        );
        assert_eq!(
            taffy_style.grid_auto_rows,
            vec![
                sh::fit_content(taffy::style::LengthPercentage::length(10.0)),
                sh::fit_content(taffy::style::LengthPercentage::percent(0.25)),
                sh::minmax(sh::length(0_f32), sh::fr(2_f32)),
            ]
        );
        assert_eq!(
            taffy_style.grid_auto_columns,
            vec![sh::auto(), sh::min_content(), sh::max_content()]
        );
        assert_eq!(
            taffy_style.grid_column,
            taffy::geometry::Line {
                start: sh::line(4),
                end: sh::auto()
            }
        );
        assert_eq!(taffy_style.grid_row, sh::span(3));
    }

    #[test]
    fn test_into_length_percentage() {
        use taffy::style::LengthPercentage;
        let context = ValContext::new(2.0, Vec2::new(800., 600.), EmSize(10.), RemSize(20.));
        let cases = [
            (Val::Auto, LengthPercentage::length(0.)),
            (Val::Percent(1.), LengthPercentage::percent(0.01)),
            (Val::Px(1.), LengthPercentage::length(2.)),
            (Val::Vw(1.), LengthPercentage::length(8.)),
            (Val::Vh(1.), LengthPercentage::length(6.)),
            (Val::VMin(2.), LengthPercentage::length(12.)),
            (Val::VMax(2.), LengthPercentage::length(16.)),
            (Val::Em(2.), LengthPercentage::length(40.)),
            (Val::Rem(3.), LengthPercentage::length(120.)),
        ];
        for (val, length) in cases {
            assert!({
                let lhs = val
                    .into_length_percentage(&context, &mut StyleCalcs::default())
                    .into_raw()
                    .value();
                let rhs = length.into_raw().value();
                (lhs - rhs).abs() < 0.0001
            });
        }
    }

    #[test]
    fn test_grid_lanes_conversion() {
        let context = ValContext::new(2.0, Vec2::new(800., 600.), EmSize(16.), RemSize(20.));
        let mut calcs = StyleCalcs::default();

        assert_eq!(
            taffy::style::Display::from(Display::GridLanes),
            taffy::style::Display::GridLanes
        );

        assert_eq!(
            FitTolerance::Normal.into_taffy(&context, &mut calcs),
            taffy::style::FitTolerance::length(32.0)
        );
        assert_eq!(
            FitTolerance::Infinite.into_taffy(&context, &mut calcs),
            taffy::style::FitTolerance::INFINITE
        );
        assert_eq!(
            FitTolerance::ZERO.into_taffy(&context, &mut calcs),
            taffy::style::FitTolerance::ZERO
        );
        assert_eq!(
            FitTolerance::from(Val::Percent(25.0)).into_taffy(&context, &mut calcs),
            taffy::style::FitTolerance::percent(0.25)
        );
        // Negative values are clamped to zero
        assert_eq!(
            FitTolerance::from(Val::Px(-10.0)).into_taffy(&context, &mut calcs),
            taffy::style::FitTolerance::ZERO
        );
        assert_eq!(
            FitTolerance::from(Val::Percent(-5.0)).into_taffy(&context, &mut calcs),
            taffy::style::FitTolerance::ZERO
        );
        assert_eq!(
            FitTolerance::Val(Val::calc(|ctx| -ctx.em(1.0))).into_taffy(&context, &mut calcs),
            taffy::style::FitTolerance::ZERO
        );
        let calc_tolerance = FitTolerance::Val(Val::calc(|ctx| ctx.percent(10.0) + ctx.em(0.5)))
            .into_taffy(&context, &mut calcs);
        assert_eq!(calcs.0.len(), 1);
        assert_eq!(
            resolve_taffy_calc(
                calc_tolerance
                    .into_length_percentage()
                    .into_raw()
                    .calc_value(),
                200.0
            ),
            36.0
        );
    }

    #[test]
    fn test_convert_named_grids() {
        let areas = GridTemplateAreas::parse(&["header header", "nav main"]).unwrap();
        let node = Node {
            display: Display::Grid,
            grid_template_columns: vec![RepeatedGridTrack::px::<RepeatedGridTrack>(2, 100.0)
                .with_line_names([["col-start"], ["col-end"]])],
            grid_template_rows: vec![GridTrack::px(50.0), GridTrack::px(150.0)],
            grid_template_areas: Some(areas),
            grid_template_row_names: vec![
                vec![Cow::Borrowed("row-top")],
                vec![Cow::Borrowed("row-mid")],
                vec![Cow::Borrowed("row-bot")],
            ],
            grid_row: GridPlacement::area("header"),
            grid_column: GridPlacement::named_start_index("col-start", 1)
                .set_named_span("col-end", 2),
            ..Default::default()
        };

        let context = ValContext::new(
            1.0,
            Vec2::new(800., 600.),
            EmSize(DEFAULT_REM_SIZE_PX),
            RemSize(DEFAULT_REM_SIZE_PX),
        );
        let mut taffy_style = TaffyStyle::default();
        update_taffy_style_from_node(&node, &context, &mut taffy_style);
        let style = taffy_style.style;

        let taffy_areas = style.grid_template_areas.expect("areas should be present");
        assert_eq!(taffy_areas.row_count, 2);
        assert_eq!(taffy_areas.column_count, 2);
        assert_eq!(taffy_areas.areas.len(), 3);
        assert_eq!(taffy_areas.areas[0].name, "header");
        assert_eq!(
            (
                taffy_areas.areas[0].row_start,
                taffy_areas.areas[0].row_end,
                taffy_areas.areas[0].column_start,
                taffy_areas.areas[0].column_end,
            ),
            (1, 2, 1, 3)
        );

        // Outer column names are padded to tracks.len() + 1 so Taffy visits repeated line_names.
        assert_eq!(
            style.grid_template_column_names,
            vec![Vec::<String>::new(), Vec::new()]
        );
        assert_eq!(
            style.grid_template_row_names,
            vec![
                vec!["row-top".to_owned()],
                vec!["row-mid".to_owned()],
                vec!["row-bot".to_owned()],
            ]
        );
        assert_eq!(
            style.grid_row,
            taffy::geometry::Line {
                start: taffy::style::GridPlacement::NamedLine("header".to_owned(), 0),
                end: taffy::style::GridPlacement::NamedLine("header".to_owned(), 0),
            }
        );
        assert_eq!(
            style.grid_column,
            taffy::geometry::Line {
                start: taffy::style::GridPlacement::NamedLine("col-start".to_owned(), 1),
                end: taffy::style::GridPlacement::NamedSpan("col-end".to_owned(), 2),
            }
        );
    }
}
