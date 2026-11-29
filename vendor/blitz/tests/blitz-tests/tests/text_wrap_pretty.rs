//! `text-wrap-style: pretty` and `hyphens: auto` reach Parley's optimal line
//! breaker and its hyphenation.

use blitz_dom::{BaseDocument, node::TextLayout};
use blitz_test_harness::Harness;

fn inline<'a>(doc: &'a BaseDocument, selector: &str) -> &'a TextLayout {
    let id = doc.query_selector(selector).unwrap().unwrap();
    doc.get_node(id)
        .unwrap()
        .element_data()
        .unwrap()
        .inline_layout_data
        .as_ref()
        .unwrap()
}

/// The text of each line, with the whitespace it broke at.
fn lines(attrs: &str, style: &str, text: &str) -> Vec<String> {
    let harness = Harness::from_html(&format!(
        "<div id='test' {attrs} style='font: 16px monospace; {style}'>{text}</div>",
    ));
    let doc = harness.base();
    let layout = inline(&doc, "#test");
    layout
        .layout
        .lines()
        .map(|line| layout.text[line.text_range()].to_owned())
        .collect()
}

/// Whether a line before the last ends inside a word, which only hyphenation does.
fn hyphenated(lines: &[String]) -> bool {
    let (_, before_last) = lines.split_last().unwrap();
    before_last
        .iter()
        .any(|line| !line.ends_with(char::is_whitespace))
}

#[test]
fn pretty_keeps_a_word_from_standing_alone_on_the_last_line() {
    // Find a word count for which greedy breaking leaves the last word alone.
    let width = "width: 320px";
    let text = (30..80)
        .map(|words| vec!["abcd"; words].join(" "))
        .find(|text| lines("", width, text).last().unwrap() == "abcd")
        .unwrap();
    let pretty = lines("", &format!("{width}; text-wrap-style: pretty"), &text);
    assert!(pretty.last().unwrap().split(' ').count() >= 2, "{pretty:?}");
}

#[test]
fn hyphens_auto_needs_pretty_wrapping_and_a_language() {
    let text = "an extraordinarily unconventional arrangement of words today";
    let lang = "lang='en'";
    let pretty = "width: 10ch; text-wrap-style: pretty";
    assert!(hyphenated(&lines(lang, &format!("{pretty}; hyphens: auto"), text)));
    assert!(!hyphenated(&lines("", &format!("{pretty}; hyphens: auto"), text)));
    assert!(!hyphenated(&lines(lang, &format!("{pretty}; hyphens: manual"), text)));
    assert!(!hyphenated(&lines(lang, "width: 10ch; hyphens: auto", text)));
}
