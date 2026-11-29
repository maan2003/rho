//! `ScriptDocument::nodes_listening_for`: which nodes a script listens on.

use blitz_dom::{Document as _, DocumentConfig, NodeId};
use blitz_vibey_script::ScriptDocument;

fn node(doc: &ScriptDocument, selector: &str) -> NodeId {
    doc.inner()
        .query_selector(selector)
        .unwrap()
        .expect(selector)
}

#[test]
fn finds_listeners_and_on_properties_of_the_asked_types_only() {
    let mut doc = ScriptDocument::from_html(
        r#"<html><body>
            <div id="added">a</div>
            <div id="property">b</div>
            <div id="keys">c</div>
            <div id="removed">d</div>
            <div id="touched">e</div>
            <div id="plain">f</div>
            <div id="attribute" onclick="void 0">g</div>
            <div id="key-attribute" onkeydown="void 0">h</div>
            <script>
                const by = (id) => document.getElementById(id);
                by("added").addEventListener("pointerdown", () => {});
                by("property").onclick = () => {};
                by("keys").addEventListener("keydown", () => {});
                const gone = () => {};
                by("removed").addEventListener("click", gone);
                by("removed").removeEventListener("click", gone);
                by("touched").textContent = "touched";
                by("touched").onclick = "not a function";
            </script>
        </body></html>"#,
        DocumentConfig::default(),
    );
    doc.execute_scripts();

    let mut want = vec![
        node(&doc, "#added"),
        node(&doc, "#property"),
        node(&doc, "#attribute"),
    ];
    want.sort_unstable();
    assert_eq!(doc.nodes_listening_for(&["click", "pointerdown"]), want);
    let mut keys = vec![node(&doc, "#keys"), node(&doc, "#key-attribute")];
    keys.sort_unstable();
    assert_eq!(doc.nodes_listening_for(&["keydown"]), keys);
    assert!(doc.nodes_listening_for(&["scroll"]).is_empty());
}
