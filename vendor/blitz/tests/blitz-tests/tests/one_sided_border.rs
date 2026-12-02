//! A border on one side of a box with rounded corners: the corners belong
//! to that side whole, and the edge is drawn.

use std::sync::Arc;

use anyrender::Scene;
use anyrender::recording::RenderCommand;
use anyrender::types::Paint;
use blitz_dom::DocumentConfig;
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_paint::paint_scene;
use blitz_traits::shell::{ColorScheme, Viewport};
use kurbo::Shape as _;
use peniko::Color;

const BAR: Color = Color::from_rgb8(1, 2, 3);

/// The bounds of what is filled in the bar's colour, for a box from x = 100, 200px wide and
/// 50px high, with a 2px left border and corners of `radius`.
fn bar(radius: &str) -> Vec<(f64, f64, f64, f64)> {
    let html = format!(
        "<!DOCTYPE html><html><body style='margin: 0'><div style='margin-left: 100px; \
         width: 200px; height: 50px; border-left: 2px solid rgb(1, 2, 3); \
         border-radius: {radius}'></div></body></html>"
    );
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(Viewport::new(800, 400, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve(0.0);
    let mut scene = Scene::default();
    paint_scene(&mut scene, &mut doc, 1.0, 800, 400, 0, 0);
    scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(fill)
                if matches!(fill.brush, Paint::Solid(color) if color.to_rgba8() == BAR.to_rgba8()) =>
            {
                let b = (fill.transform * fill.shape.clone()).bounding_box();
                Some((b.x0, b.x1, b.y0, b.y1))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_left_border_alone_is_drawn_with_rounded_corners_too() {
    assert_eq!(bar("0px"), [(100.0, 102.0, 0.0, 50.0)]);
    let rounded = bar("3px");
    assert_eq!(rounded.len(), 1, "{rounded:?}");
    let (x0, x1, y0, y1) = rounded[0];
    // The bar curves into its corners, within the box's left 3px.
    assert!(x0 == 100.0 && x1 > 101.0 && x1 <= 103.0, "{rounded:?}");
    assert!(y0 == 0.0 && y1 == 50.0, "{rounded:?}");
}
