//! A subset of CSS multi-column layout (css-multicol-1, with level 2 overflow behaviour).
//!
//! The content of a multicol container is laid out once, as a single column of the used
//! column width. Column boxes are then windows onto that single tall flow: each column box
//! shows one or more flow ranges ("segments"), translated into place. Breaks are chosen only
//! between block boxes and between line boxes (honouring `orphans: 2` and `widows: 2`), so no
//! box or line is cut in two unless a single unbreakable box is taller than a column.
//!
//! Supported: `column-width`, `column-count`, `column-gap`, a definite block size (columns
//! then overflow in the inline direction, as in continuous media) and balancing when the block
//! size is `auto`.
//!
//! `column-span: all` on a child of a multicol container with a definite block size is laid
//! out like a top float in a paginated layout: the columns that fit in the container's width
//! form a "page", and the spanning child is placed at the top of the page in which it occurs,
//! across all of that page's columns. The columns of that page start below it. (In continuous
//! media with inline overflow, css-multicol-2 does not define spanners well; this follows
//! what a reader of a horizontal strip expects.)
//!
//! Not supported yet: `column-rule`, `break-*` properties, margin truncation at breaks, and
//! hit testing inside columns after the first.

use crate::layout::LayoutPassState;
use crate::node::NodeData;
use crate::{NodeId as DomNodeId, dom_node_id, taffy_node_id};
use style::values::computed::CSSPixelLength;
use style::values::generics::column::ColumnCount;
use style::values::generics::length::{LengthPercentageOrAuto, LengthPercentageOrNormal};
use style::values::specified::column::ColumnSpan;
use taffy::{
    AvailableSpace, CoreStyle as _, LayoutPartialTree as _, MaybeResolve as _, NodeId,
    ResolveOrZero as _, RunMode, compute_block_layout,
};

/// One flow range shown in a column box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    /// Start of the range, in CSS px from the top of the container's content box in the
    /// single laid-out flow.
    pub start: f32,
    /// End of the range (exclusive).
    pub end: f32,
    /// Where the range starts inside the column box, from the top of the content box.
    pub top: f32,
}

/// The used column geometry, what each column box shows, and where spanners went.
#[derive(Debug, Clone, Default)]
pub struct MulticolLayout {
    /// Used column width (CSS px).
    pub column_width: f32,
    /// Used column gap (CSS px).
    pub column_gap: f32,
    /// Height of each column box (CSS px).
    pub column_height: f32,
    /// For each column box, the flow ranges that it shows.
    pub columns: Vec<Vec<Segment>>,
    /// Children with `column-span: all`, painted once at their own (page) position instead of
    /// through the column boxes.
    pub spanners: Vec<DomNodeId>,
}

impl MulticolLayout {
    /// Inline offset of column `index` from the content box's left edge, in CSS px.
    pub fn column_x(&self, index: usize) -> f32 {
        index as f32 * (self.column_width + self.column_gap)
    }
}

pub(crate) struct MulticolParams {
    width: Option<f32>,
    count: Option<u32>,
    gap: Option<f32>,
    font_size: f32,
}

/// A place where a column may end (`end`) and the next one begin (`next`).
#[derive(Debug, Clone, Copy)]
struct Break {
    end: f32,
    next: f32,
}

/// A `column-span: all` child, by its range in the single flow.
#[derive(Debug, Clone, Copy)]
struct SpannerInFlow {
    node: DomNodeId,
    /// Flow range that the child occupies when laid out as one column; columns skip it.
    flow_start: f32,
    flow_end: f32,
    /// Margin-box height when laid out across a page.
    height: f32,
    /// Border-box size when laid out across a page.
    size: taffy::Size<f32>,
    margin_top: f32,
}

const EPS: f32 = 0.01;

