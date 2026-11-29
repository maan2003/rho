//! The chart's picture as marks in its own space, and the Blitz widget
//! that paints them. `x` runs 0..=1 left to right across the window the
//! chart covers and `y` 0..=1 down from its top, as
//! `rho_agents_client::usage` reduces every series; the widget scales them
//! to the pixels it is laid out at, so a resize repaints and reduces
//! nothing.

use std::sync::Arc;

use anyrender::{AntiAliasing, PaintScene as _, Scene};
use blitz_dom::Widget;
use blitz_dom::node::{ComputedStyles, TextInk};
use kurbo::{Affine, BezPath, Rect, Stroke};
use peniko::color::{AlphaColor, Oklch};
use peniko::{Color, Fill};
use rho_agents_client::usage::{ChartPoint, pchip_slopes};

/// One thing the picture draws.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Mark {
    /// A faint rule across the picture at this `y`.
    Row(f32),
    /// A faint rule down the picture at this `x`: a midnight.
    Column(f32),
    /// A series, smoothed through its points; one point is a square dot.
    Line {
        points: Vec<ChartPoint>,
        color: Color,
    },
    /// A band filled inside `outline`.
    Area {
        outline: Vec<ChartPoint>,
        color: Color,
    },
}

/// The grid: rho's quiet (`text.muted`) at 22%.
fn grid() -> Color {
    AlphaColor::<Oklch>::new([0.56, 0.012, 110.0, 0.22]).convert()
}

const LINE_WIDTH: f64 = 2.0;
/// The side of the square a series of one point is drawn as.
const DOT: f64 = 4.0;

/// Paints `marks` at whatever size the picture is laid out at.
pub(crate) struct Picture {
    marks: Vec<Mark>,
}

impl Picture {
    pub(crate) fn new(marks: Vec<Mark>) -> Self {
        Self { marks }
    }
}

fn path(points: &[ChartPoint], width: f64, height: f64, close: bool) -> BezPath {
    let mut path = BezPath::new();
    for (index, (x, y)) in points.iter().enumerate() {
        let at = (f64::from(*x) * width, f64::from(*y) * height);
        if index == 0 {
            path.move_to(at);
        } else {
            path.line_to(at);
        }
    }
    if close {
        path.close_path();
    }
    path
}

/// A series in pixels, smoothed through its points, at most one point to
/// a column of `scale` pixels, as rho-gui drew it: the last one in it stands.
fn curve(points: &[ChartPoint], width: f64, height: f64, scale: f64) -> BezPath {
    let points = points
        .iter()
        .map(|(x, y)| (f64::from(*x) * width, f64::from(*y) * height))
        .fold(Vec::<(f64, f64)>::new(), |mut points, point| {
            match points.last_mut() {
                Some(previous) if (point.0 / scale).floor() <= (previous.0 / scale).floor() => {
                    *previous = point
                }
                _ => points.push(point),
            }
            points
        });
    let mut path = BezPath::new();
    let Some(&first) = points.first() else {
        return path;
    };
    path.move_to(first);
    if points.len() < 3 {
        for &point in &points[1..] {
            path.line_to(point);
        }
        return path;
    }
    let xs: Vec<f64> = points.iter().map(|point| point.0).collect();
    let ys: Vec<f64> = points.iter().map(|point| point.1).collect();
    let slopes = pchip_slopes(&xs, &ys);
    for index in 0..points.len() - 1 {
        let step = xs[index + 1] - xs[index];
        path.curve_to(
            (
                xs[index] + step / 3.0,
                ys[index] + slopes[index] * step / 3.0,
            ),
            (
                xs[index + 1] - step / 3.0,
                ys[index + 1] - slopes[index + 1] * step / 3.0,
            ),
            points[index + 1],
        );
    }
    path
}

impl Widget for Picture {
    fn paint(
        &mut self,
        _render_ctx: &mut dyn anyrender::RenderContext,
        _styles: &ComputedStyles,
        _ink: &dyn TextInk,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Arc<Scene> {
        let mut scene = Scene::new();
        let (width, height) = (f64::from(width), f64::from(height));
        let hairline = Stroke::new(scale.max(1.0));
        let grid = grid();
        let line = Stroke::new(LINE_WIDTH * scale);
        for mark in &self.marks {
            match mark {
                Mark::Row(y) => {
                    let y = (f64::from(*y) * height).clamp(0.5, height - 0.5);
                    let mut rule = BezPath::new();
                    rule.move_to((0.0, y));
                    rule.line_to((width, y));
                    scene.stroke(
                        &hairline,
                        Affine::IDENTITY,
                        grid,
                        None,
                        &rule,
                        AntiAliasing::Enabled,
                    );
                }
                Mark::Column(x) => {
                    let x = (f64::from(*x) * width).clamp(0.5, width - 0.5);
                    let mut rule = BezPath::new();
                    rule.move_to((x, 0.0));
                    rule.line_to((x, height));
                    scene.stroke(
                        &hairline,
                        Affine::IDENTITY,
                        grid,
                        None,
                        &rule,
                        AntiAliasing::Enabled,
                    );
                }
                Mark::Line { points, color } => match points.as_slice() {
                    [] => {}
                    [(x, y)] => {
                        // Kept whole inside the picture, as a point on its
                        // edge is.
                        let side = DOT * scale;
                        let left = (f64::from(*x) * width - side / 2.0).clamp(0.0, width - side);
                        let top = (f64::from(*y) * height - side / 2.0).clamp(0.0, height - side);
                        scene.fill(
                            Fill::NonZero,
                            Affine::IDENTITY,
                            *color,
                            None,
                            &Rect::new(left, top, left + side, top + side),
                            AntiAliasing::Enabled,
                        );
                    }
                    points => {
                        scene.stroke(
                            &line,
                            Affine::IDENTITY,
                            *color,
                            None,
                            &curve(points, width, height, scale),
                            AntiAliasing::Enabled,
                        );
                    }
                },
                Mark::Area { outline, color } => {
                    let path = path(outline, width, height, true);
                    scene.fill(
                        Fill::NonZero,
                        Affine::IDENTITY,
                        *color,
                        None,
                        &path,
                        AntiAliasing::Enabled,
                    );
                }
            }
        }
        Arc::new(scene)
    }
}
