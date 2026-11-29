// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Tests for optimal line breaking (`TextWrapStyle::Pretty`) and hyphenation.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::utils::{
    ColorBrush,
    fonts::{FONT_FAMILY_LIST, create_font_context},
};
use crate::layout::hyphenation::{MIN_LETTERS_AFTER, MIN_LETTERS_BEFORE};
use crate::{
    FontContext, FontFamily, Hyphens, Layout, LayoutContext, OverflowWrap, StyleProperty,
    TextWrapStyle, YieldData,
};

struct Env {
    fcx: FontContext,
    lcx: LayoutContext<ColorBrush>,
}

impl Env {
    fn new() -> Self {
        Self {
            fcx: create_font_context(),
            lcx: LayoutContext::new(),
        }
    }

    fn layout(
        &mut self,
        text: &str,
        width: f32,
        style: TextWrapStyle,
        hyphens: Hyphens,
    ) -> Layout<ColorBrush> {
        self.layout_with(text, width, style, &[StyleProperty::Hyphens(hyphens)])
    }

    fn layout_with(
        &mut self,
        text: &str,
        width: f32,
        style: TextWrapStyle,
        properties: &[StyleProperty<'static, ColorBrush>],
    ) -> Layout<ColorBrush> {
        let mut layout = self.build(text, style, properties);
        layout.break_all_lines(Some(width));
        layout
    }

    fn build(
        &mut self,
        text: &str,
        style: TextWrapStyle,
        properties: &[StyleProperty<'static, ColorBrush>],
    ) -> Layout<ColorBrush> {
        let mut builder = self.lcx.ranged_builder(&mut self.fcx, text, 1., false);
        builder.push_default(FontFamily::from(FONT_FAMILY_LIST));
        builder.push_default(StyleProperty::FontSize(16.));
        builder.push_default(StyleProperty::Locale(Some("en-US".parse().unwrap())));
        for property in properties {
            builder.push_default(property.clone());
        }
        let mut layout = builder.build(text);
        layout.set_text_wrap_style(style);
        layout
    }
}

/// Breaks `layout` into lines `widths` wide at first and `rest` wide after, as a caller narrowing
/// lines beside a float does, telling the breaker the widths ahead if `ahead`.
fn break_shaped(layout: &mut Layout<ColorBrush>, widths: &[f32], rest: f32, ahead: bool) {
    let mut breaker = layout.break_lines();
    let mut line = 0;
    loop {
        let state = breaker.state_mut();
        state.set_layout_max_advance(rest);
        state.set_line_max_advance(widths.get(line).copied().unwrap_or(rest));
        if ahead {
            breaker.set_next_line_max_advances(widths.get(line + 1..).unwrap_or_default());
        }
        match breaker.break_next() {
            Some(YieldData::LineBreak(_)) => line += 1,
            Some(_) => {}
            None => break,
        }
    }
    breaker.finish();
}

/// The width of line `line` of lines `widths` wide at first and `rest` after.
fn width_of(widths: &[f32], rest: f32, line: usize) -> f32 {
    widths.get(line).copied().unwrap_or(rest)
}

/// The lines of `layout` as text, each hyphenated one ending in `-`.
fn lines(layout: &Layout<ColorBrush>, text: &str) -> Vec<String> {
    layout
        .lines()
        .map(|line| {
            let mut words = String::from(text[line.text_range()].trim_end());
            if line.data.hyphen.is_some() {
                words.push('-');
            }
            words
        })
        .collect()
}

const PARAGRAPH: &str = "The line breaker chooses every break of a paragraph together, \
weighing each way of breaking it against the others, so that no line is left much shorter than \
the lines around it and the last line does not hold a single short word alone at the end.";

/// A paragraph of the length of a message's, with long words.
const LONG: &str = "Typesetting systems have long distinguished between the greedy approach, \
which fills each line with as many words as it can hold before moving on, and the total-fit \
approach, which considers the paragraph as a whole. The difference is most visible in narrow \
columns, where a single long word that does not fit can leave a conspicuously short line behind \
it, and where the final line of a paragraph sometimes holds nothing but one solitary syllable. \
Hyphenation helps considerably: dividing an unwieldy word between two lines evens the rag, \
provided that hyphens do not pile up on consecutive lines and never break the paragraph's last \
word.";

/// The room left at the end of each line of `layout` but its last, squared, in percent of `width`.
fn squared_slack(layout: &Layout<ColorBrush>, width: f32) -> f32 {
    let lines: Vec<_> = layout.lines().collect();
    lines[..lines.len() - 1]
        .iter()
        .map(|line| {
            let metrics = line.metrics();
            let slack = 100. * (width - (metrics.advance - metrics.hanging_advance)) / width;
            slack * slack
        })
        .sum()
}

/// The part of `width` the last line of `layout` fills.
fn last_line_fill(layout: &Layout<ColorBrush>, width: f32) -> f32 {
    let metrics = *layout.lines().last().unwrap().metrics();
    (metrics.advance - metrics.hanging_advance) / width
}

/// Checks that the lines of `layout` hold all of `text`, in order, and each fits in `width`.
fn assert_lines_hold(layout: &Layout<ColorBrush>, text: &str, width: f32) {
    let mut end = 0;
    for line in layout.lines() {
        let range = line.text_range();
        assert_eq!(range.start, end, "lines are contiguous at width {width}");
        end = range.end;
        let metrics = line.metrics();
        assert!(
            metrics.advance - metrics.hanging_advance <= width + 0.1,
            "line {:?} is {} wide in {width}",
            &text[range],
            metrics.advance - metrics.hanging_advance,
        );
    }
    assert_eq!(
        end,
        text.len(),
        "the lines hold the whole text at width {width}"
    );
}

#[test]
fn pretty_leaves_no_word_alone_on_the_last_line() {
    let mut env = Env::new();
    let greedy = env.layout(PARAGRAPH, 260., TextWrapStyle::Auto, Hyphens::Manual);
    let pretty = env.layout(PARAGRAPH, 260., TextWrapStyle::Pretty, Hyphens::Manual);

    assert_eq!(lines(&greedy, PARAGRAPH).last().unwrap(), "end.");
    assert_eq!(lines(&pretty, PARAGRAPH).last().unwrap(), "the end.");
    assert_lines_hold(&pretty, PARAGRAPH, 260.);
}

#[test]
fn pretty_lines_are_no_more_ragged_than_greedy_ones() {
    // Where the greedy last line is not short, pretty breaking pays no penalty to beat it, so its
    // lines can't be more ragged.
    let mut env = Env::new();
    let mut evened = 0;
    let mut compared = 0;
    for width in (150..600).step_by(7) {
        let width = width as f32;
        let greedy = env.layout(LONG, width, TextWrapStyle::Auto, Hyphens::Manual);
        let pretty = env.layout(LONG, width, TextWrapStyle::Pretty, Hyphens::Manual);
        assert_lines_hold(&pretty, LONG, width);
        if f64::from(last_line_fill(&greedy, width)) < crate::layout::pretty::SHORT_LAST_LINE {
            continue;
        }
        compared += 1;
        let (greedy, pretty) = (squared_slack(&greedy, width), squared_slack(&pretty, width));
        assert!(
            pretty <= greedy + 0.01,
            "at width {width}, pretty lines leave {pretty} and greedy ones {greedy}"
        );
        if pretty < greedy - 1. {
            evened += 1;
        }
    }
    assert!(compared > 30, "only {compared} widths compared");
    assert!(
        evened > compared / 4,
        "pretty breaking evened {evened} of {compared}"
    );
}

#[test]
fn a_hyphen_never_ends_the_line_before_the_last() {
    let mut env = Env::new();
    let mut hyphenated = 0;
    for width in (150..600).step_by(3) {
        let width = width as f32;
        let layout = env.layout(LONG, width, TextWrapStyle::Pretty, Hyphens::Auto);
        assert_lines_hold(&layout, LONG, width);
        let hyphens: Vec<bool> = layout
            .lines()
            .map(|line| line.data.hyphen.is_some())
            .collect();
        hyphenated += hyphens.iter().filter(|&&h| h).count();
        assert!(
            hyphens.len() < 2 || !hyphens[hyphens.len() - 2] && !hyphens[hyphens.len() - 1],
            "at width {width}: {:?}",
            lines(&layout, LONG)
        );
    }
    assert!(hyphenated > 20, "only {hyphenated} hyphens");
}

#[test]
fn greedy_breaking_hyphenates_nothing() {
    let mut env = Env::new();
    for width in (150..600).step_by(10) {
        let layout = env.layout(LONG, width as f32, TextWrapStyle::Auto, Hyphens::Auto);
        assert!(layout.lines().all(|line| line.data.hyphen.is_none()));
    }
}

#[test]
fn a_hyphen_is_drawn_after_the_line_and_is_not_in_its_text() {
    let mut env = Env::new();
    // At this width, "considerably" is hyphenated.
    let width = (150..600)
        .map(|width| width as f32)
        .find(|&width| {
            let layout = env.layout(LONG, width, TextWrapStyle::Pretty, Hyphens::Auto);
            lines(&layout, LONG)
                .iter()
                .any(|line| line.ends_with("consid-"))
        })
        .expect("some width hyphenates \"considerably\"");
    let layout = env.layout(LONG, width, TextWrapStyle::Pretty, Hyphens::Auto);
    let line = layout
        .lines()
        .find(|line| line.data.hyphen.is_some())
        .unwrap();
    assert!(LONG[line.text_range()].ends_with("consid"));

    let hyphen = line.data.hyphen.unwrap().hyphen;
    let runs: Vec<_> = line
        .items()
        .filter_map(|item| match item {
            crate::PositionedLayoutItem::GlyphRun(run) => Some(run),
            crate::PositionedLayoutItem::InlineBox(_) => None,
        })
        .collect();
    let last = runs.last().unwrap();
    let glyphs: Vec<_> = last.positioned_glyphs().collect();
    let drawn = glyphs.last().unwrap();
    assert_eq!(drawn.id, hyphen.glyph_id);
    assert_eq!(drawn.advance, hyphen.advance);
    // The hyphen is the advance of a hyphen in the font, past the "d" before it.
    let d = glyphs[glyphs.len() - 2];
    assert_eq!(drawn.x, d.x + d.advance);
    assert!(
        hyphen.advance > 2. && hyphen.advance < 10.,
        "{}",
        hyphen.advance
    );
    // The line's advance includes it.
    let runs_advance: f32 = runs.iter().map(|run| run.advance()).sum();
    assert!((runs_advance - line.metrics().advance).abs() < 0.01);
    assert!((last.offset() + last.advance() - (drawn.x + drawn.advance)).abs() < 0.01);
}

/// The words of `text` that get hyphenation points, with the points as `-`.
fn hyphenated_words(
    env: &mut Env,
    text: &str,
    properties: &[StyleProperty<'static, ColorBrush>],
) -> Vec<String> {
    let layout = env.layout_with(text, f32::MAX, TextWrapStyle::Pretty, properties);
    let chars: Vec<char> = text.chars().collect();
    let points: Vec<usize> = layout
        .data
        .hyphenation_points
        .iter()
        .map(|point| point.char_index as usize)
        .collect();
    let mut words = Vec::new();
    let mut start = 0;
    for (index, word) in text.split(' ').enumerate() {
        let _ = index;
        let len = word.chars().count();
        let inside: Vec<usize> = points
            .iter()
            .filter(|&&p| p > start && p < start + len)
            .map(|&p| p - start)
            .collect();
        if !inside.is_empty() {
            let mut hyphenated = String::new();
            for (i, c) in chars[start..start + len].iter().enumerate() {
                if inside.contains(&i) {
                    hyphenated.push('-');
                }
                hyphenated.push(*c);
            }
            words.push(hyphenated);
        }
        start += len + 1;
    }
    words
}

#[test]
fn only_words_are_hyphenated() {
    let mut env = Env::new();
    let text = "hyphenation (documentation), unconventional. snake_case_identifier path/to/directory \
example.com/documentation camelCaseIdentifier version2release HYPHENATION :roboman @everyone \
#channel well-documented programmer's under pencil Typography";
    let words = hyphenated_words(&mut env, text, &[StyleProperty::Hyphens(Hyphens::Auto)]);
    assert_eq!(
        words,
        [
            "hy-phen-ation",
            "(doc-u-men-ta-tion),",
            "un-con-ven-tional.",
            "pen-cil",
            "Ty-pog-ra-phy",
        ]
    );
    for word in &words {
        let letters: Vec<&str> = word
            .trim_matches(|c: char| !c.is_alphabetic())
            .split('-')
            .collect();
        assert!(letters[0].chars().count() >= MIN_LETTERS_BEFORE, "{word}");
        assert!(
            letters.last().unwrap().chars().count() >= MIN_LETTERS_AFTER,
            "{word}"
        );
    }
}

#[test]
fn hyphenation_needs_hyphens_auto_and_a_language_with_patterns() {
    let mut env = Env::new();
    let text = "hyphenation documentation";
    assert!(
        hyphenated_words(&mut env, text, &[StyleProperty::Hyphens(Hyphens::Manual)]).is_empty()
    );
    for locale in [None, Some("de".parse().unwrap())] {
        assert!(
            hyphenated_words(
                &mut env,
                text,
                &[
                    StyleProperty::Hyphens(Hyphens::Auto),
                    StyleProperty::Locale(locale)
                ]
            )
            .is_empty(),
            "{locale:?}"
        );
    }
}

#[test]
fn a_word_wider_than_the_line_is_broken_and_the_lines_around_it_still_fit() {
    let mut env = Env::new();
    let text = "A short paragraph with an identifier \
                Supercalifragilisticexpialidocious_and_then_some_more_letters in the middle of it, \
                followed by enough ordinary words to fill a few more lines after it, and a last line.";
    for width in (120..300).step_by(9) {
        let width = width as f32;
        let layout = env.layout_with(
            text,
            width,
            TextWrapStyle::Pretty,
            &[
                StyleProperty::Hyphens(Hyphens::Auto),
                StyleProperty::OverflowWrap(OverflowWrap::Anywhere),
            ],
        );
        assert_lines_hold(&layout, text, width);
    }
}

#[test]
fn the_widths_ahead_are_planned_for_without_being_told_again() {
    // Told the widths once, at the paragraph's start, the breaker keeps to them line after line:
    // the same lines as when told on every line.
    let mut env = Env::new();
    let rest = 400.;
    let widths = [rest, rest - 120., rest - 120., rest - 120.];
    let mut every_line = env.build(LONG, TextWrapStyle::Pretty, &[]);
    break_shaped(&mut every_line, &widths, rest, true);

    let mut once = env.build(LONG, TextWrapStyle::Pretty, &[]);
    let mut breaker = once.break_lines();
    breaker.set_next_line_max_advances(&widths[1..]);
    let mut line = 0;
    loop {
        let state = breaker.state_mut();
        state.set_layout_max_advance(rest);
        state.set_line_max_advance(width_of(&widths, rest, line));
        match breaker.break_next() {
            Some(YieldData::LineBreak(_)) => line += 1,
            Some(_) => {}
            None => break,
        }
    }
    breaker.finish();
    assert_eq!(lines(&once, LONG), lines(&every_line, LONG));
}

/// The advance of `text[start..end]` laid out alone on one line, less trailing whitespace.
fn advance_of(env: &mut Env, text: &str, start: usize, end: usize) -> f64 {
    let line = env.layout(
        text[start..end].trim_end(),
        f32::MAX,
        TextWrapStyle::Auto,
        Hyphens::Manual,
    );
    f64::from(line.lines().next().unwrap().metrics().advance)
}

/// The least cost the planner's costs give any breaking of `text` at its spaces into lines whose
/// line `n` is `width(n)` wide, found by trying every breaking (dynamic programming over a line's
/// end and the number of lines before it), measuring each line's text laid out alone. Without
/// hyphens.
fn least_shaped_cost(env: &mut Env, text: &str, width: impl Fn(usize) -> f32) -> f64 {
    use crate::layout::pretty::{
        LAST_WORD_ALONE_COST, SHORT_LAST_LINE, SHORT_LAST_LINE_COST, SLACK_SCALE,
    };
    let mut bounds: Vec<usize> = vec![0];
    bounds.extend(text.match_indices(' ').map(|(i, _)| i + 1));
    bounds.push(text.len());
    let widest = (0..bounds.len()).map(&width).fold(0.0_f32, f32::max) as f64;
    // best[end][lines]: the least cost of `lines` inner lines ending at bound `end`.
    let mut best = vec![vec![f64::INFINITY; bounds.len()]; bounds.len()];
    best[0][0] = 0.0;
    let mut least = f64::INFINITY;
    for start in 0..bounds.len() - 1 {
        for end in start + 1..bounds.len() {
            let advance = advance_of(env, text, bounds[start], bounds[end]);
            if advance > widest + 0.1 {
                break;
            }
            for lines in 0..bounds.len() - 1 {
                let before = best[start][lines];
                if before.is_infinite() {
                    continue;
                }
                let line_width = f64::from(width(lines));
                if advance > line_width + 0.1 {
                    continue;
                }
                if end == bounds.len() - 1 {
                    let mut cost = before;
                    let fill = advance / line_width;
                    if fill < SHORT_LAST_LINE {
                        let short = (SHORT_LAST_LINE - fill) / SHORT_LAST_LINE;
                        cost += SHORT_LAST_LINE_COST * short * short;
                        if start > 0 && end == start + 1 {
                            cost += LAST_WORD_ALONE_COST;
                        }
                    }
                    least = least.min(cost);
                } else {
                    let slack = SLACK_SCALE * (line_width - advance) / line_width;
                    let cost = before + slack * slack;
                    let entry = &mut best[end][lines + 1];
                    *entry = entry.min(cost);
                }
            }
        }
    }
    least
}

/// The cost the planner's costs give the lines of `layout`, measured as [`least_shaped_cost`]
/// measures them.
fn shaped_cost(
    env: &mut Env,
    layout: &Layout<ColorBrush>,
    text: &str,
    width: impl Fn(usize) -> f32,
) -> f64 {
    let ranges: Vec<_> = layout.lines().map(|line| line.text_range()).collect();
    let mut cost = 0.0;
    for (index, range) in ranges.iter().enumerate() {
        let advance = advance_of(env, text, range.start, range.end);
        let line_width = f64::from(width(index));
        if index + 1 < ranges.len() {
            let slack = crate::layout::pretty::SLACK_SCALE * (line_width - advance) / line_width;
            cost += slack * slack;
        } else {
            use crate::layout::pretty::{
                LAST_WORD_ALONE_COST, SHORT_LAST_LINE, SHORT_LAST_LINE_COST,
            };
            let fill = advance / line_width;
            if fill < SHORT_LAST_LINE {
                let short = (SHORT_LAST_LINE - fill) / SHORT_LAST_LINE;
                cost += SHORT_LAST_LINE_COST * short * short;
                if index > 0 && !text[range.clone()].trim().contains(' ') {
                    cost += LAST_WORD_ALONE_COST;
                }
            }
        }
    }
    cost
}

#[test]
fn lines_of_their_own_widths_are_broken_at_least_cost() {
    // Measured independently of the planner, the lines it chooses cost the least any breaking
    // does, where some lines are narrowed (as beside a float): lines planned in other widths, or
    // planned again greedily, cost more.
    let mut env = Env::new();
    let mut differ = 0;
    for rest in (300..480).step_by(29) {
        let rest = rest as f32;
        for narrowed in [0..4, 3..7] {
            let width = |line: usize| {
                if narrowed.contains(&line) {
                    rest - 110.
                } else {
                    rest
                }
            };
            let widths: Vec<f32> = (0..narrowed.end).map(width).collect();
            let mut pretty = env.build(LONG, TextWrapStyle::Pretty, &[]);
            break_shaped(&mut pretty, &widths, rest, true);
            let got = shaped_cost(&mut env, &pretty, LONG, width);
            let least = least_shaped_cost(&mut env, LONG, width);
            assert!(
                got <= least * 1.001 + 0.5,
                "at {rest} narrowed in {narrowed:?}, the lines cost {got} and the least is {least}"
            );
            let mut uniform = env.build(LONG, TextWrapStyle::Pretty, &[]);
            break_shaped(&mut uniform, &widths, rest, false);
            if lines(&uniform, LONG) != lines(&pretty, LONG) {
                differ += 1;
            }
        }
    }
    assert!(differ > 0, "telling the widths ahead never mattered");
}

#[test]
fn lines_of_inline_boxes_start_at_a_box_not_at_the_space_before_it() {
    // A box and a space can each be broken before, but a line starting with the space would be a
    // space wider: a plan must not start lines there to fill them.
    let mut env = Env::new();
    let text = "\u{FFFC} ".repeat(40);
    let text = text.trim_end();
    let mut builder = env.lcx.ranged_builder(&mut env.fcx, text, 1., false);
    builder.push_default(FontFamily::from(FONT_FAMILY_LIST));
    builder.push_default(StyleProperty::FontSize(16.));
    for (id, (index, _)) in text.match_indices('\u{FFFC}').enumerate() {
        builder.push_inline_box(crate::InlineBox {
            id: id as u64,
            kind: crate::InlineBoxKind::InFlow,
            index,
            width: 30.,
            height: 20.,
            baseline: None,
            vertical_align: crate::VerticalAlign::BASELINE,
        });
    }
    let mut layout = builder.build(text);
    layout.set_text_wrap_style(TextWrapStyle::Pretty);
    layout.break_all_lines(Some(200.));
    assert!(layout.len() > 3);
    for line in layout.lines() {
        assert!(
            text[line.text_range()].starts_with('\u{FFFC}'),
            "{:?}",
            &text[line.text_range()]
        );
    }
}