impl LayoutPassState<'_> {
    pub(crate) fn multicol_params(&self, node_id: NodeId) -> Option<MulticolParams> {
        let node = &self.nodes[dom_node_id(node_id)];
        let NodeData::Element(_) = &node.data else {
            return None;
        };
        if node.flags.is_inline_root() || node.flags.is_table_root() {
            return None;
        }
        if !matches!(
            node.taffy_display(),
            taffy::Display::Block | taffy::Display::FlowRoot
        ) {
            return None;
        }
        let styles = node.primary_styles()?;
        let column = styles.get_column();
        let count = match column.column_count {
            ColumnCount::Integer(n) => Some(n.0.max(1) as u32),
            ColumnCount::Auto => None,
        };
        let width = match &column.column_width {
            LengthPercentageOrAuto::LengthPercentage(len) => Some(len.0.px()),
            LengthPercentageOrAuto::Auto => None,
        };
        if count.is_none() && width.is_none() {
            return None;
        }
        let font_size = styles.slow_clone_font_size().used_size().px();
        let gap = match &styles.get_position().column_gap {
            LengthPercentageOrNormal::Normal => None,
            LengthPercentageOrNormal::LengthPercentage(lp) => {
                Some(lp.0.resolve(CSSPixelLength::new(0.0)).px())
            }
        };
        Some(MulticolParams {
            width,
            count,
            gap,
            font_size,
        })
    }

    pub(crate) fn compute_multicol_layout(
        &mut self,
        node_id: NodeId,
        inputs: taffy::LayoutInput,
        params: MulticolParams,
    ) -> taffy::LayoutOutput {
        let dom_id = dom_node_id(node_id);
        let style = self.get_core_container_style(node_id);
        let parent_width = inputs.parent_size.width;
        let pb = style
            .padding()
            .resolve_or_zero(parent_width, crate::layout::resolve_calc_value)
            + style
                .border()
                .resolve_or_zero(parent_width, crate::layout::resolve_calc_value);
        let style_size = style
            .size()
            .maybe_resolve(inputs.parent_size, crate::layout::resolve_calc_value);
        drop(style);

        let gap = params.gap.unwrap_or(params.font_size);
        let pb_w = pb.left + pb.right;
        let pb_h = pb.top + pb.bottom;

        // The container's inner inline size.
        let outer_width = inputs
            .known_dimensions
            .width
            .or(style_size.width)
            .or(match inputs.available_space.width {
                AvailableSpace::Definite(w) => Some(w),
                _ => None,
            });
        let inner_width = outer_width.map(|w| (w - pb_w).max(0.0));

        // css-multicol-1 §3.4 pseudo-algorithm.
        let (count, column_width) = match (inner_width, params.width, params.count) {
            (Some(u), Some(w), None) => {
                let n = (((u + gap) / (w + gap)).floor() as u32).max(1);
                (n, ((u + gap) / n as f32) - gap)
            }
            (Some(u), None, Some(n)) => (n, ((u - (n as f32 - 1.0) * gap) / n as f32).max(0.0)),
            (Some(u), Some(w), Some(n)) => {
                let n = n.min((((u + gap) / (w + gap)).floor() as u32).max(1));
                (n, ((u + gap) / n as f32) - gap)
            }
            (None, Some(w), n) => (n.unwrap_or(1), w),
            (None, None, Some(n)) => (n, 0.0),
            (_, None, None) => unreachable!(),
        };
        let column_width = column_width.max(0.0);
        let page_columns = count as usize;
        let page_width = page_columns as f32 * column_width + (page_columns as f32 - 1.0) * gap;

        // Lay the content out once, as one column of the used column width.
        let mut flow_inputs = inputs;
        flow_inputs.run_mode = RunMode::PerformLayout;
        flow_inputs.known_dimensions = taffy::Size {
            width: Some(column_width + pb_w),
            height: None,
        };
        flow_inputs.available_space = taffy::Size {
            width: AvailableSpace::Definite(column_width + pb_w),
            height: AvailableSpace::MaxContent,
        };
        let flow_output = compute_block_layout(self, node_id, flow_inputs, None);

        let definite_height = inputs
            .known_dimensions
            .height
            .or(style_size.height)
            .map(|h| (h - pb_h).max(0.0));

        // Spanners only take part when the columns have a definite height (see module docs).
        let spanner_ids = if definite_height.is_some() {
            self.spanning_children(dom_id)
        } else {
            Vec::new()
        };

        let mut breaks = Vec::new();
        let flow_height =
            self.collect_breaks(dom_id, pb.top, 0.0, &spanner_ids, &mut breaks);
        breaks.sort_by(|a, b| a.end.total_cmp(&b.end));

        // Lay each spanner out across a page.
        let mut spanners = Vec::new();
        for &child in &spanner_ids {
            let layout = *self.nodes[child].unrounded_layout();
            let flow_start = layout.location.y - pb.top - layout.margin.top;
            let flow_end = layout.location.y - pb.top + layout.size.height + layout.margin.bottom;
            let out = self.compute_child_layout(
                taffy_node_id(child),
                taffy::LayoutInput {
                    run_mode: inputs.run_mode,
                    sizing_mode: taffy::SizingMode::InherentSize,
                    axis: taffy::RequestedAxis::Both,
                    known_dimensions: taffy::Size {
                        width: Some(page_width - layout.margin.left - layout.margin.right),
                        height: None,
                    },
                    known_dimensions_are_definite: taffy::Size {
                        width: true,
                        height: true,
                    },
                    parent_size: taffy::Size {
                        width: Some(page_width),
                        height: None,
                    },
                    available_space: taffy::Size {
                        width: AvailableSpace::Definite(page_width),
                        height: AvailableSpace::MaxContent,
                    },
                    vertical_margins_are_collapsible: taffy::Line::FALSE,
                },
            );
            spanners.push(SpannerInFlow {
                node: child,
                flow_start,
                flow_end,
                height: out.size.height + layout.margin.top + layout.margin.bottom,
                size: out.size,
                margin_top: layout.margin.top,
            });
        }

        let (column_height, columns, placements) = match definite_height {
            Some(h) => {
                let (columns, placements) =
                    fragment_pages(&breaks, flow_height, h, page_columns, &spanners, gap);
                (h, columns, placements)
            }
            None => {
                let h = balance(&breaks, flow_height, page_columns);
                let columns = fragment(&breaks, flow_height, h)
                    .into_iter()
                    .map(|(start, end)| vec![Segment { start, end, top: 0.0 }])
                    .collect();
                (h, columns, Vec::new())
            }
        };

        if inputs.run_mode == RunMode::PerformLayout {
            for &(index, page, y) in &placements {
                let spanner = spanners[index];
                let mut layout = *self.nodes[spanner.node].unrounded_layout();
                layout.size = spanner.size;
                layout.location = taffy::Point {
                    x: pb.left + page as f32 * (page_width + gap) + layout.margin.left,
                    y: pb.top + y + spanner.margin_top,
                };
                self.set_unrounded_layout(taffy_node_id(spanner.node), &layout);
            }
        }

        let used = columns.len().max(1) as f32;
        let content_width = used * column_width + (used - 1.0) * gap;
        let outer_width = outer_width.unwrap_or(page_width + pb_w);
        let size = taffy::Size {
            width: outer_width,
            height: column_height + pb_h,
        };

        if std::env::var_os("BLITZ_MULTICOL_DEBUG").is_some()
            && inputs.run_mode == RunMode::PerformLayout
        {
            eprintln!(
                "multicol {node_id:?}: width {column_width} height {column_height} flow {flow_height} columns {columns:?} spanners {placements:?}"
            );
        }

        if inputs.run_mode == RunMode::PerformLayout {
            if let Some(el) = self.nodes[dom_id].element_data_mut() {
                el.multicol = Some(Box::new(MulticolLayout {
                    column_width,
                    column_gap: gap,
                    column_height,
                    columns,
                    spanners: spanner_ids,
                }));
            }
        }

        let mut output = flow_output;
        output.size = size;
        output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
            taffy::Rect {
                left: 0.0,
                top: 0.0,
                right: (pb.left + content_width + pb.right).max(size.width),
                bottom: size.height,
            },
            taffy::Point { x: false, y: false },
        );
        output.top_margin = taffy::CollapsibleMarginSet::ZERO;
        output.bottom_margin = taffy::CollapsibleMarginSet::ZERO;
        output.margins_can_collapse_through = false;
        output
    }

    /// In-flow children of `dom_id` with `column-span: all`.
    fn spanning_children(&self, dom_id: DomNodeId) -> Vec<DomNodeId> {
        let children = self.nodes[dom_id].layout_children.borrow();
        let Some(children) = children.as_ref() else {
            return Vec::new();
        };
        children
            .iter()
            .copied()
            .filter(|&id| {
                let child = &self.nodes[id];
                child.primary_styles().is_some_and(|s| {
                    s.get_column().column_span == ColumnSpan::All
                        && !matches!(child.taffy_display(), taffy::Display::None)
                        && !matches!(
                            child.taffy_position(),
                            taffy::Position::Absolute | taffy::Position::Fixed
                        )
                })
            })
            .collect()
    }

    /// Collects the places where a column may break inside `dom_id`, whose content box starts
    /// at `content_top` within its own border box, which itself is at `y` in flow coordinates
    /// (relative to the multicol container's content box). Returns the bottom of the content.
    fn collect_breaks(
        &self,
        dom_id: DomNodeId,
        content_top: f32,
        y: f32,
        skip: &[DomNodeId],
        breaks: &mut Vec<Break>,
    ) -> f32 {
        let node = &self.nodes[dom_id];
        let mut bottom = y;

        if let Some(text) = node
            .element_data()
            .and_then(|el| el.inline_layout_data.as_deref())
        {
            // Parley lays text out in device pixels.
            let scale = self.viewport.scale();
            let top = y + content_top + text.block_offset;
            let lines: Vec<_> = text.layout.lines().map(|l| *l.metrics()).collect();
            // CSS `orphans` and `widows` default to 2: never leave a single line of a
            // paragraph alone at the bottom or the top of a column.
            const ORPHANS: usize = 2;
            const WIDOWS: usize = 2;
            let count = lines.len();
            for (index, pair) in lines.windows(2).enumerate() {
                if index + 1 < ORPHANS || count - (index + 1) < WIDOWS {
                    continue;
                }
                breaks.push(Break {
                    end: top + pair[0].block_max_coord / scale,
                    next: top + pair[1].block_min_coord / scale,
                });
            }
            if let Some(last) = lines.last() {
                bottom = bottom.max(top + last.block_max_coord / scale);
            }
            return bottom;
        }

        let children = node.layout_children.borrow();
        let Some(children) = children.as_ref() else {
            return bottom;
        };
        let mut prev_bottom: Option<f32> = None;
        for &child_id in children.iter() {
            let child = &self.nodes[child_id];
            if matches!(child.taffy_display(), taffy::Display::None) {
                continue;
            }
            if matches!(
                child.taffy_position(),
                taffy::Position::Absolute | taffy::Position::Fixed
            ) {
                continue;
            }
            let layout = child.unrounded_layout();
            let child_top = y + layout.location.y - content_top;
            let child_top = child_top + content_top;
            let child_bottom = child_top + layout.size.height;
            if let Some(prev) = prev_bottom {
                breaks.push(Break {
                    end: prev,
                    next: child_top,
                });
            }
            let inner_bottom = if skip.contains(&child_id) || is_monolithic(child) {
                child_bottom
            } else {
                let child_content_top = layout.padding.top + layout.border.top;
                self.collect_breaks(child_id, child_content_top, child_top, &[], breaks)
                    .max(child_bottom)
            };
            bottom = bottom.max(inner_bottom);
            prev_bottom = Some(child_bottom);
        }
        bottom
    }
}

