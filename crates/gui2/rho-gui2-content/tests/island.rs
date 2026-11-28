use std::time::{Duration, Instant};

use blitz_dom::{Document as _, DocumentConfig};
use blitz_traits::shell::{ColorScheme, Viewport};
use blitz_vibey_script::ScriptDocument;
use rho_gui2_content::{HintAction, Island, activate_hint, island_document, island_hints};

fn run(source: &str) -> ScriptDocument {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
        ..Default::default()
    };
    let mut document = island_document(
        &Island {
            source: source.to_owned(),
        },
        config,
    );
    document.execute_scripts();
    document.poll(None);
    document.inner_mut().resolve(0.0);
    document
}

fn messages(document: &mut ScriptDocument) -> Vec<String> {
    document.poll(None);
    document.take_messages()
}

fn text_of(document: &ScriptDocument, selector: &str) -> String {
    let doc = document.inner();
    let id = doc.query_selector(selector).unwrap().expect(selector);
    doc.get_node(id).unwrap().text_content()
}

#[test]
fn fetch_of_network_and_file_urls_fails_but_shipped_preact_loads() {
    let mut document = run(r#"
        <script src="preact.js"></script>
        <script src="preact-hooks.js"></script>
        <script src="https://rho.example/evil.js"></script>
        <script src="file:///etc/hostname"></script>
        <script src="data:text/javascript,__blitz_send_message('data script ran')"></script>
        <script>
          const report = (name, p) => p.then(
            r => r.text().then(t => __blitz_send_message(name + " ok " + t.length)),
            e => __blitz_send_message(name + " refused " + e.name));
          report("https", fetch("https://rho.example/data.json"));
          report("file", fetch("file:///etc/hostname"));
          report("relative", fetch("secrets.txt"));
          report("data", fetch("data:text/plain,hi"));
          report("preact", fetch("preact.js"));
          __blitz_send_message("preact global " + typeof preact.h + " " + typeof preactHooks.useState);
        </script>
    "#);
    let mut got = messages(&mut document);
    got.sort();
    assert_eq!(
        got,
        vec![
            "data refused TypeError",
            "file refused TypeError",
            "https refused TypeError",
            "preact global function function",
            &format!(
                "preact ok {}",
                include_str!("../assets/preact/preact.min.js").len()
            ),
            "relative refused TypeError",
        ]
    );
    let errors = document.take_js_errors();
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert!(
        errors
            .iter()
            .any(|e| e.contains("https://rho.example/evil.js")),
        "{errors:?}"
    );
    assert!(
        errors.iter().any(|e| e.contains("data:text/javascript")),
        "{errors:?}"
    );
    assert!(
        errors.iter().any(|e| e.contains("file:///etc/hostname")),
        "{errors:?}"
    );
}

#[test]
fn an_infinite_loop_is_stopped_and_later_scripts_still_run() {
    let started = Instant::now();
    let mut document = run(r#"
        <script>while (true) {}</script>
        <script>
          function spin() { for (;;) {} }
          try { spin(); } catch (e) { __blitz_send_message("caught"); }
        </script>
        <script>__blitz_send_message("after")</script>
    "#);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(messages(&mut document), vec!["after"]);
    let errors = document.take_js_errors();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors.iter().all(|e| e.contains("RuntimeLimitError")),
        "{errors:?}"
    );
}

const COUNTER: &str = r#"
    <div id="app"></div>
    <a href="https://rho.example/">link</a>
    <button disabled>off</button>
    <button style="display: none">hidden</button>
    <span tabindex="-1">skip</span>
    <script src="preact.js"></script>
    <script>
      const { h, render } = preact;
      let count = 0;
      function App() {
        return h("div", null,
          h("input", { id: "name", type: "text" }),
          h("div", { id: "card", style: "width: 200px; height: 40px",
                     onClick: () => { count++; draw(); } }, "card " + count),
          h("button", { id: "plus", onClick: () => { count += 10; draw(); } }, "plus"),
          h("input", { id: "check", type: "checkbox" }));
      }
      function draw() { render(h(App), document.getElementById("app")); }
      draw();
    </script>
"#;

#[test]
fn every_actionable_element_gets_one_hint_in_document_order() {
    let document = run(COUNTER);
    let hints = island_hints(&document);
    let doc = document.inner();
    let described: Vec<(String, HintAction)> = hints
        .iter()
        .map(|hint| {
            let node = doc.get_node(hint.node).unwrap();
            let element = node.element_data().unwrap();
            let id = element.attr(blitz_dom::local_name!("id")).unwrap_or("");
            (format!("{}#{id}", element.name.local), hint.action)
        })
        .collect();
    assert_eq!(
        described,
        vec![
            ("input#name".to_owned(), HintAction::Focus),
            ("div#card".to_owned(), HintAction::Click),
            ("button#plus".to_owned(), HintAction::Click),
            ("input#check".to_owned(), HintAction::Click),
            ("a#".to_owned(), HintAction::Click),
        ]
    );
    let mut labels: Vec<&str> = hints.iter().map(|hint| hint.label.as_str()).collect();
    labels.sort();
    labels.dedup();
    assert_eq!(labels.len(), 5);
    // The 200x40 card is the largest target, so it gets the first key.
    assert_eq!(hints[1].label, "f");
    assert!(
        hints
            .iter()
            .all(|hint| hint.rect.width > 0.0 && hint.rect.height > 0.0)
    );
}

#[test]
fn activating_hints_clicks_listeners_and_focuses_fields() {
    let mut document = run(COUNTER);
    let pick = |document: &ScriptDocument, selector: &str| {
        let id = document.inner().query_selector(selector).unwrap().unwrap();
        island_hints(document)
            .into_iter()
            .find(|hint| hint.node == id)
            .expect(selector)
    };

    let card = pick(&document, "#card");
    activate_hint(&mut document, &card);
    assert_eq!(text_of(&document, "#card"), "card 1");

    let plus = pick(&document, "#plus");
    activate_hint(&mut document, &plus);
    assert_eq!(text_of(&document, "#card"), "card 11");
    assert_eq!(document.inner().get_focussed_node_id(), Some(plus.node));

    document.inner_mut().resolve(0.0);
    let check = pick(&document, "#check");
    activate_hint(&mut document, &check);
    document.eval("__blitz_send_message(String(document.getElementById('check').checked))");
    assert_eq!(document.take_messages(), vec!["true"]);

    let name = pick(&document, "#name");
    activate_hint(&mut document, &name);
    assert_eq!(document.inner().get_focussed_node_id(), Some(name.node));
    assert_eq!(text_of(&document, "#card"), "card 11");
}
