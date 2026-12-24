use alloc::vec::Vec;

use bevy_ecs::{component::Component, reflect::ReflectComponent};
use bevy_math::{Rect, Vec2};
use bevy_reflect::{prelude::ReflectDefault, Reflect};
#[cfg(feature = "serialize")]
use bevy_reflect::{ReflectDeserialize, ReflectSerialize};
use bevy_ui::ComputedNode;

/// Default chord-flatness tolerance in logical pixels for adaptive Bézier subdivision.
pub const FLATNESS: f32 = 0.25;

/// Maximum recursion depth for adaptive Bézier subdivision.
pub const MAX_DEPTH: u32 = 12;

/// Maximum number of vertices emitted into a [`CurvePath`].
pub const MAX_PATH_POINTS: usize = 257;

/// Visible bounds of a curve plot in graph space (2D `(x, y)` domain–value coordinates,
/// `+x` right, `+y` up).
///
/// `min` is the bottom-left corner `(x_min, y_min)` and `max` is the top-right corner
/// `(x_max, y_max)` of the plotted region.
#[derive(Component, Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(Component, Default, Clone, PartialEq)]
#[cfg_attr(
    feature = "serialize",
    derive(serde::Serialize, serde::Deserialize),
    reflect(Serialize, Deserialize)
)]
pub struct CurveViewport {
    /// Bottom-left corner in graph space.
    pub min: Vec2,
    /// Top-right corner in graph space.
    pub max: Vec2,
}

impl CurveViewport {
    /// The unit `[0, 1] x [0, 1]` viewport.
    pub const UNIT: Self = Self {
        min: Vec2::ZERO,
        max: Vec2::ONE,
    };

    /// Creates a viewport covering `min` (bottom-left) to `max` (top-right).
    pub const fn new(min: Vec2, max: Vec2) -> Self {
        Self { min, max }
    }

    /// Returns the graph-space extent `max - min`.
    #[inline]
    pub fn span(&self) -> Vec2 {
        self.max - self.min
    }
}

impl Default for CurveViewport {
    fn default() -> Self {
        Self::UNIT
    }
}

/// Configuration for a curve plot's inner drawing area.
///
/// `inset` reserves a uniform logical-pixel margin on all four sides inside the plot node so
/// handles and endpoints lying on the [`CurveViewport`] boundary remain inside the node's bounds.
#[derive(Component, Debug, Default, Clone, Copy, PartialEq, Reflect)]
#[reflect(Component, Default, Clone, PartialEq)]
#[cfg_attr(
    feature = "serialize",
    derive(serde::Serialize, serde::Deserialize),
    reflect(Serialize, Deserialize)
)]
pub struct CurvePlot {
    /// Uniform margin in logical pixels inset on all four sides of the plot.
    pub inset: f32,
}

impl CurvePlot {
    /// Creates a plot configuration with the given uniform logical-pixel `inset`.
    pub const fn new(inset: f32) -> Self {
        Self { inset }
    }
}

/// Flattened polyline vertices of a curve in plot-local logical pixel coordinates
/// (origin at the top-left of the plot node, `+x` right, `+y` down).
///
/// Populated with at most [`MAX_PATH_POINTS`] points.
#[derive(Component, Debug, Default, Clone, PartialEq, Reflect)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct CurvePath(pub Vec<Vec2>);

/// Coordinate transform between graph space (2D `(x, y)` domain–value coordinates, `+x` right,
/// `+y` up) and plot-local logical pixel space (`+x` right, `+y` down, origin at the top-left of
/// the plot node).
#[derive(Debug, Default, Clone, Copy, PartialEq, Reflect)]
#[reflect(Debug, Default, Clone, PartialEq)]
pub struct CurveView {
    /// Logical size of the plot node in pixels (`computed.size() * computed.inverse_scale_factor()`).
    pub size: Vec2,
    /// Uniform logical-pixel margin inset on all four sides.
    pub inset: f32,
    /// Visible graph-space bounds mapped onto the inset rectangle.
    pub viewport: CurveViewport,
}

