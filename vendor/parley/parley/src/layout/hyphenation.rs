// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Hyphenation opportunities, found once when a layout is built.
//!
//! A word is hyphenated by the Liang patterns of its [locale](crate::StyleProperty::Locale)
//! (from [`hypher`]) when all of its letters have [`Hyphens::Auto`]. Only words that read as
//! words are hyphenated: a word is the text between white space, less the brackets and quotes
//! around it and the punctuation after it, and it is left whole if it is shorter than
//! [`MIN_WORD_LETTERS`], has anything but letters in it (so URLs, paths, `snake_case`,
//! `dotted.names`, `:sigils`, numbers and words already holding a hyphen or an apostrophe), or has
//! a capital after its first letter (`camelCase`, acronyms). A hyphen leaves at least
//! [`MIN_LETTERS_BEFORE`] letters on the line and carries at least [`MIN_LETTERS_AFTER`] to the
//! next.

use alloc::vec::Vec;

use parley_engine::ShapedText;
use skrifa::MetadataProvider;
use skrifa::prelude::{LocationRef, Size};
use skrifa::raw::types::F2Dot14;
use smallvec::SmallVec;

use crate::Hyphens;
use crate::resolve::ResolvedStyle;
use crate::style::Brush;

/// Words with fewer letters than this are never hyphenated.
pub(crate) const MIN_WORD_LETTERS: usize = 6;
/// The fewest letters a hyphen leaves at the end of a line.
pub(crate) const MIN_LETTERS_BEFORE: usize = 2;
/// The fewest letters a hyphen carries to the next line.
pub(crate) const MIN_LETTERS_AFTER: usize = 3;

/// A place where a word may be hyphenated: a line may end before the character at `char_index`,
/// with a hyphen after the line's last glyph.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct HyphenationPoint {
    /// The first character after the hyphen, as an index into [`ShapedText::characters`].
    pub(crate) char_index: u32,
    /// The hyphen, in the font of the character before it.
    pub(crate) hyphen: Hyphen,
}

/// A hyphen glyph, drawn after the last glyph of a hyphenated line.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Hyphen {
    /// The glyph's id in its run's font.
    pub(crate) glyph_id: u32,
    /// The glyph's advance.
    pub(crate) advance: f32,
}

/// The hyphen ending a line.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct LineHyphen {
    pub(crate) hyphen: Hyphen,
    /// The hyphen follows the glyphs of the shaped clusters before this one.
    pub(crate) after_cluster: u32,
}

/// The hyphenation opportunities of `text`, in text order.
///
/// `char_styles` holds the style index of each character of `text`; `shaped_text` is the text as
/// shaped, and its runs give each hyphen its font. Words in right-to-left runs are not hyphenated.
pub(crate) fn hyphenation_points<B: Brush>(
    text: &str,
    styles: &[ResolvedStyle<B>],
    char_styles: &[u16],
    shaped_text: &ShapedText,
    points: &mut Vec<HyphenationPoint>,
) {
    points.clear();
    if !styles.iter().any(|style| style.hyphens == Hyphens::Auto) {
        return;
    }
    let mut hyphens = HyphenCache::default();
    let mut word: SmallVec<[(u32, char); 32]> = SmallVec::new();
    let mut chars = text.chars().enumerate();
    loop {
        let next = chars.next();
        match next {
            Some((index, c)) if !c.is_whitespace() && c != '\u{FFFC}' => {
                word.push((index as u32, c));
                continue;
            }
            _ => {}
        }
        hyphenate_word(
            &word,
            styles,
            char_styles,
            shaped_text,
            &mut hyphens,
            points,
        );
        word.clear();
        if next.is_none() {
            break;
        }
    }
}

