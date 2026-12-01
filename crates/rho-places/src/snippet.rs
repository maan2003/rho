//! A remembered line as a row of `Places` shows it (`window.Places`): its
//! words without the backticks that mark code in a message, and, when the
//! words typed hit it far along, from a little before them, so the row
//! shows what it was found by rather than cutting it off.

use std::ops::Range;

/// How many characters of a line a row shows before the first words
/// typed, when they hit further along: about half a row, so the hit sits
/// near its middle.
const LEAD: usize = 48;

/// `text` without its backticks: what a row shows of words that mark
/// code, as `about ·` lines and found lines do.
pub fn unticked(text: &str) -> String {
    text.replace('`', "")
}

/// `line` as a found row shows it, and `marks`, the bytes the typed words
/// hit in it, moved to match: without backticks, and from a word shortly
/// before the first hit, led by `…`, when the hit starts further than
/// [`LEAD`] characters along.
pub fn snippet(line: &str, marks: &[Range<usize>]) -> (String, Vec<Range<usize>>) {
    // Where each byte of `line`, and its end, lands in the shown words.
    let mut shown = String::with_capacity(line.len());
    let mut at = Vec::with_capacity(line.len() + 1);
    for (offset, c) in line.char_indices() {
        at.resize(offset + 1, shown.len());
        if c != '`' {
            shown.push(c);
        }
    }
    at.resize(line.len() + 1, shown.len());
    let moved = |range: &Range<usize>| {
        let start = at[range.start.min(line.len())];
        let end = at[range.end.min(line.len())];
        (start < end).then_some(start..end)
    };
    let mut marks: Vec<Range<usize>> = marks.iter().filter_map(moved).collect();
    let Some(first) = marks.first().map(|mark| mark.start) else {
        return (shown, marks);
    };
    let before = shown[..first].chars().count();
    if before <= LEAD {
        return (shown, marks);
    }
    // From the first word that starts within `LEAD` characters of the hit.
    let earliest = shown[..first]
        .char_indices()
        .nth(before - LEAD)
        .map_or(first, |(offset, _)| offset);
    let from = match earliest == 0 || shown[..earliest].ends_with(char::is_whitespace) {
        true => earliest,
        false => shown[earliest..first]
            .find(char::is_whitespace)
            .map_or(earliest, |space| {
                let rest = &shown[earliest + space..];
                earliest + space + (rest.len() - rest.trim_start().len())
            }),
    };
    let lead = "…";
    for mark in &mut marks {
        mark.start = mark.start - from + lead.len();
        mark.end = mark.end - from + lead.len();
    }
    (format!("{lead}{}", &shown[from..]), marks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(line: &str, mark: &str) -> (String, Vec<String>) {
        let start = line.find(mark).unwrap();
        let (text, marks) = snippet(line, &[start..start + mark.len()]);
        let words = marks
            .iter()
            .map(|mark| text[mark.clone()].to_owned())
            .collect();
        (text, words)
    }

    #[test]
    fn backticks_go_and_the_marks_follow_the_words() {
        let (text, marks) = shown("pass a `ManualClock` in", "ManualClock");
        assert_eq!(text, "pass a ManualClock in");
        assert_eq!(marks, ["ManualClock"]);
        // A mark that takes in a backtick keeps only the words.
        let (text, marks) = snippet("a `b` c", &[2..5]);
        assert_eq!(&text[marks[0].clone()], "b");
        assert_eq!(
            unticked("about · `tide-sim` builds"),
            "about · tide-sim builds"
        );
    }

    #[test]
    fn a_hit_far_along_is_shown_from_a_word_shortly_before_it() {
        let line = "`tide-sim` builds its own `Scheduler` with `SystemClock::new()` in \
                    `sim/src/world.rs:88` (not `sim/lib.rs`), so swap in a `ManualClock` there";
        let (text, marks) = shown(line, "ManualClock");
        assert_eq!(marks, ["ManualClock"]);
        assert!(text.starts_with('…'), "{text}");
        // The hit sits about `LEAD` characters in, at a word's start.
        let before = text[..text.find("ManualClock").unwrap()].chars().count();
        assert!((LEAD / 2..=LEAD + 1).contains(&before), "{before}: {text}");
        let first = text.trim_start_matches('…').split(' ').next().unwrap();
        assert!(
            line.replace('`', "").contains(&format!(" {first} ")),
            "{text}"
        );
        assert!(text.ends_with("ManualClock there"));
    }

    #[test]
    fn a_hit_near_the_start_keeps_the_line_whole() {
        let line = format!("{} ManualClock", "word ".repeat(9));
        let (text, marks) = shown(&line, "ManualClock");
        assert_eq!(text, line);
        assert_eq!(marks, ["ManualClock"]);
    }

    #[test]
    fn a_line_without_a_mark_is_only_unticked() {
        assert_eq!(snippet("`a` b", &[]), ("a b".to_owned(), Vec::new()));
    }
}
