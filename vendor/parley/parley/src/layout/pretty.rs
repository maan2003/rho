// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Optimal line breaking for [`TextWrapStyle::Pretty`](crate::TextWrapStyle::Pretty).
//!
//! The breaks of a paragraph are chosen together, by Knuth and Plass's total-fit algorithm
//! ("Breaking Paragraphs into Lines", 1981) with costs for ragged-right text: every line but a
//! paragraph's last costs the square of the room left at its end, as a percentage of the line's
//! width; a hyphen, hyphens on consecutive lines, a hyphen before a paragraph's last line, and a
//! short last line cost a penalty each (see the constants below). A forced break ends a paragraph,
//! so each run of text between forced breaks is broken on its own.
//!
//! The line breaker follows the plan (see `BreakLines::break_next`): it ends a line at the plan's
//! break instead of at the last opportunity that fits. Where a word is wider than the line, the line
//! breaker breaks it as it would without a plan, and ends the line holding its end at the plan's
//! next break. A line the caller narrows (beside a float) is broken greedily, and the lines after
//! it are planned again.
//!
//! The work is linear in the text: a line can only start at an opportunity less than a line's width
//! back, so each opportunity is weighed against the few that fit on a line before it.

use alloc::vec::Vec;

use parley_engine::shape::Whitespace;

use crate::TextWrapMode;
use crate::layout::hyphenation::Hyphen;
use crate::layout::spacing::{EffectiveSpacing, Justification};
use crate::layout::whitespace::atom_hanging_advance;
use crate::layout::{Layout, LayoutItemKind, Run};
use crate::style::Brush;

/// A line's cost is `(SLACK_SCALE × room left / width)²`: a line 10% short costs 100.
const SLACK_SCALE: f64 = 100.0;
/// The cost of ending a line with a hyphen.
const HYPHEN_COST: f64 = 150.0;
/// The extra cost of a hyphen on the line after a hyphen.
const CONSECUTIVE_HYPHEN_COST: f64 = 3000.0;
/// The cost of a hyphen at the end of the line before a paragraph's last, which would leave the
/// end of a word alone on the last line. It is high enough to rule it out wherever there is another
/// way to break the paragraph.
const LAST_LINE_HYPHEN_COST: f64 = 1.0e7;
/// A paragraph's last line is short if it fills less than this part of its width.
pub(crate) const SHORT_LAST_LINE: f64 = 0.25;
/// The cost of an empty last line, falling to nothing as it fills up to [`SHORT_LAST_LINE`].
const SHORT_LAST_LINE_COST: f64 = 600.0;
/// The extra cost of a short last line holding one word (or the end of one) alone.
const LAST_WORD_ALONE_COST: f64 = 600.0;
/// The cost of a line wider than its width, which the plan only holds where a word is wider than
/// the line.
const OVERFULL_COST: f64 = 1.0e9;

/// What ends a planned line.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum BreakKind {
    /// A soft wrap opportunity.
    Soft,
    /// A hyphenation opportunity, with the hyphen drawn at the end of the line.
    Hyphen(Hyphen),
    /// A forced break, which the line breaker takes by itself.
    Forced,
}

/// A planned line break, before the atom starting at shaped cluster `cluster`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct PlannedBreak {
    pub(crate) cluster: u32,
    pub(crate) kind: BreakKind,
}

/// The breaks chosen for a layout's lines, from a line start on.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    /// The line width the lines were planned for (the layout's max advance).
    pub(crate) width: f32,
    /// The breaks, in order. Each starts a line.
    breaks: Vec<PlannedBreak>,
}

/// Where planning starts: the line breaker's iteration state at the start of a line.
#[derive(Copy, Clone, Debug)]
pub(crate) struct PlanStart {
    /// The first item of the line.
    pub(crate) item_idx: usize,
    /// The first shaped cluster of the line.
    pub(crate) cluster_idx: u32,
    /// The `text-wrap-mode` of the atom before the line (the breaker lags it by one atom).
    pub(crate) text_wrap_mode: TextWrapMode,
    /// The indent of the first line.
    pub(crate) indent: f32,
}

impl Plan {
    /// The planned break after shaped cluster `cluster`, which ends the line starting there, or
    /// `None` if the text ends first.
    ///
    /// Where the line breaker has left the plan (to break a word wider than the line), its line
    /// ends at the next planned break, which puts it back on the plan.
    pub(crate) fn next_break(&self, cluster: u32) -> Option<PlannedBreak> {
        let next = self.breaks.partition_point(|b| b.cluster <= cluster);
        self.breaks.get(next).copied()
    }

