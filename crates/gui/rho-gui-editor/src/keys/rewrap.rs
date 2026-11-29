//! `gq` and an object: the lines it is on rewrapped, as gpui's Zed
//! rewrapped text of no language (`editor::rewrap`): each run of lines
//! between empty ones becomes one paragraph, its words filled up to 80
//! columns after the indent of its first line, the first line of the
//! paragraph and every one after alike.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation as _;

/// Zed's `preferred_line_length`, which rho-gui left as it was.
const WIDTH: usize = 80;
/// How many columns a tab in an indent takes.
const TAB: usize = 4;

/// The edits that rewrap the paragraphs of `lines`, whole lines of
/// `text`; none for a paragraph wrapped already.
pub(super) fn rewraps(text: &str, lines: Range<usize>) -> Vec<(Range<usize>, String)> {
    let mut edits = Vec::new();
    // The paragraph so far: where it starts and ends.
    let mut paragraph: Option<Range<usize>> = None;
    let mut start = lines.start;
    for line in text[lines.clone()].split('\n') {
        let end = start + line.len();
        if line.trim().is_empty() {
            edits.extend(paragraph.take().and_then(|taken| rewrap(text, taken)));
        } else {
            paragraph = Some(paragraph.map_or(start, |taken| taken.start)..end);
        }
        start = end + 1;
    }
    edits.extend(paragraph.and_then(|taken| rewrap(text, taken)));
    edits
}

/// The paragraph at `range` filled, unless it is filled already.
fn rewrap(text: &str, range: Range<usize>) -> Option<(Range<usize>, String)> {
    let paragraph = &text[range.clone()];
    let indent = &paragraph[..paragraph.len() - paragraph.trim_start_matches([' ', '\t']).len()];
    let indent_width = indent.chars().fold(0, |width, c| {
        if c == '\t' {
            width / TAB * TAB + TAB
        } else {
            width + 1
        }
    });
    let mut filled = String::new();
    let mut line = indent.to_owned();
    let mut width = indent_width;
    for word in paragraph.split(breaks).filter(|word| !word.is_empty()) {
        let letters = word.graphemes(true).count();
        if width > indent_width && width + 1 + letters > WIDTH {
            filled.push_str(&line);
            filled.push('\n');
            line = indent.to_owned();
            width = indent_width;
        }
        if width > indent_width {
            line.push(' ');
            width += 1;
        }
        line.push_str(word);
        width += letters;
    }
    filled.push_str(&line);
    (filled != paragraph).then_some((range, filled))
}

/// Whether a line may break at `c`: a space, but not one that keeps the
/// words on its sides together.
fn breaks(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\u{00A0}' | '\u{2007}' | '\u{202F}')
}
