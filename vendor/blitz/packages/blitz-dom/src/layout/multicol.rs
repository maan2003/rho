//! A subset of CSS multi-column layout (css-multicol-1, with level 2 overflow
//! behaviour).
//!
//! The content of a multicol container is laid out once, as a single column of
//! the used column width. Column boxes are then windows onto that single tall
//! flow: each column box shows one or more flow ranges ("segments"), translated
//! into place. Breaks are chosen only between block boxes and between line
//! boxes (preferring breaks that honour `orphans: 2` and `widows: 2`), so no
//! line or monolithic box is cut in two unless it is taller than a column.
//! A block box with no break inside that fits is cut where the column ends.
//!
//! Supported: `column-width`, `column-count`, `column-gap`, a definite block
//! size (columns then overflow in the inline direction, as in continuous media)
//! and balancing when the block size is `auto`, up to a `max-height`, past
//! which the columns are as tall as it and overflow as with a definite size.
//! Content that overflows a
//! column's inline edges stays visible; only the block direction is clipped
//! per column box. Without a definite width, columns are as wide as the
//! content's intrinsic width (at least `column-width`).
//!
//! A `column-span: all` child of a multicol container goes across its columns
//! and establishes a new block formatting context, so the columns' floats do
//! not reach it. When the container's height comes from its content, the
//! content before, between and after spanners forms rows of columns, each
//! balanced on its own, as css-multicol-1 §6.1 has it. With a definite block
//! size, a spanner is laid out like a top float in a paginated layout: the
//! columns that fit in the container's width form a "page", and the spanner is
//! placed at the top of the page in which it occurs, across all of that page's
//! columns, which start below it. (In continuous media with inline overflow,
//! css-multicol-2 does not define spanners well; this follows what a reader of
//! a horizontal strip expects.)
//!
//! # rho's strip
//!
//! A rho extension, `--rho-column-strip: <floor>` (a number from 0 to 1) on a
//! multicol container with `column-width`, a `max-height` and an `auto` height,
//! lays out a long text as a strip of columns read sideways, and a short one
//! as it would be without columns. The engine decides per container, from its
//! content, so the page's CSS declares the box once:
//!
//! - Content that fits the max height laid out as an ordinary block, at the
//!   box's own width, is that block: no columns.
//! - Otherwise the columns are `column-width` wide, not stretched to fill the
//!   box, so that a column past the box shows at its edge; as few as hold the
//!   content at the max height, in the inline direction past the box.
//! - Two columns are balanced as tall as the content needs, as with
//!   `column-fill: balance`.
//! - Three or more are as tall as a height from `floor` times the max height up
//!   to it, chosen to weigh the height lost against how empty the last column
//!   is, keeping as many columns ([`balance_overflow`]).
//!
//! Standard CSS has none of the three: `column-fill: balance` balances across
//! the columns that fit the box, which a strip that goes on past the box does
//! not want, and `column-width` columns stretch to fill it. It is a custom
//! property because Stylo parses only standard ones.
//!
//! Everything that maps a box to the screen goes through [`MulticolLayout`]:
//! paint, hit testing, `absolute_position` and client rects, and so focus and
//! scroll-into-view, see a box in a later column where its column box shows it.
//!
//! Text directly inside a multicol container goes into an anonymous block (the
//! container is never an inline root), so its lines break between columns too.
//! A nested multicol container, like any scroll container, table or replaced
//! element, is monolithic: it moves to the next column whole.
//!
//! Relayout after a change inside the container lays out the single flow again
//! (Taffy's caches keep unchanged children) and walks its boxes and line boxes
//! once to find the breaks; spanners are laid out once, across a page.
//!
//! Not supported: `column-rule`; `break-before/after/inside`, `orphans`,
//! `widows` and `column-fill` from style (Stylo only has them for Gecko; the
//! orphans and widows of 2 are fixed); margins at a break other than between
//! siblings (a parent's or child's margin is not truncated); vertical writing
//! modes.

use style::values::computed::CSSPixelLength;
use style::values::generics::column::ColumnCount;
use style::values::generics::length::{LengthPercentageOrAuto, LengthPercentageOrNormal};
use style::values::specified::column::ColumnSpan;
use taffy::{
    AvailableSpace, CoreStyle as _, LayoutBlockContainer as _, LayoutPartialTree as _,
    MaybeResolve as _, NodeId, ResolveOrZero as _, RunMode, compute_block_layout,
};

use crate::layout::LayoutPassState;
use crate::node::NodeData;
use crate::{NodeId as DomNodeId, dom_node_id, taffy_node_id};

/// One flow range shown in a column box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    /// The column box that shows the range.
    pub column: usize,
    /// Start of the range in the single laid-out flow, in CSS px from the top
    /// of the container's border box (the coordinates of its children's
    /// layout locations).
    pub start: f32,
    /// End of the range (exclusive).
    pub end: f32,
    /// Where the range starts inside the column box, from the top of the
    /// content box.
    pub top: f32,
}