    /// Plans the lines of `layout` from `start` on, in lines `width` wide.
    pub(crate) fn new<B: Brush>(layout: &Layout<B>, start: PlanStart, width: f32) -> Self {
        let candidates = candidates(layout, start);
        let data = &layout.data;
        let indents = Indents {
            width: f64::from(width),
            first: f64::from(start.indent),
            soft: f64::from(
                data.indent_options
                    .indent_following_soft_wrap_break(data.indent_amount),
            ),
            forced: f64::from(
                data.indent_options
                    .indent_following_forced_line_break(data.indent_amount),
            ),
        };
        let mut breaks = Vec::new();
        let mut nodes = Vec::new();
        let mut segment_start = 0;
        let mut first_width = indents.width - indents.first;
        for (index, candidate) in candidates.iter().enumerate() {
            if matches!(candidate.kind, Kind::Forced | Kind::End) {
                choose(
                    &candidates[segment_start..=index],
                    first_width,
                    indents.width - indents.soft,
                    &mut nodes,
                    &mut breaks,
                );
                if candidate.kind == Kind::Forced {
                    breaks.push(PlannedBreak {
                        cluster: candidate.cluster,
                        kind: BreakKind::Forced,
                    });
                }
                segment_start = index;
                first_width = indents.width - indents.forced;
            }
        }
        Self { width, breaks }
    }
}

