//! `g w`: Helix's jump labels, as Zed's vim made them
//! (`helix_jump_to_word`): two letters over each word in view, the ones
//! nearest the point first, alternating forward and back, and the word
//! whose label is typed selected.

use std::ops::Range;

use parley_code_editor::Label;
use rho_gui_motion::{Letters as _, Selection, letter_end as after};

use super::Selections;
use crate::widget::Core;

/// The letters labels are made of: `aa`, `ab`, … `zz`.
const ALPHABET: [char; 26] = [
    'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's',
    't', 'u', 'v', 'w', 'x', 'y', 'z',
];
/// How many words get a label: one for each pair of letters.
const LIMIT: usize = ALPHABET.len() * ALPHABET.len();
/// How many letters, word and spaces after it, a label may hide.
const MOST_HIDDEN: usize = 16;
/// How many spaces before a word a label may be shifted into.
const MOST_SPACES_BEFORE: usize = 32;

/// A word a label goes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub label: [char; 2],
    pub word: Range<usize>,
    /// The end of the word's first two letters, which a label hides in a
    /// monospace font.
    pub first_two_end: usize,
}

/// How a label sits over its word in a proportional font.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fit {
    /// The end of what it hides, from the word's start.
    pub hide_end: usize,
    /// How far left of the word it starts, into the spaces before it.
    pub shift: f64,
    /// Its size, as a share of the text's: less where nothing more can
    /// be hidden.
    pub scale: f32,
}

/// The labels in view, and the first letter of one once it is typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Jump {
    first: Option<char>,
    targets: Vec<Target>,
}

/// What a letter typed while the labels show does.
pub(super) enum Press {
    /// It starts a label: the next letter ends it.
    Wait(Jump),
    /// It ends the label of this word.
    To(Range<usize>),
    /// No label goes on with it: the labels go.
    Miss,
}

impl Jump {
    /// `letter` typed, either case, as Zed's `handle_helix_jump_input`.
    pub(super) fn press(self, letter: char) -> Press {
        let letter = letter.to_ascii_lowercase();
        match self.first {
            None if self.targets.iter().any(|target| target.label[0] == letter) => {
                Press::Wait(Jump {
                    first: Some(letter),
                    ..self
                })
            }
            None => Press::Miss,
            Some(first) => self
                .targets
                .into_iter()
                .find(|target| target.label == [first, letter])
                .map_or(Press::Miss, |target| Press::To(target.word)),
        }
    }
}

impl Core {
    /// `g w`: labels over the words in view, but those a head is in;
    /// `None` when there are none.
    pub(super) fn show_jumps(&mut self, text: &str, selections: &Selections) -> Option<Jump> {
        // Where Zed's selections have their heads: past a selection's
        // last letter, when it is not reversed.
        let heads: Vec<usize> = selections
            .all
            .iter()
            .map(|s| match s.anchor < s.head {
                true => after(text, s.head),
                false => s.head,
            })
            .collect();
        let cursor = heads[selections.primary];
        let mut heads = heads;
        heads.sort_unstable();
        let view = self.editor.visible_range(&mut self.cx);
        let targets = targets(text, view.clone(), cursor, &heads);
        if targets.is_empty() {
            return None;
        }
        let (editor, cx) = (&mut self.editor, &mut self.cx);
        let mut width_of = |text: &str| editor.text_width(cx, text);
        let monospace = monospace(&mut width_of);
        let color = crate::look::jump_label();
        let labels = targets
            .iter()
            .map(|target| {
                let label: String = target.label.iter().collect();
                let fitted = match monospace {
                    true => Fit {
                        hide_end: target.first_two_end,
                        shift: 0.0,
                        scale: 1.0,
                    },
                    false => {
                        let label_width = width_of(&label);
                        fit(text, target, view.end, label_width, &mut width_of)
                    }
                };
                Label {
                    at: target.word.start,
                    text: label,
                    shift: fitted.shift,
                    scale: fitted.scale,
                    color,
                    covers: target.word.start..fitted.hide_end,
                }
            })
            .collect();
        self.editor.set_labels(labels);
        Some(Jump {
            first: None,
            targets,
        })
    }

    /// The label of `word` typed: the word selected, or in `v` each
    /// selection's head taken to it, as Zed's `finish_helix_jump`.
    pub(super) fn jump(&mut self, text: &str, word: Range<usize>, extending: bool) {
        let last = text.previous(word.end).unwrap_or(word.start);
        if !extending {
            self.set_selections(
                text,
                &[Selection {
                    anchor: word.start,
                    head: last,
                }],
                0,
            );
            return;
        }
        self.each(text, |s| {
            // Zed's tail: before the anchor's letter, or past it when
            // the selection is reversed.
            let tail = match s.anchor <= s.head {
                true => s.anchor,
                false => after(text, s.anchor),
            };
            match word.start >= tail {
                true => Selection {
                    anchor: tail,
                    head: last,
                },
                false => Selection {
                    anchor: s.end(),
                    head: word.start,
                },
            }
        });
    }
}

