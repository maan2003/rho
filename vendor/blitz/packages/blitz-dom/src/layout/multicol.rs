//! A subset of CSS multi-column layout (css-multicol-1, with level 2 overflow behaviour).
//!
//! The content of a multicol container is laid out once, as a single column of the used
//! column width. Column boxes are then windows onto that single tall column: column `k` shows
//! the flow range `[start_k, end_k)` translated to the top of column `k`. Breaks are chosen
//! only between block boxes and between line boxes, so no box or line is ever cut in two
//! unless a single unbreakable box is taller than a column.
//!
//! Supported: `column-width`, `column-count`, `column-gap`, a definite block size (columns
//! then overflow in the inline direction, as in continuous media) and balancing when the block
//! size is `auto`. Not supported yet: `column-span`, `column-rule`, `break-*` properties,
//! margin truncation at breaks, and hit testing inside columns after the first.

use crate::layout::LayoutPassState;
use crate::node::NodeData;
use crate::dom_node_id;
use style::values::computed::CSSPixelLength;
use style::values::generics::column::ColumnCount;
use style::values::generics::length::{LengthPercentageOrAuto, LengthPercentageOrNormal};
use taffy::{
    AvailableSpace, CoreStyle as _, LayoutPartialTree as _, MaybeResolve as _,
    NodeId, ResolveOrZero as _, RunMode, compute_block_layout,
};

/// The used column geometry and the flow range shown in each column box.
#[derive(Debug, Clone, Default)]
pub struct MulticolLayout {
    /// Used column width (CSS px).
    pub column_width: f32,
    /// Used column gap (CSS px).
    pub column_gap: f32,
    /// Height of each column box (CSS px).
    pub column_height: f32,
    /// For each column box, the flow range `[start, end)` that it shows, in CSS px from the
    /// top of the container's content box.
    pub columns: Vec<(f32, f32)>,
}

impl MulticolLayout {
    /// Offset from the single laid-out flow to column `index`, in CSS px.
    pub fn column_offset(&self, index: usize) -> (f32, f32) {
        let (start, _) = self.columns[index];
        (index as f32 * (self.column_width + self.column_gap), -start)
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

        let mut breaks = Vec::new();
        let flow_height = self.collect_breaks(dom_node_id(node_id), pb.top, 0.0, &mut breaks);
        breaks.sort_by(|a, b| a.end.total_cmp(&b.end));

        let definite_height = inputs
            .known_dimensions
            .height
            .or(style_size.height)
            .map(|h| (h - pb_h).max(0.0));

        let column_height = match definite_height {
            Some(h) => h,
            None => balance(&breaks, flow_height, count as usize),
        };
        let columns = fragment(&breaks, flow_height, column_height);
        if std::env::var_os("BLITZ_MULTICOL_DEBUG").is_some() && inputs.run_mode == RunMode::PerformLayout {
            eprintln!("multicol {node_id:?}: width {column_width} height {column_height} flow {flow_height} columns {columns:?}");
            eprintln!("  breaks {:?}", breaks.iter().map(|b| (b.end, b.next)).collect::<Vec<_>>());
        }

        let used = columns.len().max(1) as f32;
        let content_width = used * column_width + (used - 1.0) * gap;
        let outer_width =
            outer_width.unwrap_or(count as f32 * column_width + (count as f32 - 1.0) * gap + pb_w);
        let size = taffy::Size {
            width: outer_width,
            height: column_height + pb_h,
        };

        if inputs.run_mode == RunMode::PerformLayout {
            if let Some(el) = self.nodes[dom_node_id(node_id)].element_data_mut() {
                el.multicol = Some(Box::new(MulticolLayout {
                    column_width,
                    column_gap: gap,
                    column_height,
                    columns,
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

    /// Collects the places where a column may break inside `dom_id`, whose content box starts
    /// at `content_top` within its own border box, which itself is at `y` in flow coordinates
    /// (relative to the multicol container's content box). Returns the bottom of the content.
    fn collect_breaks(
        &self,
        dom_id: crate::NodeId,
        content_top: f32,
        y: f32,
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
            let child_top = y + layout.location.y;
            let child_bottom = child_top + layout.size.height;
            if let Some(prev) = prev_bottom {
                breaks.push(Break {
                    end: prev,
                    next: child_top,
                });
            }
            let inner_bottom = if is_monolithic(child) {
                child_bottom
            } else {
                let child_content_top = layout.padding.top + layout.border.top;
                self.collect_breaks(child_id, child_content_top, child_top, breaks)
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
    const EPS: f32 = 0.01;
    let mut columns = Vec::new();
    let mut start = 0.0_f32;
    // Guard against a zero column height looping forever.
    let column_height = column_height.max(1.0);
    while start < flow_height - EPS {
        let limit = start + column_height;
        if flow_height <= limit + EPS {
            columns.push((start, flow_height));
            break;
        }
        let best = breaks
            .iter()
            .filter(|b| b.end > start + EPS && b.end <= limit + EPS)
            .last();
        match best {
            Some(b) => {
                columns.push((start, b.end));
                start = b.next.max(b.end);
            }
            None => {
                // An unbreakable box taller than a column: cut it.
                columns.push((start, limit));
                start = limit;
            }
        }
        if columns.len() > 10_000 {
            break;
        }
    }
    if columns.is_empty() {
        columns.push((0.0, 0.0));
    }
    columns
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
