//! 图表绘图原语（移植自 longbridge/gpui-kit 的 gpui-base plot 模块，Apache-2.0）。
//!
//! 仅移植统计页所需子集：`ScaleLinear`、`Curve`、`Line`、`Area`、`PathCache`。
//! 未移植：Plot trait/element、hover/appear 动效（依赖 crate::{Spring, motion}）、
//! Grid/Axis/Label、其余形状（Bar/Pie/Arc/Sankey/Stack）。
//! 源码：https://github.com/longbridge/gpui-kit（crates/base/src/plot）。

use std::hash::{DefaultHasher, Hash, Hasher};

use gpui::{Path, Pixels, Point};

pub mod scale;
pub mod shape;

pub use scale::{PlotValue, Scale};
mod linear;
pub use linear::ScaleLinear;

/// How a [`shape::Line`] or [`shape::Area`] connects its points,
/// like d3's curve factories.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub enum Curve {
    /// A smooth curve through every point (`d3.curveNatural`).
    #[default]
    Natural,
    /// Straight segments between points (`d3.curveLinear`).
    Linear,
    /// A step that holds each value until the next point (`d3.curveStepAfter`).
    StepAfter,
}

pub fn origin_point<T>(x: T, y: T, origin: Point<T>) -> Point<T>
where
    T: Default + Clone + std::fmt::Debug + PartialEq + std::ops::Add<Output = T>,
{
    Point::new(x, y) + origin
}

/// A tessellated path reused across frames while its shape is unchanged.
///
/// The vertices only depend on the projected points relative to the chart's
/// origin: a path is built once per shape key, and reused while the key and
/// the origin stay the same.
#[derive(Default)]
pub struct PathCache {
    key: Option<u64>,
    /// Built relative to a zero origin.
    path: Option<Path>,
}

impl PathCache {
    /// The path for `key` at `origin`. `build` runs only when the key or the
    /// origin differs from the last call's; it must build at `origin`.
    ///
    /// A finished [`Path`] can no longer be moved, so a path is reused only
    /// while the shape stays at the same origin.
    pub fn get(
        &mut self,
        key: u64,
        origin: Point<Pixels>,
        build: impl FnOnce() -> Option<Path>,
    ) -> Option<Path> {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        origin.x.as_f32().to_bits().hash(&mut hasher);
        origin.y.as_f32().to_bits().hash(&mut hasher);
        let key = hasher.finish();
        if self.key != Some(key) {
            self.path = build();
            self.key = Some(key);
        }
        self.path.clone()
    }
}

/// Accumulates the inputs a cached path depends on, then finishes to a key.
pub struct ShapeKey(DefaultHasher);

impl ShapeKey {
    pub fn new(extra: impl Hash) -> Self {
        let mut hasher = DefaultHasher::new();
        extra.hash(&mut hasher);
        Self(hasher)
    }

    pub fn point(&mut self, point: Point<Pixels>) -> &mut Self {
        point.x.as_f32().to_bits().hash(&mut self.0);
        point.y.as_f32().to_bits().hash(&mut self.0);
        self
    }

    pub fn f32(&mut self, value: f32) -> &mut Self {
        value.to_bits().hash(&mut self.0);
        self
    }

    pub fn finish(&self) -> u64 {
        self.0.finish()
    }
}
