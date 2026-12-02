//! How the thread's style sheets lay a thread out (`chat.css`, with the
//! message's `message.css` and the frame's tokens): the marks beside a
//! message and the draft, a long message's height, and code.

use blitz_dom::{BaseDocument, Document as _, NodeId};
use blitz_traits::shell::{ColorScheme, Viewport};
use dioxus_native::prelude::*;
use dioxus_native::{DioxusDocument, DocumentConfig};
use rho_gui_frame::Theme;

/// A thread's sheet as `Thread` draws it, with the class `chat-thread`
/// adds while the draft is written in, and its first two messages
/// `focused` or not.
fn thread(typing: bool, viewed: &'static str, focused: bool) -> Element {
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
                        div { class: "written",
                            div { id: "empty", class: "draft empty" }
                            div { id: "placeholder", class: "placeholder", "Reply…" }
                        }
                        div { id: "empty-nor", class: "draft here reading empty" }
                        div { id: "empty-ins", class: "draft here empty" }
                        div { id: "written", class: "draft", "words" }
                    }
                }
                div { class: "view",
                    div { class: "scroll", style: "{viewed}",
                        div { class: "sheet",
                            div { class: "messages",
                                div {
                                    div { id: "mine", class: if focused { "message mine focused" } else { "message mine" },
                                        div { id: "mine-words", class: "words", "a message of the user's" }
                                    }
                                }
                                div {
                                    div { id: "agents", class: if focused { "message focused" } else { "message" },
                                        div { id: "agents-words", class: "words",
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
    thread(true, "--viewed: 400px;", true)
}

fn reading_unmeasured() -> Element {
    thread(false, "", true)
}

fn reading_unfocused() -> Element {
    thread(false, "", false)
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

/// How a colour reads once resolved, for comparing one drawn with one the
/// theme names.
fn oklch(lightness: f32, chroma: f32, hue: f32, alpha: f32) -> String {
    format!(
        "AbsoluteColor {{ components: ColorComponents({lightness:?}, {chroma:?}, {hue:?}), \
         alpha: {alpha:?}, color_space: Oklch, flags: ColorFlags(0) }}"
    )
}

/// Whether a colour, as [`left_bar`] and [`field`] give it, draws nothing.
fn clear(color: String) -> bool {
    color.contains("alpha: 0.0,")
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

/// The colour of `selector`'s background.
fn field(doc: &BaseDocument, selector: &str) -> String {
    let styles = doc
        .get_node(node(doc, selector))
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
}

/// The colour a strip's column pips that show are drawn in
/// (`scrollbar-color`'s thumb), and the others' (its track).
fn pips(doc: &BaseDocument, selector: &str) -> (String, String) {
    match doc.get_node(node(doc, selector)).unwrap().scrollbar_color() {
        blitz_dom::node::ScrollbarColor::Colors { thumb, track } => {
            (format!("{thumb:?}"), format!("{track:?}"))
        }
        blitz_dom::node::ScrollbarColor::Auto => panic!("{selector} names no pip colours"),
    }
}

/// Where `selector` is drawn: its edges, in CSS pixels.
fn edges(doc: &BaseDocument, selector: &str) -> (f64, f64, f64, f64) {
    let rect = doc.get_client_bounding_rect(node(doc, selector)).unwrap();
    (rect.x, rect.y, rect.width, rect.height)
}

/// Stepping onto a message with `j` and `k` only paints: the message, its
/// words and the messages under it are where they were, to the pixel.
#[test]
fn focusing_a_message_moves_nothing() {
    let focused = laid_out(reading_unmeasured);
    let unfocused = laid_out(reading_unfocused);
    for selector in [
        "#mine",
        "#mine-words",
        "#agents",
        "#agents-words",
        "#prose",
        "#long-words",
    ] {
        assert_eq!(
            edges(&focused.inner(), selector),
            edges(&unfocused.inner(), selector),
            "{selector}"
        );
    }
}

/// A message's field reaches 5 px above and below its words and 12 px past
/// them, while its words start on the sheet's edge, 36 px in, as they did
/// without it.
#[test]
fn a_messages_field_lies_around_its_words() {
    let doc = laid_out(reading_unmeasured);
    let doc = doc.inner();
    let (x, y, wide, high) = edges(&doc, "#agents");
    let (words_x, words_y, _, words_high) = edges(&doc, "#prose");
    // The bar 12 px left of the sheet's edge, the words on it.
    assert_eq!((x, words_x), (24.0, 36.0));
    assert_eq!(words_y - y, 5.0);
    let (_, _, words_wide, _) = edges(&doc, "#prose");
    assert!(high >= words_high + 10.0, "{high} {words_high}");
    // The measure of words, with the bar and its 10 px of air before them
    // and 12 px past them.
    assert_eq!(wide, 2.0 + 10.0 + words_wide + 12.0);
}

/// The focused message lies on a whisper of a field with its bar in the
/// title's colour; the user's own on a whisper of teal with a brighter
/// teal bar. No second bar is drawn beside it.
#[test]
fn a_focused_message_lies_on_a_wash_with_one_bar() {
    let doc = laid_out(reading_unmeasured);
    let doc = doc.inner();
    assert_eq!(field(&doc, "#agents"), oklch(0.251, 0.019, 150.0, 1.0));
    assert_eq!(left_bar(&doc, "#agents"), oklch(0.78, 0.012, 95.0, 1.0));
    assert_eq!(field(&doc, "#mine"), oklch(0.253, 0.026, 172.0, 1.0));
    assert_eq!(left_bar(&doc, "#mine"), oklch(0.82, 0.125, 185.0, 1.0));
    for selector in ["#mine", "#agents"] {
        assert!(
            doc.get_node(node(&doc, selector))
                .unwrap()
                .before()
                .is_none(),
            "{selector}"
        );
    }
    // Unfocused, an agent's message has no field and no bar, the user's
    // its teal bar alone.
    let doc = laid_out(reading_unfocused);
    let doc = doc.inner();
    assert!(clear(field(&doc, "#agents")));
    assert!(clear(left_bar(&doc, "#agents")));
    assert!(clear(field(&doc, "#mine")));
    assert_eq!(left_bar(&doc, "#mine"), oklch(0.6, 0.085, 185.0, 1.0));
}

/// While the draft is written in, its point is the one mark: the focused
/// message shows no field, and the user's keeps its own teal bar.
#[test]
fn writing_in_the_draft_hides_the_messages_focus() {
    let doc = laid_out(typing_with_viewed_400);
    let doc = doc.inner();
    assert!(clear(field(&doc, "#agents")));
    assert!(clear(left_bar(&doc, "#agents")));
    assert!(clear(field(&doc, "#mine")));
    assert_eq!(left_bar(&doc, "#mine"), oklch(0.6, 0.085, 185.0, 1.0));
}

/// A strip's pips that show are in the title's colour while its message
/// is focused, and amber otherwise or while the draft is written in; the
/// others in the seam's.
#[test]
fn the_pips_that_show_are_bright_on_the_focused_message() {
    let seam = oklch(0.32, 0.018, 150.0, 1.0);
    let amber = oklch(0.795, 0.145, 78.0, 0.42);
    let doc = laid_out(reading_unmeasured);
    assert_eq!(
        pips(&doc.inner(), "#agents-words"),
        (oklch(0.78, 0.012, 95.0, 1.0), seam.clone())
    );
    assert_eq!(
        pips(&doc.inner(), "#long-words"),
        (amber.clone(), seam.clone())
    );
    let doc = laid_out(typing_with_viewed_400);
    assert_eq!(pips(&doc.inner(), "#agents-words"), (amber, seam));
}

/// An empty draft keeps a faint teal rail where the keys are not; where
/// they are, the rail is the point's colour: the title's in `NOR`, teal in
/// `INS`. One with words has the user's bar.
#[test]
fn an_empty_draft_keeps_a_faint_rail() {
    let doc = laid_out(reading_unmeasured);
    let doc = doc.inner();
    assert_eq!(left_bar(&doc, "#empty"), oklch(0.6, 0.085, 185.0, 0.38));
    assert_eq!(left_bar(&doc, "#empty-nor"), oklch(0.78, 0.012, 95.0, 1.0));
    assert_eq!(left_bar(&doc, "#empty-ins"), oklch(0.82, 0.125, 185.0, 1.0));
    assert_eq!(left_bar(&doc, "#written"), oklch(0.6, 0.085, 185.0, 1.0));
}

/// The placeholder sits on the draft's row, past the point: 16 px past the
/// sheet's edge, clear of `NOR`'s block an em wide; 6 px, `design.caret
/// air` past `INS`'s bar.
#[test]
fn the_placeholder_clears_the_point() {
    let doc = laid_out(reading_unmeasured);
    let doc = doc.inner();
    let (x, y, _, high) = edges(&doc, "#placeholder");
    let (_, draft_y, _, draft_high) = edges(&doc, "#empty");
    assert_eq!((x, y, high), (36.0 + 16.0, draft_y, draft_high));
    let doc = laid_out(typing_with_viewed_400);
    let (x, _, _, _) = edges(&doc.inner(), "#placeholder");
    assert_eq!(x, 36.0 + 6.0);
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
