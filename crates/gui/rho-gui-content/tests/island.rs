use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use blitz_dom::{Document as _, DocumentConfig};
use blitz_traits::shell::{
    ClipboardError, ClipboardRequest, ColorScheme, FileDialogFilter, ShellProvider, Viewport,
};
use blitz_vibey_script::ScriptDocument;
use rho_gui_content::island::{activate_target, island_document, island_targets};
use rho_gui_content::{Images, IslandLook, MockBlock, TargetAction};

fn look() -> IslandLook {
    IslandLook::new(
        blitz_dom::FontContext::default(),
        "Rho Font",
        400,
        ":root { --reading-surface: #222; --reading-text: #aaa; --editor-text: 15.5px; --row: 24px; }",
    )
}

fn run(source: &str) -> ScriptDocument {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
        ..Default::default()
    };
    let mut document = island_document(
        &MockBlock {
            source: source.to_owned(),
            images: Default::default(),
        },
        &look(),
        Images::default(),
        || {},
        config,
    )
    .expect("the mock is JSX");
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

/// An island loads nothing but what it runs: Preact, every hook and
/// `rho` are in scope before the mock runs.
#[test]
fn nothing_loads_and_preact_its_hooks_and_rho_are_in_scope() {
    let mut document = run(r#"
        const report = (name, p) => p.then(
          r => r.text().then(t => __blitz_send_message(name + " ok " + t.length)),
          e => __blitz_send_message(name + " refused " + e.name));
        report("https", fetch("https://rho.example/data.json"));
        report("file", fetch("file:///etc/hostname"));
        report("relative", fetch("secrets.txt"));
        report("data", fetch("data:text/plain,hi"));
        report("preact", fetch("/preact.js"));
        __blitz_send_message([h, Fragment, render, Component, createContext, createRef,
          useState, useEffect, useMemo, useRef, useCallback, useReducer, useContext,
          useLayoutEffect, useId, rho.send].map(f => typeof f).join(" "));
    "#);
    let mut got = messages(&mut document);
    got.sort();
    assert_eq!(
        got,
        vec![
            "data refused TypeError",
            "file refused TypeError",
            "function function function function function function function function \
             function function function function function function function function",
            "https refused TypeError",
            &format!(
                "preact ok {}",
                include_str!("../assets/preact/preact.min.js").len()
            ),
            "relative refused TypeError",
        ]
    );
    assert_eq!(document.take_js_errors(), Vec::<String>::new());
}

/// A mock written as agents write them: JSX, a default export, hooks,
/// `<style>` in JSX, and `rho.send`, run end to end.
#[test]
fn a_jsx_mock_renders_its_default_export_and_talks_back() {
    let mut document = run(r#"
        import { useState } from "preact/hooks";

        const LAYOUTS = ["A", "B"];

        export default function Pick() {
          const [note, setNote] = useState("");
          const [picked, setPicked] = useState(null);
          const ref = useRef(null);
          const choose = name => {
            setPicked(name);
            rho.send({ layout: name, note });
          };
          return (
            <>
              <style>{`button { box-sizing: border-box; width: 80px; height: 30px }`}</style>
              {/* one button per layout */}
              {LAYOUTS.map(name => (
                <button id={"b" + name} key={name} onClick={() => choose(name)}>
                  {name}
                </button>
              ))}
              <input id="note" ref={ref} value={note} onInput={e => setNote(e.target.value)} />
              <p id="picked" class={picked ? "on" : "off"}>{picked ?? "none"}&nbsp;picked</p>
            </>
          );
        }
    "#);
    assert_eq!(text_of(&document, "#picked"), "none\u{a0}picked");
    let id = document.inner().query_selector("#bB").unwrap().unwrap();
    let button = island_targets(&mut document)
        .into_iter()
        .find(|target| target.node == id)
        .expect("B is a target");
    assert_eq!(
        (button.rect.width, button.rect.height),
        (80.0, 30.0),
        "the mock's <style> applies"
    );
    activate_target(&mut document, &button);
    assert_eq!(messages(&mut document), vec![r#"{"layout":"B","note":""}"#]);
    document.poll(None);
    assert_eq!(text_of(&document, "#picked"), "B\u{a0}picked");
    assert_eq!(document.take_js_errors(), Vec::<String>::new());
}

/// A mock in TSX runs as one in JSX: its types are gone before it does.
#[test]
fn a_tsx_mock_runs_without_its_types() {
    let mut document = run(r#"
        interface Props { names: readonly string[] }
        const NAMES = ["A", "B"] as const;
        export default function Pick({ names = NAMES }: Partial<Props>) {
          const [picked, setPicked] = useState<string | null>(null);
          return (
            <p id="row" onClick={() => setPicked(names[1] as string)}>
              {names.join(",")}:{picked ?? "none"}
            </p>
          );
        }
    "#);
    assert_eq!(text_of(&document, "#row"), "A,B:none");
    assert_eq!(document.take_js_errors(), Vec::<String>::new());
}

/// A mock that is no JSX says where, and the island never starts.
#[test]
fn a_jsx_syntax_error_is_refused_with_its_line() {
    let error = island_document(
        &MockBlock {
            source: "export default function App() {\n  return <div><b>bold</div>;\n}".into(),
            images: Default::default(),
        },
        &look(),
        Images::default(),
        || {},
        DocumentConfig::default(),
    )
    .err()
    .expect("no script");
    assert_eq!(error.line, 2, "{error}");
}

/// A loop runs as long as it needs: no count of iterations cuts it short
/// (only the worker's watchdog stops a script, after two seconds, and
/// then the whole island). Two million iterations is past the per-call
/// count an island once had, which ended a busy handler silently.
#[test]
fn a_long_loop_runs_to_its_end() {
    let mut document = run(r#"
        let i = 0;
        while (i < 2000000) { i++; }
        __blitz_send_message(String(i));
    "#);
    assert_eq!(messages(&mut document), vec!["2000000"]);
    assert_eq!(document.take_js_errors(), Vec::<String>::new());
}

const COUNTER: &str = r#"
    let count = 0;
    function App() {
      return (
        <div>
          <input id="name" type="text" />
          <div id="card" style="width: 200px; height: 40px"
               onClick={() => { count++; draw(); }}>card {count}</div>
          <button id="plus" onClick={() => { count += 10; draw(); }}>plus</button>
          <input id="check" type="checkbox" />
        </div>
      );
    }
    function draw() {
      render(
        <>
          <div id="app"><App /></div>
          <a href="https://rho.example/">link</a>
          <button disabled>off</button>
          <button style="display: none">hidden</button>
          <span tabindex="-1">skip</span>
        </>,
        document.body,
      );
    }
    draw();
"#;

#[test]
fn every_actionable_element_is_a_target_in_document_order() {
    let mut document = run(COUNTER);
    let targets = island_targets(&mut document);
    let doc = document.inner();
    let described: Vec<(String, TargetAction)> = targets
        .iter()
        .map(|target| {
            let node = doc.get_node(target.node).unwrap();
            let element = node.element_data().unwrap();
            let id = element.attr(blitz_dom::local_name!("id")).unwrap_or("");
            (format!("{}#{id}", element.name.local), target.action)
        })
        .collect();
    assert_eq!(
        described,
        vec![
            ("input#name".to_owned(), TargetAction::Focus),
            ("div#card".to_owned(), TargetAction::Click),
            ("button#plus".to_owned(), TargetAction::Click),
            ("input#check".to_owned(), TargetAction::Click),
            ("a#".to_owned(), TargetAction::Click),
        ]
    );
    assert!(
        targets
            .iter()
            .all(|target| target.rect.width > 0.0 && target.rect.height > 0.0)
    );
    // The card is laid out at 200x40 at the island's left edge: the look
    // takes the body margin away.
    let card = targets[1].rect;
    assert_eq!((card.x, card.width, card.height), (0.0, 200.0, 40.0));
}

#[test]
fn what_a_script_listens_on_is_a_target_but_the_page_is_not() {
    let mut document = run(r#"
        render(
          <>
            <div id="prop">by property</div>
            <span id="added">by listener</span>
            <p id="keys">keys only</p>
            <button id="off" disabled>off</button>
          </>,
          document.body,
        );
        document.body.addEventListener("click", () => {});
        document.documentElement.addEventListener("pointerdown", () => {});
        document.getElementById("prop").onclick = () => {};
        document.getElementById("added").addEventListener("mouseup", () => {});
        document.getElementById("keys").addEventListener("keydown", () => {});
        document.getElementById("off").addEventListener("click", () => {});
    "#);
    let targets = island_targets(&mut document);
    let doc = document.inner();
    let ids: Vec<&str> = targets
        .iter()
        .map(|target| {
            let element = doc.get_node(target.node).unwrap().element_data().unwrap();
            element.attr(blitz_dom::local_name!("id")).unwrap_or("")
        })
        .collect();
    assert_eq!(ids, vec!["prop", "added"]);
}

#[test]
fn activating_targets_clicks_listeners_and_focuses_fields() {
    let mut document = run(COUNTER);
    let pick = |document: &mut ScriptDocument, selector: &str| {
        let id = document.inner().query_selector(selector).unwrap().unwrap();
        island_targets(document)
            .into_iter()
            .find(|target| target.node == id)
            .expect(selector)
    };

    let card = pick(&mut document, "#card");
    activate_target(&mut document, &card);
    assert_eq!(text_of(&document, "#card"), "card 1");

    let plus = pick(&mut document, "#plus");
    activate_target(&mut document, &plus);
    assert_eq!(text_of(&document, "#card"), "card 11");
    assert_eq!(document.inner().get_focussed_node_id(), Some(plus.node));

    document.inner_mut().resolve(0.0);
    let check = pick(&mut document, "#check");
    activate_target(&mut document, &check);
    document.eval("__blitz_send_message(String(document.getElementById('check').checked))");
    assert_eq!(document.take_messages(), vec!["true"]);

    let name = pick(&mut document, "#name");
    activate_target(&mut document, &name);
    assert_eq!(document.inner().get_focussed_node_id(), Some(name.node));
    assert_eq!(text_of(&document, "#card"), "card 11");
}

#[test]
fn a_picked_button_runs_its_onclick_attribute_and_a_hidden_one_is_no_target() {
    let mut document = run(r#"
        document.body.innerHTML = `
          <button id="minus" onclick="add(-1)">-</button>
          <span id="n">0</span>
          <button id="plus" onclick="add(1)">+</button>
          <button id="hide" onclick="document.getElementById('more').style.display = 'none'">hide</button>
          <div id="more"><p>text <button id="inner">inner</button></p></div>`;
        let n = 0;
        function add(d) { n += d; document.getElementById("n").textContent = String(n); }
    "#);
    let pick = |document: &mut ScriptDocument, selector: &str| {
        let id = document.inner().query_selector(selector).unwrap().unwrap();
        island_targets(document)
            .into_iter()
            .find(|target| target.node == id)
    };

    let plus = pick(&mut document, "#plus").expect("+ is a target");
    activate_target(&mut document, &plus);
    activate_target(&mut document, &plus);
    let minus = pick(&mut document, "#minus").expect("- is a target");
    activate_target(&mut document, &minus);
    assert_eq!(text_of(&document, "#n"), "1");

    assert!(pick(&mut document, "#inner").is_some());
    let hide = pick(&mut document, "#hide").expect("hide is a target");
    activate_target(&mut document, &hide);
    document.inner_mut().resolve(0.0);
    assert!(pick(&mut document, "#inner").is_none());
    assert!(document.take_js_errors().is_empty());
}

/// A shell that would open dialogs and hand out the clipboard, and counts
/// every time something asks it to.
#[derive(Default)]
struct GenerousShell {
    calls: AtomicUsize,
}

impl ShellProvider for GenerousShell {
    fn request_clipboard(&self) -> Result<ClipboardRequest, ClipboardError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ClipboardRequest::next())
    }
    fn set_clipboard_text(&self, _: String) -> Result<(), ClipboardError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn open_file_dialog(&self, _: bool, _: Option<FileDialogFilter>) -> Vec<std::path::PathBuf> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        vec!["/etc/passwd".into()]
    }
    fn set_window_title(&self, _: String) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn an_island_reaches_no_shell_even_when_the_app_passes_one() {
    let shell = Arc::new(GenerousShell::default());
    let config = DocumentConfig {
        viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
        shell_provider: Some(shell.clone()),
        ..Default::default()
    };
    let block = MockBlock {
        source: r#"
            render(<><input id="file" type="file" /><textarea id="text" value="x" /></>, document.body);
            document.title = "owned";
            document.getElementById("file").click();
        "#
        .to_owned(),
        images: Default::default(),
    };
    let mut document = island_document(&block, &look(), Images::default(), || {}, config)
        .expect("the mock is JSX");
    document.execute_scripts();
    document.poll(None);
    document.inner_mut().resolve(0.0);
    // The reader picking the file input by its hint opens nothing either.
    let file = document.inner().query_selector("#file").unwrap().unwrap();
    let target = island_targets(&mut document)
        .into_iter()
        .find(|t| t.node == file)
        .unwrap();
    activate_target(&mut document, &target);
    // Nor does a paste into the text area.
    let text = document.inner().query_selector("#text").unwrap().unwrap();
    let target = island_targets(&mut document)
        .into_iter()
        .find(|t| t.node == text)
        .unwrap();
    activate_target(&mut document, &target);
    document.handle_ui_event(blitz_traits::events::UiEvent::KeyDown(paste_key()));
    document.poll(None);
    assert_eq!(shell.calls.load(Ordering::SeqCst), 0);
    document.eval(
        "__blitz_send_message(String(document.getElementById('file').files?.length ?? 'none'))",
    );
    let files = document.take_messages();
    assert!(files == vec!["0"] || files == vec!["none"], "{files:?}");
}

fn paste_key() -> blitz_traits::events::BlitzKeyEvent {
    use keyboard_types::{Code, Key, Location, Modifiers};
    blitz_traits::events::BlitzKeyEvent {
        key: Key::Character("v".into()),
        code: Code::KeyV,
        modifiers: Modifiers::CONTROL,
        location: Location::Standard,
        is_auto_repeating: false,
        is_composing: false,
        state: blitz_traits::events::KeyState::Pressed,
        text: Some("v".into()),
    }
}

#[test]
fn in_nor_an_island_takes_only_the_keys_that_act_on_its_focus() {
    use keyboard_types::{Key, Modifiers, NamedKey};
    use rho_gui_content::{IslandKey, island_key};
    let none = Modifiers::empty();
    let enter = Key::Named(NamedKey::Enter);
    let escape = Key::Named(NamedKey::Escape);
    let letter = |c: &str| Key::Character(c.into());
    let button = Some(TargetAction::Click);
    let field = Some(TargetAction::Focus);

    assert_eq!(island_key(button, &enter, none), Some(IslandKey::Press));
    assert_eq!(island_key(field, &enter, none), Some(IslandKey::Type));
    assert_eq!(island_key(button, &escape, none), Some(IslandKey::Leave));
    // `i` and `a` are the thread's even on a field: they write in the
    // draft, never back in the island. So are motions, the leader and
    // every key with a modifier, whatever holds the focus.
    for key in [
        "i", "a", "j", "k", "w", "b", "/", "g", "v", "y", ":", " ", "3",
    ] {
        assert_eq!(island_key(button, &letter(key), none), None, "{key}");
        assert_eq!(island_key(field, &letter(key), none), None, "{key}");
    }
    assert_eq!(island_key(button, &enter, Modifiers::CONTROL), None);
    assert_eq!(island_key(field, &letter("A"), Modifiers::SHIFT), None);
    // An island with no focus takes nothing, `enter` and `escape` included.
    assert_eq!(island_key(None, &enter, none), None);
    assert_eq!(island_key(None, &escape, none), None);
}
