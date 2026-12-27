//! 2D transform types for UI nodes.
//!
//! - [`UiTransform`]: a 2D transform (translation, scale, and rotation) applied to a UI node after layout.
//! - [`UiGlobalTransform`]: the computed absolute 2D affine transform from a node's centered
//!   local space to viewport-space physical pixels.
//! - [`Val2`]: a pair of [`Val`]s representing a 2D responsive offset or size.
//!
//! UI coordinates start at the top-left corner of the target camera's viewport,
//! with `+x` pointing right and `+y` pointing down.

use crate::Val;
use crate::ValArithmeticError;
use crate::ValContext;
use crate::ValNum;
use bevy_derive::Deref;
use bevy_ecs::component::Component;
use bevy_ecs::prelude::ReflectComponent;
use bevy_math::Affine2;
use bevy_math::Mat2;
use bevy_math::Rot2;
use bevy_math::Vec2;
use bevy_reflect::prelude::*;
use core::ops::Mul;

/// A pair of [`Val`]s used to represent a 2-dimensional size or offset.
#[derive(Debug, PartialEq, Clone, Copy, Reflect)]
#[reflect(Default, PartialEq, Debug, Clone)]
#[cfg_attr(
    feature = "serialize",
    derive(serde::Serialize, serde::Deserialize),
    reflect(Serialize, Deserialize)
)]
pub struct Val2 {
    /// Offset or size along the x-axis.
    ///
    /// [`Val::Percent`] values are resolved against the `x` component of `base_size` passed to
    /// [`Val2::resolve`]. For [`UiTransform::translation`], this is the node's own computed width
    /// (or its nearest non-ghost ancestor's / viewport's width for a [`GhostNode`](crate::GhostNode)).
    /// Keywords like [`Val::Auto`] resolve to `0.0`.
    pub x: Val,
    /// Offset or size along the y-axis.
    ///
    /// [`Val::Percent`] values are resolved against the `y` component of `base_size` passed to
    /// [`Val2::resolve`]. For [`UiTransform::translation`], this is the node's own computed height
    /// (or its nearest non-ghost ancestor's / viewport's height for a [`GhostNode`](crate::GhostNode)).
    /// Keywords like [`Val::Auto`] resolve to `0.0`.
    pub y: Val,
}

impl Val2 {
    /// A [`Val2`] with both `x` and `y` set to [`Val::ZERO`].
    pub const ZERO: Self = Self {
        x: Val::ZERO,
        y: Val::ZERO,
    };

    /// Creates a new [`Val2`] from `x` and `y` values.
    pub const fn new(x: Val, y: Val) -> Self {
        Self { x, y }
    }

    /// Creates a new [`Val2`] where both `x` and `y` are set to `val`.
    pub const fn all(val: Val) -> Self {
        Self::new(val, val)
    }

    /// Creates a new [`Val2`] with both components in logical pixels ([`Val::Px`]).
    pub fn px<X: ValNum, Y: ValNum>(x: X, y: Y) -> Self {
        Self::new(Val::Px(x.val_num_f32()), Val::Px(y.val_num_f32()))
    }

    /// Creates a new [`Val2`] with both components as percentages ([`Val::Percent`]).
    pub fn percent<X: ValNum, Y: ValNum>(x: X, y: Y) -> Self {
        Self::new(Val::Percent(x.val_num_f32()), Val::Percent(y.val_num_f32()))
    }

    /// Resolves this [`Val2`] to physical pixels using `context` and a physical `base_size`.
    ///
    /// Each axis resolves its [`Val`] against the corresponding component of `base_size` when
    /// using [`Val::Percent`]. Keyword variants like [`Val::Auto`] resolve to
    /// `0.0`.
    pub fn resolve(&self, context: &ValContext, base_size: Vec2) -> Vec2 {
        Vec2::new(
            self.x.resolve(context, base_size.x).unwrap_or(0.),
            self.y.resolve(context, base_size.y).unwrap_or(0.),
        )
    }

