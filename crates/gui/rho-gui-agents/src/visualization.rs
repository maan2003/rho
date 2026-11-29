//! The pictures an agent draws in what it says: a ```` ```visualization ````
//! fence names a recorded picture by id and the rows it takes, and the
//! transcript shows the picture there, fetched from the agent's host
//! once and fitted into those rows.

use std::ops::Range;
use std::sync::{Arc, OnceLock};

use anyrender::Scene;
use anyrender_svg::usvg;
use dioxus_native::prelude::*;
use dioxus_native::{CustomWidgetAttr, Widget};
use kurbo::Affine;
use rho_agent_hosts::hosts::HostStatus;
use rho_agent_types::AgentId;

use crate::model::Model;

/// The most rows a picture may take.
const MAX_ROWS: u32 = 50;

/// A piece of what an agent said: words, or a picture in their place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    Text(&'a str),
    Visualization { id: String, rows: u32 },
}

/// `text` cut at its complete visualization fences. The lines around a
/// fence lose the line break that joined them to it, as the fence's own
/// lines are what the picture replaces.
pub fn pieces(text: &str) -> Vec<Piece<'_>> {
    let mut pieces = Vec::new();
    let mut at = 0;
    for (range, id, rows) in fences(text) {
        let before = &text[at..range.start];
        let before = before.strip_suffix('\n').unwrap_or(before);
        if !before.is_empty() {
            pieces.push(Piece::Text(before));
        }
        pieces.push(Piece::Visualization { id, rows });
        at = range.end;
        if text[at..].starts_with('\n') {
            at += 1;
        }
    }
    if at < text.len() {
        pieces.push(Piece::Text(&text[at..]));
    }
    pieces
}

/// Each complete, canonical fence: its bytes, the picture's id and its
/// rows. A fence inside another fenced block is that block's text.
fn fences(text: &str) -> Vec<(Range<usize>, String, u32)> {
    let mut refs = Vec::new();
    let lines = text
        .split_inclusive('\n')
        .scan(0, |offset, line| {
            let start = *offset;
            *offset += line.len();
            Some((start, line.trim_end_matches(['\r', '\n'])))
        })
        .collect::<Vec<_>>();
    let mut enclosing_fence = None;
    let mut ix = 0;
    while ix < lines.len() {
        let (start, line) = lines[ix];
        if let Some((marker, width)) = enclosing_fence {
            if is_fence_close(line, marker, width) {
                enclosing_fence = None;
            }
            ix += 1;
            continue;
        }
        if strip_fence_indent(line) == Some("```visualization") && ix + 2 < lines.len() {
            let end = lines[ix + 2].0 + lines[ix + 2].1.len();
            if strip_fence_indent(lines[ix + 2].1) == Some("```")
                && let Some((id, rows)) = attributes(lines[ix + 1].1.trim())
            {
                refs.push((start..end, id, rows));
                ix += 3;
                continue;
            }
        }
        enclosing_fence = fence_open(line);
        ix += 1;
    }
    refs
}

fn fence_open(line: &str) -> Option<(u8, usize)> {
    let line = strip_fence_indent(line)?;
    let marker = *line.as_bytes().first()?;
    if !matches!(marker, b'`' | b'~') {
        return None;
    }
    let width = line.bytes().take_while(|byte| *byte == marker).count();
    (width >= 3).then_some((marker, width))
}

fn is_fence_close(line: &str, marker: u8, width: usize) -> bool {
    let Some(line) = strip_fence_indent(line) else {
        return false;
    };
    let marker_width = line.bytes().take_while(|byte| *byte == marker).count();
    marker_width >= width && line[marker_width..].trim().is_empty()
}

fn strip_fence_indent(line: &str) -> Option<&str> {
    let indent = line.bytes().take_while(|byte| *byte == b' ').count();
    (indent <= 3).then(|| &line[indent..])
}

/// `ref=<32 hex digits> rows=<1..=50>`.
fn attributes(body: &str) -> Option<(String, u32)> {
    let body = body.strip_prefix("ref=")?;
    let (id, rows) = body.split_once(" rows=")?;
    let rows = rows
        .parse()
        .ok()
        .filter(|rows| (1..=MAX_ROWS).contains(rows))?;
    (id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| (id.to_ascii_lowercase(), rows))
}