impl CurveView {
    /// Creates a new [`CurveView`] from logical node `size`, uniform `inset`, and `viewport`.
    pub const fn new(size: Vec2, inset: f32, viewport: CurveViewport) -> Self {
        Self {
            size,
            inset,
            viewport,
        }
    }

    /// Creates a [`CurveView`] from a laid-out [`ComputedNode`], [`CurvePlot`], and [`CurveViewport`].
    pub fn from_computed(
        computed: &ComputedNode,
        plot: &CurvePlot,
        viewport: CurveViewport,
    ) -> Self {
        Self::new(
            computed.size() * computed.inverse_scale_factor(),
            plot.inset,
            viewport,
        )
    }

    /// Clamped per-side padding in logical pixels so `2 * pad <= size`.
    #[inline]
    fn clamped_pad(&self) -> Vec2 {
        Vec2::splat(self.inset.max(0.0)).min(self.size.max(Vec2::ZERO) * 0.5)
    }

    /// Logical size of the inset drawing region inside the plot node.
    #[inline]
    pub fn inner_size(&self) -> Vec2 {
        self.inner_rect().size()
    }

    /// Logical rectangle of the inset drawing region in plot-local pixel coordinates.
    #[inline]
    pub fn inner_rect(&self) -> Rect {
        let size = self.size.max(Vec2::ZERO);
        let pad = self.clamped_pad();
        Rect::from_corners(pad, size - pad)
    }

    /// Converts a point in graph space (`+x` right, `+y` up) to plot-local logical pixels
    /// (`+x` right, `+y` down, origin at top-left).
    #[inline]
    pub fn to_pixels(&self, point: Vec2) -> Vec2 {
        let rect = self.inner_rect();
        let inner = rect.size();
        let span = self.viewport.span();
        let u = if span.x != 0.0 && span.x.is_finite() {
            (point.x - self.viewport.min.x) / span.x
        } else {
            0.0
        };
        let v = if span.y != 0.0 && span.y.is_finite() {
            (point.y - self.viewport.min.y) / span.y
        } else {
            0.0
        };
        Vec2::new(rect.min.x + u * inner.x, rect.max.y - v * inner.y)
    }

    /// Converts a point in plot-local logical pixels (`+x` right, `+y` down) to graph space
    /// (`+x` right, `+y` up).
    #[inline]
    pub fn to_graph(&self, pixel: Vec2) -> Vec2 {
        let rect = self.inner_rect();
        let inner = rect.size();
        let span = self.viewport.span();
        let u = if inner.x > 0.0 {
            (pixel.x - rect.min.x) / inner.x
        } else {
            0.0
        };
        let v = if inner.y > 0.0 {
            (rect.max.y - pixel.y) / inner.y
        } else {
            0.0
        };
        Vec2::new(
            self.viewport.min.x + u * span.x,
            self.viewport.min.y + v * span.y,
        )
    }

    /// Converts a logical-pixel displacement (`+x` right, `+y` down) to a graph-space
    /// displacement (`+x` right, `+y` up).
    #[inline]
    pub fn delta_to_graph(&self, pixel_delta: Vec2) -> Vec2 {
        let inner = self.inner_size();
        let span = self.viewport.span();
        let dx = if inner.x > 0.0 {
            pixel_delta.x / inner.x * span.x
        } else {
            0.0
        };
        let dy = if inner.y > 0.0 {
            -pixel_delta.y / inner.y * span.y
        } else {
            0.0
        };
        Vec2::new(dx, dy)
    }
}