    /// Try to add two `Val2`s component-wise.
    ///
    /// Returns [`ValArithmeticError::IncompatibleUnits`] if either component has mismatched units,
    /// [`ValArithmeticError::NonEvaluable`] if any of the components is a keyword
    /// and [`ValArithmeticError::Opaque`] if any of the components is `Calc`.
    /// The error from the first failing component is returned, `x` before `y`.
    ///
    /// ```
    /// # use bevy_ui::{Val, Val2, ValArithmeticError};
    /// assert_eq!(Val2::px(1., 2.).try_add(Val2::px(3., 4.)), Ok(Val2::px(4., 6.)));
    /// assert_eq!(
    ///     Val2::new(Val::Px(1.), Val::Px(2.)).try_add(Val2::new(Val::Percent(3.), Val::Px(4.))),
    ///     Err(ValArithmeticError::IncompatibleUnits)
    /// );
    /// ```
    pub fn try_add(self, other: Val2) -> Result<Self, ValArithmeticError> {
        let x = self.x.try_add(other.x)?;
        let y = self.y.try_add(other.y)?;
        Ok(Self { x, y })
    }

    /// Try to subtract two `Val2`s component-wise.
    ///
    /// Returns [`ValArithmeticError::IncompatibleUnits`] if either component has mismatched units,
    /// [`ValArithmeticError::NonEvaluable`] if any of the components is a keyword
    /// and [`ValArithmeticError::Opaque`] if any of the components is `Calc`.
    /// The error from the first failing component is returned, `x` before `y`.
    ///
    /// ```
    /// # use bevy_ui::{Val, Val2, ValArithmeticError};
    /// assert_eq!(Val2::px(3., 4.).try_sub(Val2::px(1., 2.)), Ok(Val2::px(2., 2.)));
    /// assert_eq!(
    ///     Val2::new(Val::Px(1.), Val::Px(2.)).try_sub(Val2::new(Val::Percent(3.), Val::Px(4.))),
    ///     Err(ValArithmeticError::IncompatibleUnits)
    /// );
    /// ```
    pub fn try_sub(self, other: Val2) -> Result<Self, ValArithmeticError> {
        let x = self.x.try_sub(other.x)?;
        let y = self.y.try_sub(other.y)?;
        Ok(Self { x, y })
    }

    /// Try to multiply a `Val2` by a scalar component-wise.
    ///
    /// Returns [`ValArithmeticError::NonEvaluable`] if either component is non-numeric.
    ///
    /// ```
    /// # use bevy_ui::{Val, Val2, ValArithmeticError};
    /// assert_eq!(Val2::px(3., 4.).try_mul(2.), Ok(Val2::px(6., 8.)));
    /// assert_eq!(
    ///     Val2::new(Val::Px(1.), Val::Auto).try_mul(2.),
    ///     Err(ValArithmeticError::NonEvaluable)
    /// );
    /// ```
    pub fn try_mul(self, scalar: f32) -> Result<Self, ValArithmeticError> {
        let x = self.x.try_mul(scalar)?;
        let y = self.y.try_mul(scalar)?;
        Ok(Self { x, y })
    }

    /// Try to divide a `Val2` by a scalar component-wise.
    ///
    /// Returns [`ValArithmeticError::NonEvaluable`] if either component is non-numeric.
    ///
    /// ```
    /// # use bevy_ui::{Val, Val2, ValArithmeticError};
    /// assert_eq!(Val2::px(6., 8.).try_div(2.), Ok(Val2::px(3., 4.)));
    /// assert_eq!(
    ///     Val2::new(Val::Px(1.), Val::Auto).try_div(2.),
    ///     Err(ValArithmeticError::NonEvaluable)
    /// );
    /// ```
    pub fn try_div(self, scalar: f32) -> Result<Self, ValArithmeticError> {
        let x = self.x.try_div(scalar)?;
        let y = self.y.try_div(scalar)?;
        Ok(Self { x, y })
    }
}

