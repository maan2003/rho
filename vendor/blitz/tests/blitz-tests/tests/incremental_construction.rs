//! Box construction visits only the subtrees that carry damage; that it rebuilds what changed is
//! checked against a full rebuild in `incremental_oracle`.

use blitz_dom::DocumentConfig;
use blitz_html::HtmlDocument;
use blitz_traits::shell::{ColorScheme, Viewport};
use style::selector_parser::RestyleDamage;

#[test]
fn construction_skips_undamaged_subtrees() {
    let mut doc = HtmlDocument::from_html(
        r#"<html><body>
            <div id="clean"><div id="inner"><div></div><div></div></div></div>
        </body></html>"#,
        DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            ..Default::default()
        },
    );
    doc.resolve(0.0);
    let inner = doc.query_selector("#inner").unwrap().unwrap();

    // Damage a box without marking its ancestors, and empty its layout children: visiting it
    // would rebuild them.
    let node = doc.get_node_mut(inner).unwrap();
    *node.layout_children.borrow_mut() = Some(Default::default());
    // Every bit, Blitz's box construction bits included
    node.set_damage(RestyleDamage::from_bits_retain(!0));
    doc.resolve_layout_children();

    let children = doc
        .get_node(inner)
        .unwrap()
        .layout_children
        .borrow()
        .clone();
    assert_eq!(children.map(|children| children.len()), Some(0));
}
