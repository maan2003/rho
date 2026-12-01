//! How the thread's style sheets lay a thread out (`chat.css`, with the
//! message's `message.css` and the frame's tokens): the marks beside a
//! message and the draft, a long message's height, and code.

use blitz_dom::{BaseDocument, Document as _, NodeId};
use blitz_traits::shell::{ColorScheme, Viewport};
use dioxus_native::prelude::*;
use dioxus_native::{DioxusDocument, DocumentConfig};
use rho_gui_frame::Theme;

/// A thread's sheet as `Thread` draws it, with the class `chat-thread`
/// adds while the draft is written in.
fn thread(typing: bool, viewed: &'static str) -> Element {
    let sheets = format!(
        "{}{}{}{}",
        Theme::OkSolarP3.tokens(),
        rho_gui_frame::CSS,
        include_str!("../src/chat.css"),
        rho_gui_content::CSS,
    );
    // Taller than any window: the test's document has no fonts to wrap
    // words in, so each line is a paragraph of its own.
    let long = (0..120).map(|line| format!("line {line}"));
    rsx! {
        style { {sheets} }
        div { class: "frame",
            div { class: if typing { "chat-thread typing" } else { "chat-thread" },
                div { class: "canopy",
                    div { class: "sheet",
                        div { id: "empty", class: "draft empty" }
                        div { id: "written", class: "draft", "words" }
                    }
                }
                div { class: "view",
                    div { class: "scroll", style: "{viewed}",
                        div { class: "sheet",
                            div { class: "messages",
                                div {
                                    div { id: "mine", class: "message mine focused",
                                        div { class: "words", "a message of the user's" }
                                    }
                                }
                                div {
                                    div { id: "agents", class: "message focused",
                                        div { class: "words",
                                            div { class: "part rho-message",
                                                p { id: "prose", "prose" }
                                                pre { id: "pre", code { id: "code", "fn now() -> Instant" } }
                                            }
                                        }
                                    }
                                }
                                div {
                                    div { id: "long", class: "message",
                                        div { id: "long-words", class: "words",
                                            div { class: "part rho-message",
                                                for line in long {
                                                    p { "{line}" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn typing_with_viewed_400() -> Element {
    thread(true, "--viewed: 400px;")
}

fn reading_unmeasured() -> Element {
    thread(false, "")
}

fn laid_out(app: fn() -> Element) -> DioxusDocument {
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app),
        DocumentConfig {
            viewport: Some(Viewport::new(1300, 850, 1.0, ColorScheme::Dark)),
            ..Default::default()
        },
    );
    doc.initial_build();
    doc.inner_mut().resolve(0.0);
    doc
}

fn node(doc: &BaseDocument, selector: &str) -> NodeId {
    doc.query_selector(selector).unwrap().expect(selector)
}

/// Where `id` is drawn: its left edge, width and height, in CSS pixels.
fn rect(doc: &BaseDocument, id: NodeId) -> (f64, f64, f64) {
    let rect = doc.get_client_bounding_rect(id).unwrap();
    (rect.x, rect.width, rect.height)
}

/// The colour of `selector`'s left border, as drawn.
fn left_bar(doc: &BaseDocument, selector: &str) -> String {
    let styles = doc
        .get_node(node(doc, selector))
        .unwrap()
        .primary_styles()
        .unwrap();
    let color = styles.get_inherited_text().color;
    format!(
        "{:?}",
        styles
            .get_border()
            .border_left_color
            .resolve_to_absolute(&color)
    )
}

/// The mark the focus puts beside a message: where it is drawn, if it is.
fn focus_mark(doc: &BaseDocument, selector: &str) -> Option<(f64, f64, f64)> {
    let id = doc.get_node(node(doc, selector)).unwrap().before()?;
    let drawn = rect(doc, id);
    (drawn.1 > 0.0 && drawn.2 > 0.0).then_some(drawn)
}

/// The focus on a message of the user's leaves its teal bar where it is,
/// and draws its own mark in a slot left of it: 2 px wide, 2 px clear of
/// the bar, as tall as the message.
#[test]
fn a_focused_message_keeps_the_users_bar_and_marks_beside_it() {
    let doc = laid_out(reading_unmeasured);
    let doc = doc.inner();
    let mine = node(&doc, "#mine");
    let (bar, _, tall) = rect(&doc, mine);
    // The sheet's edge is 36 px in; the user's bar hangs 12 px left of it.
    assert_eq!(bar, 24.0);
    assert_eq!(
        left_bar(&doc, "#mine"),
        left_bar(&doc, "#written"),
        "the user's bar, as the draft's"
    );
    let (x, wide, high) = focus_mark(&doc, "#mine").expect("a focused message is marked");
    assert_eq!((x, wide, high), (20.0, 2.0, tall));
    // An agent's message is marked in the same slot.
    let (x, wide, _) = focus_mark(&doc, "#agents").expect("marked");
    assert_eq!((x, wide), (20.0, 2.0));
}

/// While the draft is written in, its point is the one mark: no message
/// shows the focus.
#[test]
fn writing_in_the_draft_hides_the_messages_focus_mark() {
    let reading = laid_out(reading_unmeasured);
    assert!(focus_mark(&reading.inner(), "#mine").is_some());
    let doc = laid_out(typing_with_viewed_400);
    let doc = doc.inner();
    assert_eq!(focus_mark(&doc, "#mine"), None);
    assert_eq!(focus_mark(&doc, "#agents"), None);
}

/// An empty draft has no bar beside it, only its point; one with words
/// has the user's bar.
#[test]
fn an_empty_draft_has_no_bar() {
    let doc = laid_out(reading_unmeasured);
    let doc = doc.inner();
    let surface = left_bar(&doc, "#empty");
    assert!(
        surface.contains("0.0)") || surface.contains("alpha: 0"),
        "{surface}"
    );
    assert_ne!(left_bar(&doc, "#written"), surface);
}

/// A long message's columns are at most the view's height less a row
/// above and below, however tall the canopy over the view is: what the
/// thread measured, not the window's height less a one-row draft. (A
/// strip's columns may be down to three quarters of that, where that
/// fills its last column better.)
#[test]
fn a_long_message_is_no_taller_than_the_view_says() {
    let fits = |high: f64, most: f64| (most * 0.75..=most).contains(&high);
    let doc = laid_out(typing_with_viewed_400);
    let doc = doc.inner();
    let (_, _, high) = rect(&doc, node(&doc, "#long-words"));
    assert!(fits(high, 400.0 - 2.0 * 24.0), "{high}");
    // Before the view is measured, the window less the top row, its gap,
    // a one-row draft, and a row above and below.
    let doc = laid_out(reading_unmeasured);
    let doc = doc.inner();
    let (_, _, high) = rect(&doc, node(&doc, "#long-words"));
    assert!(fits(high, 850.0 - 34.0 - 14.0 - 4.0 * 24.0), "{high}");
}

/// Code is set in the monospace on its own field; prose is not.
#[test]
fn a_code_block_is_set_in_the_monospace_on_its_field() {
    let doc = laid_out(reading_unmeasured);
    let doc = doc.inner();
    let family = |selector: &str| {
        let styles = doc
            .get_node(node(&doc, selector))
            .unwrap()
            .primary_styles()
            .unwrap();
        format!("{:?}", styles.get_font().font_family)
    };
    assert!(family("#code").contains("Lilex"), "{}", family("#code"));
    assert!(!family("#prose").contains("Lilex"), "{}", family("#prose"));
    let background = |selector: &str| {
        let styles = doc
            .get_node(node(&doc, selector))
            .unwrap()
            .primary_styles()
            .unwrap();
        let color = styles.get_inherited_text().color;
        format!(
            "{:?}",
            styles
                .get_background()
                .background_color
                .resolve_to_absolute(&color)
        )
    };
    assert_ne!(background("#pre"), background("#prose"));
}