impl Default for Val2 {
    fn default() -> Self {
        Self::ZERO
    }
}

impl From<Val> for Val2 {
    fn from(val: Val) -> Val2 {
        Val2::all(val)
    }
}

/// Relative 2D post-layout transform for UI nodes, following CSS `transform`.
///
/// [`Node`](crate::Node) requires a `UiTransform`, defaulted to [`UiTransform::IDENTITY`].
///
/// # Coordinate System and Transform Order
///
/// UI coordinates place `(0.0, 0.0)` at the top-left corner of the target camera's viewport, with
/// `+x` pointing right and `+y` pointing down. Because `+y` points downward, positive
/// [`rotation`](Self::rotation) angles turn clockwise on screen.
///
/// `UiTransform` applies in scale → rotate → translate (`T * R * S`) order.
/// As a result, rotation and scale don't affect translation.
///
/// # Post-Layout Semantics
///
/// `UiTransform` is applied after layout systems compute node sizes and positions:
/// 1. It won't cause a Taffy relayout.
/// 2. Sibling and parent nodes won't be affected.
/// 3. It does not change [`ComputedNode::size`](crate::ComputedNode::size) or scrollable
///    [`ComputedNode::content_size`](crate::ComputedNode::content_size).
///
/// # Performance
///
/// Layout is very expensive compared to post-layout transformation. Use [`UiTransform::translation`]
/// instead of `Node::left` and `Node::top` to animate nodes and prevent relayout.
///
/// # Percentage Translations (`Val::Percent`)
///
/// Unlike [`Node`](crate::Node) layout properties (which resolve percentages relative to the
/// parent), [`UiTransform::translation`] resolves [`Val::Percent`] relative to the **node's own
/// computed size**, matching CSS `transform: translate(...)`.
///
/// Because a [`GhostNode`](crate::GhostNode) always has zero size, its percentage translations resolve against its
/// nearest non-ghost ancestor's size (or the target viewport size for a root `GhostNode`).
///
/// # Examples
///
/// Constructing common transforms:
///
/// ```
/// # use bevy_math::{Rot2, Vec2};
/// # use bevy_ui::{UiTransform, Val, Val2, percent};
/// // Center a node on its layout anchor point.
/// let centered = UiTransform::from_translation(Val2::percent(-50.0, -50.0));
///
/// // Rotate the node 45 degrees clockwise.
/// let rotated = UiTransform::from_rotation(Rot2::degrees(45.0));
///
/// // Scale horizontally by 2x and flip vertically.
/// let scaled = UiTransform::from_scale(Vec2::new(2.0, -1.0));
///
/// // Translate a 100% x 100% track container by 25% of its width.
/// let shifted = UiTransform::from_xy(percent(25.0), Val::ZERO);
/// # assert_eq!(centered.translation, Val2::percent(-50.0, -50.0));
/// # assert_eq!(rotated.rotation, Rot2::degrees(45.0));
/// # assert_eq!(scaled.scale, Vec2::new(2.0, -1.0));
/// # assert_eq!(shifted.translation.x, percent(25.0));
/// ```
///
/// Updating `UiTransform` in a system:
///
/// ```
/// # use bevy_ecs::prelude::*;
/// # use bevy_math::Rot2;
/// # use bevy_ui::{UiTransform, Val2};
/// fn move_and_spin(mut query: Query<&mut UiTransform>) {
///     for mut transform in &mut query {
///         transform.translation = Val2::px(24.0, -12.0);
///         transform.rotation *= Rot2::degrees(5.0);
///     }
/// }
/// ```
///
/// See the repository examples:
/// - [`ui_transform`](https://github.com/bevyengine/bevy/blob/latest/examples/ui/ui_transform.rs)
/// - [`animated_ui`](https://github.com/bevyengine/bevy/blob/latest/examples/animation/animated_ui.rs)
/// - [`overflow_transform`](https://github.com/bevyengine/bevy/blob/latest/examples/ui/scroll_and_overflow/overflow_transform.rs)
/// - [`ui_drag_and_drop`](https://github.com/bevyengine/bevy/blob/latest/examples/ui/ui_drag_and_drop.rs)
#[derive(Component, Debug, PartialEq, Clone, Copy, Reflect)]
#[reflect(Component, Default, PartialEq, Debug, Clone)]
#[cfg_attr(
    feature = "serialize",
    derive(serde::Serialize, serde::Deserialize),
    reflect(Serialize, Deserialize)
)]
#[require(UiGlobalTransform)]
pub struct UiTransform {
    /// Post-layout translation relative to the node's center.
    ///
    /// `+x` moves right and `+y` moves down. [`Val::Px`] values are scaled by
    /// the target scale factor (and [`UiScale`](crate::UiScale)). [`Val::Percent`] values resolve
    /// against the node's own computed width and height. For [`GhostNode`](crate::GhostNode),
    /// percentages resolve against its nearest non-ghost ancestor's size, or the viewport size for a
    /// root `GhostNode`. Non-evaluable keywords like [`Val::Auto`] resolve to `0.0`.
    pub translation: Val2,
    /// Non-uniform 2D scale factor applied around the node's center before rotation.
    ///
    /// Negative values reflect the node along that axis. Setting either component to `0.0`
    /// prevents picking and causes clipping nodes to mark descendants
    /// as [`CalculatedClip::FullyClipped`](crate::CalculatedClip::FullyClipped).
    pub scale: Vec2,
    /// 2D rotation around the node's center.
    ///
    /// Positive angles rotate the node clockwise.
    pub rotation: Rot2,
}

