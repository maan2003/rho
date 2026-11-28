//! A click with no default action of its own focuses the nearest focusable
//! element at or above what was clicked, as browsers do; a click on anything
//! else clears the focus.

use blitz_test_harness::Harness;

fn page() -> Harness {
    Harness::from_html(
        r#"<html><body style="margin:0">
            <input id="field" style="display:block; width:100px; height:20px">
            <button id="plain" style="display:block; width:100px; height:20px"><span id="inner">press</span></button>
            <div id="cell" tabindex="0" style="width:100px; height:20px"><span id="deep">cell</span></div>
            <div id="text" style="width:100px; height:20px">words</div>
        </body></html>"#,
    )
}

fn focused(harness: &Harness) -> Option<String> {
    let base = harness.base();
    let id = base.get_focussed_node_id()?;
    let node = base.get_node(id).unwrap();
    node.element_data()
        .and_then(|el| el.attr(blitz_dom::local_name!("id")))
        .map(str::to_owned)
}

#[test]
fn clicking_a_button_focuses_it() {
    let mut harness = page();
    harness.click("#field");
    harness.click("#plain");
    assert_eq!(focused(&harness).as_deref(), Some("plain"));
}

#[test]
fn clicking_inside_a_focusable_element_focuses_that_element() {
    let mut harness = page();
    harness.click("#inner");
    assert_eq!(focused(&harness).as_deref(), Some("plain"));
    harness.click("#deep");
    assert_eq!(focused(&harness).as_deref(), Some("cell"));
}

#[test]
fn clicking_plain_text_clears_the_focus() {
    let mut harness = page();
    harness.click("#plain");
    harness.click("#text");
    let base = harness.base();
    let focus = base.get_focussed_node_id();
    assert!(
        focus.is_none() || focus == Some(base.root_element().id),
        "{:?}",
        focused(&harness)
    );
}
