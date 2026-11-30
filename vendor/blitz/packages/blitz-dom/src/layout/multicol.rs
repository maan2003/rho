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
//! Content that overflows a column's inline edges stays visible; only the
//! block direction is clipped per column box. Without a definite width, columns are as wide as the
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
//! - Otherwise the columns are as wide as in any multicol container, and as
//!   few as hold the content at the max height, going on in the inline
//!   direction past the box.
//! - Two columns are balanced as tall as the content needs, as with
//!   `column-fill: balance`.
//! - Three or more are as tall as a height from `floor` times the max height up
//!   to it, chosen to weigh the height lost against how empty the last column
//!   is, keeping as many columns ([`balance_overflow`]).
//!
//! Deciding the first rule lays the content out at the box's width as well as
//! at the column width, which for a long text is most of its layout. So a
//! strip whose shaped text, unbroken, would be over twice the max height in
//! lines of a column lays its columns out first, and measures one column only
//! when they are not over twice the max height either: one column of the
//! box's width is at least half as tall as one of the column width.
//!
//! Standard CSS has neither the first rule nor the count: `column-fill:
//! balance` balances across all the columns that fit the box, even content
//! that one column, or fewer than the box holds, would show whole. It is a
//! custom property because Stylo parses only standard ones.
//!
//! # rho's overhang
//!
//! A rho extension, `--rho-column-overhang: <widest>` (a number of columns, at
//! least 1) on a multicol container: an `img` wider than a column, up to
//! `widest` columns, keeps its width instead of being shrunk to the column. It
//! starts at its column's left edge and hangs into the next column, whose
//! lines beside it start a gap to its right; the lines below it, and the boxes
//! of the next column above it, have the whole column. A wider image alone in
//! its block goes across the columns as a `column-span: all` child does (one
//! among words is shrunk). One that cannot hang (in the last column, or one
//! column only, across a column break, beside a spanner, or with the columns'
//! content having floats of its own) is shrunk to the column, as without the
//! property: it stays by its words, which a spanner would move to the top of
//! the next page.
//!
//! The image takes room in the flow of the next column as a left float of its
//! overhang's width, seeded into the container's block formatting context
//! before its content is laid out. Where it lands depends on the column
//! breaks, which depend on the lines it shortens, so the flow is laid out again
//! until the floats are where the images are, a few rounds at most; an image
//! still moving after that is shrunk. Lines beside a float stay Knuth–Plass
//! breaks, given the width of each line ahead.
//!
//! # rho's column snap
//!
//! A rho extension, `--rho-column-snap: <tolerance>` (a number of columns) on
//! a multicol container that scrolls sideways: when the wheel or a trackpad
//! leaves it within `tolerance` columns of resting on columns' edges (a
//! column's start at the scrollport's start, or the last column's end at its
//! end), it settles there in a short eased scroll; further away, it stays
//! where it was left ([`MulticolLayout::snap_offset`]). It settles once the
//! wheel is still: after the fingers lift with no momentum, after momentum
//! ends, or after a mouse wheel's notches stop. CSS would say it with
//! `scroll-snap-type: x proximity` and `::column { scroll-snap-align: start }`
//! (css-multicol-2), which Stylo does not have.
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
//! once to find the breaks; spanners are laid out once, across a page. A rho
//! strip measures its content at its own width rather than laying it out
//! there, so that the children keep their layouts at the column width, and
//! their measures at the box's, from one relayout to the next. Where images
//! hang, a further round lays out again only the boxes beside the floats; the
//! rest of the flow keeps its layouts as it moves.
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