impl UiTransform {
    /// An identity [`UiTransform`] with no translation, unit scale (`Vec2::ONE`), and no rotation.
    pub const IDENTITY: Self = Self {
        translation: Val2::ZERO,
        scale: Vec2::ONE,
        rotation: Rot2::IDENTITY,
    };

    /// Creates a [`UiTransform`] representing a clockwise 2D rotation around the node's center.
    pub const fn from_rotation(rotation: Rot2) -> Self {
        Self {
            rotation,
            ..Self::IDENTITY
        }
    }

    /// Creates a [`UiTransform`] representing a responsive 2D translation.
    pub const fn from_translation(translation: Val2) -> Self {
        Self {
            translation,
            ..Self::IDENTITY
        }
    }

    /// Creates a [`UiTransform`] representing a 2D scaling around the node's center.
    pub const fn from_scale(scale: Vec2) -> Self {
        Self {
            scale,
            ..Self::IDENTITY
        }
    }

    /// Creates a [`UiTransform`] with translation `(x, y)`.
    pub const fn from_xy(x: Val, y: Val) -> Self {
        Self {
            translation: Val2::new(x, y),
            ..Self::IDENTITY
        }
    }

    /// Resolves [`translation`](Self::translation) into physical pixels using `context` and a
    /// physical `base_size` (for [`Val::Percent`]), and returns the local [`Affine2`] composed in
    /// scale → rotate → translate (`T * R * S`) order.
    pub fn compute_affine(&self, context: &ValContext, base_size: Vec2) -> Affine2 {
        Affine2::from_mat2_translation(
            Mat2::from(self.rotation) * Mat2::from_diagonal(self.scale),
            self.translation.resolve(context, base_size),
        )
    }
}

