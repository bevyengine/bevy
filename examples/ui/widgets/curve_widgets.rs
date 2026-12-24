//! Demonstrates the curve editor widgets in `bevy_ui_widgets`.

use bevy::{
    input_focus::{
        tab_navigation::{TabGroup, TabIndex, TabNavigationPlugin},
        InputFocus,
    },
    math::ops,
    prelude::*,
    ui_widgets::{
        bezier_curve_self_update, BezierCurve, BezierCurveDrag, BezierCurveFocus,
        BezierCurveSystems, BezierCurveValue, BezierHandle, CurvePath, CurvePlot, CurveView,
        CurveViewport,
    },
};

const PLOT_SIZE: f32 = 280.0;
const PLOT_INSET: f32 = 18.0;
const HANDLE_SIZE: f32 = 14.0;
const ENDPOINT_SIZE: f32 = 8.0;
const PREVIEW_DOT_SIZE: f32 = 14.0;

const BG_PLOT: Color = Color::srgb(0.08, 0.09, 0.11);
const BORDER_SUBTLE: Color = Color::srgb(0.24, 0.26, 0.31);
const BORDER_FOCUSED: Color = Color::srgb(0.45, 0.68, 0.98);
const CURVE_COLOR: Color = Color::srgb(0.36, 0.78, 0.98);
const P1_COLOR: Color = Color::srgb(0.95, 0.45, 0.40);
const P2_COLOR: Color = Color::srgb(0.35, 0.84, 0.56);
const HANDLE_DRAG_COLOR: Color = Color::srgb(1.0, 0.86, 0.36);
const TEXT_PRIMARY: Color = Color::srgb(0.92, 0.94, 0.97);
const TEXT_MUTED: Color = Color::srgb(0.65, 0.69, 0.76);

#[derive(Component, Default, Clone)]
struct PlotFrame;

#[derive(Component, Default, Clone)]
struct UnitGuideBox;

#[derive(Component, Default, Clone, Copy)]
struct EndpointDot(Vec2);

#[derive(Component, Clone, Copy)]
struct TangentLine(BezierHandle);

impl Default for TangentLine {
    fn default() -> Self {
        Self(BezierHandle::P1)
    }
}

#[derive(Component, Clone, Copy)]
struct HandleDot(BezierHandle);

impl Default for HandleDot {
    fn default() -> Self {
        Self(BezierHandle::P1)
    }
}

#[derive(Component, Default, Clone)]
struct CurveSegmentsRoot;

#[derive(Component, Default, Clone)]
struct CurveSegmentNode;

#[derive(Component, Default, Clone)]
struct ReadoutText;

#[derive(Component, Default, Clone)]
struct PreviewTrack;

#[derive(Component, Default, Clone)]
struct PreviewDot;

fn main() {
    App::new()
        .add_plugins((DefaultPlugins, TabNavigationPlugin))
        .add_systems(Startup, showcase.spawn())
        .add_systems(Update, animate_easing_preview)
        .add_systems(
            PostUpdate,
            (
                sync_plot_guides,
                sync_bezier_handles,
                sync_bezier_curve_segments,
                sync_bezier_readout,
            )
                .after(BezierCurveSystems::FlattenPath),
        )
        .run();
}

/// Builds the root showcase scene containing the 2D camera and widget cards.
fn showcase() -> impl SceneList {
    bsn_list! {
        Camera2d
        --
        Node {
            width: percent(100),
            height: percent(100),
            padding: UiRect::all(px(24)),
            flex_wrap: FlexWrap::Wrap,
            align_items: AlignItems::FlexStart,
            justify_content: JustifyContent::Center,
            column_gap: px(24),
            row_gap: px(24),
        }
        BackgroundColor(Color::srgb(0.09, 0.10, 0.12))
        TabGroup
        Children [
            @headless_bezier_card()
        ]
    }
}