/// Boxes that are never split between columns.
fn is_monolithic(node: &crate::node::Node) -> bool {
    let Some(el) = node.element_data() else {
        return true;
    };
    if el.multicol.is_some() || node.flags.is_table_root() {
        return true;
    }
    if !matches!(
        node.taffy_display(),
        taffy::Display::Block | taffy::Display::FlowRoot
    ) {
        return true;
    }
    if crate::layout::replaced::is_replaced_element(&el.name.local) {
        return true;
    }
    let Some(styles) = node.primary_styles() else {
        return true;
    };
    let b = styles.get_box();
    use style::values::computed::Overflow;
    b.overflow_x != Overflow::Visible || b.overflow_y != Overflow::Visible
}

/// Splits the flow `[0, flow_height)` into columns of `column_height`, ending each column at
/// the last break that fits.
fn fragment(breaks: &[Break], flow_height: f32, column_height: f32) -> Vec<(f32, f32)> {
    let mut columns = Vec::new();
    let mut start = 0.0_f32;
    // Guard against a zero column height looping forever.
    let column_height = column_height.max(1.0);
    while start < flow_height - EPS {
        let (end, next) = fill(breaks, start, start + column_height, flow_height, true);
        columns.push((start, end));
        start = next;
        if columns.len() > 10_000 {
            break;
        }
    }
    if columns.is_empty() {
        columns.push((0.0, 0.0));
    }
    columns
}

