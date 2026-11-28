//! A `<textarea>` shows the value it was created with before anything is
//! typed into it, also when the value is set (as frameworks do) before the
//! element gets its box.

use blitz_dom::DocumentConfig;
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_traits::shell::{ColorScheme, Viewport};
use markup5ever::{LocalName, QualName, local_name, ns};
use std::sync::Arc;

fn doc(html: &str) -> HtmlDocument {
    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve(0.0);
    doc
}

/// The textarea's text, and whether its laid-out text has any width (an empty
/// layout paints nothing).
fn shown(doc: &HtmlDocument, selector: &str) -> (String, bool) {
    let id = doc.query_selector(selector).unwrap().expect(selector);
    let node = doc.get_node(id).unwrap();
    let input = node.element_data().unwrap().text_input_data().unwrap();
    let text = input.editor.raw_text().to_string();
    let layout = input
        .editor
        .try_layout()
        .expect("the textarea's text is laid out");
    (text, layout.width() > 0.0)
}

#[test]
fn a_textarea_shows_its_text_content() {
    let doc = doc("<textarea id=t rows=1>draft</textarea>");
    assert_eq!(shown(&doc, "#t"), ("draft".to_string(), true));
}

#[test]
fn a_textarea_shows_a_value_set_before_it_has_a_box() {
    let mut doc = doc("<div id=host></div>");
    let host = doc.query_selector("#host").unwrap().unwrap();
    let mut mutator = doc.mutate();
    let textarea = mutator.create_element(
        QualName::new(None, ns!(html), local_name!("textarea")),
        Vec::new(),
    );
    mutator.set_attribute(
        textarea,
        QualName::new(None, ns!(), LocalName::from("id")),
        "t",
    );
    mutator.set_attribute(
        textarea,
        QualName::new(None, ns!(), local_name!("value")),
        "draft",
    );
    mutator.append_children(host, &[textarea]);
    drop(mutator);
    doc.resolve(0.0);
    assert_eq!(shown(&doc, "#t"), ("draft".to_string(), true));
}

#[test]
fn a_textarea_shows_a_value_set_after_it_has_a_box() {
    let mut doc = doc("<textarea id=t rows=1></textarea>");
    let id = doc.query_selector("#t").unwrap().unwrap();
    doc.mutate().set_attribute(
        id,
        QualName::new(None, ns!(), local_name!("value")),
        "draft",
    );
    doc.resolve(0.0);
    assert_eq!(shown(&doc, "#t"), ("draft".to_string(), true));
}
