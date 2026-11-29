//! A custom widget paints only while it is visible: one under
//! `visibility: hidden` keeps its layout but is not asked to paint, as the
//! painter draws nothing else of a hidden element. A widget that keeps its
//! scene hands the same one out on every paint, and the painter draws it
//! where the widget's content box is.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use anyrender::recording::RenderCommand;
use anyrender::{AntiAliasing, PaintScene as _, RenderContext, Scene};
use kurbo::{Affine, Rect, Shape as _};
use peniko::{Color, Fill};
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
    ) -> Arc<Scene> {
        self.0.set(self.0.get() + 1);
        Arc::default()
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

/// Hands out the scene it keeps: a 10 px square drawn twice its size at its
/// origin.
struct Kept(Arc<Scene>);

impl Widget for Kept {
    fn paint(
        &mut self,
        _: &mut dyn RenderContext,
        _: &ComputedValues,
        _: &dyn TextInk,
        _: u32,
        _: u32,
        _: f64,
    ) -> Arc<Scene> {
        self.0.clone()
    }
}

#[test]
fn a_kept_scene_is_drawn_at_the_content_box_on_every_frame() {
    let mut square = Scene::new();
    square.fill(
        Fill::NonZero,
        Affine::scale(2.0),
        Color::from_rgb8(255, 0, 0),
        None,
        &Rect::new(0.0, 0.0, 10.0, 10.0),
        AntiAliasing::Enabled,
    );
    let kept = Arc::new(square);
    let mut harness = Harness::from_html(
        r#"<html><body style="margin:0">
        <video id="widget" style="display:block; margin: 20px 0 0 30px; padding: 5px 0 0 7px; width: 40px; height: 40px"></video>
        </body></html>"#,
    );
    harness.pump();
    let mut doc = harness.base_mut();
    let widget = doc.query_selector("#widget").unwrap().unwrap();
    doc.mutate()
        .set_custom_widget(widget, Box::new(Kept(kept.clone())));
    for _ in 0..2 {
        doc.resolve(0.0);
        let mut painted = Scene::default();
        paint_scene(&mut painted, &mut doc, 2.0, 800, 600, 0, 0);
        let squares: Vec<Rect> = painted
            .commands
            .iter()
            .filter_map(|command| match command {
                RenderCommand::Fill(fill) if fill.brush == Color::from_rgb8(255, 0, 0).into() => {
                    Some((fill.transform * fill.shape.clone()).bounding_box())
                }
                _ => None,
            })
            .collect();
        // The content box starts past the margin and the padding, in device
        // px; the square keeps its own transform inside it.
        assert_eq!(squares, [Rect::new(74.0, 50.0, 94.0, 70.0)]);
    }
    // The painter drew the widget's scene and kept no handle on it.
    assert_eq!(Arc::strong_count(&kept), 2);
}