/// Fills from `start` up to `limit`: returns where the shown range ends and where the flow
/// continues. With `force`, an unbreakable box that does not fit is cut at `limit`;
/// otherwise nothing is taken and `(start, start)` comes back.
fn fill(breaks: &[Break], start: f32, limit: f32, flow_end: f32, force: bool) -> (f32, f32) {
    if flow_end <= limit + EPS {
        return (flow_end, flow_end);
    }
    let best = breaks
        .iter()
        .filter(|b| b.end > start + EPS && b.end <= limit + EPS)
        .last();
    match best {
        Some(b) => (b.end, b.next.max(b.end)),
        None if force => (limit, limit),
        None => (start, start),
    }
}

/// The smallest column height that fits the flow into `count` columns.
fn balance(breaks: &[Break], flow_height: f32, count: usize) -> f32 {
    if count <= 1 || flow_height <= 0.0 {
        return flow_height.max(0.0);
    }
    let (mut lo, mut hi) = (flow_height / count as f32, flow_height);
    if fragment(breaks, flow_height, lo).len() <= count {
        return lo;
    }
    while hi - lo > 0.5 {
        let mid = (lo + hi) / 2.0;
        if fragment(breaks, flow_height, mid).len() <= count {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi.ceil()
}

/// Fills columns of `height`, grouped in pages of `per_page` columns, skipping the flow
/// ranges of spanners and placing each spanner at the top of the page in which it occurs.
/// Returns the columns and, for each placed spanner, `(spanner index, page, y in page)`.
fn fragment_pages(
    breaks: &[Break],
    flow_height: f32,
    height: f32,
    per_page: usize,
    spanners: &[SpannerInFlow],
    gap: f32,
) -> (Vec<Vec<Segment>>, Vec<(usize, usize, f32)>) {
    let height = height.max(1.0);
    let per_page = per_page.max(1);
    let mut columns: Vec<Vec<Segment>> = Vec::new();
    let mut placements = Vec::new();
    let mut placed = vec![false; spanners.len()];
    let mut pos = 0.0_f32;
    let mut page = 0;

    while (pos < flow_height - EPS || placed.iter().any(|p| !p)) && page < 10_000 {
        // Place the spanners that occur before the end of this page's content, then fill the
        // page again with the space that is left, until nothing more moves in.
        let mut reserve = 0.0_f32;
        let mut on_page = Vec::new();
        let mut page_columns;
        let mut end_pos;
        loop {
            (page_columns, end_pos) =
                fill_page(breaks, flow_height, pos, height, reserve, per_page, spanners);
            let mut added = false;
            for (index, spanner) in spanners.iter().enumerate() {
                if placed[index] || spanner.flow_start >= end_pos.max(pos + EPS) {
                    continue;
                }
                if reserve > 0.0 && reserve + spanner.height > height {
                    continue;
                }
                placed[index] = true;
                on_page.push((index, reserve));
                reserve += spanner.height + gap;
                added = true;
            }
            if !added {
                break;
            }
        }
        for (index, y) in on_page {
            placements.push((index, page, y));
        }
        columns.extend(page_columns);
        if end_pos <= pos + EPS && pos < flow_height - EPS && reserve <= 0.0 {
            // No progress: should not happen, as `fill_page` forces progress.
            break;
        }
        pos = end_pos;
        page += 1;
    }
    // Trim empty trailing columns.
    while columns.len() > 1 && columns.last().is_some_and(|c| c.is_empty()) {
        columns.pop();
    }
    if columns.is_empty() {
        columns.push(Vec::new());
    }
    (columns, placements)
}

/// Fills one page of `per_page` columns starting at flow position `pos`, with `reserve` px at
/// the top of each column taken by spanners. Returns the columns and where the flow continues.
fn fill_page(
    breaks: &[Break],
    flow_height: f32,
    mut pos: f32,
    height: f32,
    reserve: f32,
    per_page: usize,
    spanners: &[SpannerInFlow],
) -> (Vec<Vec<Segment>>, f32) {
    let mut columns = Vec::new();
    for _ in 0..per_page {
        let mut segments = Vec::new();
        let mut used = reserve;
        loop {
            // Step over spanner ranges.
            while let Some(s) = spanners
                .iter()
                .find(|s| pos >= s.flow_start - EPS && pos < s.flow_end - EPS)
            {
                pos = s.flow_end;
            }
            if pos >= flow_height - EPS || used >= height - EPS {
                break;
            }
            let room = height - used;
            let next_skip = spanners
                .iter()
                .map(|s| s.flow_start)
                .filter(|&s| s > pos + EPS)
                .fold(f32::INFINITY, f32::min);
            if next_skip <= pos + room + EPS && next_skip < flow_height {
                // The flow up to the next spanner fits whole.
                segments.push(Segment { start: pos, end: next_skip, top: used });
                used += next_skip - pos;
                pos = next_skip;
                continue;
            }
            let force = segments.is_empty() && used <= reserve + EPS;
            let (end, next) = fill(breaks, pos, pos + room, flow_height, force);
            if end > pos + EPS {
                segments.push(Segment { start: pos, end, top: used });
            }
            pos = next;
            break;
        }
        columns.push(segments);
    }
    (columns, pos)
}
