//! Rounding visits only the boxes whose layout was written and the boxes that moved; their final
//! layouts are compared against a full layout in `incremental_oracle`.

use blitz_dom::DocumentConfig;
use blitz_html::HtmlDocument;
use blitz_traits::shell::{ColorScheme, Viewport};
use markup5ever::{QualName, ns};

#[test]
fn rounding_leaves_boxes_layout_did_not_touch() {
    let mut doc = HtmlDocument::from_html(
        r#"<html><body style="margin: 0;">
            <div id="clean"><div id="clean-child" style="height: 3px;"></div></div>
            <div id="changed"><div id="changed-child" style="height: 5px;"></div></div>
        </body></html>"#,
        DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            ..Default::default()
        },
    );
    doc.resolve(0.0);
    let query = |doc: &HtmlDocument, selector: &str| doc.query_selector(selector).unwrap().unwrap();
    let clean_child = query(&doc, "#clean-child");
    let changed_child = query(&doc, "#changed-child");

    // Plant an unrounded width that layout would not write: rounding the box would copy it into
    // its final layout.
    doc.get_node_mut(clean_child)
        .unwrap()
        .unrounded_layout_mut()
        .size
        .width = 1234.0;
    doc.mutate().set_attribute(
        changed_child,
        QualName::new(None, ns!(), "style".into()),
        "height: 6px;",
    );
    doc.resolve(0.0);

    let final_size = |id| doc.get_node(id).unwrap().final_layout().size;
    assert_eq!(final_size(changed_child).height, 6.0);
    assert_eq!(final_size(clean_child).width, 400.0);
}