/// Flattens a cubic Bézier segment `(p0, p1, p2, p3)` in logical pixel coordinates into a polyline
/// appended to `out`.
///
/// Subdivides via de Casteljau splitting until both interior control points lie within
/// `tolerance` pixels of the chord segment `p0..=p3`, or until [`MAX_DEPTH`] or
/// [`MAX_PATH_POINTS`] is reached.
///
/// If `out` is empty (or its last point differs from `p0`), `p0` is pushed first; adjacent segments
/// sharing a join point therefore do not emit duplicate vertices.
pub fn flatten_bezier(p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2, tolerance: f32, out: &mut Vec<Vec2>) {
    if !p0.is_finite()
        || !p1.is_finite()
        || !p2.is_finite()
        || !p3.is_finite()
        || !tolerance.is_finite()
    {
        return;
    }
    let needs_start = out.last().is_none_or(|&last| last != p0);
    let required = 1 + usize::from(needs_start);
    if out.len().saturating_add(required) > MAX_PATH_POINTS {
        return;
    }
    if needs_start {
        out.push(p0);
    }
    let budget = MAX_PATH_POINTS - out.len();
    let tol = tolerance.max(0.0);
    subdivide(p0, p1, p2, p3, 0, tol * tol, budget, out);
}

/// Recursively subdivides a cubic Bézier segment until chord deviation is within `tolerance_sq`,
/// respecting `MAX_DEPTH` and the remaining vertex `budget` (at least 1).
fn subdivide(
    p0: Vec2,
    p1: Vec2,
    p2: Vec2,
    p3: Vec2,
    depth: u32,
    tolerance_sq: f32,
    budget: usize,
    out: &mut Vec<Vec2>,
) {
    if budget <= 1 || depth >= MAX_DEPTH || is_flat(p0, p1, p2, p3, tolerance_sq) {
        out.push(p3);
        return;
    }

    let p01 = p0.midpoint(p1);
    let p12 = p1.midpoint(p2);
    let p23 = p2.midpoint(p3);
    let p012 = p01.midpoint(p12);
    let p123 = p12.midpoint(p23);
    let mid = p012.midpoint(p123);

    // Reserve at least half the budget for the right half so the left half cannot starve it,
    // while passing any unused left-half budget on to the right half.
    let left_budget = (budget / 2).max(1);
    let before = out.len();
    subdivide(
        p0,
        p01,
        p012,
        mid,
        depth + 1,
        tolerance_sq,
        left_budget,
        out,
    );
    let used = out.len() - before;
    let right_budget = budget.saturating_sub(used).max(1);
    subdivide(
        mid,
        p123,
        p23,
        p3,
        depth + 1,
        tolerance_sq,
        right_budget,
        out,
    );
}

/// Returns `true` when both interior control points lie within `sqrt(tolerance_sq)` of the finite
/// chord segment `p0..=p3`.
#[inline]
fn is_flat(p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2, tolerance_sq: f32) -> bool {
    let d1 = point_to_segment_distance_sq(p1, p0, p3);
    let d2 = point_to_segment_distance_sq(p2, p0, p3);
    d1.max(d2) <= tolerance_sq
}

