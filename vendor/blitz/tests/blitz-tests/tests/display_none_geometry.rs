//! A box inside a `display: none` element has none: its geometry says so,
//! and nothing reaches the anonymous boxes freed when its container was
//! hidden.

use std::sync::Arc;

use blitz_dom::{BaseDocument, DocumentConfig, LocalName, NodeId, QualName, ns};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_traits::shell::{ColorScheme, Viewport};

// The pane holds a block and inline content, so its buttons sit in an
// anonymous block that hiding the pane frees.
const HTML: &str = r#"<!DOCTYPE html>
<html><head><style>body { margin: 0; } .hidden { display: none; }</style></head>
<body><div id="pane"><div>count</div><button id="plus">+1</button> <span id="word">reset</span></div></body></html>
"#;

fn node(doc: &BaseDocument, selector: &str) -> NodeId {
    doc.query_selector(selector).unwrap().unwrap()
}

fn class() -> QualName {
    QualName {
        prefix: None,
        ns: ns!(),
        local: LocalName::from("class"),
    }
}

#[test]
fn hiding_a_container_leaves_its_contents_without_boxes_and_showing_it_restores_them() {
    let mut doc = HtmlDocument::from_html(
        HTML,
        DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve(0.0);
    let pane = node(&doc, "#pane");
    let plus = node(&doc, "#plus");
    let word = node(&doc, "#word");
    let shown = doc.get_client_bounding_rect(plus).unwrap();
    assert!(shown.width > 0.0 && shown.y > 0.0, "{shown:?}");
    assert!(doc.get_node(plus).unwrap().has_boxes());

    doc.mutate().set_attribute(pane, class(), "hidden");
    doc.resolve(0.0);
    for id in [plus, word] {
        let node = doc.get_node(id).unwrap();
        assert!(node.is_display_none());
        assert!(!node.has_boxes());
        assert!(doc.get_client_bounding_rect(id).is_none());
        // What it was laid out in is gone or still there, never dangling.
        if let Some(parent) = node.layout_parent.get() {
            assert!(doc.get_node(parent).is_some(), "{id:?} in freed {parent:?}");
        }
    }
    assert!(!doc.get_node(pane).unwrap().has_boxes());

    doc.mutate().set_attribute(pane, class(), "");
    doc.resolve(0.0);
    assert!(!doc.get_node(plus).unwrap().is_display_none());
    assert_eq!(doc.get_client_bounding_rect(plus).unwrap(), shown);
}