/// The used column geometry, what each column box shows, and where spanners
/// went.
///
/// Positions in the single flow are relative to the container's border box,
/// like the layout locations of its children.
/// [`MulticolLayout::translation_at`] maps them to where a column
/// box shows them; everything that turns a flow position into a position on
/// screen (paint, hit testing, geometry and scrolling) goes through it.
#[derive(Debug, Clone, Default)]
pub struct MulticolLayout {
    /// Used column width (CSS px).
    pub column_width: f32,
    /// Used column gap (CSS px).
    pub column_gap: f32,
    /// Number of column boxes.
    pub column_count: usize,
    /// Offset of the content box from the border box.
    pub content_origin: taffy::Point<f32>,
    /// The flow ranges shown by the column boxes, in flow order (and so in
    /// column order).
    pub segments: Vec<Segment>,
    /// Children with `column-span: all`, painted once at their own (page)
    /// position instead of through the column boxes.
    pub spanners: Vec<DomNodeId>,
}

/// Rounding of layout positions moves a box's edge by up to half a pixel
/// against the unrounded flow ranges: a box that starts this close above a
/// range's start is in that range.
const EDGE_SLOP: f32 = 0.5;

impl MulticolLayout {
    /// Inline offset of column `index` from the content box's left edge, in CSS
    /// px.
    pub fn column_x(&self, index: usize) -> f32 {
        index as f32 * (self.column_width + self.column_gap)
    }

    /// How far a column box moves the part of the flow that `segment` shows.
    pub fn segment_translation(&self, segment: &Segment) -> taffy::Point<f32> {
        taffy::Point {
            x: self.column_x(segment.column),
            y: self.content_origin.y + segment.top - segment.start,
        }
    }

    /// The band of the border box that shows `segment`. Only its block
    /// extent is bounded: content that overflows a column's inline edges
    /// is not clipped (css-multicol-1 §8.1), but each column box shows only
    /// its own range of the flow.
    pub fn segment_rect(&self, segment: &Segment) -> taffy::Rect<f32> {
        // Unbounded for any real content, and finite for the renderer.
        const INLINE_EXTENT: f32 = 1.0e7;
        let top = self.content_origin.y + segment.top;
        taffy::Rect {
            left: -INLINE_EXTENT,
            right: INLINE_EXTENT,
            top,
            bottom: top + (segment.end - segment.start),
        }
    }

    /// The translation that moves flow content at `y` (border-box coordinates
    /// of the container) into the column box that shows it. Content in the
    /// space skipped at a break (truncated margins) goes with the next
    /// range.
    pub fn translation_at(&self, y: f32) -> taffy::Point<f32> {
        let index = self
            .segments
            .partition_point(|s| s.start <= y + EDGE_SLOP)
            .saturating_sub(1);
        let index = match self.segments.get(index) {
            Some(s) if y >= s.end && index + 1 < self.segments.len() => index + 1,
            _ => index,
        };
        self.segments
            .get(index)
            .map_or(taffy::Point::ZERO, |s| self.segment_translation(s))
    }

    /// Where the column boxes show `rect` (border-box coordinates of the
    /// container, in the single flow): the bounding box of its parts in
    /// each column box that shows some of it. An empty rect is moved like a
    /// point at its top.
    pub fn map_rect(&self, rect: taffy::Rect<f32>) -> taffy::Rect<f32> {
        let translate = |rect: taffy::Rect<f32>, t: taffy::Point<f32>| taffy::Rect {
            left: rect.left + t.x,
            right: rect.right + t.x,
            top: rect.top + t.y,
            bottom: rect.bottom + t.y,
        };
        let mut parts = self
            .segments
            .iter()
            .filter(|s| s.start < rect.bottom - EDGE_SLOP && s.end > rect.top + EDGE_SLOP)
            .map(|s| {
                let part = taffy::Rect {
                    top: rect.top.max(s.start),
                    bottom: rect.bottom.min(s.end),
                    ..rect
                };
                translate(part, self.segment_translation(s))
            });
        match parts.next() {
            Some(first) => parts.fold(first, |a, b| taffy::Rect {
                left: a.left.min(b.left),
                right: a.right.max(b.right),
                top: a.top.min(b.top),
                bottom: a.bottom.max(b.bottom),
            }),
            None => translate(rect, self.translation_at(rect.top)),
        }
    }

    /// The translation of the flow content shown at `point` (border-box
    /// coordinates of the container), or `None` if no column box shows flow
    /// content there.
    pub fn translation_at_point(&self, point: taffy::Point<f32>) -> Option<taffy::Point<f32>> {
        if self.column_count == 0 {
            return None;
        }
        let x = point.x - self.content_origin.x + self.column_gap / 2.0;
        let pitch = self.column_width + self.column_gap;
        let column = if pitch > 0.0 {
            ((x / pitch).floor().max(0.0) as usize).min(self.column_count - 1)
        } else {
            0
        };
        let y = point.y - self.content_origin.y;
        self.segments
            .iter()
            .find(|s| s.column == column && y >= s.top && y < s.top + (s.end - s.start))
            .map(|s| self.segment_translation(s))
    }