/// The widths lines are planned in, less their indents.
struct Indents {
    width: f64,
    first: f64,
    soft: f64,
    forced: f64,
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum Kind {
    /// The start of the text being planned.
    Start,
    Soft,
    Hyphen(Hyphen),
    /// A forced break, after a newline.
    Forced,
    /// The end of the text.
    End,
}

/// A place a line can start or end.
#[derive(Copy, Clone, Debug)]
struct Candidate {
    kind: Kind,
    /// The shaped cluster of the atom after it.
    cluster: u32,
    /// The advance of the text before it, from the start of planning. A line starting here starts
    /// at this advance.
    x: f64,
    /// The advance at the end of a line ending here: that of the text before it less its hanging
    /// whitespace, plus a hyphen's.
    end_x: f64,
    /// The number of soft wrap opportunities before this one.
    soft_before: u32,
}

/// The candidates of `layout` from `start` on: the start, each wrap and hyphenation opportunity
/// and forced break, and the end. This walks the atoms as `BreakLines::break_next` does.
fn candidates<B: Brush>(layout: &Layout<B>, start: PlanStart) -> Vec<Candidate> {
    let data = &layout.data;
    let points = &data.hyphenation_points;
    let mut candidates = Vec::new();
    let mut x = 0.0_f64;
    let mut end_x = 0.0_f64;
    let mut soft_before = 0;
    let mut text_wrap_mode = start.text_wrap_mode;
    let mut cluster = start.cluster_idx;
    let start_char = data
        .shaped_text
        .shaped_clusters()
        .get(cluster as usize)
        .map_or(u32::MAX, |c| c.chars_range().start);
    let mut point = points.partition_point(|p| p.char_index < start_char);
    candidates.push(Candidate {
        kind: Kind::Start,
        cluster,
        x,
        end_x,
        soft_before,
    });
    for item in &data.items[start.item_idx..] {
        if item.kind != LayoutItemKind::TextRun {
            continue;
        }
        let run = Run::new(layout, 0, 0, item.index, None);
        let slice = run.full_slice();
        let spacing = EffectiveSpacing::new(run.data.spacing, Justification::NONE);
        let is_rtl = item.bidi_level.is_rtl();
        for atom in slice.atoms_from(cluster) {
            let first_cluster = atom.shaped_clusters()[0];
            let whitespace = first_cluster.whitespace();
            let style = &data.styles[usize::from(first_cluster.style_index)];
            let wraps = text_wrap_mode == TextWrapMode::Wrap;
            text_wrap_mode = style.text_wrap_mode;
            let atom_cluster = atom.shaped_clusters_range().start;
            cluster = atom.shaped_clusters_range().end;

            if whitespace == Whitespace::Newline {
                candidates.push(Candidate {
                    kind: Kind::Forced,
                    cluster,
                    x,
                    end_x,
                    soft_before,
                });
                continue;
            }
            if wraps {
                let char_start = atom.char_range().start;
                while points.get(point).is_some_and(|p| p.char_index < char_start) {
                    point += 1;
                }
                if first_cluster.is_soft_wrap_opportunity_before() {
                    candidates.push(Candidate {
                        kind: Kind::Soft,
                        cluster: atom_cluster,
                        x,
                        end_x,
                        soft_before,
                    });
                    soft_before += 1;
                } else if let Some(p) = points.get(point).filter(|p| p.char_index == char_start) {
                    candidates.push(Candidate {
                        kind: Kind::Hyphen(p.hyphen),
                        cluster: atom_cluster,
                        x,
                        end_x: end_x + f64::from(p.hyphen.advance),
                        soft_before,
                    });
                }
            }

            x += f64::from(spacing.atom_advance(&atom));
            if whitespace == Whitespace::None {
                end_x = x;
            } else {
                let (hanging, all_hang) =
                    atom_hanging_advance(slice, &atom, &data.styles, spacing, is_rtl);
                if !all_hang {
                    end_x = x - f64::from(hanging);
                }
            }
        }
    }
    candidates.push(Candidate {
        kind: Kind::End,
        cluster,
        x,
        end_x,
        soft_before,
    });
    candidates
}

/// A way to start a line at a candidate: the best way found to break the text before it.
#[derive(Copy, Clone, Debug)]
struct Node {
    /// The candidate, as an index into the segment.
    candidate: usize,
    /// The total cost of the lines before it.
    cost: f64,
    /// The node starting the line before, as an index into the nodes.
    prev: usize,
    /// The width of the line starting here.
    width: f64,
}

/// Chooses the breaks of `segment`, which starts with a start or forced break and ends with the
/// next forced break or the end, and pushes them onto `breaks`. Its first line is `first_width`
/// wide and the others `width`.
fn choose(
    segment: &[Candidate],
    first_width: f64,
    width: f64,
    nodes: &mut Vec<Node>,
    breaks: &mut Vec<PlannedBreak>,
) {
    nodes.clear();
    nodes.push(Node {
        candidate: 0,
        cost: 0.0,
        prev: usize::MAX,
        width: first_width,
    });
    // Nodes before `active` start lines that are too wide to end at the candidates still to come,
    // as lines only get wider.
    let mut active = 0;
    let (last, inner) = segment[1..].split_last().expect("a segment ends");
    for (index, candidate) in inner.iter().enumerate() {
        let index = index + 1;
        let hyphen = matches!(candidate.kind, Kind::Hyphen(_));
        let mut best: Option<(f64, usize)> = None;
        let mut dropped = None;
        for (node_index, node) in nodes.iter().enumerate().skip(active) {
            let from = &segment[node.candidate];
            if candidate.x <= from.x {
                // Nothing would be on the line.
                continue;
            }
            let advance = candidate.end_x - from.x;
            if advance > node.width {
                // A hyphenation opportunity can be further than the soft wrap opportunity after it
                // (by a hyphen less a few letters), so only a soft one ends the nodes.
                if !hyphen && node_index == active {
                    active += 1;
                    dropped = Some(node_index);
                }
                continue;
            }
            let mut cost = node.cost + slack_cost(advance, node.width);
            if hyphen {
                cost += HYPHEN_COST;
                if matches!(from.kind, Kind::Hyphen(_)) {
                    cost += CONSECUTIVE_HYPHEN_COST;
                }
            }
            if best.is_none_or(|(best, _)| cost < best) {
                best = Some((cost, node_index));
            }
        }
        if best.is_none() && active == nodes.len() {
            // Nothing fits: a word is wider than the line. It overflows from the latest start.
            best = dropped.map(|node| (nodes[node].cost + OVERFULL_COST, node));
        }
        if let Some((cost, prev)) = best {
            nodes.push(Node {
                candidate: index,
                cost,
                prev,
                width,
            });
        }
    }

    // The last line.
    let end = segment.len() - 1;
    let mut best: Option<(f64, usize)> = None;
    for (node_index, node) in nodes.iter().enumerate().skip(active) {
        let from = &segment[node.candidate];
        let advance = last.end_x - from.x;
        let mut cost = node.cost;
        if advance > node.width {
            cost += OVERFULL_COST;
        }
        if matches!(from.kind, Kind::Hyphen(_)) {
            cost += LAST_LINE_HYPHEN_COST;
        }
        let fill = advance / node.width;
        if fill < SHORT_LAST_LINE {
            let short = (SHORT_LAST_LINE - fill) / SHORT_LAST_LINE;
            cost += SHORT_LAST_LINE_COST * short * short;
            let words = last.soft_before - from.soft_before - u32::from(from.kind == Kind::Soft);
            if words == 0 && node.candidate != 0 {
                cost += LAST_WORD_ALONE_COST;
            }
        }
        if best.is_none_or(|(best, _)| cost < best) {
            best = Some((cost, node_index));
        }
    }
    let Some((_, mut node)) = best else {
        debug_assert!(end == 0, "the start node is always there");
        return;
    };

    let segment_breaks = breaks.len();
    while node != 0 {
        let candidate = &segment[nodes[node].candidate];
        breaks.push(PlannedBreak {
            cluster: candidate.cluster,
            kind: match candidate.kind {
                Kind::Hyphen(hyphen) => BreakKind::Hyphen(hyphen),
                _ => BreakKind::Soft,
            },
        });
        node = nodes[node].prev;
    }
    breaks[segment_breaks..].reverse();
}

/// The cost of a line of `advance` in `width`, other than a paragraph's last.
fn slack_cost(advance: f64, width: f64) -> f64 {
    let slack = SLACK_SCALE * (width - advance) / width;
    slack * slack
}
