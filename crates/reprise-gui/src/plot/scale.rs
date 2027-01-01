//! Scale trait 与 PlotValue（移植自 gpui-base plot/scale.rs，Apache-2.0）。
//! 仅保留 f32/f64（未移植 ordinal/point/band 与 rust_decimal）。

use num_traits::{Num, ToPrimitive};

/// A number a [`ScaleLinear`] can place: `f32` and `f64`.
///
/// Sealed: integer types are left out on purpose, because a linear scale
/// divides values and integer division would truncate every position.
pub trait PlotValue: sealed::Sealed + Copy + PartialOrd + Num + ToPrimitive + 'static {}

impl PlotValue for f32 {}
impl PlotValue for f64 {}

pub trait Scale<T> {
    /// Get the tick of the scale.
    fn tick(&self, value: &T) -> Option<f32>;

    /// The index of the domain value whose position is nearest `tick`; `0` for
    /// an empty domain or a scale without discrete positions.
    fn nearest_index(&self, _tick: f32) -> usize {
        0
    }
}

/// Keeps [`PlotValue`] closed to the types it lists.
pub(crate) mod sealed {
    pub trait Sealed {}

    impl Sealed for f32 {}
    impl Sealed for f64 {}
}