impl Default for UiTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// Absolute 2D affine transform for UI nodes, managed by Bevy.
///
/// # Updates and Timing
///
/// `UiGlobalTransform` is automatically inserted whenever [`UiTransform`] is inserted and is
/// updated from [`UiTransform`], [`Node`](crate::Node) layout, and
/// [`ScrollPosition`](crate::ScrollPosition) by
/// [`update_computed_nodes`](crate::update_computed_nodes) in
/// [`UiSystems::Layout`](crate::UiSystems::Layout) during [`PostUpdate`](bevy_app::PostUpdate).
/// Unreachable UI nodes are reset to [`UiGlobalTransform::default`] by
/// [`ui_layout_system`](crate::ui_layout_system).
///
/// Modify [`UiTransform`] or layout properties on [`Node`](crate::Node) instead of changing `UiGlobalTransform`.
///
/// To hit-test or convert viewport points into node space, see
/// [`ComputedNode::contains_point`](crate::ComputedNode::contains_point) and
/// [`ComputedNode::normalize_point`](crate::ComputedNode::normalize_point).
#[derive(Component, Debug, PartialEq, Clone, Copy, Reflect, Deref)]
#[reflect(Component, Default, PartialEq, Debug, Clone)]
#[cfg_attr(
    feature = "serialize",
    derive(serde::Serialize, serde::Deserialize),
    reflect(Serialize, Deserialize)
)]
pub struct UiGlobalTransform(Affine2);

impl Default for UiGlobalTransform {
    fn default() -> Self {
        Self(Affine2::IDENTITY)
    }
}

impl UiGlobalTransform {
    /// Returns the inverse [`Affine2`] if the transform is invertible (non-zero determinant),
    /// or `None` otherwise (for example, when a node or ancestor has a zero scale component).
    #[inline]
    pub fn try_inverse(&self) -> Option<Affine2> {
        (self.matrix2.determinant() != 0.).then_some(self.inverse())
    }

    /// Creates a [`UiGlobalTransform`] from a 2D `translation` in physical pixels.
    #[inline]
    pub fn from_translation(translation: Vec2) -> Self {
        Self(Affine2::from_translation(translation))
    }

    /// Creates a [`UiGlobalTransform`] from a 2D translation `(x, y)` in physical pixels.
    #[inline]
    pub fn from_xy(x: f32, y: f32) -> Self {
        Self::from_translation(Vec2::new(x, y))
    }

    /// Creates a [`UiGlobalTransform`] from a clockwise 2D `rotation`.
    #[inline]
    pub fn from_rotation(rotation: Rot2) -> Self {
        Self(Affine2::from_mat2(rotation.into()))
    }

    /// Creates a [`UiGlobalTransform`] from a 2D `scale`.
    #[inline]
    pub fn from_scale(scale: Vec2) -> Self {
        Self(Affine2::from_scale(scale))
    }

    /// Extracts `(scale, angle, translation)` from this transform.
    ///
    /// `angle` is in radians (clockwise in UI coordinates where `+y` points down), and
    /// `translation` is in physical pixels. The transform is expected to be non-degenerate and
    /// without shearing, or the output will be invalid.
    #[inline]
    pub fn to_scale_angle_translation(&self) -> (Vec2, f32, Vec2) {
        self.0.to_scale_angle_translation()
    }

    /// Returns the underlying [`Affine2`].
    #[inline]
    pub fn affine(&self) -> Affine2 {
        self.0
    }
}

impl From<Affine2> for UiGlobalTransform {
    fn from(value: Affine2) -> Self {
        Self(value)
    }
}

impl From<UiGlobalTransform> for Affine2 {
    fn from(value: UiGlobalTransform) -> Self {
        value.0
    }
}

impl From<&UiGlobalTransform> for Affine2 {
    fn from(value: &UiGlobalTransform) -> Self {
        value.0
    }
}

impl Mul for UiGlobalTransform {
    type Output = Self;

    #[inline]
    fn mul(self, value: Self) -> Self::Output {
        Self(self.0 * value.0)
    }
}

impl Mul<Affine2> for UiGlobalTransform {
    type Output = Affine2;

    #[inline]
    fn mul(self, affine2: Affine2) -> Self::Output {
        self.0 * affine2
    }
}

impl Mul<UiGlobalTransform> for Affine2 {
    type Output = Affine2;

    #[inline]
    fn mul(self, transform: UiGlobalTransform) -> Self::Output {
        self * transform.0
    }
}

impl Mul<Vec2> for UiGlobalTransform {
    type Output = Vec2;

    #[inline]
    fn mul(self, value: Vec2) -> Vec2 {
        self.transform_point2(value)
    }
}
