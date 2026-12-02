//! rho's scroll marks (`--rho-scroll-marks`): a chevron outside a scroll
//! container's edge while its content goes on past that edge.

use std::sync::Arc;

use anyrender::Scene;
use anyrender::recording::RenderCommand;
use anyrender::types::Paint;
use blitz_dom::{DocumentConfig, ScrollBehavior};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_paint::paint_scene;
use blitz_traits::shell::{ColorScheme, Viewport};
use kurbo::Shape as _;
use peniko::Color;

const MARK: Color = Color::from_rgb8(1, 2, 3);

/// A box from x = 100 to 300, 50px high, scrolling sideways over 600px of
/// content, with marks 12px outside its edges.
fn doc(marks: &str) -> HtmlDocument {
    doc_holding(marks, "<div style='width: 600px; height: 50px'></div>")
}

/// The box of [`doc`], holding `content`.
fn doc_holding(marks: &str, content: &str) -> HtmlDocument {
    let html = format!(
        "<!DOCTYPE html><html><body style='margin: 0'>\
         <div id=s style='margin-left: 100px; width: 200px; height: 50px; overflow-x: auto; \
         overflow-y: hidden; scrollbar-color: rgb(1, 2, 3) transparent; {marks}'>\
         {content}</div></body></html>"
    );
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(Viewport::new(600, 400, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve(0.0);
    doc
}

/// The scene drawn with the box scrolled to `scroll_x`.
fn scrolled(doc: &mut HtmlDocument, scroll_x: f64) -> Scene {
    let s = doc.query_selector("#s").unwrap().unwrap();
    std::ops::DerefMut::deref_mut(doc).scroll_to(s, scroll_x, 0.0, ScrollBehavior::Instant);
    doc.resolve(0.0);
    let mut scene = Scene::default();
    paint_scene(&mut scene, doc, 1.0, 600, 400, 0, 0);
    scene
}

/// The left and right edges of each chevron drawn, left to right.
fn marks(doc: &mut HtmlDocument, scroll_x: f64) -> Vec<(f64, f64)> {
    let scene = scrolled(doc, scroll_x);
    let mut marks: Vec<(f64, f64)> = scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Stroke(stroke)
                if matches!(stroke.brush, Paint::Solid(color) if color.to_rgba8() == MARK.to_rgba8()) =>
            {
                let bounds = (stroke.transform * stroke.shape.clone()).bounding_box();
                Some((bounds.x0, bounds.x1))
            }
            _ => None,
        })
        .collect();
    marks.sort_by(|a, b| a.0.total_cmp(&b.0));
    marks
}

#[test]
fn a_mark_shows_on_each_side_that_the_content_goes_on_past() {
    let mut doc = doc("--rho-scroll-marks: 12px");
    // At the start: content goes on past the right edge only. The chevron
    // starts 12px out from x = 300 and is 4px deep.
    assert_eq!(marks(&mut doc, 0.0), [(312.0, 316.0)]);
    // In the middle: both.
    assert_eq!(marks(&mut doc, 200.0), [(84.0, 88.0), (312.0, 316.0)]);
    // At the end (600 - 200): the left only.
    assert_eq!(marks(&mut doc, 400.0), [(84.0, 88.0)]);
}

/// The property is inherited, but only a scroll container scrolls: a box
/// inside it whose content goes past its own edge, as an image hanging
/// into the next column of rho's strip does, shows no mark.
#[test]
fn a_box_overflowing_inside_the_container_shows_no_mark() {
    let mut doc = doc_holding(
        "--rho-scroll-marks: 12px",
        "<div style='width: 100px'><div style='width: 180px; height: 50px'></div></div>",
    );
    assert_eq!(marks(&mut doc, 0.0), []);
}

#[test]
fn without_the_property_no_mark_shows() {
    let mut doc = doc("");
    assert_eq!(marks(&mut doc, 200.0), []);
}

/// The bounds of each bar drawn, in the mark's colour at half its alpha, left to right.
fn bars(doc: &mut HtmlDocument, scroll_x: f64) -> Vec<(f64, f64, f64, f64)> {
    let scene = scrolled(doc, scroll_x);
    let mut bars: Vec<(f64, f64, f64, f64)> = scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(fill)
                if matches!(fill.brush, Paint::Solid(color) if color.to_rgba8() == MARK.multiply_alpha(0.5).to_rgba8()) =>
            {
                let bounds = (fill.transform * fill.shape.clone()).bounding_box();
                Some((bounds.x0, bounds.x1, bounds.y0, bounds.y1))
            }
            _ => None,
        })
        .collect();
    bars.sort_by(|a, b| a.0.total_cmp(&b.0));
    bars
}

#[test]
fn a_taller_mark_is_as_deep_as_half_its_height_with_a_bar_the_boxs_height() {
    let mut doc = doc("--rho-scroll-marks: 8px 20px");
    // The chevrons' backs 8px out from x = 100 and 300, each 10px deep.
    assert_eq!(marks(&mut doc, 200.0), [(82.0, 92.0), (308.0, 318.0)]);
    // Each bar halfway to its chevron, 2px wide (a tenth of the height), as tall as the box.
    assert_eq!(
        bars(&mut doc, 200.0),
        [(95.0, 97.0, 0.0, 50.0), (303.0, 305.0, 0.0, 50.0)]
    );
    // At the start, the right pair only.
    assert_eq!(marks(&mut doc, 0.0), [(308.0, 318.0)]);
    assert_eq!(bars(&mut doc, 0.0), [(303.0, 305.0, 0.0, 50.0)]);
}

#[test]
fn a_third_length_moves_only_the_left_chevron_clear_of_gutter_bars() {
    let mut doc = doc("--rho-scroll-marks: 10px 18px 21px");
    // Left chevron sits 21px left of x = 100 (70..79); right stays at 10px (310..319).
    assert_eq!(marks(&mut doc, 200.0), [(70.0, 79.0), (310.0, 319.0)]);
    // Both edge bars stay 5px outside the box's text edges.
    let left_bar_x = (bars(&mut doc, 200.0)[0].0 + bars(&mut doc, 200.0)[0].1) / 2.0;
    let right_bar_x = (bars(&mut doc, 200.0)[1].0 + bars(&mut doc, 200.0)[1].1) / 2.0;
    assert!((left_bar_x - 95.0).abs() < 0.01);
    assert!((right_bar_x - 305.0).abs() < 0.01);
}
