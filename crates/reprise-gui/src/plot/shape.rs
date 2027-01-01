//! Shape 模块入口（移植自 gpui-base plot/shape.rs，Apache-2.0）。
//! 仅移植 Line/Area；step_after_vertices 供两者共用。

use gpui::{Point, Pixels};

mod area;
mod line;

pub use area::Area;
pub use line::Line;

/// The vertices of a step-after curve through `points`, d3's
/// `curveStepAfter`: each step holds the previous value to the next x, then
/// turns to the next value. The last point is included - its turn is the only
/// place the last value is drawn.
pub(crate) fn step_after_vertices(points: &[Point<Pixels>]) -> Vec<Point<Pixels>> {
    let Some((&first, rest)) = points.split_first() else {
        return Vec::new();
    };
    let mut vertices = Vec::with_capacity(points.len() * 2 - 1);
    vertices.push(first);
    let mut previous = first;
    for &point in rest {
        vertices.push(Point::new(point.x, previous.y));
        vertices.push(point);
        previous = point;
    }
    vertices
}
