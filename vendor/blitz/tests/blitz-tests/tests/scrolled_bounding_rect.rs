//! `get_client_bounding_rect` is the border box in viewport coordinates, as
//! `getBoundingClientRect` is: a scroll container's own box stays put when it
//! scrolls, and only what it holds moves.

use std::sync::Arc;

use blitz_dom::{BaseDocument, DocumentConfig, NodeId, ScrollBehavior};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_traits::shell::{ColorScheme, Viewport};

const HTML: &str = r#"<!DOCTYPE html>
<html><head><style>
    body { margin: 0; }
    #above { height: 30px; }
    #scroller { height: 100px; overflow: auto; }
    #inside { height: 20px; margin-top: 40px; }
    #tail { height: 500px; }
</style></head>
<body>
<div id="above"></div>
<div id="scroller"><div id="inside"></div><div id="tail"></div></div>
</body></html>
"#;

fn node(doc: &BaseDocument, selector: &str) -> NodeId {
    doc.query_selector(selector).unwrap().unwrap()
}

#[test]
fn a_scrolled_container_keeps_its_box_and_moves_what_it_holds() {
    let mut doc = HtmlDocument::from_html(
        HTML,
        DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve(0.0);
    let scroller = node(&doc, "#scroller");
    let inside = node(&doc, "#inside");
    assert_eq!(doc.get_client_bounding_rect(scroller).unwrap().y, 30.0);
    assert_eq!(doc.get_client_bounding_rect(inside).unwrap().y, 70.0);

    doc.scroll_to(scroller, 0.0, 25.0, ScrollBehavior::Instant);
    doc.resolve(0.0);
    assert_eq!(doc.get_node(scroller).unwrap().scroll_offset().y, 25.0);
    let rect = doc.get_client_bounding_rect(scroller).unwrap();
    assert_eq!((rect.y, rect.height), (30.0, 100.0));
    assert_eq!(doc.get_client_bounding_rect(inside).unwrap().y, 45.0);
}
