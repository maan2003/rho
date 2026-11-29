//! A custom widget paints only while it is visible: one under
//! `visibility: hidden` keeps its layout but is not asked to paint, as the
//! painter draws nothing else of a hidden element.

use std::cell::Cell;
use std::rc::Rc;

use anyrender::{RenderContext, Scene};
use blitz_dom::{BaseDocument, TextInk, Widget};
use blitz_paint::paint_scene;
use blitz_test_harness::Harness;
use style::properties::ComputedValues;

/// Counts its paints.
struct Probe(Rc<Cell<usize>>);

impl Widget for Probe {
    fn paint(
        &mut self,
        _: &mut dyn RenderContext,
        _: &ComputedValues,
        _: &dyn TextInk,
        _: u32,
        _: u32,
        _: f64,
    ) -> Scene {
        self.0.set(self.0.get() + 1);
        Scene::new()
    }
}

/// How many times a widget in a box styled `screen_style` paints over
/// two frames, the second after the box is restyled to `restyled`.
fn paints(screen_style: &str, restyled: &str) -> usize {
    let mut harness = Harness::from_html(&format!(
        r#"<html><body style="margin:0">
        <div id="screen" style="{screen_style}"><video id="widget"></video></div>
        </body></html>"#
    ));
    harness.pump();
    let mut doc = harness.base_mut();
    let count = Rc::new(Cell::new(0));
    let widget = doc.query_selector("#widget").unwrap().unwrap();
    let screen = doc.query_selector("#screen").unwrap().unwrap();
    doc.mutate()
        .set_custom_widget(widget, Box::new(Probe(count.clone())));
    let frame = |doc: &mut BaseDocument| {
        doc.resolve(0.0);
        paint_scene(&mut Scene::default(), doc, 1.0, 800, 600, 0, 0);
    };
    frame(&mut doc);
    doc.mutate()
        .set_style_property(screen, "visibility", restyled);
    frame(&mut doc);
    count.get()
}

#[test]
fn a_visible_widget_paints_every_frame() {
    assert_eq!(paints("", "visible"), 2);
}

#[test]
fn a_widget_hidden_by_visibility_does_not_paint() {
    assert_eq!(paints("", "hidden"), 1);
}

#[test]
fn a_widget_shown_again_paints() {
    assert_eq!(paints("visibility: hidden", "visible"), 1);
}