    /// Whether the paint child `child` of the container `container` is painted
    /// (and hit) through the column boxes: a box in the flow, or a
    /// positioned descendant of one lifted into the container's paint list.
    pub fn shows_in_columns(&self, container: DomNodeId, child: &crate::node::Node) -> bool {
        child.containing_block() != Some(container) || self.fragments(child)
    }

    /// Whether `child`, whose containing block is the container, is laid out in
    /// the container's flow and so shown through its column boxes.
    /// Out-of-flow boxes positioned against the container, and spanners,
    /// are not.
    pub fn fragments(&self, child: &crate::node::Node) -> bool {
        !child.taffy_position().is_out_of_flow() && !self.spanners.contains(&child.id)
    }
}

pub(crate) struct MulticolParams {
    width: Option<f32>,
    count: Option<u32>,
    gap: Option<f32>,
    font_size: f32,
    /// The floor of `--rho-column-strip`, when the container is a rho strip.
    strip_floor: Option<f32>,
}

/// A place where a column may end (`end`) and the next one begin (`next`).
#[derive(Debug, Clone, Copy)]
struct Break {
    end: f32,
    next: f32,
    /// False for a break between lines that leaves fewer than `orphans` or
    /// `widows` lines: it is taken only when no preferred break fits.
    preferred: bool,
}

/// A `column-span: all` child, by its range in the single flow.
#[derive(Debug, Clone, Copy)]
struct SpannerInFlow {
    node: DomNodeId,
    /// Flow range that the child occupies in the single flow; columns skip it.
    flow_start: f32,
    flow_end: f32,
    /// The bottom of its border box. A page's column that has content above
    /// the child goes on from here, keeping the margin under the child, so
    /// that the content before and after it stays a margin apart.
    border_end: f32,
    /// Margin-box height (laid out across a page).
    height: f32,
    margin_top: f32,
}

const EPS: f32 = 0.01;