/// The family a picture's words fall back to: the window's own, which
/// every window has.
const WINDOW_FAMILY: &str = "Rho Font";

/// The fonts a picture's words are set in: the system's, and the
/// window's own, which a generic family the system lacks resolves to.
static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();

fn fonts(window: Option<rho_gui_editor::Fonts>) -> Arc<usvg::fontdb::Database> {
    FONTS
        .get_or_init(|| {
            let mut fonts = usvg::fontdb::Database::new();
            fonts.load_system_fonts();
            if let Some(rho_gui_editor::Fonts(mut window)) = window
                && let Some(family) = window.collection.family_by_name(WINDOW_FAMILY)
            {
                for face in family.fonts() {
                    if let Some(data) = face.load(Some(&mut window.source_cache)) {
                        fonts.load_font_data(data.as_ref().to_vec());
                    }
                }
            }
            resolve_generic_families(&mut fonts);
            Arc::new(fonts)
        })
        .clone()
}

/// fontdb names Microsoft's fonts for the generic families, which most
/// systems do not have; a family that finds no face is the window's.
fn resolve_generic_families(fonts: &mut usvg::fontdb::Database) {
    use usvg::fontdb::{Family, Query};
    for family in [
        Family::SansSerif,
        Family::Serif,
        Family::Monospace,
        Family::Cursive,
        Family::Fantasy,
    ] {
        let query = Query {
            families: &[family],
            ..Default::default()
        };
        if fonts.query(&query).is_some() {
            continue;
        }
        match family {
            Family::SansSerif => fonts.set_sans_serif_family(WINDOW_FAMILY),
            Family::Serif => fonts.set_serif_family(WINDOW_FAMILY),
            Family::Monospace => fonts.set_monospace_family(WINDOW_FAMILY),
            Family::Cursive => fonts.set_cursive_family(WINDOW_FAMILY),
            Family::Fantasy => fonts.set_fantasy_family(WINDOW_FAMILY),
            Family::Name(_) => {}
        }
    }
}

