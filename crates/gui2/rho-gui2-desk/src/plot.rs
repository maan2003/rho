//! The chart's picture as marks in its own space, and the Blitz widget
//! that paints them. `x` runs 0..=1 left to right across the window the
//! chart covers and `y` 0..=1 down from its top, as
//! `rho_agents_client::usage` reduces every series; the widget scales them
//! to the pixels it is laid out at, so a resize repaints and reduces
//! nothing.

use anyrender::{AntiAliasing, PaintScene as _, Scene};
use blitz_dom::Widget;
use blitz_dom::node::ComputedStyles;
use kurbo::{Affine, BezPath, Circle, Stroke};
use peniko::{Color, Fill};
use rho_agents_client::usage::ChartPoint;

/// One thing the picture draws.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Mark {
    /// A faint rule across the picture at this `y`.
    Row(f32),
    /// A faint rule down the picture at this `x`: a midnight.
    Column(f32),
    /// A series, straight from point to point; one point is a dot.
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

/// The grid: rho's quiet, faint.
const GRID: Color = Color::from_rgba8(140, 145, 130, 56);
const LINE_WIDTH: f64 = 2.0;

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

impl Widget for Picture {
    fn paint(
        &mut self,
        _render_ctx: &mut dyn anyrender::RenderContext,
        _styles: &ComputedStyles,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Scene {
        let mut scene = Scene::new();
        let (width, height) = (f64::from(width), f64::from(height));
        let hairline = Stroke::new(scale.max(1.0));
        let line = Stroke::new(LINE_WIDTH * scale)
            .with_join(kurbo::Join::Round)
            .with_caps(kurbo::Cap::Round);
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
                        GRID,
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
                        GRID,
                        None,
                        &rule,
                        AntiAliasing::Enabled,
                    );
                }
                Mark::Line { points, color } => match points.as_slice() {
                    [] => {}
                    [(x, y)] => {
                        let dot = Circle::new(
                            (f64::from(*x) * width, f64::from(*y) * height),
                            LINE_WIDTH * scale,
                        );
                        scene.fill(
                            Fill::NonZero,
                            Affine::IDENTITY,
                            *color,
                            None,
                            &dot,
                            AntiAliasing::Enabled,
                        );
                    }
                    points => {
                        let path = path(points, width, height, false);
                        scene.stroke(
                            &line,
                            Affine::IDENTITY,
                            *color,
                            None,
                            &path,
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
        scene
    }
}
