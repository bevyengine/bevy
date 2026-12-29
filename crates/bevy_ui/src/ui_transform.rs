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
    /// Translate the node along the x-axis.
    /// `Val::Percent` values are resolved based on the computed width of the Ui Node.
    /// `Val::Auto` is resolved to `0.`.
    pub x: Val,
    /// Translate the node along the y-axis.
    /// `Val::Percent` values are resolved based on the computed height of the UI Node.
    /// `Val::Auto` is resolved to `0.`.
    pub y: Val,
}

impl Val2 {
    pub const ZERO: Self = Self {
        x: Val::ZERO,
        y: Val::ZERO,
    };

    /// Creates a new [`Val2`]
    pub const fn new(x: Val, y: Val) -> Self {
        Self { x, y }
    }

    /// Creates a new [`Val2`] where both components are the same value
    pub const fn all(val: Val) -> Self {
        Self::new(val, val)
    }

    /// Creates a new [`Val2`] where both components are in logical pixels
    pub fn px<X: ValNum, Y: ValNum>(x: X, y: Y) -> Self {
        Self::new(Val::Px(x.val_num_f32()), Val::Px(y.val_num_f32()))
    }

    /// Creates a new [`Val2`] where both components are percentage values
    pub fn percent<X: ValNum, Y: ValNum>(x: X, y: Y) -> Self {
        Self::new(Val::Percent(x.val_num_f32()), Val::Percent(y.val_num_f32()))
    }

    /// Resolves this [`Val2`] from the given context and `base_size`.
    ///
    /// Component values of [`Val::Auto`] are resolved to 0.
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

/// Relative 2D transform for UI nodes
///
/// [`UiGlobalTransform`] is automatically inserted whenever [`UiTransform`] is inserted.
#[derive(Component, Debug, PartialEq, Clone, Copy, Reflect)]
#[reflect(Component, Default, PartialEq, Debug, Clone)]
#[cfg_attr(
    feature = "serialize",
    derive(serde::Serialize, serde::Deserialize),
    reflect(Serialize, Deserialize)
)]
#[require(UiGlobalTransform)]
pub struct UiTransform {
    /// Translate the node.
    pub translation: Val2,
    /// Scale the node. A negative value reflects the node in that axis.
    pub scale: Vec2,
    /// Rotate the node clockwise.
    pub rotation: Rot2,
}

impl UiTransform {
    pub const IDENTITY: Self = Self {
        translation: Val2::ZERO,
        scale: Vec2::ONE,
        rotation: Rot2::IDENTITY,
    };

    /// Creates a UI transform representing a rotation.
    pub const fn from_rotation(rotation: Rot2) -> Self {
        Self {
            rotation,
            ..Self::IDENTITY
        }
    }

    /// Creates a UI transform representing a responsive translation.
    pub const fn from_translation(translation: Val2) -> Self {
        Self {
            translation,
            ..Self::IDENTITY
        }
    }

    /// Creates a UI transform representing a scaling.
    pub const fn from_scale(scale: Vec2) -> Self {
        Self {
            scale,
            ..Self::IDENTITY
        }
    }

    /// Create a new UI transform at the position `(x, y)`
    pub const fn from_xy(x: Val, y: Val) -> Self {
        Self {
            translation: Val2::new(x, y),
            ..Self::IDENTITY
        }
    }

    /// Resolves the translation from the given context and `base_size`
    /// and returns a 2d affine transform from the resolved translation, and the `UiTransform`'s rotation, and scale.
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

/// Absolute 2D transform for UI nodes
///
/// [`UiGlobalTransform`]s are updated from [`UiTransform`] and [`Node`](crate::ui_node::Node)
///  in [`ui_layout_system`](crate::layout::ui_layout_system)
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
    /// If the transform is invertible returns its inverse.
    /// Otherwise returns `None`.
    #[inline]
    pub fn try_inverse(&self) -> Option<Affine2> {
        (self.matrix2.determinant() != 0.).then_some(self.inverse())
    }

    /// Creates a `UiGlobalTransform` from the given 2D translation.
    #[inline]
    pub fn from_translation(translation: Vec2) -> Self {
        Self(Affine2::from_translation(translation))
    }

    /// Creates a `UiGlobalTransform` from the given 2D translation.
    #[inline]
    pub fn from_xy(x: f32, y: f32) -> Self {
        Self::from_translation(Vec2::new(x, y))
    }

    /// Creates a `UiGlobalTransform` from the given rotation.
    #[inline]
    pub fn from_rotation(rotation: Rot2) -> Self {
        Self(Affine2::from_mat2(rotation.into()))
    }

    /// Creates a `UiGlobalTransform` from the given scaling.
    #[inline]
    pub fn from_scale(scale: Vec2) -> Self {
        Self(Affine2::from_scale(scale))
    }

    /// Extracts scale, angle and translation from self.
    /// The transform is expected to be non-degenerate and without shearing, or the output will be invalid.
    #[inline]
    pub fn to_scale_angle_translation(&self) -> (Vec2, f32, Vec2) {
        self.0.to_scale_angle_translation()
    }

    /// Returns the transform as an [`Affine2`]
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
