//! rho's column pips (`--rho-column-pips`): a dash under a strip of columns for each of
//! its columns, those in view in the thumb colour, while the strip scrolls sideways; and
//! rho's `--rho-background-columns`, a background reaching across a child's columns.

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

const ACTIVE: Color = Color::from_rgb8(1, 2, 3);
const IDLE: Color = Color::from_rgb8(4, 5, 6);
const WASH: Color = Color::from_rgb8(7, 8, 9);

/// `lines` lines 20px high, each a 100px box.
fn lines(count: usize) -> String {
    "<div style='height: 20px'></div>".repeat(count)
}

/// A strip from x = 100 to 520, 100px high, of columns 200px wide and 20px apart, holding
/// `content`, with `style` on it: 25 lines are 5 columns, scrolling from 0 to 660.
fn strip(style: &str, content: &str) -> HtmlDocument {
    page(&format!(
        "<div id=s style='margin-left: 100px; width: 420px; height: 100px; column-width: 200px; \
         column-gap: 20px; overflow-x: auto; overflow-y: hidden; \
         scrollbar-color: rgb(1, 2, 3) rgb(4, 5, 6); {style}'>{content}</div>"
    ))
}

fn page(body: &str) -> HtmlDocument {
    let html = format!("<!DOCTYPE html><html><body style='margin: 0'>{body}</body></html>");
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(Viewport::new(800, 400, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve(0.0);
    doc
}

/// The scene drawn with `#s` scrolled to `scroll_x`.
fn scrolled(doc: &mut HtmlDocument, scroll_x: f64) -> Scene {
    let s = doc.query_selector("#s").unwrap().unwrap();
    std::ops::DerefMut::deref_mut(doc).scroll_to(s, scroll_x, 0.0, ScrollBehavior::Instant);
    doc.resolve(0.0);
    let mut scene = Scene::default();
    paint_scene(&mut scene, doc, 1.0, 800, 400, 0, 0);
    scene
}

/// The bounds of each fill in one of `colors`, left to right, with whether it is the first.
fn fills(scene: &Scene, colors: &[Color]) -> Vec<(bool, (f64, f64, f64, f64))> {
    let mut fills: Vec<_> = scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(fill) => {
                let Paint::Solid(color) = fill.brush else {
                    return None;
                };
                let which = colors
                    .iter()
                    .position(|c| c.to_rgba8() == color.to_rgba8())?;
                let b = (fill.transform * fill.shape.clone()).bounding_box();
                Some((which == 0, (b.x0, b.x1, b.y0, b.y1)))
            }
            _ => None,
        })
        .collect();
    fills.sort_by(|a, b| a.1.0.total_cmp(&b.1.0));
    fills
}

/// Which pips are active, left to right: the fills in their colours under the strip, as
/// the overlay scrollbar a scrolled strip shows is in them too, inside it.
fn pips(doc: &mut HtmlDocument, scroll_x: f64) -> Vec<bool> {
    let scene = scrolled(doc, scroll_x);
    fills(&scene, &[ACTIVE, IDLE])
        .into_iter()
        .filter(|(_, (_, _, top, _))| *top >= 100.0)
        .map(|(active, _)| active)
        .collect()
}

const PIPS: &str = "--rho-column-pips: 14px 3px 5px 9px";

#[test]
fn a_pip_for_each_column_sits_under_the_strips_right_end() {
    let mut doc = strip(PIPS, &lines(25));
    let scene = scrolled(&mut doc, 0.0);
    let bounds: Vec<_> = fills(&scene, &[ACTIVE, IDLE])
        .into_iter()
        .map(|(_, bounds)| bounds)
        .filter(|(_, _, top, _)| *top >= 100.0)
        .collect();
    // Five dashes 14px wide and 5px apart, 90px in all, ending on x = 520; their tops 9px
    // under the strip's bottom edge at y = 100.
    assert_eq!(
        bounds,
        [430.0, 449.0, 468.0, 487.0, 506.0].map(|x| (x, x + 14.0, 109.0, 112.0))
    );
}

#[test]
fn the_columns_whose_middles_show_are_active() {
    let mut doc = strip(PIPS, &lines(25));
    // Columns' middles at 100, 320, 540, 760 and 980; the strip shows 420px from where it
    // is scrolled to.
    assert_eq!(pips(&mut doc, 0.0), [true, true, false, false, false]);
    assert_eq!(pips(&mut doc, 220.0), [false, true, true, false, false]);
    // Half a column on: the second column's middle has gone, the fourth's not yet come.
    assert_eq!(pips(&mut doc, 330.0), [false, false, true, false, false]);
    assert_eq!(pips(&mut doc, 660.0), [false, false, false, true, true]);
}

/// Words in one column, or in columns that all show, need no pips.
#[test]
fn a_strip_that_does_not_scroll_shows_none() {
    let mut one = strip(&format!("{PIPS}; width: 200px"), &lines(4));
    assert_eq!(pips(&mut one, 0.0), [false; 0]);
    let mut balanced = strip(PIPS, &lines(6));
    assert_eq!(pips(&mut balanced, 0.0), [false; 0]);
}

#[test]
fn without_the_property_no_pip_shows() {
    let mut doc = strip("", &lines(25));
    assert_eq!(pips(&mut doc, 0.0), [false; 0]);
}

/// A box 200px wide from x = 100 with a 5px padding and `--rho-background-columns: 12px`,
/// holding a box `width` wide of `count` lines in columns.
fn washed(property: &str, columns: &str, count: usize) -> HtmlDocument {
    page(&format!(
        "<div style='margin-left: 100px; width: 200px; padding: 5px 0; \
         background: rgb(7, 8, 9); {property}'>\
         <div style='width: 420px; height: 100px; {columns}; column-gap: 20px; \
         overflow-x: auto; overflow-y: hidden'>{}</div></div>",
        lines(count)
    ))
}

const REACH: &str = "--rho-background-columns: 12px";
const COLUMNS: &str = "column-width: 200px";

fn wash(doc: &mut HtmlDocument) -> Vec<(f64, f64, f64, f64)> {
    let mut scene = Scene::default();
    paint_scene(&mut scene, doc, 1.0, 800, 400, 0, 0);
    fills(&scene, &[WASH]).into_iter().map(|(_, b)| b).collect()
}

#[test]
fn a_background_reaches_past_a_child_laid_out_in_columns() {
    // Two columns from x = 100 to 520: the background goes on 12px past them, as tall as
    // its own box.
    assert_eq!(wash(&mut washed(REACH, COLUMNS, 8)), [(100.0, 532.0, 0.0, 110.0)]);
    // A strip of more, the same: it reaches across the strip's box, not past its columns.
    assert_eq!(wash(&mut washed(REACH, COLUMNS, 25)), [(100.0, 532.0, 0.0, 110.0)]);
}

/// A child in one column, however wide its box, leaves the background as laid out, as
/// does a box without the property.
#[test]
fn a_background_stays_its_own_over_one_column_or_without_the_property() {
    let one = "column-count: 1";
    assert_eq!(wash(&mut washed(REACH, one, 3)), [(100.0, 300.0, 0.0, 110.0)]);
    assert_eq!(wash(&mut washed("", COLUMNS, 8)), [(100.0, 300.0, 0.0, 110.0)]);
}