use markup5ever::local_name;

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
    /// The flow rects of the images hanging into the next column (see the
    /// module docs): the part past their column box is still theirs.
    pub overhangs: Vec<taffy::Rect<f32>>,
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
        // An image hanging out of its column box shows through that box over
        // the gap and the next column, where the next column's content is
        // pushed aside from it.
        for rect in &self.overhangs {
            let t = self.translation_at(rect.top);
            if point.x >= rect.left + t.x
                && point.x < rect.right + t.x
                && point.y >= rect.top + t.y
                && point.y < rect.bottom + t.y
            {
                return Some(t);
            }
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

    /// The scroll offset nearest `offset` at which the container rests on
    /// columns' edges, when it is at most `tolerance` columns from it: a
    /// column's start at the scrollport's start, or the end of the range,
    /// `max`, where the last column's end is at the scrollport's end.
    pub fn snap_offset(&self, offset: f32, max: f32, tolerance: f32) -> Option<f32> {
        let pitch = self.column_width + self.column_gap;
        let starts = (0..self.column_count).map(|index| self.column_x(index));
        let edges = starts.filter(|&x| x < max).chain([max.max(0.0)]);
        let nearest = edges.min_by(|a, b| (a - offset).abs().total_cmp(&(b - offset).abs()))?;
        ((nearest - offset).abs() <= tolerance * pitch).then_some(nearest)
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

/// The number a custom property of `styles` holds, if it holds one.
fn custom_number(styles: &style::properties::ComputedValues, name: &str) -> Option<f32> {
    styles
        .custom_properties()
        .get_for_cssom(&style::Atom::from(name))
        .and_then(|value| value.as_universal())
        .and_then(|value| value.css.trim().parse::<f32>().ok())
}

/// `--rho-column-snap` (see the module docs): how near a column's edge, in
/// columns, a strip the wheel leaves settles on it.
pub(crate) fn column_snap(styles: &style::properties::ComputedValues) -> Option<f32> {
    custom_number(styles, "rho-column-snap").filter(|tolerance| *tolerance > 0.0)
}

pub(crate) struct MulticolParams {
    width: Option<f32>,
    count: Option<u32>,
    gap: Option<f32>,
    font_size: f32,
    /// The floor of `--rho-column-strip`, when the container is a rho strip.
    strip_floor: Option<f32>,
    /// `--rho-column-overhang`: how many column widths wide an image hangs
    /// into the next column at most.
    overhang: Option<f32>,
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

/// A multicol container's flow while it is laid out (see
/// [`LayoutPassState::multicol_flow`]).
pub(crate) struct FlowInLayout {
    container: DomNodeId,
    /// The width of a page of columns, across which spanners are laid out.
    page_width: f32,
    /// The container's children that span its columns.
    spanners: Vec<DomNodeId>,
    /// Its hanging images, with `--rho-column-overhang`.
    overhang: Option<Overhang>,
}

/// The images of a flow laid out wider than their column, to hang into the
/// next one (see the module docs).
struct Overhang {
    /// How much wider an image's containing block is without columns: a
    /// page's width less a column's.
    widening: f32,
    /// The widest an image hangs: `--rho-column-overhang` columns.
    widest: f32,
    /// Images kept in their column, as they cannot hang where they are.
    kept: Vec<DomNodeId>,
    /// The images laid out hanging, with their width.
    hung: Vec<(DomNodeId, f32)>,
    /// The boxes laid out, not taken from a cache, since the container's
    /// layout started.
    laid_out: Vec<DomNodeId>,
}

/// Where an image hanging out of its column pushes the next column's content
/// aside: a band of the flow whose content starts `width` in from the
/// column's edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Exclusion {
    /// Top of the band in the flow (container border-box coordinates).
    pub top: f32,
    /// Bottom of the band in the flow.
    pub bottom: f32,
    /// From the column's edge to the image's right edge plus the column gap.
    pub width: f32,
}

/// What a multicol container's flow was last laid out with that the cached
/// layouts of its boxes hold: its next layout starts from it and lays these
/// boxes out again.
#[derive(Debug, Clone, Default)]
pub struct Hanging {
    /// Where hanging images pushed content aside.
    pub exclusions: Vec<Exclusion>,
    /// The boxes beside an exclusion and the images, hanging or kept in their
    /// column, whose cached layouts (and their ancestors') depend on them.
    pub marked: Vec<DomNodeId>,
}

/// How many times a flow is laid out again for where its images hang before
/// they are kept in their columns.
const MAX_HANG_ROUNDS: usize = 4;

impl Exclusion {
    /// Whether `self` pushes the same content aside as `other`, give or take
    /// rounding.
    fn matches(&self, other: &Self) -> bool {
        (self.top - other.top).abs() <= EDGE_SLOP
            && (self.bottom - other.bottom).abs() <= EDGE_SLOP
            && (self.width - other.width).abs() <= EDGE_SLOP
    }
}

/// Whether two sets of exclusions push the same content aside.
fn same_exclusions(a: &[Exclusion], b: &[Exclusion]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.matches(b))
}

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
        let number = |name: &str| custom_number(&styles, name);
        let strip_floor = number("rho-column-strip").filter(|floor| (0.0..=1.0).contains(floor));
        let overhang = number("rho-column-overhang").filter(|ratio| *ratio >= 1.0);
        Some(MulticolParams {
            width,
            count,
            gap,
            font_size,
            strip_floor,
            overhang,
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

        // The boxes whose cached layouts hold the hanging images of the last
        // layout, and the boxes beside them, are laid out again.
        let previous = self.nodes[dom_id]
            .element_data_mut()
            .and_then(|el| el.hanging.take());
        if let Some(previous) = &previous {
            for &id in &previous.marked {
                self.clear_caches_up_to(id, dom_id);
            }
        }

        let max_height = style_max_height.map(|h| (h - pb_h).max(0.0));
        // A rho strip whose content fits its max height laid out as an ordinary
        // block, at the box's own width, is that block.
        let strip = params
            .strip_floor
            .zip(max_height)
            .filter(|_| definite_height.is_none());
        // A strip whose text is far taller than its max height is laid out
        // in columns: its flow is laid out first, and measured as one column
        // only if the flow is not over twice the max height (below).
        let flow_first = strip.is_some_and(|(_, max)| {
            self.text_height_estimate(dom_id, column_width) > 2.0 * max
        });
        if let Some((_, max)) = strip
            && !flow_first
            && let Some(measured) = self.measure_one_column(node_id, inputs, outer_width, max, pb_h)
        {
            return self.lay_out_one_column(node_id, inputs, outer_width, max, pb_h, measured);
        }
        let mut spanner_ids = self.spanning_children(dom_id);
        let overhang = params.overhang.filter(|_| cfg!(feature = "floats"));
        let widest = overhang.map(|ratio| ratio * column_width);
        if let Some(widest) = widest {
            self.add_spanning_images(dom_id, page_width, widest, &mut spanner_ids);
        }

        // Lay the content out once, as one column of the used column width.
        // Spanners are laid out across a page right away (see
        // `spanner_inputs`), so that they are laid out once. With hanging
        // images, the flow is laid out again as long as where they push the
        // next column's content aside moves (see `hang_exclusions`).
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
        let mut exclusions = previous.map(|p| p.exclusions).unwrap_or_default();
        if overhang.is_none() {
            exclusions.clear();
        }
        let mut kept: Vec<DomNodeId> = Vec::new();
        let mut laid_out: Vec<DomNodeId> = Vec::new();
        // The images laid out hanging in any round: a later round takes the
        // boxes above where the flow changed from the cache.
        let mut hung: Vec<(DomNodeId, f32)> = Vec::new();
        let mut rounds = 0;
        let (flow_output, flow_end, spanners, columns, hanging, overhangs) = loop {
            rounds += 1;
            let flow = FlowInLayout {
                container: dom_id,
                page_width,
                spanners: spanner_ids.clone(),
                overhang: widest.map(|widest| Overhang {
                    widening: page_width - column_width,
                    widest,
                    kept: kept.clone(),
                    hung: std::mem::take(&mut hung),
                    laid_out: std::mem::take(&mut laid_out),
                }),
            };
            let outer_flow = self.multicol_flow.replace(flow);
            let (flow_output, content_floats) =
                self.lay_out_flow(node_id, flow_inputs, &exclusions, pb);
            let flow = std::mem::replace(&mut self.multicol_flow, outer_flow)
                .expect("the flow's state is kept while it is laid out");

            let mut breaks = Vec::new();
            let mut atoms = Vec::new();
            let flow_end = self
                .collect_breaks(dom_id, 0.0, &spanner_ids, &mut breaks, &mut atoms)
                .max(pb.top);
            breaks.sort_by(|a, b| a.end.total_cmp(&b.end));
            // Content in one column of the box's width is at least half as tall
            // as at the column width: each of its lines breaks into at most two
            // narrower ones, and an image is drawn narrower and lower. A flow
            // over twice the max height cannot fit it in one column, then.
            if rounds == 1
                && flow_first
                && let Some((_, max)) = strip
                && flow_end - pb.top <= 2.0 * max + EPS
            {
                let fits = self.measure_one_column(node_id, inputs, outer_width, max, pb_h);
                // The flow, laid out again or as one column, would otherwise be
                // taken from its caches, for lines the measure broke anew.
                self.clear_flow_caches_below(dom_id, 0.0);
                if let Some(measured) = fits {
                    return self.lay_out_one_column(node_id, inputs, outer_width, max, pb_h, measured);
                }
                continue;
            }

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
            let columns = place_columns(
                &breaks,
                &atoms,
                pb.top,
                flow_end,
                &spanners,
                ColumnHeight {
                    definite: definite_height,
                    strip,
                    max: max_height,
                },
                page_columns,
                gap,
            );

            let Some(overhang) = flow.overhang else {
                break (flow_output, flow_end, spanners, columns, None, Vec::new());
            };
            laid_out = overhang.laid_out;
            hung = overhang.hung;
            hung.retain(|(image, _)| !kept.contains(image));
            let hung_images: Vec<DomNodeId> = hung.iter().map(|&(image, _)| image).collect();
            // Floats in the content would be placed among the exclusions,
            // which only hold where nothing else floats: no image hangs.
            let keep = if content_floats {
                hung_images.clone()
            } else if rounds > MAX_HANG_ROUNDS {
                // Where an image hangs keeps moving: it stays in its column.
                hung_images.clone()
            } else {
                Vec::new()
            };
            let geometry = ColumnGeometry {
                column_width,
                gap,
                page_width,
                origin: pb.left,
                segments: &columns.1,
                placements: &columns.2,
                spanners: &spanners,
                column_count: column_count_of(&columns.1, &columns.2, page_columns),
            };
            let (wanted, cannot_hang) = if keep.is_empty() {
                self.hang_exclusions(dom_id, &hung, &geometry)
            } else {
                (Vec::new(), keep)
            };
            // The boxes laid out beside the exclusions, whose layouts hold
            // where they were, are laid out again in any further round. The
            // rest of the flow keeps its cached layouts where it moves.
            let beside = self.boxes_beside(dom_id, &exclusions);
            if !cannot_hang.is_empty() {
                // The images kept in their column are narrower. With floats
                // of its own, the content below the first of them moves
                // beside those floats.
                if content_floats {
                    let top = (cannot_hang.iter())
                        .map(|&image| self.flow_rect(image, dom_id).top)
                        .fold(f32::INFINITY, f32::min);
                    self.clear_flow_caches_below(dom_id, top);
                }
                for &id in beside.iter().chain(&cannot_hang) {
                    self.clear_caches_up_to(id, dom_id);
                }
                kept.extend(cannot_hang);
                continue;
            }
            if same_exclusions(&wanted, &exclusions) {
                // A box beside an exclusion is laid out beside it in this
                // container's layout, not taken from a cache from before it.
                let laid_out_now: std::collections::HashSet<DomNodeId> =
                    laid_out.iter().copied().collect();
                let stale: Vec<DomNodeId> = (beside.iter().copied())
                    .filter(|id| !laid_out_now.contains(id))
                    .collect();
                if stale.is_empty() {
                    let mut marked = beside;
                    marked.extend(hung_images);
                    marked.extend(kept);
                    let hanging = Hanging { exclusions, marked };
                    let overhangs = (hung.iter())
                        .map(|&(image, _)| self.flow_rect(image, dom_id))
                        .collect();
                    break (
                        flow_output,
                        flow_end,
                        spanners,
                        columns,
                        Some(hanging),
                        overhangs,
                    );
                }
                for &id in &beside {
                    self.clear_caches_up_to(id, dom_id);
                }
                continue;
            }
            // So are the boxes beside where the exclusions move to, as far as
            // this round tells.
            let moved_beside = self.boxes_beside(dom_id, &wanted);
            for &id in beside.iter().chain(&moved_beside) {
                self.clear_caches_up_to(id, dom_id);
            }
            exclusions = wanted;
        };
        if let Some(el) = self.nodes[dom_id].element_data_mut() {
            el.hanging = hanging.map(Box::new);
        }
        let (content_height, segments, placements) = columns;
        let column_count = column_count_of(&segments, &placements, page_columns);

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
                overhangs,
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
    /// [`LayoutPassState::multicol_flow`]). `None` for any other child.
    pub(crate) fn spanner_inputs(
        &self,
        node_id: NodeId,
        mut inputs: taffy::LayoutInput,
    ) -> Option<taffy::LayoutInput> {
        let flow = self.multicol_flow.as_ref()?;
        let (container, page_width) = (flow.container, flow.page_width);
        let node = &self.nodes[dom_node_id(node_id)];
        if node.layout_parent.get() != Some(container) || !flow.spanners.contains(&node.id) {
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

    /// How a rho strip measures laid out as an ordinary block at the box's
    /// own width, if its content then fits its max height `max`.
    fn measure_one_column(
        &mut self,
        node_id: NodeId,
        inputs: taffy::LayoutInput,
        outer_width: Option<f32>,
        max: f32,
        pb_h: f32,
    ) -> Option<taffy::LayoutOutput> {
        // Measured rather than laid out: a layout at the box's width would
        // replace the children's layouts at the column width, and every
        // relayout would then lay all of them out again at both widths.
        // The max height is ignored while measuring, as it would clamp the
        // very height measured.
        let mut measure_inputs = inputs;
        measure_inputs.run_mode = RunMode::ComputeSize;
        measure_inputs.axis = taffy::RequestedAxis::Both;
        measure_inputs.known_dimensions.width = outer_width;
        let outer_strip = self.measured_strip.replace(node_id);
        let measured = compute_block_layout(self, node_id, measure_inputs, None);
        self.measured_strip = outer_strip;
        (measured.size.height - pb_h <= max + EPS).then_some(measured)
    }

    /// The layout of a rho strip that fits its max height `max` as one
    /// column, measured so: that block.
    fn lay_out_one_column(
        &mut self,
        node_id: NodeId,
        inputs: taffy::LayoutInput,
        outer_width: Option<f32>,
        max: f32,
        pb_h: f32,
        measured: taffy::LayoutOutput,
    ) -> taffy::LayoutOutput {
        let content = measured.size.height;
        if std::env::var_os("BLITZ_MULTICOL_DEBUG").is_some()
            && inputs.run_mode == RunMode::PerformLayout
        {
            eprintln!("multicol {node_id:?}: one column, height {content}");
        }
        if inputs.run_mode != RunMode::PerformLayout {
            let mut output = measured;
            output.size.height = content.min(max + pb_h);
            return output;
        }
        if let Some(el) = self.nodes[dom_node_id(node_id)].element_data_mut() {
            el.multicol = None;
        }
        let mut block_inputs = inputs;
        block_inputs.known_dimensions.width = outer_width;
        compute_block_layout(self, node_id, block_inputs, None)
    }

    /// About how tall the text in `dom_id` is broken at `width` (CSS px): the
    /// lines its shaped text takes without breaking, at that width, of each
    /// inline formatting context's line height. Inline boxes count as wide as
    /// they were last laid out. Only chooses which of a strip's layouts goes
    /// first.
    fn text_height_estimate(&self, dom_id: DomNodeId, width: f32) -> f32 {
        let node = &self.nodes[dom_id];
        if let Some(text) = node
            .element_data()
            .and_then(|el| el.inline_layout_data.as_deref())
        {
            let line_height = node
                .primary_styles()
                .map_or(0.0, |s| crate::stylo_to_parley::line_height(&s));
            let scale = self.viewport.scale();
            let max_content = text.layout.calculate_content_widths().max / scale;
            return (max_content / width.max(1.0)).ceil() * line_height;
        }
        let children = node.layout_children.borrow();
        (children.iter().flatten())
            .map(|&child| self.text_height_estimate(child, width))
            .sum()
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

/// The column geometry [`LayoutPassState::hang_exclusions`] places hanging
/// images in.
struct ColumnGeometry<'a> {
    column_width: f32,
    gap: f32,
    page_width: f32,
    /// The left edge of the content box, from the border box's.
    origin: f32,
    segments: &'a [Segment],
    placements: &'a [(usize, usize, f32)],
    spanners: &'a [SpannerInFlow],
    column_count: usize,
}

impl ColumnGeometry<'_> {
    fn column_x(&self, column: usize) -> f32 {
        column as f32 * (self.column_width + self.gap)
    }
}

impl LayoutPassState<'_> {
    /// The inputs an image in a multicol flow with `--rho-column-overhang` is
    /// laid out with: as wide as without columns (its containing block widened
    /// to a page of them) where that is wider than its column and at most the
    /// overhang's columns wide, which then hangs into the next column; the
    /// inputs it came with otherwise.
    pub(crate) fn hanging_image_inputs(
        &mut self,
        node_id: NodeId,
        inputs: taffy::LayoutInput,
    ) -> taffy::LayoutInput {
        let Some(flow) = &self.multicol_flow else {
            return inputs;
        };
        let Some(overhang) = &flow.overhang else {
            return inputs;
        };
        let dom_id = dom_node_id(node_id);
        let (
            Some(containing_width),
            taffy::Size {
                width: None,
                height: None,
            },
        ) = (inputs.parent_size.width, inputs.known_dimensions)
        else {
            return inputs;
        };
        if !self.nodes[dom_id]
            .data
            .is_element_with_tag_name(&local_name!("img"))
            || overhang.kept.contains(&dom_id)
            || !self.flows_through_columns(dom_id, flow)
        {
            return inputs;
        }
        let (widening, widest) = (overhang.widening, overhang.widest);
        let wide_basis = containing_width + widening;
        let mut wide = inputs;
        wide.run_mode = RunMode::ComputeSize;
        wide.axis = taffy::RequestedAxis::Both;
        wide.parent_size.width = Some(wide_basis);
        wide.available_space.width = AvailableSpace::Definite(wide_basis);
        let size = taffy::compute_cached_layout(self, node_id, wide, |tree, node_id, inputs| {
            tree.compute_child_layout_internal(node_id, inputs, None)
        })
        .size;
        let width = size.width;
        if width <= containing_width + EPS || width > widest + EPS {
            return inputs;
        }
        if let Some(overhang) = self
            .multicol_flow
            .as_mut()
            .and_then(|flow| flow.overhang.as_mut())
            && !overhang.hung.iter().any(|&(image, _)| image == dom_id)
        {
            overhang.hung.push((dom_id, width));
        }
        let mut hanging = inputs;
        hanging.known_dimensions = taffy::Size {
            width: Some(width),
            height: Some(size.height),
        };
        hanging
    }

    /// Notes that `node_id` is laid out (not taken from a cache) in the flow
    /// of a multicol container with hanging images.
    pub(crate) fn note_laid_out(&mut self, node_id: NodeId, inputs: &taffy::LayoutInput) {
        if inputs.run_mode == RunMode::PerformLayout
            && let Some(overhang) = self
                .multicol_flow
                .as_mut()
                .and_then(|flow| flow.overhang.as_mut())
        {
            overhang.laid_out.push(dom_node_id(node_id));
        }
    }

    /// Whether `dom_id` is in `flow`'s columns as a box of its own: its
    /// containing blocks up to the container are blocks of the flow or inline
    /// boxes in one, none a spanner or a box kept whole.
    fn flows_through_columns(&self, dom_id: DomNodeId, flow: &FlowInLayout) -> bool {
        let mut ancestor = self.nodes[dom_id].layout_parent.get();
        while let Some(id) = ancestor {
            if id == flow.container {
                return true;
            }
            let node = &self.nodes[id];
            let inline_box = node.primary_styles().is_some_and(|s| {
                let display = s.get_box().display;
                display.outside() == style::values::specified::box_::DisplayOutside::Inline
                    && display.inside() == style::values::specified::box_::DisplayInside::Flow
            });
            if flow.spanners.contains(&id) || (!inline_box && is_monolithic(node)) {
                return false;
            }
            ancestor = node.layout_parent.get();
        }
        false
    }

    /// Adds to `spanners`, in flow order, the children of `container` that
    /// hold nothing but an image wider than `widest` without columns: it spans
    /// the columns, as wide as a page of them allows.
    fn add_spanning_images(
        &mut self,
        container: DomNodeId,
        page_width: f32,
        widest: f32,
        spanners: &mut Vec<DomNodeId>,
    ) {
        let children = self.nodes[container].layout_children.borrow().clone();
        let Some(children) = children else {
            return;
        };
        let mut added = false;
        for child in children {
            if spanners.contains(&child) {
                continue;
            }
            let Some(image) = self.lone_image(child) else {
                continue;
            };
            let parent = Some(page_width);
            let resolve = crate::layout::resolve_calc_value;
            let margin = self
                .get_block_child_style(taffy_node_id(child))
                .margin()
                .resolve_or_zero(parent, resolve);
            let style = self.get_core_container_style(taffy_node_id(child));
            let insets = style.padding().resolve_or_zero(parent, resolve)
                + style.border().resolve_or_zero(parent, resolve);
            drop(style);
            let basis =
                (page_width - margin.left - margin.right - insets.left - insets.right).max(0.0);
            let inputs = taffy::LayoutInput {
                run_mode: RunMode::ComputeSize,
                parent_size: taffy::Size {
                    width: Some(basis),
                    height: None,
                },
                available_space: taffy::Size {
                    width: AvailableSpace::Definite(basis),
                    height: AvailableSpace::MaxContent,
                },
                ..taffy::LayoutInput::HIDDEN
            };
            let width = taffy::compute_cached_layout(
                self,
                taffy_node_id(image),
                inputs,
                |tree, node_id, inputs| tree.compute_child_layout_internal(node_id, inputs, None),
            )
            .size
            .width;
            if width > widest + EPS {
                spanners.push(child);
                added = true;
            }
        }
        if added {
            let children = self.nodes[container].layout_children.borrow();
            let order = |id: &DomNodeId| {
                (children.as_ref())
                    .and_then(|c| c.iter().position(|c| c == id))
                    .unwrap_or(usize::MAX)
            };
            spanners.sort_by_key(order);
        }
    }

    /// The image `dom_id` holds and nothing else but whitespace, if it is a
    /// block that does.
    fn lone_image(&self, dom_id: DomNodeId) -> Option<DomNodeId> {
        let node = &self.nodes[dom_id];
        if !matches!(node.taffy_display(), taffy::Display::Block)
            || node.taffy_position().is_out_of_flow()
            || is_spanner(node)
        {
            return None;
        }
        let mut image = None;
        for &child in &node.children {
            let child_node = &self.nodes[child];
            match &child_node.data {
                NodeData::Text(_) if child_node.is_whitespace_node() => {}
                NodeData::Comment { .. } => {}
                NodeData::Element(el) if image.is_none() && el.name.local == local_name!("img") => {
                    image = Some(child);
                }
                _ => return None,
            }
        }
        image
    }

    /// Lays the flow out, in a block formatting context in which `exclusions`
    /// are placed first as left floats. Returns the output and whether the
    /// content placed floats of its own.
    fn lay_out_flow(
        &mut self,
        node_id: NodeId,
        inputs: taffy::LayoutInput,
        exclusions: &[Exclusion],
        pb: taffy::Rect<f32>,
    ) -> (taffy::LayoutOutput, bool) {
        #[cfg(feature = "floats")]
        if self
            .multicol_flow
            .as_ref()
            .is_some_and(|flow| flow.overhang.is_some())
        {
            let mut bfc = taffy::BlockFormattingContext::new();
            let mut ctx = bfc.root_block_context();
            let width = inputs.known_dimensions.width.unwrap_or(0.0);
            ctx.set_width(width);
            ctx.apply_content_box_inset(taffy::FloatInsets::new(pb.left, pb.right));
            for (index, exclusion) in exclusions.iter().enumerate() {
                let size = taffy::Size {
                    width: exclusion.width,
                    height: exclusion.bottom - exclusion.top,
                };
                let placed = ctx.place_floated_box(
                    u64::MAX - index as u64,
                    size,
                    exclusion.top,
                    taffy::FloatDirection::Left,
                    taffy::Clear::None,
                    false,
                );
                debug_assert!(
                    (placed.y - exclusion.top).abs() <= EPS,
                    "{placed:?} {exclusion:?}"
                );
            }
            let mark = ctx.float_mark();
            let output = compute_block_layout(self, node_id, inputs, Some(&mut ctx));
            let content_floats = ctx.floats_placed_since(mark).next().is_some();
            return (output, content_floats);
        }
        let _ = (exclusions, pb);
        (compute_block_layout(self, node_id, inputs, None), false)
    }

    /// Where each image in `hung` pushes the content of the column after its
    /// own aside, in the flow: the part of that column beside the image, from
    /// the column's edge to the image's right edge plus the gap. Also returns
    /// the images that cannot hang where they are: in the last column, cut by
    /// a column's end, or hanging over a spanner.
    fn hang_exclusions(
        &self,
        container: DomNodeId,
        hung: &[(DomNodeId, f32)],
        geometry: &ColumnGeometry,
    ) -> (Vec<Exclusion>, Vec<DomNodeId>) {
        let mut exclusions = Vec::new();
        let mut cannot_hang = Vec::new();
        for &(image, _) in hung {
            let rect = self.flow_rect(image, container);
            let Some(segment) = geometry.segments.iter().find(|s| {
                s.start - EDGE_SLOP <= rect.top
                    && rect.top < s.end
                    && rect.bottom <= s.end + EDGE_SLOP
            }) else {
                cannot_hang.push(image);
                continue;
            };
            let column = segment.column;
            let left = geometry.column_x(column) + rect.left - geometry.origin;
            let right = left + (rect.right - rect.left);
            let next_x = geometry.column_x(column + 1);
            if right <= next_x - geometry.gap + EPS {
                // It stays in its column.
                continue;
            }
            let top = segment.top + rect.top - segment.start;
            let bottom = top + (rect.bottom - rect.top);
            let over_spanner = geometry.placements.iter().any(|&(index, page, y)| {
                let spanner = &geometry.spanners[index];
                let x = page as f32 * (geometry.page_width + geometry.gap);
                let width = self.nodes[spanner.node].unrounded_layout().size.width;
                x < right && x + width > left && y < bottom && y + spanner.height > top
            });
            if column + 1 >= geometry.column_count || over_spanner {
                cannot_hang.push(image);
                continue;
            }
            let width = right - (next_x - geometry.gap);
            let next_column = geometry.segments.iter().enumerate();
            for (index, next) in next_column.filter(|(_, s)| s.column == column + 1) {
                // The flow after a segment that a later one shows is not
                // pushed aside; past the end of the flow's last, the lines
                // that pushing it aside adds are.
                let shown = match geometry.segments.get(index + 1) {
                    Some(_) => next.end - next.start,
                    None => f32::INFINITY,
                };
                if next.top >= bottom || next.top + shown <= top {
                    continue;
                }
                let from = (top - next.top).max(0.0);
                let to = (bottom - next.top).min(shown);
                exclusions.push(Exclusion {
                    top: next.start + from,
                    bottom: next.start + to,
                    width,
                });
            }
        }
        exclusions.sort_by(|a, b| a.top.total_cmp(&b.top));
        (exclusions, cannot_hang)
    }

    /// The border box of `dom_id` in the flow of `container` (its border-box
    /// coordinates).
    fn flow_rect(&self, dom_id: DomNodeId, container: DomNodeId) -> taffy::Rect<f32> {
        let layout = self.nodes[dom_id].unrounded_layout();
        let (mut x, mut y) = (layout.location.x, layout.location.y);
        let mut ancestor = self.nodes[dom_id].layout_parent.get();
        while let Some(id) = ancestor.filter(|&id| id != container) {
            let location = self.nodes[id].unrounded_layout().location;
            x += location.x;
            y += location.y;
            ancestor = self.nodes[id].layout_parent.get();
        }
        taffy::Rect {
            left: x,
            right: x + layout.size.width,
            top: y,
            bottom: y + layout.size.height,
        }
    }

    /// Drops the cached layouts of the boxes in `container`'s flow that reach
    /// below `y`, so that they are laid out again where the flow below `y`
    /// changes.
    fn clear_flow_caches_below(&mut self, container: DomNodeId, y: f32) {
        if y.is_finite() {
            self.clear_caches_below(container, 0.0, y);
        }
    }

    fn clear_caches_below(&mut self, dom_id: DomNodeId, offset: f32, y: f32) {
        let children = self.nodes[dom_id].layout_children.borrow().clone();
        for child in children.into_iter().flatten() {
            let node = &self.nodes[child];
            if matches!(node.taffy_display(), taffy::Display::None)
                || node.taffy_position().is_out_of_flow()
            {
                continue;
            }
            let layout = node.unrounded_layout();
            let top = offset + layout.location.y;
            if top + layout.size.height < y - EDGE_SLOP {
                continue;
            }
            let leaf = is_monolithic(node)
                || node
                    .element_data()
                    .is_some_and(|el| el.inline_layout_data.is_some());
            self.nodes[child].clear_layout_cache();
            if !leaf {
                self.clear_caches_below(child, top, y);
            }
        }
    }

    /// Drops the cached layouts of `dom_id` and its ancestors below
    /// `container`.
    fn clear_caches_up_to(&mut self, dom_id: DomNodeId, container: DomNodeId) {
        let mut node = Some(dom_id);
        while let Some(id) = node.filter(|&id| id != container) {
            let Some(n) = self.nodes.get_mut(id) else {
                return;
            };
            n.clear_layout_cache();
            node = n.layout_parent.get();
        }
    }

    /// The boxes of `container`'s flow whose lines or content an exclusion
    /// pushes aside: the inline formatting contexts and boxes kept whole that
    /// reach into one.
    fn boxes_beside(&self, container: DomNodeId, exclusions: &[Exclusion]) -> Vec<DomNodeId> {
        let mut beside = Vec::new();
        if !exclusions.is_empty() {
            self.collect_beside(container, 0.0, exclusions, &mut beside);
        }
        beside
    }

    fn collect_beside(
        &self,
        dom_id: DomNodeId,
        offset: f32,
        exclusions: &[Exclusion],
        beside: &mut Vec<DomNodeId>,
    ) {
        let children = self.nodes[dom_id].layout_children.borrow();
        for &child in children.iter().flatten() {
            let node = &self.nodes[child];
            if matches!(node.taffy_display(), taffy::Display::None)
                || node.taffy_position().is_out_of_flow()
            {
                continue;
            }
            let layout = node.unrounded_layout();
            let top = offset + layout.location.y;
            let bottom = top + layout.size.height;
            if !exclusions.iter().any(|e| e.top < bottom && e.bottom > top) {
                continue;
            }
            let leaf = is_monolithic(node)
                || node
                    .element_data()
                    .is_some_and(|el| el.inline_layout_data.is_some());
            if leaf {
                beside.push(child);
            } else {
                self.collect_beside(child, top, exclusions, beside);
            }
        }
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

/// How tall a multicol container's columns may be: a definite height, a rho
/// strip's floor and max height, or a max height.
#[derive(Clone, Copy)]
struct ColumnHeight {
    definite: Option<f32>,
    strip: Option<(f32, f32)>,
    max: Option<f32>,
}

/// Places the flow in columns: returns the content height, the segments and,
/// for each spanner, `(spanner index, page, y)`.
#[allow(clippy::too_many_arguments)]
fn place_columns(
    breaks: &[Break],
    atoms: &[Atom],
    start: f32,
    end: f32,
    spanners: &[SpannerInFlow],
    height: ColumnHeight,
    page_columns: usize,
    gap: f32,
) -> (f32, Vec<Segment>, Vec<(usize, usize, f32)>) {
    match height.definite {
        Some(h) => {
            let flow = Flow::new(breaks, atoms, start, end);
            let (segments, placements) = fragment_pages(&flow, h, page_columns, spanners, gap);
            (h, segments, placements)
        }
        None => match height.strip {
            Some((floor, max)) => {
                let flow = Flow::new(breaks, atoms, start, end);
                let (at_max, _) = fragment_pages(&flow, max, page_columns, spanners, gap);
                let columns = at_max.last().map_or(1, |s| s.column + 1);
                // Two columns are balanced, as tall as the content needs.
                let balanced = (columns <= 2)
                    .then(|| balance_rows(breaks, atoms, start, end, columns, spanners))
                    .filter(|balanced| balanced.0 <= max + EPS);
                balanced.unwrap_or_else(|| {
                    balance_overflow(&flow, max, floor, page_columns, spanners, gap)
                })
            }
            None => {
                let balanced = balance_rows(breaks, atoms, start, end, page_columns, spanners);
                match height.max {
                    // Balanced columns taller than the max height are as tall as it,
                    // and the rest of the content overflows into more columns, as
                    // with a definite height.
                    Some(max) if balanced.0 > max => {
                        let flow = Flow::new(breaks, atoms, start, end);
                        let (segments, placements) =
                            fragment_pages(&flow, max, page_columns, spanners, gap);
                        (max, segments, placements)
                    }
                    _ => balanced,
                }
            }
        },
    }
}

/// The number of column boxes: as many as show content, and a page's worth
/// across a page that holds a spanner, whatever its columns show.
fn column_count_of(
    segments: &[Segment],
    placements: &[(usize, usize, f32)],
    page_columns: usize,
) -> usize {
    segments.last().map_or(1, |s| s.column + 1).max(
        placements
            .iter()
            .map(|&(_, page, _)| (page + 1) * page_columns)
            .max()
            .unwrap_or(0),
    )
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