/// Squared Euclidean distance from `point` to the finite line segment `a..=b`.
#[inline]
fn point_to_segment_distance_sq(point: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq <= f32::EPSILON {
        return point.distance_squared(a);
    }
    let t = ((point - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    let closest = a + ab * t;
    point.distance_squared(closest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_math::vec2;

    #[test]
    fn curve_view_round_trip_with_inset() {
        let view = CurveView::new(
            vec2(220.0, 120.0),
            10.0,
            CurveViewport::new(vec2(0.0, -0.5), vec2(2.0, 1.5)),
        );

        assert_eq!(view.inner_size(), vec2(200.0, 100.0));
        assert_eq!(view.to_pixels(vec2(0.0, -0.5)), vec2(10.0, 110.0));
        assert_eq!(view.to_pixels(vec2(2.0, 1.5)), vec2(210.0, 10.0));
        assert_eq!(view.to_pixels(vec2(1.0, 0.5)), vec2(110.0, 60.0));

        for pt in [
            vec2(0.0, 0.0),
            vec2(1.0, 1.0),
            vec2(0.25, -0.25),
            vec2(1.75, 1.8),
            vec2(-0.5, 2.2),
        ] {
            let px = view.to_pixels(pt);
            let back = view.to_graph(px);
            assert!(
                back.distance(pt) < 1e-5,
                "round-trip failed for {pt:?}: px={px:?}, back={back:?}"
            );
        }
    }

    #[test]
    fn curve_view_delta_matches_to_graph_difference() {
        let view = CurveView::new(
            vec2(216.0, 116.0),
            8.0,
            CurveViewport::new(vec2(0.0, 0.0), vec2(1.0, 1.0)),
        );

        let start_px = vec2(50.0, 80.0);
        let delta_px = vec2(40.0, -25.0);
        let expected = view.to_graph(start_px + delta_px) - view.to_graph(start_px);
        let actual = view.delta_to_graph(delta_px);

        assert!(
            actual.distance(expected) < 1e-5,
            "expected {expected:?}, got {actual:?}"
        );
        // Moving right (+x) increases graph x; moving up (-y) increases graph y.
        assert!((actual.x - 0.2).abs() < 1e-5);
        assert!((actual.y - 0.25).abs() < 1e-5);
    }

    #[test]
    fn curve_view_handles_degenerate_sizes_safely() {
        let zero = CurveView::new(Vec2::ZERO, 8.0, CurveViewport::UNIT);
        assert!(zero.to_pixels(vec2(0.5, 0.5)).is_finite());
        assert!(zero.to_graph(vec2(10.0, 10.0)).is_finite());
        assert_eq!(zero.delta_to_graph(vec2(10.0, -10.0)), Vec2::ZERO);

        let tiny = CurveView::new(vec2(10.0, 10.0), 20.0, CurveViewport::UNIT);
        assert_eq!(tiny.inner_size(), Vec2::ZERO);
        assert_eq!(tiny.to_pixels(vec2(0.5, 0.5)), vec2(5.0, 5.0));
        assert_eq!(tiny.delta_to_graph(vec2(10.0, -10.0)), Vec2::ZERO);
    }

    #[test]
    fn flatten_straight_line_emits_two_points() {
        let mut pts = Vec::new();
        flatten_bezier(
            vec2(0.0, 100.0),
            vec2(25.0, 75.0),
            vec2(75.0, 25.0),
            vec2(100.0, 0.0),
            FLATNESS,
            &mut pts,
        );
        assert_eq!(pts, vec![vec2(0.0, 100.0), vec2(100.0, 0.0)]);
    }

    #[test]
    fn flatten_curved_bezier_meets_flatness_and_endpoints() {
        let p0 = vec2(10.0, 210.0);
        let p1 = vec2(10.0, 10.0);
        let p2 = vec2(210.0, 210.0);
        let p3 = vec2(210.0, 10.0);

        let mut pts = Vec::new();
        flatten_bezier(p0, p1, p2, p3, FLATNESS, &mut pts);

        assert!(pts.len() > 2, "curved segment should subdivide");
        assert!(pts.len() <= MAX_PATH_POINTS);
        assert_eq!(pts.first().copied(), Some(p0));
        assert_eq!(pts.last().copied(), Some(p3));

        // Sample the exact cubic densely and verify every sample lies within `FLATNESS`
        // of the flattened polyline.
        let eval = |t: f32| {
            let u = 1.0 - t;
            p0 * (u * u * u) + p1 * (3.0 * u * u * t) + p2 * (3.0 * u * t * t) + p3 * (t * t * t)
        };
        for i in 0..=200 {
            let sample = eval(i as f32 / 200.0);
            let min_dist_sq = pts
                .windows(2)
                .map(|w| point_to_segment_distance_sq(sample, w[0], w[1]))
                .fold(f32::INFINITY, f32::min);
            assert!(
                min_dist_sq <= FLATNESS * FLATNESS + 1e-3,
                "sample {i} deviated by {} > {FLATNESS}",
                min_dist_sq.sqrt()
            );
        }
    }

    #[test]
    fn flatten_respects_max_path_points_and_keeps_end() {
        let p0 = vec2(0.0, 0.0);
        let p1 = vec2(0.0, 50_000.0);
        let p2 = vec2(50_000.0, -50_000.0);
        let p3 = vec2(50_000.0, 0.0);

        let mut pts = Vec::new();
        flatten_bezier(p0, p1, p2, p3, 0.001, &mut pts);

        assert_eq!(pts.len(), MAX_PATH_POINTS);
        assert_eq!(pts.first().copied(), Some(p0));
        assert_eq!(pts.last().copied(), Some(p3));
    }

    #[test]
    fn flatten_chaining_adjacent_segments_does_not_duplicate_join() {
        let mut pts = Vec::new();
        flatten_bezier(
            vec2(0.0, 0.0),
            vec2(10.0, 0.0),
            vec2(20.0, 0.0),
            vec2(30.0, 0.0),
            FLATNESS,
            &mut pts,
        );
        flatten_bezier(
            vec2(30.0, 0.0),
            vec2(40.0, 0.0),
            vec2(50.0, 0.0),
            vec2(60.0, 0.0),
            FLATNESS,
            &mut pts,
        );
        assert_eq!(pts, vec![vec2(0.0, 0.0), vec2(30.0, 0.0), vec2(60.0, 0.0)]);
    }

    #[test]
    fn flatten_does_not_push_orphaned_start_at_budget_boundary() {
        let mut pts = vec![vec2(0.0, 0.0); MAX_PATH_POINTS - 1];
        // Disconnected start needs 2 vertices (p0 and p3), so with 1 slot left it must not
        // push an orphaned start vertex.
        flatten_bezier(
            vec2(10.0, 0.0),
            vec2(20.0, 10.0),
            vec2(30.0, 10.0),
            vec2(40.0, 0.0),
            FLATNESS,
            &mut pts,
        );
        assert_eq!(pts.len(), MAX_PATH_POINTS - 1);

        // Connected start (matching last vertex) needs only 1 slot for p3.
        flatten_bezier(
            vec2(0.0, 0.0),
            vec2(20.0, 10.0),
            vec2(30.0, 10.0),
            vec2(40.0, 0.0),
            FLATNESS,
            &mut pts,
        );
        assert_eq!(pts.len(), MAX_PATH_POINTS);
        assert_eq!(pts.last().copied(), Some(vec2(40.0, 0.0)));
    }

    #[test]
    fn flatten_bezier_ignores_non_finite_inputs() {
        let mut pts = Vec::new();
        flatten_bezier(
            vec2(0.0, 0.0),
            vec2(10.0, f32::NAN),
            vec2(20.0, 10.0),
            vec2(30.0, 0.0),
            FLATNESS,
            &mut pts,
        );
        assert!(pts.is_empty());

        flatten_bezier(
            vec2(0.0, 0.0),
            vec2(10.0, f32::INFINITY),
            vec2(20.0, 10.0),
            vec2(30.0, 0.0),
            FLATNESS,
            &mut pts,
        );
        assert!(pts.is_empty());

        flatten_bezier(
            vec2(0.0, 0.0),
            vec2(10.0, 10.0),
            vec2(20.0, 10.0),
            vec2(30.0, 0.0),
            f32::NAN,
            &mut pts,
        );
        assert!(pts.is_empty());
    }

    #[test]
    fn to_pixels_handles_small_viewport_spans() {
        let viewport = CurveViewport::new(vec2(0.0, 0.0), vec2(1e-8, 1e-8));
        let view = CurveView::new(vec2(100.0, 100.0), 0.0, viewport);
        let mid = view.to_pixels(vec2(0.5e-8, 0.5e-8));
        assert!((mid - vec2(50.0, 50.0)).length() < 1e-3, "got {mid:?}");

        let nan_span = CurveView::new(
            vec2(100.0, 100.0),
            0.0,
            CurveViewport::new(vec2(0.0, f32::NAN), vec2(1.0, 1.0)),
        );
        let pt = nan_span.to_pixels(vec2(0.5, 0.5));
        assert!(pt.is_finite(), "expected finite fallback, got {pt:?}");
    }
}
