#[cfg(test)]
macro_rules! assert_approx_eq {
    ($x:expr, $y:expr, $d:expr) => {
        assert!(!f32::is_nan($x));
        assert!(!f32::is_nan($y));
        if ($x - $y).abs() >= $d {
            panic!(
                "assertion failed: `(left !== right)` \
                 (left: `{}`, right: `{}`, tolerance: `{}`)",
                $x, $y, $d
            );
        }
    };

    ($x:expr, $y:expr, $d:expr, $msg:expr) => {
        assert!(!f32::is_nan($x));
        assert!(!f32::is_nan($y));
        if ($x - $y).abs() >= $d {
            panic!(
                "assertion failed: `(left !== right)` \
                 (left: `{}`, right: `{}`, tolerance: `{}`). {}",
                $x, $y, $d, $msg
            );
        }
    };
}

#[cfg(test)]
pub(crate) use assert_approx_eq;

#[cfg(test)]
pub(crate) fn assert_mat3_approx_eq(a: bevy_math::Mat3, b: bevy_math::Mat3, tolerance: f32) {
    for col in 0..3 {
        for row in 0..3 {
            assert_approx_eq!(
                a.col(col)[row],
                b.col(col)[row],
                tolerance,
                alloc::format!("matrices differ at column {col}, row {row}: {a} != {b}")
            );
        }
    }
}

// Testing Ease trait is implemented fine for colours
#[cfg(test)]
mod test {
    #[test]
    pub fn colour_spaces_ease_properly() {
        use crate::Gray;
        use crate::{Laba, LinearRgba, Oklaba, Srgba, Xyza};
        use bevy_curve::{Curve, Ease, EaseFunction, EasingCurve};

        use bevy_math::StableInterpolate;

        fn linear_ease<T>()
        where
            T: Ease + Gray + Clone + PartialEq + std::fmt::Debug + StableInterpolate,
        {
            let curve = EasingCurve::<T>::new(T::BLACK, T::WHITE, EaseFunction::Linear);
            assert_eq!(
                curve.sample_clamped(0.5),
                T::BLACK.interpolate_stable(&T::WHITE, 0.5)
            );

            assert_eq!(
                curve.sample_clamped(0.2),
                T::BLACK.interpolate_stable(&T::WHITE, 0.2)
            );

            assert_eq!(
                curve.sample_clamped(0.8),
                T::BLACK.interpolate_stable(&T::WHITE, 0.8)
            );
        }

        // testing for each linear colour space

        linear_ease::<Laba>();
        linear_ease::<LinearRgba>();
        linear_ease::<Oklaba>();
        linear_ease::<Srgba>();
        linear_ease::<Xyza>();
    }
}