/// A picture's SVG, read as nothing but itself: what the host sends is
/// untrusted, so an image it refers to by name is never looked up.
fn parse(svg: &[u8], fonts: Arc<usvg::fontdb::Database>) -> anyhow::Result<usvg::Tree> {
    let options = usvg::Options {
        fontdb: fonts,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    Ok(usvg::Tree::from_data(svg, &options)?)
}

enum State {
    Loading,
    Ready(CustomWidgetAttr),
    Failed(String),
}

/// The picture `id` of `agent`'s, `rows` rows tall, or why it is not.
#[component]
pub fn Visualization(agent: AgentId, id: String, rows: u32) -> Element {
    let frame = rho_gui_frame::use_frame();
    let model = use_hook(|| {
        frame
            .published::<Model>()
            .expect("the agents model is published")
    });
    let window_fonts = use_hook(try_consume_context::<rho_gui_editor::Fonts>);
    let mut state = use_signal(|| State::Loading);
    // Fetched once the host is online, and again only after a failure
    // the host has since come back from.
    let online = use_memo(move || {
        let Some(host) = model.map.read().host_of_agent(agent) else {
            return false;
        };
        frame
            .hosts()
            .iter()
            .any(|view| view.id == host && view.status == HostStatus::Online)
    });
    let mut asked = use_signal(|| false);
    use_effect(move || {
        if !online() {
            if matches!(*state.peek(), State::Failed(_)) {
                asked.set(false);
            }
            return;
        }
        if *asked.peek() {
            return;
        }
        let Some(link) = model.link_of(agent) else {
            return;
        };
        asked.set(true);
        let id = id.clone();
        let window_fonts = window_fonts.clone();
        spawn(async move {
            let fetched = frame
                .runtime()
                .spawn(async move {
                    let content = link.visualization(id).await?;
                    anyhow::ensure!(
                        content.mime_type == "image/svg+xml",
                        "unsupported visualization type {}",
                        content.mime_type
                    );
                    parse(&content.content, fonts(window_fonts))
                })
                .await;
            state.set(match fetched {
                Ok(Ok(tree)) => State::Ready(CustomWidgetAttr::new(Picture(Arc::new(tree)))),
                Ok(Err(error)) => State::Failed(format!("{error:#}")),
                Err(error) => State::Failed(error.to_string()),
            });
        });
    });
    let style = format!("height: calc({rows} * var(--row))");
    let shown = match &*state.read() {
        State::Ready(picture) => rsx! {
            object { class: "picture", "data": picture.clone() }
        },
        State::Loading => rsx! { span { class: "note", "loading visualization…" } },
        State::Failed(error) => {
            rsx! { span { class: "note", "visualization unavailable: {error}" } }
        }
    };
    rsx! {
        div { class: "visualization", style, {shown} }
    }
}

/// A read picture, painted as large as its shape fits, centred.
struct Picture(Arc<usvg::Tree>);

impl Widget for Picture {
    fn paint(
        &mut self,
        _render_ctx: &mut dyn anyrender::RenderContext,
        _styles: &blitz_dom::node::ComputedStyles,
        width: u32,
        height: u32,
        _scale: f64,
    ) -> Scene {
        let mut scene = Scene::new();
        let size = self.0.size();
        let ratio = (width as f64 / size.width() as f64).min(height as f64 / size.height() as f64);
        let x = (width as f64 - size.width() as f64 * ratio) / 2.0;
        let y = (height as f64 - size.height() as f64 * ratio) / 2.0;
        let transform = Affine::translate((x, y)) * Affine::scale(ratio);
        anyrender_svg::render_svg_tree(&mut scene, &self.0, transform);
        scene
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    /// The picture takes the fence's lines and only those: the words on
    /// either side keep their own lines, with nothing doubled or lost.
    #[test]
    fn a_fence_becomes_a_picture_between_the_words_around_it() {
        let text = format!("before\n```visualization\nref={ID} rows=12\n```\nafter\nmore");
        assert_eq!(
            pieces(&text),
            [
                Piece::Text("before"),
                Piece::Visualization {
                    id: ID.to_owned(),
                    rows: 12
                },
                Piece::Text("after\nmore"),
            ]
        );
        let upper = format!("```visualization\nref={} rows=3\n```", ID.to_uppercase());
        assert_eq!(
            pieces(&upper),
            [Piece::Visualization {
                id: ID.to_owned(),
                rows: 3
            }],
            "an id reads the same in either case"
        );
        assert_eq!(pieces("just words\n"), [Piece::Text("just words\n")]);
    }

    #[test]
    fn a_fence_still_streaming_or_malformed_stays_words() {
        let refs = |text: &str| fences(text).len();
        assert_eq!(refs("```visualization\nref=0123"), 0);
        assert_eq!(refs("```visualization\nref=not-an-id rows=12\n```"), 0);
        assert_eq!(refs(&format!("```visualization\nref={ID}\n```")), 0);
        assert_eq!(refs(&format!("```visualization\nref={ID} rows=0\n```")), 0);
        assert_eq!(
            refs(&format!("```visualization\nref={ID} rows=many\n```")),
            0
        );
        assert_eq!(refs(&format!("```visualization\nref={ID} rows=50\n```")), 1);
        assert_eq!(refs(&format!("```visualization\nref={ID} rows=51\n```")), 0);
        assert_eq!(refs(&format!("```rust\nref={ID} rows=12\n```")), 0);
        assert_eq!(
            refs(&format!(
                "````text\n```visualization\nref={ID} rows=12\n```\n````"
            )),
            0,
            "inside another fence it is that fence's text"
        );
        assert_eq!(
            refs(&format!(
                "    ```visualization\n    ref={ID} rows=12\n    ```"
            )),
            0,
            "indented four, it is code"
        );
        assert_eq!(
            refs(&format!(
                "```py\nx\n```\n```visualization\nref={ID} rows=2\n```"
            )),
            1,
            "after a closed fence it counts again"
        );
    }

    /// What the host sends cannot make the GUI read a file.
    #[test]
    fn a_picture_refers_to_no_file() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10" height="10"><image width="10" height="10" xlink:href="/etc/hostname.png"/></svg>"#;
        let tree = parse(svg, fonts(None)).unwrap();
        assert!(!tree.root().has_children(), "the named image is dropped");
        let plain = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 800 450"><rect width="800" height="450" fill="red"/></svg>"#;
        let tree = parse(plain, fonts(None)).unwrap();
        assert_eq!((tree.size().width(), tree.size().height()), (800.0, 450.0));
    }
}