fn headless_bezier_card() -> impl Scene {
    bsn! {
        Node {
            width: px(360),
            padding: UiRect::all(px(20)),
            flex_direction: FlexDirection::Column,
            row_gap: px(14),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(10)),
        }
        BackgroundColor(Color::srgb(0.13, 0.14, 0.17))
        BorderColor::all(BORDER_SUBTLE)
        Children [
            @label("Headless 0-1 Bezier Curve", 18.0, TEXT_PRIMARY)
            --
            @label("Drag P1/P2 | Tab handles | Arrows (+Shift 10x) | Esc cancel", 12.0, TEXT_MUTED)
            --
            // Put the border on an outer frame so the inner plot's border-box matches
            // `CurveView` coordinates without a 1px border offset on absolute children.
            PlotFrame
            Node {
                align_self: AlignSelf::Center,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                overflow: Overflow::clip(),
            }
            BackgroundColor(BG_PLOT)
            BorderColor::all(BORDER_SUBTLE)
            Children [
                Node {
                    width: px(PLOT_SIZE),
                    height: px(PLOT_SIZE),
                }
                BezierCurve
                BezierCurveValue(CubicBezierEasing::EASE)
                CurvePlot { inset: PLOT_INSET }
                CurveViewport { min: Vec2::new(0.0, -0.35), max: Vec2::new(1.0, 1.35) }
                TabIndex(0)
                on(bezier_curve_self_update)
                Children [
                    UnitGuideBox
                    Node { position_type: PositionType::Absolute, border: UiRect::all(px(1)) }
                    BorderColor::all(Color::srgba(0.55, 0.60, 0.70, 0.28))
                    Pickable::IGNORE
                    --
                    CurveSegmentsRoot
                    Node { position_type: PositionType::Absolute, width: percent(100), height: percent(100) }
                    Pickable::IGNORE
                    --
                    @tangent_line(BezierHandle::P1)
                    --
                    @tangent_line(BezierHandle::P2)
                    --
                    @endpoint_dot(Vec2::ZERO)
                    --
                    @endpoint_dot(Vec2::ONE)
                    --
                    @handle_dot(BezierHandle::P1, P1_COLOR)
                    --
                    @handle_dot(BezierHandle::P2, P2_COLOR)
                ]
            ]
            --
            PreviewTrack
            Node {
                width: percent(100),
                height: px(24),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
            }
            BackgroundColor(BG_PLOT)
            BorderColor::all(BORDER_SUBTLE)
            Children [
                PreviewDot
                Node {
                    position_type: PositionType::Absolute,
                    width: px(PREVIEW_DOT_SIZE),
                    height: px(PREVIEW_DOT_SIZE),
                    top: px((24.0 - PREVIEW_DOT_SIZE) * 0.5 - 1.0),
                    border_radius: BorderRadius::MAX,
                }
                BackgroundColor(CURVE_COLOR)
                Pickable::IGNORE
            ]
            --
            ReadoutText
            @label("cubic-bezier(0.25, 0.10, 0.25, 1.00)\nIdle", 13.0, TEXT_PRIMARY)
        ]
    }
}

fn label(text: &'static str, size: f32, color: Color) -> impl Scene {
    bsn! {
        Text(text)
        TextFont { font_size: FontSize::Px(size) }
        TextColor(color)
    }
}

/// An absolutely positioned tangent line connecting an endpoint to a `handle`.
fn tangent_line(handle: BezierHandle) -> impl Scene {
    bsn! {
        TangentLine(handle)
        Node { position_type: PositionType::Absolute, height: px(1.5) }
        BackgroundColor(Color::srgba(0.75, 0.78, 0.85, 0.55))
        Pickable::IGNORE
    }
}

/// A fixed circular marker for a curve endpoint at `point` in graph space.
fn endpoint_dot(point: Vec2) -> impl Scene {
    bsn! {
        EndpointDot(point)
        Node {
            position_type: PositionType::Absolute,
            width: px(ENDPOINT_SIZE),
            height: px(ENDPOINT_SIZE),
            border_radius: BorderRadius::MAX,
        }
        BackgroundColor(Color::srgb(0.78, 0.82, 0.88))
        Pickable::IGNORE
    }
}

/// A circular control-point handle marker for `handle`.
fn handle_dot(handle: BezierHandle, color: Color) -> impl Scene {
    bsn! {
        HandleDot(handle)
        Node {
            position_type: PositionType::Absolute,
            width: px(HANDLE_SIZE),
            height: px(HANDLE_SIZE),
            border_radius: BorderRadius::MAX,
        }
        BackgroundColor(color)
        Outline { width: px(2), offset: px(1), color: Color::NONE }
        Pickable::IGNORE
    }
}

/// Fake a line segment from `a` to `b` with UI `node` styling.
fn place_segment(node: &mut Node, transform: &mut UiTransform, a: Vec2, b: Vec2, thickness: f32) {
    let delta = b - a;
    let length = delta.length();
    let mid = a.midpoint(b);
    node.left = px(mid.x - length * 0.5);
    node.top = px(mid.y - thickness * 0.5);
    node.width = px(length);
    node.height = px(thickness);
    transform.rotation = Rot2::radians(ops::atan2(delta.y, delta.x));
}

