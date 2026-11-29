//! `chat.a message's markup never acts`: a message's HTML goes into the
//! thread's page as the thread puts it there, and nothing in it loads,
//! runs or listens.

use std::sync::{Arc, Mutex};

use blitz_dom::{Document as _, DocumentConfig};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_traits::net::{NetHandler, NetProvider, Request};
use rho_gui_content::{Part, render_message};

/// Every URL the page asked for.
#[derive(Default)]
struct Requests(Mutex<Vec<String>>);

impl NetProvider for Requests {
    fn fetch(&self, _doc_id: usize, request: Request, _handler: Box<dyn NetHandler>) {
        self.0.lock().unwrap().push(request.url.to_string());
    }
}

/// What the thread's page holds once `html` is a message's inner HTML,
/// as `dangerous_inner_html` sets it: the URLs it fetched, and each
/// element's tag and attributes.
fn put_in_page(html: &str) -> (Vec<String>, Vec<(String, Vec<(String, String)>)>) {
    let requests = Arc::new(Requests::default());
    let config = DocumentConfig {
        net_provider: Some(requests.clone()),
        html_parser_provider: Some(Arc::new(HtmlProvider)),
        ..Default::default()
    };
    let mut document = HtmlDocument::from_html(
        "<html><body><div id=\"message\"></div></body></html>",
        config,
    );
    let mut doc = document.inner_mut();
    let message = doc.query_selector("#message").unwrap().unwrap();
    doc.mutate().set_inner_html(message, html);
    doc.resolve(0.0);
    let elements = doc
        .query_selector_all("#message *")
        .unwrap()
        .into_iter()
        .map(|id| {
            let node = doc.get_node(id).unwrap();
            let element = node.element_data().unwrap();
            let attrs = element
                .attrs
                .iter()
                .map(|attr| (attr.name.local.to_string(), attr.value.clone()))
                .collect();
            (element.name.local.to_string(), attrs)
        })
        .collect();
    let fetched = requests.0.lock().unwrap().clone();
    (fetched, elements)
}

fn rendered(source: &str) -> String {
    render_message(source)
        .parts
        .into_iter()
        .map(|part| match part {
            Part::Html(html) => html,
            Part::Island(block) => panic!("no island expected: {block:?}"),
        })
        .collect()
}

/// Markup an agent could write to act through the thread: script,
/// handlers, loads, frames, styles that fetch, and links to schemes
/// that run or read.
const HOSTILE: &str = r#"Inline <script>alert(1)</script> and <a href="https://rho.example/" onclick="alert(2)">a</a> and <img src="https://rho.example/i.png" onerror="alert(3)"> and <svg onload="alert(4)"></svg>.

<script src="https://rho.example/s.js"></script>

<iframe src="https://rho.example/frame"></iframe>

<style>p { background: url(https://rho.example/bg.png) }</style>
<link rel="stylesheet" href="https://rho.example/s.css">

<div onmouseover="alert(5)" style="background: url(https://rho.example/d.png)">block</div>

[js](javascript:alert(6)) [vb](vbscript:msgbox(7)) [file](file:///etc/passwd) [page](data:text/html,<script>alert(8)</script>) <javascript:alert(9)>

![picture](https://rho.example/p.png) ![inline](data:image/png;base64,iVBORw0KGgo=)

> quoted <img src="https://rho.example/q.png">
> and <iframe src="https://rho.example/q"></iframe>

- listed <object data="https://rho.example/o"></object>

  ```html
  <script>alert(10)</script>
  ```
"#;

#[test]
fn hostile_markup_in_a_message_loads_runs_and_listens_to_nothing() {
    let (fetched, elements) = put_in_page(&rendered(HOSTILE));
    assert!(fetched.is_empty(), "fetched {fetched:?}");
    let tags: Vec<&str> = elements.iter().map(|(tag, _)| tag.as_str()).collect();
    for live in [
        "script", "img", "iframe", "svg", "style", "link", "object", "embed", "video", "audio",
        "source", "form", "input", "button", "meta", "base",
    ] {
        assert!(!tags.contains(&live), "a live <{live}> in {tags:?}");
    }
    for (tag, attrs) in &elements {
        for (name, value) in attrs {
            assert!(!name.starts_with("on"), "<{tag} {name}={value:?}>");
            assert!(
                !matches!(name.as_str(), "src" | "style" | "srcdoc" | "data"),
                "<{tag} {name}={value:?}>"
            );
        }
    }
    // The links are still links, to where they went or to nowhere: each
    // link to a scheme that runs or reads lost its target. An image is a
    // link to its picture; a `data:image` one is dead, as neither `enter`
    // (`open page` takes only an http or https address) nor a click (the
    // window hands only http, https and mailto to the system) opens it.
    let hrefs: Vec<&str> = elements
        .iter()
        .flat_map(|(_, attrs)| attrs.iter())
        .filter(|(name, _)| name == "href")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(
        hrefs,
        [
            "",
            "",
            "",
            "",
            "",
            "https://rho.example/p.png",
            "data:image/png;base64,iVBORw0KGgo=",
        ]
    );
}

#[test]
fn the_page_would_load_and_hold_the_markup_if_the_message_did_not_escape_it() {
    // The check above can see what it looks for: the same page, given the
    // markup itself, fetches and holds live elements.
    let (fetched, elements) = put_in_page(
        r#"<img src="https://rho.example/i.png"><script>alert(1)</script><a onclick="x()">a</a><iframe src="https://rho.example/f"></iframe>"#,
    );
    assert!(
        fetched.iter().any(|url| url == "https://rho.example/i.png"),
        "{fetched:?}"
    );
    let tags: Vec<&str> = elements.iter().map(|(tag, _)| tag.as_str()).collect();
    assert!(
        tags.contains(&"script") && tags.contains(&"iframe"),
        "{tags:?}"
    );
    assert!(
        elements
            .iter()
            .any(|(_, attrs)| attrs.iter().any(|(name, _)| name == "onclick")),
        "{elements:?}"
    );
}
