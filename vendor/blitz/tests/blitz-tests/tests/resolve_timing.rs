//! Resolving says what its stages took, summed until the timing is taken.

use std::sync::Arc;

use blitz_dom::{DocumentConfig, ResolveTiming};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_traits::shell::{ColorScheme, Viewport};

#[test]
fn resolving_records_its_style_and_layout_time_until_taken() {
    let rows: String = (0..200)
        .map(|i| format!("<p class=r{}>row {i}</p>", i % 7))
        .collect();
    let html = format!(
        "<!DOCTYPE html><html><head><style>p {{ margin: 2px; }} .r3 {{ font-weight: bold; }}</style></head><body>{rows}</body></html>"
    );
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );

    doc.resolve(0.0);
    let first = doc.take_resolve_timing();
    assert!(first.style > Default::default(), "{first:?}");
    assert!(first.layout > Default::default(), "{first:?}");
    assert_eq!(doc.take_resolve_timing(), ResolveTiming::default());
}