/// Updates the unit `[0, 1] x [0, 1]` guide box, endpoint markers, and tangent lines from the
/// current [`CurveView`] and [`BezierCurveValue`].
#[expect(
    clippy::type_complexity,
    reason = "Query filter tracks all components that affect guide geometry."
)]
fn sync_plot_guides(
    q_curve: Query<
        (&BezierCurveValue, &CurvePlot, &CurveViewport, &ComputedNode),
        Or<(
            Changed<BezierCurveValue>,
            Changed<CurvePlot>,
            Changed<CurveViewport>,
            Changed<ComputedNode>,
        )>,
    >,
    mut q_unit_box: Query<
        &mut Node,
        (
            With<UnitGuideBox>,
            Without<EndpointDot>,
            Without<TangentLine>,
        ),
    >,
    mut q_endpoints: Query<
        (&EndpointDot, &mut Node),
        (Without<UnitGuideBox>, Without<TangentLine>),
    >,
    mut q_tangents: Query<
        (&TangentLine, &mut Node, &mut UiTransform),
        (Without<UnitGuideBox>, Without<EndpointDot>),
    >,
) {
    let Ok((value, plot, viewport, computed)) = q_curve.single() else {
        return;
    };
    let view = CurveView::from_computed(computed, plot, *viewport);
    if !(view.size.x > 0.0 && view.size.y > 0.0 && view.size.is_finite()) {
        return;
    }

    if let Ok(mut box_node) = q_unit_box.single_mut() {
        let (tl, br) = (view.to_pixels(Vec2::Y), view.to_pixels(Vec2::X));
        let left = px(tl.x);
        let top = px(tl.y);
        let width = px((br.x - tl.x).max(0.0));
        let height = px((br.y - tl.y).max(0.0));
        if box_node.left != left
            || box_node.top != top
            || box_node.width != width
            || box_node.height != height
        {
            box_node.left = left;
            box_node.top = top;
            box_node.width = width;
            box_node.height = height;
        }
    }
    for (EndpointDot(pt), mut node) in &mut q_endpoints {
        let pos = view.to_pixels(*pt);
        let left = px(pos.x - ENDPOINT_SIZE * 0.5);
        let top = px(pos.y - ENDPOINT_SIZE * 0.5);
        if node.left != left || node.top != top {
            node.left = left;
            node.top = top;
        }
    }
    for (TangentLine(handle), mut node, mut transform) in &mut q_tangents {
        let (anchor, target) = match handle {
            BezierHandle::P1 => (Vec2::ZERO, value.p1()),
            BezierHandle::P2 => (Vec2::ONE, value.p2()),
        };
        place_segment(
            &mut node,
            &mut transform,
            view.to_pixels(anchor),
            view.to_pixels(target),
            1.5,
        );
    }
}

/// Updates the plot border and handle marker positions, colors, and focus outlines from the
/// current [`BezierCurveValue`], [`BezierCurveFocus`], [`BezierCurveDrag`], and [`InputFocus`].
#[expect(
    clippy::type_complexity,
    reason = "Query reads change status across all curve components driving handle visuals."
)]
fn sync_bezier_handles(
    q_curve: Query<(
        Entity,
        Ref<BezierCurveValue>,
        Ref<BezierCurveFocus>,
        Option<Ref<BezierCurveDrag>>,
        Ref<CurvePlot>,
        Ref<CurveViewport>,
        Ref<ComputedNode>,
    )>,
    mut removed_drag: RemovedComponents<BezierCurveDrag>,
    mut q_frame: Query<&mut BorderColor, With<PlotFrame>>,
    mut q_handles: Query<(&HandleDot, &mut Node, &mut BackgroundColor, &mut Outline)>,
    input_focus: Res<InputFocus>,
) {
    let Ok((entity, value, focus, drag, plot, viewport, computed)) = q_curve.single() else {
        return;
    };
    let drag_removed = removed_drag.read().any(|e| e == entity);
    let geometry_changed =
        value.is_changed() || plot.is_changed() || viewport.is_changed() || computed.is_changed();
    let style_changed = focus.is_changed()
        || drag.as_ref().is_some_and(DetectChanges::is_changed)
        || drag_removed
        || input_focus.is_changed();
    if !geometry_changed && !style_changed {
        return;
    }

    let is_focused = input_focus.get() == Some(entity);
    if style_changed && let Ok(mut border) = q_frame.single_mut() {
        let next_border = BorderColor::all(if is_focused || drag.is_some() {
            BORDER_FOCUSED
        } else {
            BORDER_SUBTLE
        });
        border.set_if_neq(next_border);
    }

    let view = CurveView::from_computed(&computed, &plot, *viewport);
    if !(view.size.x > 0.0 && view.size.y > 0.0 && view.size.is_finite()) {
        return;
    }

    for (&HandleDot(handle), mut node, mut bg, mut outline) in &mut q_handles {
        if geometry_changed {
            let pos = view.to_pixels(value.handle(handle));
            let left = px(pos.x - HANDLE_SIZE * 0.5);
            let top = px(pos.y - HANDLE_SIZE * 0.5);
            if node.left != left || node.top != top {
                node.left = left;
                node.top = top;
            }
        }
        if style_changed {
            let dragging = drag.is_some_and(|d| d.handle == handle);
            let handle_focused = is_focused && focus.0 == Some(handle);
            let next_bg = if dragging {
                HANDLE_DRAG_COLOR
            } else if handle == BezierHandle::P1 {
                P1_COLOR
            } else {
                P2_COLOR
            };
            if bg.0 != next_bg {
                bg.0 = next_bg;
            }
            let next_outline = if handle_focused || dragging {
                TEXT_PRIMARY
            } else {
                Color::NONE
            };
            if outline.color != next_outline {
                outline.color = next_outline;
            }
        }
    }
}