/// Pushes the hyphenation points of `word`, its characters with their indices, onto `points`.
fn hyphenate_word<B: Brush>(
    word: &[(u32, char)],
    styles: &[ResolvedStyle<B>],
    char_styles: &[u16],
    shaped_text: &ShapedText,
    hyphens: &mut HyphenCache,
    points: &mut Vec<HyphenationPoint>,
) {
    // The letters of the word, without the brackets, quotes and punctuation around it.
    let start = word
        .iter()
        .position(|&(_, c)| !is_opening(c))
        .unwrap_or(word.len());
    let end = word
        .iter()
        .rposition(|&(_, c)| !is_closing(c))
        .map_or(0, |end| end + 1);
    let Some(letters) = word.get(start..end) else {
        return;
    };
    if letters.len() < MIN_WORD_LETTERS
        || !letters.iter().all(|(_, c)| c.is_alphabetic())
        || letters[1..].iter().any(|(_, c)| c.is_uppercase())
    {
        return;
    }
    let style = |index: u32| &styles[usize::from(char_styles[index as usize])];
    let first_style = style(letters[0].0);
    let Some(lang) = first_style.locale.and_then(hypher_lang) else {
        return;
    };
    if !letters.iter().all(|&(index, _)| {
        let style = style(index);
        style.hyphens == Hyphens::Auto && style.locale == first_style.locale
    }) {
        return;
    }

    let letters_text: SmallVec<[u8; 64]> = {
        let mut bytes = SmallVec::new();
        let mut buf = [0; 4];
        for (_, c) in letters {
            bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
        bytes
    };
    let letters_text =
        core::str::from_utf8(&letters_text).expect("encoded from chars, so valid UTF-8");
    let (before, after) = lang.bounds();
    let syllables = hypher::hyphenate_bounded(
        letters_text,
        lang,
        before.max(MIN_LETTERS_BEFORE),
        after.max(MIN_LETTERS_AFTER),
    );
    let mut letter = 0;
    let mut syllables = syllables.peekable();
    while let Some(syllable) = syllables.next() {
        if syllables.peek().is_none() {
            break;
        }
        letter += syllable.chars().count();
        let char_index = letters[letter].0;
        if let Some(hyphen) = hyphens.hyphen(shaped_text, char_index - 1) {
            points.push(HyphenationPoint { char_index, hyphen });
        }
    }
}

/// Whether `c` can open a word without making it something other than a word, as an opening
/// bracket or quote does and a sigil like `:`, `@` or `#` does not.
fn is_opening(c: char) -> bool {
    matches!(
        c,
        '(' | '['
            | '{'
            | '"'
            | '\''
            | '\u{201C}'
            | '\u{2018}'
            | '\u{00AB}'
            | '\u{00BF}'
            | '\u{00A1}'
    )
}

/// Whether `c` can close a word without making it something other than a word: a closing bracket
/// or quote, or punctuation ending a clause or sentence.
fn is_closing(c: char) -> bool {
    matches!(
        c,
        ')' | ']'
            | '}'
            | '"'
            | '\''
            | '\u{201D}'
            | '\u{2019}'
            | '\u{00BB}'
            | '.'
            | ','
            | ';'
            | ':'
            | '!'
            | '?'
            | '\u{2026}'
    )
}

/// The hyphenation patterns for `locale`, if there are any.
fn hypher_lang(locale: crate::Language) -> Option<hypher::Lang> {
    let code: [u8; 2] = locale.language().as_bytes().try_into().ok()?;
    hypher::Lang::from_iso(code)
}

/// The hyphen of the last shaped run looked up, which is usually that of the next.
#[derive(Default)]
struct HyphenCache {
    run: Option<(usize, Option<Hyphen>)>,
}

impl HyphenCache {
    /// The hyphen in the font of the run holding character `char_index`, if it is left-to-right
    /// and its font has a hyphen.
    fn hyphen(&mut self, shaped_text: &ShapedText, char_index: u32) -> Option<Hyphen> {
        let runs = shaped_text.runs();
        let run_index = runs.partition_point(|run| run.characters_range.end <= char_index);
        match self.run {
            Some((cached, hyphen)) if cached == run_index => return hyphen,
            _ => {}
        }
        let hyphen = runs
            .get(run_index)
            .filter(|run| !run.bidi_level.is_rtl())
            .and_then(|run| {
                let font = &shaped_text.fonts()[run.font_index];
                let font =
                    skrifa::FontRef::from_index(font.font.data.as_ref(), font.font.index).ok()?;
                let charmap = font.charmap();
                let glyph_id = charmap.map('\u{2010}').or_else(|| charmap.map('-'))?;
                let coords: SmallVec<[F2Dot14; 8]> = shaped_text.normalized_coords()
                    [run.normalized_coords_range.clone()]
                .iter()
                .map(|coord| F2Dot14::from_bits(coord.to_bits()))
                .collect();
                let advance = font
                    .glyph_metrics(Size::new(run.font_size), LocationRef::new(&coords))
                    .advance_width(glyph_id)?;
                Some(Hyphen {
                    glyph_id: glyph_id.to_u32(),
                    advance,
                })
            });
        self.run = Some((run_index, hyphen));
        hyphen
    }
}