fn is_word(letter: char) -> bool {
    letter == '_' || letter.is_alphanumeric()
}

/// The words of two letters or more in `range` of `text`, but those a
/// head in `heads` (in order) falls in, labelled as Helix labels them:
/// forward of `cursor` and back from it in turn, so the first labels are
/// the nearest either way.
pub(crate) fn targets(
    text: &str,
    range: Range<usize>,
    cursor: usize,
    heads: &[usize],
) -> Vec<Target> {
    let mut words = Vec::new();
    let mut word: Option<(usize, usize, usize)> = None;
    let end = range.end;
    for (at, letter) in text[range.clone()].char_indices() {
        let at = range.start + at;
        match (is_word(letter), &mut word) {
            (true, None) => word = Some((at, at + letter.len_utf8(), 1)),
            (true, Some((_, first_two_end, count))) => {
                if *count == 1 {
                    *first_two_end = at + letter.len_utf8();
                }
                *count += 1;
            }
            (false, Some(_)) => words.extend(word.take().map(|word| (word, at))),
            (false, None) => {}
        }
    }
    words.extend(word.map(|word| (word, end)));
    let skipped = |start: usize, end: usize| {
        let next = heads.partition_point(|&head| head < start);
        heads.get(next).is_some_and(|&head| head < end)
    };
    let words: Vec<_> = words
        .into_iter()
        .filter(|&((start, _, count), end)| count >= 2 && !skipped(start, end))
        .map(|((start, first_two_end, _), end)| (start..end, first_two_end))
        .collect();
    let (mut back, forward): (Vec<_>, Vec<_>) =
        words.into_iter().partition(|(word, _)| word.start < cursor);
    back.reverse();
    let (mut forward, mut back) = (forward.into_iter(), back.into_iter());
    let mut ordered = Vec::new();
    loop {
        let mut pushed = false;
        for side in [&mut forward, &mut back] {
            if ordered.len() < LIMIT
                && let Some(word) = side.next()
            {
                ordered.push(word);
                pushed = true;
            }
        }
        if !pushed {
            break;
        }
    }
    ordered
        .into_iter()
        .enumerate()
        .map(|(index, (word, first_two_end))| Target {
            label: [
                ALPHABET[index / ALPHABET.len()],
                ALPHABET[index % ALPHABET.len()],
            ],
            word,
            first_two_end,
        })
        .collect()
}

/// Whether `width_of` measures a monospace font, as Zed tells: `i` as
/// wide as `w`, and `0` as `1`, within half a pixel.
pub(crate) fn monospace(mut width_of: impl FnMut(&str) -> f64) -> bool {
    let close = |a: f64, b: f64| (a - b).abs() <= 0.5;
    close(width_of("i"), width_of("w")) && close(width_of("0"), width_of("1"))
}

/// How a label `label_width` wide fits over `target`'s word in `text`,
/// whose part in view ends at `end`, as Zed's
/// `fit_proportional_jump_label` fits it: it hides the word's letters as
/// far as it needs, then the spaces after it (one stays before another
/// word), shifting left into the spaces before the word, and shrinks
/// when that is still not room enough, unless the word ends its line.
pub(crate) fn fit(
    text: &str,
    target: &Target,
    end: usize,
    label_width: f64,
    mut width_of: impl FnMut(&str) -> f64,
) -> Fit {
    let word = target.word.clone();
    // The spaces before the word, back to its line's start.
    let before: String = text[..word.start]
        .chars()
        .rev()
        .take_while(|&letter| letter != '\n' && letter != '\r' && letter.is_whitespace())
        .take(MOST_SPACES_BEFORE + 1)
        .collect();
    let spaces = before.chars().count();
    let stopped = text[..word.start].chars().rev().nth(spaces);
    let indentation = spaces <= MOST_SPACES_BEFORE
        && stopped.is_none_or(|letter| letter == '\n' || letter == '\r');
    let before: String = before
        .chars()
        .take(MOST_SPACES_BEFORE)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    // A gap stays between a label and the word before it.
    let gap = if indentation { 0.0 } else { 2.0 };
    let most_shift = (width_of(&before) - gap).max(0.0);
    // The spaces after the word, up to what follows them on its line.
    let after = &text[word.end..end];
    let spaces_after = after
        .char_indices()
        .take_while(|&(_, letter)| letter != '\n' && letter != '\r' && letter.is_whitespace());
    let (count_after, last_space, spaces_end) = spaces_after
        .fold((0, word.end, word.end), |(count, _, _), (at, letter)| {
            (count + 1, word.end + at, word.end + at + letter.len_utf8())
        });
    let next = text[spaces_end..end].chars().next();
    let line_ends = matches!(text[word.end..].chars().next(), None | Some('\n' | '\r'))
        || (next.is_some_and(|letter| letter == '\n' || letter == '\r') && count_after > 0);
    let hide_after = match (count_after, next) {
        (0, _) => word.end,
        (1, Some(letter)) if is_word(letter) => word.end,
        (_, Some(letter)) if is_word(letter) => last_space,
        _ => spaces_end,
    };

    let mut hidden = Hidden {
        text: String::new(),
        end: target.first_two_end,
        width: 0.0,
        letters: 0,
        word_letters: 0,
    };
    hidden.extend(
        text,
        word.clone(),
        word.end,
        label_width,
        most_shift,
        &mut width_of,
    );
    if label_width > 0.0 && (hidden.width + most_shift) / label_width < 1.0 && hide_after > word.end
    {
        hidden.extend(
            text,
            word.end..hide_after,
            word.end,
            label_width,
            most_shift,
            &mut width_of,
        );
    }
    let shift = match label_width > hidden.width {
        true => (label_width - hidden.width).min(most_shift),
        false => 0.0,
    };
    let scale = match label_width > 0.0 && !line_ends {
        true => match ((hidden.width + shift) / label_width).min(1.0) {
            scale if scale < 1.0 => scale * 0.99,
            _ => 1.0,
        },
        false => 1.0,
    };
    Fit {
        hide_end: hidden.end,
        shift,
        scale: scale as f32,
    }
}