impl LayoutPassState<'_> {
    pub(crate) fn multicol_params(&self, node_id: NodeId) -> Option<MulticolParams> {
        let node = &self.nodes[dom_node_id(node_id)];
        let NodeData::Element(_) = &node.data else {
            return None;
        };
        if node.flags.is_table_root() {
            return None;
        }
        if !matches!(
            node.taffy_display(),
            taffy::Display::Block | taffy::Display::FlowRoot
        ) {
            return None;
        }
        let styles = node.primary_styles()?;
        // Columns are laid out in physical coordinates: vertical writing modes
        // are not supported.
        if styles.writing_mode.is_vertical() {
            return None;
        }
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
        // rho's strip (see the module docs), a custom property as Stylo has no
        // property of its own for it.
        let strip_floor = styles
            .custom_properties()
            .get_for_cssom(&style::Atom::from("rho-column-strip"))
            .and_then(|value| value.as_universal())
            .and_then(|value| value.css.trim().parse::<f32>().ok())
            .filter(|floor| (0.0..=1.0).contains(floor));
        Some(MulticolParams {
            width,
            count,
            gap,
            font_size,
            strip_floor,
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
        let style_max_height = style
            .max_size()
            .maybe_resolve(inputs.parent_size, crate::layout::resolve_calc_value)
            .height;
        drop(style);

        let gap = params.gap.unwrap_or(params.font_size);
        let pb_w = pb.left + pb.right;
        let pb_h = pb.top + pb.bottom;

        // The container's inner inline size. A block box laid out without a
        // known width (an inline-block, a float, a flex item being measured)
        // takes its shrink-to-fit width: the intrinsic width, clamped to the
        // available space.
        let intrinsic_columns = |state: &mut Self, available: AvailableSpace| {
            let mut content_inputs = inputs;
            content_inputs.run_mode = RunMode::ComputeSize;
            content_inputs.known_dimensions = taffy::Size::NONE;
            content_inputs.available_space = taffy::Size {
                width: available,
                height: AvailableSpace::MaxContent,
            };
            let content = compute_block_layout(state, node_id, content_inputs, None);
            let column_width = (content.size.width - pb_w)
                .max(0.0)
                .max(params.width.unwrap_or(0.0));
            (params.count.unwrap_or(1), column_width)
        };
        let outer_width = match (
            inputs.known_dimensions.width.or(style_size.width),
            inputs.available_space.width,
        ) {
            (Some(w), _) => Some(w),
            (None, AvailableSpace::Definite(w)) => {
                let (n, column_width) = intrinsic_columns(self, AvailableSpace::MaxContent);
                let n = n as f32;
                Some((n * column_width + (n - 1.0) * gap + pb_w).min(w))
            }
            (None, _) => None,
        };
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
            (Some(_), None, None) => unreachable!(),
            // Min- or max-content sizing: each column is as wide as the
            // content's intrinsic size, and at least `column-width`.
            (None, _, _) => intrinsic_columns(self, inputs.available_space.width),
        };
        // A rho strip's columns are `column-width` wide, not stretched to fill the
        // box, so that the next column past the box shows at its edge.
        let column_width = match (params.strip_floor, params.width, inner_width) {
            (Some(_), Some(w), Some(u)) => w.min(u),
            _ => column_width,
        };
        let column_width = column_width.max(0.0);
        let page_columns = count as usize;
        let page_width = page_columns as f32 * column_width + (page_columns as f32 - 1.0) * gap;

        let definite_height = inputs
            .known_dimensions
            .height
            .or(style_size.height)
            .map(|h| (h - pb_h).max(0.0));

        // With a definite size, the size does not depend on the content.
        if inputs.run_mode == RunMode::ComputeSize
            && let (Some(width), Some(height)) = (outer_width, definite_height)
        {
            return taffy::LayoutOutput::from_outer_size(taffy::Size {
                width,
                height: height + pb_h,
            });
        }

        let max_height = style_max_height.map(|h| (h - pb_h).max(0.0));
        // A rho strip whose content fits its max height laid out as an ordinary
        // block, at the box's own width, is that block.
        let strip = params
            .strip_floor
            .zip(max_height)
            .filter(|_| definite_height.is_none());
        if let Some((_, max)) = strip {
            // Laid out in full whatever the run mode, as only a laid-out block
            // knows how far its content reaches past its max height.
            let mut block_inputs = inputs;
            block_inputs.run_mode = RunMode::PerformLayout;
            block_inputs.known_dimensions.width = outer_width;
            let output = compute_block_layout(self, node_id, block_inputs, None);
            let content = output
                .scrollable_overflow_rect
                .rect()
                .bottom
                .max(output.size.height);
            if content - pb_h <= max + EPS {
                if std::env::var_os("BLITZ_MULTICOL_DEBUG").is_some()
                    && inputs.run_mode == RunMode::PerformLayout
                {
                    eprintln!("multicol {node_id:?}: one column, height {content}");
                }
                if inputs.run_mode == RunMode::PerformLayout
                    && let Some(el) = self.nodes[dom_id].element_data_mut()
                {
                    el.multicol = None;
                }
                return output;
            }
        }

        let spanner_ids = self.spanning_children(dom_id);

        // Lay the content out once, as one column of the used column width.
        // Spanners are laid out across a page right away (see
        // `spanner_inputs`), so that they are laid out once.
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
        let outer_spanners = std::mem::replace(
            &mut self.multicol_spanners,
            (!spanner_ids.is_empty()).then_some((dom_id, page_width)),
        );
        let flow_output = compute_block_layout(self, node_id, flow_inputs, None);
        self.multicol_spanners = outer_spanners;

        let mut breaks = Vec::new();
        let mut atoms = Vec::new();
        let flow_end = self
            .collect_breaks(dom_id, 0.0, &spanner_ids, &mut breaks, &mut atoms)
            .max(pb.top);
        breaks.sort_by(|a, b| a.end.total_cmp(&b.end));

        let spanners: Vec<SpannerInFlow> = spanner_ids
            .iter()
            .map(|&child| {
                let layout = self.nodes[child].unrounded_layout();
                SpannerInFlow {
                    node: child,
                    flow_start: layout.location.y - layout.margin.top,
                    flow_end: layout.location.y + layout.size.height + layout.margin.bottom,
                    border_end: layout.location.y + layout.size.height,
                    height: layout.size.height + layout.margin.top + layout.margin.bottom,
                    margin_top: layout.margin.top,
                }
            })
            .collect();

        let (content_height, segments, placements) = match definite_height {
            Some(h) => {
                let flow = Flow::new(&breaks, &atoms, pb.top, flow_end);
                let (segments, placements) = fragment_pages(&flow, h, page_columns, &spanners, gap);
                (h, segments, placements)
            }
            None => match strip {
                Some((floor, max)) => {
                    let flow = Flow::new(&breaks, &atoms, pb.top, flow_end);
                    let (at_max, _) = fragment_pages(&flow, max, page_columns, &spanners, gap);
                    let columns = at_max.last().map_or(1, |s| s.column + 1);
                    // Two columns are balanced, as tall as the content needs.
                    let balanced = (columns <= 2)
                        .then(|| {
                            balance_rows(&breaks, &atoms, pb.top, flow_end, columns, &spanners)
                        })
                        .filter(|balanced| balanced.0 <= max + EPS);
                    balanced.unwrap_or_else(|| {
                        balance_overflow(&flow, max, floor, page_columns, &spanners, gap)
                    })
                }
                None => {
                    let balanced =
                        balance_rows(&breaks, &atoms, pb.top, flow_end, page_columns, &spanners);
                    match max_height {
                        // Balanced columns taller than the max height are as tall as it,
                        // and the rest of the content overflows into more columns, as
                        // with a definite height.
                        Some(max) if balanced.0 > max => {
                            let flow = Flow::new(&breaks, &atoms, pb.top, flow_end);
                            let (segments, placements) =
                                fragment_pages(&flow, max, page_columns, &spanners, gap);
                            (max, segments, placements)
                        }
                        _ => balanced,
                    }
                }
            },
        };
        // A page that holds a spanner is as wide as the page, whatever its
        // columns show.
        let column_count = segments.last().map_or(1, |s: &Segment| s.column + 1).max(
            placements
                .iter()
                .map(|&(_, page, _)| (page + 1) * page_columns)
                .max()
                .unwrap_or(0),
        );

        if inputs.run_mode == RunMode::PerformLayout {
            for &(index, page, y) in &placements {
                let spanner = spanners[index];
                let mut layout = *self.nodes[spanner.node].unrounded_layout();
                layout.location = taffy::Point {
                    x: pb.left + page as f32 * (page_width + gap) + layout.margin.left,
                    y: pb.top + y + spanner.margin_top,
                };
                self.set_unrounded_layout(taffy_node_id(spanner.node), &layout);
            }
        }

        let used = column_count as f32;
        let content_width = used * column_width + (used - 1.0) * gap;
        let outer_width = outer_width.unwrap_or(page_width + pb_w);
        let size = taffy::Size {
            width: outer_width,
            height: content_height + pb_h,
        };

        if std::env::var_os("BLITZ_MULTICOL_DEBUG").is_some()
            && inputs.run_mode == RunMode::PerformLayout
        {
            eprintln!(
                "multicol {node_id:?}: width {column_width} height {content_height} flow {}..{flow_end} segments {segments:?} spanners {placements:?}",
                pb.top
            );
        }

        if inputs.run_mode == RunMode::PerformLayout
            && let Some(el) = self.nodes[dom_id].element_data_mut()
        {
            el.multicol = Some(Box::new(MulticolLayout {
                column_width,
                column_gap: gap,
                column_count,
                content_origin: taffy::Point {
                    x: pb.left,
                    y: pb.top,
                },
                segments,
                spanners: spanner_ids,
            }));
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

    /// The inputs with which a block container lays out `node_id` when it is a
    /// spanner of the multicol container whose flow is being laid out: it is
    /// sized against a page of columns, not against the column (see
    /// [`LayoutPassState::multicol_spanners`]). `None` for any other child.
    pub(crate) fn spanner_inputs(
        &self,
        node_id: NodeId,
        mut inputs: taffy::LayoutInput,
    ) -> Option<taffy::LayoutInput> {
        let (container, page_width) = self.multicol_spanners?;
        let node = &self.nodes[dom_node_id(node_id)];
        if node.layout_parent.get() != Some(container) || !is_spanner(node) {
            return None;
        }
        let style = self.get_block_child_style(node_id);
        let parent = Some(page_width);
        let margin = style
            .margin()
            .map(|m| m.resolve_or_zero(parent, crate::layout::resolve_calc_value));
        // An auto width stretches across the page, except a replaced element's,
        // which is its own.
        let stretches = style.size().width.is_auto()
            && !node
                .element_data()
                .is_some_and(|el| crate::layout::replaced::is_replaced_element(&el.name.local));
        drop(style);
        inputs.parent_size.width = parent;
        inputs.available_space.width = AvailableSpace::Definite(page_width);
        inputs.known_dimensions.width =
            stretches.then(|| (page_width - margin.left - margin.right).max(0.0));
        Some(inputs)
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
            .filter(|&id| is_spanner(&self.nodes[id]))
            .collect()
    }

    /// Collects the places where a column may break inside `dom_id`, whose
    /// border box is at `y` in flow coordinates (the multicol container's
    /// border box). Returns the bottom of the content.
    fn collect_breaks(
        &self,
        dom_id: DomNodeId,
        y: f32,
        skip: &[DomNodeId],
        breaks: &mut Vec<Break>,
        atoms: &mut Vec<Atom>,
    ) -> f32 {
        let node = &self.nodes[dom_id];
        let mut bottom = y;

        if let Some(text) = node
            .element_data()
            .and_then(|el| el.inline_layout_data.as_deref())
        {
            // Parley lays text out in device pixels.
            let scale = self.viewport.scale();
            let layout = node.unrounded_layout();
            let top = y + layout.padding.top + layout.border.top + text.block_offset;
            let lines = text.layout.lines().take(text.line_box_count());
            let lines: Vec<_> = lines.map(|l| *l.metrics()).collect();
            // CSS `orphans` and `widows` default to 2 (Stylo only has them for
            // Gecko): avoid leaving a single line of a paragraph
            // alone at the bottom or the top of a column.
            const ORPHANS: usize = 2;
            const WIDOWS: usize = 2;
            // A break that leaves fewer is still taken when no other break fits
            // (as in Blink), rather than cutting through a line.
            let count = lines.len();
            atoms.extend(lines.iter().map(|line| Atom {
                top: top + line.block_min_coord / scale,
                height: (line.block_max_coord - line.block_min_coord) / scale,
            }));
            for (index, pair) in lines.windows(2).enumerate() {
                // The next column starts right after the line, not at the next
                // line: what lies between (floats pushed past by clearance)
                // must still be shown.
                let end = top + pair[0].block_max_coord / scale;
                breaks.push(Break {
                    end,
                    next: end,
                    preferred: index + 1 >= ORPHANS && count - (index + 1) >= WIDOWS,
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
            if matches!(child.taffy_display(), taffy::Display::None)
                || child.taffy_position().is_out_of_flow()
            {
                continue;
            }
            let layout = child.unrounded_layout();
            let child_top = y + layout.location.y;
            let child_bottom = child_top + layout.size.height;
            // Margins between siblings are truncated at a break: the column
            // ends at the bottom of one border box and the next one
            // starts at the top of the other.
            if let Some(prev) = prev_bottom {
                breaks.push(Break {
                    end: prev,
                    next: child_top,
                    preferred: true,
                });
            }
            let inner_bottom = if skip.contains(&child_id) {
                child_bottom
            } else if is_monolithic(child) {
                if is_unsplittable(child) {
                    atoms.push(Atom {
                        top: child_top,
                        height: layout.size.height,
                    });
                }
                child_bottom
            } else {
                self.collect_breaks(child_id, child_top, &[], breaks, atoms)
                    .max(child_bottom)
            };
            bottom = bottom.max(inner_bottom);
            prev_bottom = Some(child_bottom);
        }
        bottom
    }
}

/// Whether `node` is an in-flow `column-span: all` box (when its parent is a
/// multicol container, it spans the columns).
fn is_spanner(node: &crate::node::Node) -> bool {
    node.primary_styles().is_some_and(|s| {
        s.get_column().column_span == ColumnSpan::All
            && !matches!(node.taffy_display(), taffy::Display::None)
            && !node.taffy_position().is_out_of_flow()
    })
}

/// Boxes inside which no break is looked for: they move to the next column
/// whole when they fit in one, and are cut where a column ends otherwise.
fn is_monolithic(node: &crate::node::Node) -> bool {
    let Some(el) = node.element_data() else {
        return true;
    };
    if node.flags.is_table_root()
        || crate::layout::replaced::is_replaced_element(&el.name.local)
        || !matches!(
            node.taffy_display(),
            taffy::Display::Block | taffy::Display::FlowRoot
        )
    {
        return true;
    }
    let Some(styles) = node.primary_styles() else {
        return true;
    };
    // A nested multicol container is not fragmented (yet): it moves to the next
    // column whole.
    styles.get_column().is_multicol() || is_scroll_container(&styles)
}

/// Boxes that css-break-3 calls monolithic (replaced elements and scroll
/// containers): balancing makes columns tall enough not to cut one. Other
/// boxes that [`is_monolithic`] keeps whole (tables, flex and grid
/// containers, nested multicol containers) are fragmentable in CSS, so
/// cutting one where a column ends stands in for fragmenting it.
fn is_unsplittable(node: &crate::node::Node) -> bool {
    let Some(el) = node.element_data() else {
        return false;
    };
    crate::layout::replaced::is_replaced_element(&el.name.local)
        || node
            .primary_styles()
            .is_some_and(|styles| is_scroll_container(&styles))
}

fn is_scroll_container(styles: &style::properties::ComputedValues) -> bool {
    use style::values::computed::Overflow;
    let b = styles.get_box();
    b.overflow_x != Overflow::Visible || b.overflow_y != Overflow::Visible
}

/// A line or an unsplittable box (see [`is_unsplittable`]), which balancing
/// does not cut when a taller column would not.
#[derive(Debug, Clone, Copy)]
struct Atom {
    top: f32,
    height: f32,
}

/// The single laid-out flow of a multicol container, or the part of it in one
/// row of columns, in flow coordinates.
struct Flow<'a> {
    /// Where a column may end and the next begin, sorted by `end`.
    breaks: &'a [Break],
    /// Top of the content box.
    start: f32,
    /// Bottom of the content.
    end: f32,
    /// Height of the tallest line or unsplittable box (see
    /// [`is_unsplittable`]).
    tallest_atom: f32,
}

impl<'a> Flow<'a> {
    fn new(breaks: &'a [Break], atoms: &[Atom], start: f32, end: f32) -> Self {
        let tallest_atom = atoms
            .iter()
            .filter(|atom| atom.top >= start - EPS && atom.top < end - EPS)
            .fold(0.0, |tallest: f32, atom| tallest.max(atom.height));
        Self {
            breaks,
            start,
            end,
            tallest_atom,
        }
    }

    /// Fills from `start` up to `limit`: returns where the shown range ends and
    /// where the flow continues. With `force`, an unbreakable box that does
    /// not fit is cut at `limit`; otherwise nothing is taken and `(start,
    /// start)` comes back.
    fn fill(&self, start: f32, limit: f32, force: bool) -> (f32, f32) {
        if self.end <= limit + EPS {
            return (self.end, self.end);
        }
        // The last preferred break that fits, or else the last break that fits.
        let fits = self.breaks.partition_point(|b| b.end <= limit + EPS);
        let candidates = &self.breaks[..fits];
        let after_start = |b: &&Break| b.end > start + EPS;
        let best = candidates
            .iter()
            .rev()
            .take_while(after_start)
            .find(|b| b.preferred)
            .or_else(|| candidates.last().filter(after_start));
        match best {
            Some(b) => (b.end, b.next.max(b.end)),
            None if force => (limit, limit),
            None => (start, start),
        }
    }
}

/// Splits the flow into columns of `column_height`, ending each column at the
/// last break that fits.
fn fragment(flow: &Flow, column_height: f32) -> Vec<(f32, f32)> {
    let mut columns = Vec::new();
    let mut start = flow.start;
    // Guard against a zero column height looping forever.
    let column_height = column_height.max(1.0);
    while start < flow.end - EPS {
        let (end, next) = flow.fill(start, start + column_height, true);
        columns.push((start, end));
        start = next;
        if columns.len() > 10_000 {
            break;
        }
    }
    if columns.is_empty() {
        columns.push((flow.start, flow.start));
    }
    columns
}

/// The smallest column height that fits the flow into `count` columns.
fn balance(flow: &Flow, count: usize) -> f32 {
    let height = (flow.end - flow.start).max(0.0);
    if count <= 1 || height <= 0.0 {
        return height;
    }
    // A column is at least as tall as the tallest line group or monolithic
    // box, so that balancing never cuts through one when a taller column
    // would not.
    let (mut lo, mut hi) = (
        (height / count as f32).max(flow.tallest_atom.min(height)),
        height,
    );
    if fragment(flow, lo).len() <= count {
        return lo;
    }
    // Bisect down to half a pixel, or as far as f32 can tell heights apart.
    for _ in 0..64 {
        let mid = (lo + hi) / 2.0;
        if hi - lo <= 0.5 || mid <= lo || mid >= hi {
            break;
        }
        if fragment(flow, mid).len() <= count {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    // As tall as the content the columns end up holding, not the half pixel
    // above it that the bisection stopped at.
    (fragment(flow, hi).iter())
        .map(|(start, end)| end - start)
        .fold(0.0, f32::max)
}

/// Lays out a multicol container whose height comes from its content: the
/// content before, between and after spanners forms rows of columns, each
/// balanced on its own, and each spanner goes across the columns below the row
/// before it (css-multicol-1 §6.1). A row with no content has no columns.
/// Returns the content height, the segments and, for each spanner,
/// `(spanner index, page 0, y)`.
fn balance_rows(
    breaks: &[Break],
    atoms: &[Atom],
    start: f32,
    end: f32,
    count: usize,
    spanners: &[SpannerInFlow],
) -> (f32, Vec<Segment>, Vec<(usize, usize, f32)>) {
    let mut segments = Vec::new();
    let mut placements = Vec::new();
    let mut top = 0.0;
    let mut row_start = start;
    let row_ends = spanners.iter().map(|s| s.flow_start).chain([end]);
    for (index, row_end) in row_ends.enumerate() {
        let row = Flow::new(breaks, atoms, row_start, row_end.max(row_start));
        if row.end > row.start + EPS {
            let height = balance(&row, count);
            let columns = fragment(&row, height).into_iter().enumerate();
            segments.extend(columns.map(|(column, (start, end))| Segment {
                column,
                start,
                end,
                top,
            }));
            top += height;
        }
        if let Some(spanner) = spanners.get(index) {
            placements.push((index, 0, top));
            top += spanner.height;
            row_start = spanner.flow_end;
        }
    }
    (top, segments, placements)
}

/// How many heights between the floor and the max height [`balance_overflow`] tries.
const BALANCE_STEPS: usize = 16;

/// How much an empty last column costs against height lost, each as a share of
/// the column's height.
const EMPTY_WEIGHT: f32 = 0.5;

/// The height of a rho strip's three or more columns (see the module docs):
/// heights from the max down to `floor` times it are tried, as long as the
/// content keeps the column count it has at the max, and the one taken costs
/// least in height lost below the max and in the share of the last column left
/// empty. Only the breaks are searched again; the flow is laid out once.
fn balance_overflow(
    flow: &Flow,
    max: f32,
    floor: f32,
    per_page: usize,
    spanners: &[SpannerInFlow],
    gap: f32,
) -> (f32, Vec<Segment>, Vec<(usize, usize, f32)>) {
    let columns = |segments: &[Segment]| segments.last().map_or(1, |s| s.column + 1);
    // How far down a column its content reaches.
    let used = |segments: &[Segment], column: usize| {
        (segments.iter())
            .filter(|s| s.column == column)
            .map(|s| s.top + s.end - s.start)
            .fold(0.0_f32, f32::max)
    };
    // The columns' height, as far as the longest reaches, and what that costs:
    // the height lost below the max, and the share of the last column that
    // nothing fills.
    let cost = |segments: &[Segment]| {
        let count = columns(segments);
        let height = (0..count)
            .map(|column| used(segments, column))
            .fold(0.0_f32, f32::max)
            .max(1.0);
        let empty = 1.0 - used(segments, count - 1) / height;
        let cost = (max - height) / max + EMPTY_WEIGHT * empty.clamp(0.0, 1.0);
        (cost, height)
    };
    let (segments, placements) = fragment_pages(flow, max, per_page, spanners, gap);
    let count = columns(&segments);
    let (at_max, height) = cost(&segments);
    let mut best = (at_max, height, segments, placements);
    let lowest = floor * max;
    for step in 1..=BALANCE_STEPS {
        let try_height = max - (max - lowest) * step as f32 / BALANCE_STEPS as f32;
        let (segments, placements) = fragment_pages(flow, try_height, per_page, spanners, gap);
        // Lower still, the content takes another column.
        if columns(&segments) != count {
            break;
        }
        let (cost, height) = cost(&segments);
        if cost < best.0 {
            best = (cost, height, segments, placements);
        }
    }
    (best.1, best.2, best.3)
}

/// Fills columns of `height`, grouped in pages of `per_page` columns, skipping
/// the flow ranges of spanners and placing each spanner at the top of the page
/// in which it occurs. Returns the segments and, for each placed spanner,
/// `(spanner index, page, y in page)`.
fn fragment_pages(
    flow: &Flow,
    height: f32,
    per_page: usize,
    spanners: &[SpannerInFlow],
    gap: f32,
) -> (Vec<Segment>, Vec<(usize, usize, f32)>) {
    let height = height.max(1.0);
    let per_page = per_page.max(1);
    let mut segments = Vec::new();
    let mut placements = Vec::new();
    let mut placed = vec![false; spanners.len()];
    let mut pos = flow.start;
    let mut page = 0;

    while (pos < flow.end - EPS || placed.iter().any(|p| !p)) && page < 10_000 {
        // Place the spanners that occur before the end of this page's content,
        // then fill the page again with the space that is left, until
        // nothing more moves in.
        let mut reserve = 0.0_f32;
        let mut on_page = Vec::new();
        let mut page_segments;
        let mut end_pos;
        loop {
            (page_segments, end_pos) = fill_page(
                flow,
                pos,
                page * per_page,
                height,
                reserve,
                per_page,
                spanners,
            );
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
        segments.extend(page_segments);
        if end_pos <= pos + EPS && pos < flow.end - EPS && reserve <= 0.0 {
            // No progress: should not happen, as `fill_page` forces progress.
            break;
        }
        pos = end_pos;
        page += 1;
    }
    (segments, placements)
}

/// Fills one page of `per_page` columns, the first of which is column
/// `first_column`, starting at flow position `pos`, with `reserve` px at the
/// top of each column taken by spanners. Returns the segments and where the
/// flow continues.
fn fill_page(
    flow: &Flow,
    mut pos: f32,
    first_column: usize,
    height: f32,
    reserve: f32,
    per_page: usize,
    spanners: &[SpannerInFlow],
) -> (Vec<Segment>, f32) {
    let mut segments = Vec::new();
    for column in first_column..first_column + per_page {
        let mut used = reserve;
        let mut column_empty = true;
        loop {
            // Step over spanner ranges: past the margin under one at the top
            // of a column, as at any break, and up to it below content.
            let past = |s: &SpannerInFlow| match column_empty {
                true => s.flow_end,
                false => s.border_end,
            };
            while let Some(s) = spanners
                .iter()
                .find(|s| pos >= s.flow_start - EPS && pos < past(s) - EPS)
            {
                pos = past(s);
            }
            if pos >= flow.end - EPS || used >= height - EPS {
                break;
            }
            let room = height - used;
            let next_skip = spanners
                .iter()
                .map(|s| s.flow_start)
                .filter(|&s| s > pos + EPS)
                .fold(f32::INFINITY, f32::min);
            if next_skip <= pos + room + EPS && next_skip < flow.end {
                // The flow up to the next spanner fits whole.
                segments.push(Segment {
                    column,
                    start: pos,
                    end: next_skip,
                    top: used,
                });
                column_empty = false;
                used += next_skip - pos;
                pos = next_skip;
                continue;
            }
            let force = column_empty && used <= reserve + EPS;
            let (end, next) = flow.fill(pos, pos + room, force);
            if end > pos + EPS {
                segments.push(Segment {
                    column,
                    start: pos,
                    end,
                    top: used,
                });
            }
            pos = next;
            break;
        }
    }
    (segments, pos)
}