/// Syncs a pooled set of rotated UI line-segment nodes to match the flattened [`CurvePath`].
fn sync_bezier_curve_segments(
    q_curve: Query<&CurvePath, (With<BezierCurve>, Changed<CurvePath>)>,
    q_root: Query<(Entity, Option<&Children>), With<CurveSegmentsRoot>>,
    mut q_segments: Query<(&mut Node, &mut UiTransform, &mut Visibility), With<CurveSegmentNode>>,
    mut commands: Commands,
) {
    let (Ok(path), Ok((root, children))) = (q_curve.single(), q_root.single()) else {
        return;
    };
    let existing: Vec<Entity> = children
        .map(|c| c.iter().filter(|e| q_segments.contains(*e)).collect())
        .unwrap_or_default();

    for (i, w) in path.0.windows(2).enumerate() {
        if let Some(&seg) = existing.get(i) {
            if let Ok((mut node, mut transform, mut vis)) = q_segments.get_mut(seg) {
                place_segment(&mut node, &mut transform, w[0], w[1], 2.5);
                *vis = Visibility::Inherited;
            }
        } else {
            let mut node = Node {
                position_type: PositionType::Absolute,
                ..default()
            };
            let mut transform = UiTransform::IDENTITY;
            place_segment(&mut node, &mut transform, w[0], w[1], 2.5);
            commands.spawn((
                CurveSegmentNode,
                node,
                transform,
                BackgroundColor(CURVE_COLOR),
                Pickable::IGNORE,
                ChildOf(root),
            ));
        }
    }
    for &extra in existing.iter().skip(path.0.len().saturating_sub(1)) {
        if let Ok((_, _, mut vis)) = q_segments.get_mut(extra) {
            *vis = Visibility::Hidden;
        }
    }
}

/// Updates the status readout text with the current `cubic-bezier(...)` parameters, focus or drag
/// state, and flattened [`CurvePath`] vertex count.
fn sync_bezier_readout(
    q_curve: Query<(
        Entity,
        &BezierCurveValue,
        &BezierCurveFocus,
        Option<&BezierCurveDrag>,
        &CurvePath,
    )>,
    mut q_readout: Query<&mut Text, With<ReadoutText>>,
    input_focus: Res<InputFocus>,
) {
    let (Ok((entity, value, focus, drag, path)), Ok(mut text)) =
        (q_curve.single(), q_readout.single_mut())
    else {
        return;
    };
    let state = if let Some(drag) = drag {
        format!("Dragging {:?}", drag.handle)
    } else if input_focus.get() == Some(entity) {
        match focus.0 {
            Some(h) => format!("Focused {h:?}"),
            None => "Focused (press Tab for P1/P2)".to_string(),
        }
    } else {
        "Idle".to_string()
    };
    let (p1, p2) = (value.p1(), value.p2());
    let next = format!(
        "cubic-bezier({:.2}, {:.2}, {:.2}, {:.2})\n{state} | {} path points",
        p1.x,
        p1.y,
        p2.x,
        p2.y,
        path.0.len(),
    );
    if text.0 != next {
        text.0 = next;
    }
}

/// Animates the preview dot back and forth along the preview track using [`BezierCurveValue::ease`].
fn animate_easing_preview(
    time: Res<Time>,
    q_curve: Query<&BezierCurveValue, With<BezierCurve>>,
    q_track: Query<&ComputedNode, With<PreviewTrack>>,
    mut q_dot: Query<&mut Node, With<PreviewDot>>,
) {
    let (Ok(value), Ok(track), Ok(mut dot)) =
        (q_curve.single(), q_track.single(), q_dot.single_mut())
    else {
        return;
    };
    let width = track.size().x * track.inverse_scale_factor();
    if width <= 0.0 {
        return;
    }
    let cycle = (time.elapsed_secs() / 1.6) % 2.0;
    let t = if cycle <= 1.0 { cycle } else { 2.0 - cycle };
    let pad = 36.0;
    let x = pad + value.ease(t) * (width - pad * 2.0).max(0.0);
    dot.left = px(x - PREVIEW_DOT_SIZE * 0.5);
}