/// What a label hides so far, from its word's start.
struct Hidden {
    text: String,
    end: usize,
    width: f64,
    letters: usize,
    word_letters: usize,
}

impl Hidden {
    /// Hides on through `range`, a letter at a time from the word's
    /// second, until the label fits.
    fn extend(
        &mut self,
        text: &str,
        range: Range<usize>,
        word_end: usize,
        label_width: f64,
        most_shift: f64,
        width_of: &mut impl FnMut(&str) -> f64,
    ) {
        for (at, letter) in text[range.clone()].char_indices() {
            let at = range.start + at;
            self.letters += 1;
            if self.letters > MOST_HIDDEN {
                return;
            }
            self.text.push(letter);
            if at < word_end && is_word(letter) {
                self.word_letters += 1;
            }
            if self.word_letters < 2 {
                continue;
            }
            self.end = at + letter.len_utf8();
            self.width = width_of(&self.text);
            if label_width <= 0.0 || (self.width + most_shift) / label_width >= 1.0 {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{fit, targets};

    #[test]
    fn words_alternate_forward_and_back_from_the_cursor_and_skip_heads() {
        let text = "one a two three four five";
        //          0   4 6   10    16   21
        let found = targets(text, 0..text.len(), 10, &[17]);
        let words: Vec<(&str, String)> = found
            .iter()
            .map(|t| (&text[t.word.clone()], t.label.iter().collect()))
            .collect();
        // `a` is one letter; `four` holds a head.
        assert_eq!(
            words,
            [
                ("three", "aa".to_owned()),
                ("two", "ab".to_owned()),
                ("five", "ac".to_owned()),
                ("one", "ad".to_owned()),
            ]
        );
        assert_eq!(found[0].first_two_end, 12);
        // A head at a word's end, past its last letter, leaves it.
        let found = targets("ab cd", 0..5, 0, &[2]);
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn past_twenty_six_the_first_letter_moves_on() {
        let text = vec!["ww"; 30].join(" ");
        let found = targets(&text, 0..text.len(), 0, &[]);
        assert_eq!(found[25].label, ['a', 'z']);
        assert_eq!(found[26].label, ['b', 'a']);
    }

    #[test]
    fn a_wide_label_hides_more_shifts_into_spaces_and_shrinks_at_the_last() {
        // Every letter 10 wide, spaces 4: a proportional font.
        let width = |text: &str| {
            text.chars()
                .map(|c| if c == ' ' { 4.0 } else { 10.0 })
                .sum()
        };
        let text = "xx  ab cd";
        let ab = &targets(text, 0..text.len(), 0, &[])[1];
        // A label 30 wide: `ab` is 20; one space after stays before `cd`
        // (a single one: none hidden), so 8 of the spaces before, less a
        // gap of 2, shift it.
        let fitted = fit(text, ab, text.len(), 30.0, width);
        assert_eq!(fitted.hide_end, 6);
        assert_eq!(fitted.shift, 6.0);
        assert!((fitted.scale - 26.0 / 30.0 * 0.99).abs() < 1e-6);
        // At its line's end a word keeps the label's full size.
        let text = "xx ab\ncd";
        let ab = &targets(text, 0..text.len(), 0, &[])[1];
        let fitted = fit(text, ab, text.len(), 30.0, width);
        assert_eq!((fitted.hide_end, fitted.scale), (5, 1.0));
        // Narrow enough: the first two letters alone.
        let fitted = fit(text, ab, text.len(), 20.0, width);
        assert_eq!((fitted.hide_end, fitted.shift, fitted.scale), (5, 0.0, 1.0));
    }
}
