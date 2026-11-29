//! The text a reader moves over, read off the laid-out page: each
//! region's inline roots in document order, their lines, and the letters
//! on each line with where they are drawn.
//!
//! A key reads the page again, and a long thread has thousands of roots:
//! a root's text is borrowed from the document, and its lines and letters
//! are read only once something asks for them, which a key does for the
//! few roots around the point.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use blitz_dom::node::TextBrush;
use blitz_dom::{BaseDocument, BoundingRect, NodeId};
use parley::{InlineBoxKind, Layout, PositionedLayoutItem};

/// Stands in the text of an inline root for a box laid out inline with
/// it, such as an image: not a letter. Copied, it is the box's
/// [`COPY`] attribute, or nothing.
const INLINE_BOX: char = '\u{FFFC}';

/// The attribute that says what copying an inline box gives, such as an
/// image's Markdown (`![a chart](out/chart.png)`).
const COPY: &str = "data-copy";

/// Where nodes are in document order: each a place among its parent's
/// boxes at each depth from the root, a pseudo-element's `::before`
/// first and `::after` last, so comparing two places compares the nodes
/// as [`BaseDocument::compare_document_order`] does. A region list of
/// thousands is sorted on each key, and that walks both chains and
/// scans the siblings on every comparison; here each parent's children
/// are counted once and each ancestor's place is found once.
#[derive(Default)]
struct Places {
    /// A node's place among its parent's boxes.
    among: HashMap<NodeId, usize>,
    /// A node's place from the root.
    from_root: HashMap<NodeId, Rc<[usize]>>,
}

impl Places {
    fn of(&mut self, doc: &BaseDocument, node: NodeId) -> Rc<[usize]> {
        if let Some(place) = self.from_root.get(&node) {
            return place.clone();
        }
        let place: Rc<[usize]> = match doc.get_node(node).and_then(|node| node.parent) {
            None => Rc::from([]),
            Some(parent) => {
                if !self.among.contains_key(&node) {
                    let parent = doc
                        .get_node(parent)
                        .expect("a node's parent is in the document");
                    let boxes = parent
                        .before()
                        .into_iter()
                        .chain(parent.children.iter().copied())
                        .chain(parent.after());
                    self.among
                        .extend(boxes.enumerate().map(|(index, child)| (child, index)));
                }
                let mut place = self.of(doc, parent).to_vec();
                place.push(self.among[&node]);
                place.into()
            }
        };
        self.from_root.insert(node, place.clone());
        place
    }
}

/// The regions still in the document.
fn in_document<'r>(
    doc: &BaseDocument,
    regions: &'r [(String, NodeId)],
) -> Vec<&'r (String, NodeId)> {
    regions
        .iter()
        .filter(|(_, node)| {
            doc.get_node(*node)
                .is_some_and(|node| node.flags.is_in_document())
        })
        .collect()
}

/// Every region's text as laid out now, borrowed from the document.
#[derive(Default)]
pub(crate) struct Page<'a> {
    pub regions: Vec<Region>,
    /// Every region's inline roots, in document order.
    pub roots: Vec<Root<'a>>,
}

/// A part of the page the reader moves through, such as a message.
#[derive(Debug)]
pub(crate) struct Region {
    pub key: String,
    /// Its inline roots, as indices into [`Page::roots`].
    pub roots: Range<usize>,
}

/// A block of text laid out as one: a paragraph, a list item, a code
/// block. It has a letter.
pub(crate) struct Root<'a> {
    pub node: NodeId,
    pub region: usize,
    pub text: &'a str,
    /// What copying the lines before it with no letter gives, such as an
    /// image on a line of its own: a line each.
    pub before: Vec<&'a str>,
    /// Where it is drawn, read off `doc` when first asked for.
    drawn: OnceCell<Drawn>,
    doc: Option<&'a BaseDocument>,
}

/// Where a root is drawn. Its lines are placed, and their letters read
/// off the layout, only when asked for: a root may be 8 KB of text in
/// hundreds of lines, and a key or a match reads one or two of them.
struct Drawn {
    /// How wide its content box is: the column's width, in a strip.
    width: f32,
    /// Where its text's layout starts in its border box, in CSS pixels.
    origin: (f32, f32),
    /// Each line with a letter: where its first letter starts in the
    /// text, and which line of the layout it is. Never empty.
    starts: Vec<(usize, usize)>,
    /// Those lines, each placed when first asked for.
    lines: Vec<OnceCell<Line>>,
}

/// One drawn line of a root, where it shows in the viewport. A root in
/// a strip of columns has its lines in more than one column, so each
/// line has its own place.
#[derive(Debug)]
pub(crate) struct Line {
    pub top: f32,
    pub bottom: f32,
    /// Where the line's layout starts, its letters' `x` from here.
    pub left: f32,
    /// In text order; never empty.
    pub letters: Vec<Letter>,
}

/// One grapheme as drawn: where the point can be.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Letter {
    /// Byte offsets into the root's text.
    pub range: Range<usize>,
    /// Its left edge in the root's layout.
    pub x: f32,
}

/// A letter of the page: a root, and the byte its letter starts at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct At {
    pub root: usize,
    pub offset: usize,
}

impl<'a> Page<'a> {
    /// Reads `regions` (each a key and its element) off `doc`, in
    /// document order; a region no longer in the document, or with no
    /// text, has no roots.
    pub fn read(doc: &'a BaseDocument, regions: &[(String, NodeId)]) -> Self {
        let mut regions = in_document(doc, regions);
        let mut places = Places::default();
        regions.sort_by_cached_key(|(_, node)| places.of(doc, *node));
        Self::read_sorted(doc, regions)
    }

    /// Reads `regions` in the order `index` gives their keys, as a screen
    /// that mounts only some of its regions lists them all; a region it
    /// does not list is not read.
    pub fn read_in(
        doc: &'a BaseDocument,
        regions: &[(String, NodeId)],
        index: impl Fn(&str) -> Option<usize>,
    ) -> Self {
        let mut regions: Vec<(usize, &(String, NodeId))> = in_document(doc, regions)
            .into_iter()
            .filter_map(|region| Some((index(&region.0)?, region)))
            .collect();
        regions.sort_unstable_by_key(|(index, _)| *index);
        Self::read_sorted(doc, regions.into_iter().map(|(_, region)| region).collect())
    }

    fn read_sorted(doc: &'a BaseDocument, regions: Vec<&(String, NodeId)>) -> Self {
        let mut page = Page::default();
        // What the lines with no letter since the last root copy as.
        let mut before = Vec::new();
        for (key, node) in regions {
            let start = page.roots.len();
            let mut nodes = Vec::new();
            inline_roots(doc, *node, &mut nodes);
            let region = page.regions.len();
            for node in nodes {
                match Root::read(doc, node, region) {
                    Some(mut root) => {
                        root.before = std::mem::take(&mut before);
                        page.roots.push(root);
                    }
                    None => before.extend(box_copies(doc, node).map(|(_, copy)| copy)),
                }
            }
            page.regions.push(Region {
                key: key.clone(),
                roots: start..page.roots.len(),
            });
        }
        page
    }

    pub fn root(&self, at: At) -> &Root<'a> {
        &self.roots[at.root]
    }

    /// The line `at` is on, and its letter there.
    pub fn place(&self, at: At) -> (usize, usize) {
        self.roots[at.root].place(at.offset)
    }

    pub fn letter(&self, at: At) -> &Letter {
        let (line, letter) = self.place(at);
        &self.roots[at.root].line(line).letters[letter]
    }

    /// The first letter of the page.
    pub fn first(&self) -> Option<At> {
        self.roots.first().map(|_| self.root_start(0))
    }

    /// The last letter of the page.
    pub fn last(&self) -> Option<At> {
        let root = self.roots.len().checked_sub(1)?;
        Some(self.root_end(root))
    }

    pub fn root_start(&self, root: usize) -> At {
        let offset = self.roots[root].line(0).letters[0].range.start;
        At { root, offset }
    }

    pub fn root_end(&self, root: usize) -> At {
        let drawn = &self.roots[root];
        let line = drawn.line(drawn.line_count() - 1);
        let offset = line
            .letters
            .last()
            .expect("a line has a letter")
            .range
            .start;
        At { root, offset }
    }

    /// Where the region `key` starts, if it has any text.
    pub fn region_start(&self, key: &str) -> Option<At> {
        let region = self.regions.iter().find(|region| region.key == key)?;
        (!region.roots.is_empty()).then(|| self.root_start(region.roots.start))
    }

    /// The letter after `at`, into the next root after the last.
    pub fn next(&self, at: At) -> Option<At> {
        let end = self.roots[at.root].letter_end(at.offset);
        match self.roots[at.root].letter_at(end) {
            Some(offset) => Some(At { offset, ..at }),
            None => (at.root + 1 < self.roots.len()).then(|| self.root_start(at.root + 1)),
        }
    }

    /// The letter before `at`, into the root before the first.
    pub fn previous(&self, at: At) -> Option<At> {
        let root = &self.roots[at.root];
        let (line, letter) = root.place(at.offset);
        let before = match letter {
            0 if line == 0 => None,
            0 => root.line(line - 1).letters.last(),
            _ => root.line(line).letters.get(letter - 1),
        };
        match before {
            Some(letter) => Some(At {
                offset: letter.range.start,
                ..at
            }),
            None => at.root.checked_sub(1).map(|root| self.root_end(root)),
        }
    }

    /// The letter on `line` of `root` nearest `x`.
    pub fn at_x(&self, (root, line): (usize, usize), x: f32) -> At {
        let letters = &self.roots[root].line(line).letters;
        let letter = letters
            .iter()
            .rev()
            .find(|letter| letter.x <= x)
            .unwrap_or(&letters[0]);
        At {
            root,
            offset: letter.range.start,
        }
    }

    /// The letter of region `key` drawn at `(x, y)` in viewport pixels:
    /// on the line there, or else the nearest line of the region.
    pub fn hit(&self, key: &str, x: f32, y: f32) -> Option<At> {
        let region = self.regions.iter().find(|region| region.key == key)?;
        let off = |at: f32, (from, to): (f32, f32)| match at {
            at if at < from => from - at,
            at if at > to => at - to,
            _ => 0.0,
        };
        // Nearest by height, then, for blocks side by side such as a
        // quote's mark and its words, by width.
        let distance = |(root, line): (usize, usize)| {
            let line = &self.roots[root].line(line);
            let across = (
                line.left,
                line.left + line.letters[line.letters.len() - 1].x,
            );
            (off(y, (line.top, line.bottom)), off(x, across))
        };
        let line = region
            .roots
            .clone()
            .flat_map(|root| (0..self.roots[root].line_count()).map(move |line| (root, line)))
            .min_by(|&a, &b| {
                let (a, b) = (distance(a), distance(b));
                a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
            })?;
        Some(self.at_x(line, x - self.roots[line.0].line(line.1).left))
    }

    /// The top and bottom of `line` of `root`, in viewport pixels.
    pub fn line_box(&self, (root, line): (usize, usize)) -> (f32, f32) {
        let line = &self.roots[root].line(line);
        (line.top, line.bottom)
    }

    /// The region `at` is in.
    pub fn region(&self, at: At) -> &Region {
        &self.regions[self.roots[at.root].region]
    }

    /// The text from letter `from` through letter `to`, as byte ranges of
    /// each root it covers.
    pub fn ranges(&self, from: At, to: At) -> Vec<(usize, Range<usize>)> {
        let (from, to) = (from.min(to), from.max(to));
        (from.root..=to.root)
            .map(|root| {
                let text = &self.roots[root];
                let start = if root == from.root { from.offset } else { 0 };
                let end = if root == to.root {
                    text.letter_end(to.offset)
                } else {
                    text.text.len()
                };
                (root, start..end)
            })
            .collect()
    }

    /// The text from letter `from` through letter `to`, a line for each
    /// root it covers and each line with no letter between them; an
    /// inline box as its [`COPY`].
    pub fn text(&self, from: At, to: At) -> String {
        let first = from.min(to).root;
        let mut lines = Vec::new();
        for (root, range) in self.ranges(from, to) {
            let text = &self.roots[root];
            if root != first {
                lines.extend(text.before.iter().map(|copy| (*copy).to_owned()));
            }
            lines.push(text.copied(range));
        }
        lines.join("\n")
    }
}

impl<'a> Root<'a> {
    /// A root of `doc` with a letter, its text borrowed.
    fn read(doc: &'a BaseDocument, node: NodeId, region: usize) -> Option<Self> {
        let text = doc
            .get_node(node)?
            .element_data()?
            .inline_layout_data
            .as_ref()?;
        has_letter(&text.layout).then_some(Root {
            node,
            region,
            text: &text.text,
            before: Vec::new(),
            drawn: OnceCell::new(),
            doc: Some(doc),
        })
    }

    /// The text of `range` as copied: each inline box as its [`COPY`].
    fn copied(&self, range: Range<usize>) -> String {
        let copies: Vec<(usize, &str)> = match self.doc {
            Some(doc) => box_copies(doc, self.node).collect(),
            None => Vec::new(),
        };
        let mut copied = String::new();
        for (offset, c) in self.text[range.clone()].char_indices() {
            if c != INLINE_BOX {
                copied.push(c);
            } else if let Some((_, copy)) =
                copies.iter().find(|(at, _)| *at == range.start + offset)
            {
                copied.push_str(copy);
            }
        }
        copied
    }

    fn drawn(&self) -> &Drawn {
        self.drawn.get_or_init(|| {
            let doc = self.doc.expect("a root not drawn is read off a document");
            drawn(doc, self.node).expect("a root with a letter is drawn")
        })
    }

    /// How many lines it is drawn in; never none.
    pub fn line_count(&self) -> usize {
        self.drawn().starts.len()
    }

    /// Its drawn line `line`, in order.
    pub fn line(&self, line: usize) -> &Line {
        let drawn = self.drawn();
        drawn.lines[line].get_or_init(|| {
            let doc = self.doc.expect("a line not placed is read off a document");
            placed(doc, self.node, drawn, drawn.starts[line].1).expect("a drawn line is placed")
        })
    }

    /// Where its first line is drawn, in viewport pixels.
    pub fn top(&self) -> f32 {
        self.line(0).top
    }

    /// How wide its content box is, in CSS pixels: a strip's column.
    pub fn width(&self) -> f32 {
        self.drawn().width
    }

    /// The line and letter `offset` is in: the letter that starts at or
    /// before it.
    pub fn place(&self, offset: usize) -> (usize, usize) {
        // Both in text order: a search finds where each match is.
        let line = self
            .drawn()
            .starts
            .partition_point(|(start, _)| *start <= offset)
            .saturating_sub(1);
        let letters = &self.line(line).letters;
        let letter = letters
            .partition_point(|letter| letter.range.start <= offset)
            .saturating_sub(1);
        (line, letter)
    }

    /// The start of the letter at `offset`, if a letter starts there or
    /// after it: on the line `offset` is in, or one below.
    pub fn letter_at(&self, offset: usize) -> Option<usize> {
        (self.place(offset).0..self.line_count())
            .flat_map(|line| &self.line(line).letters)
            .find(|letter| letter.range.start >= offset)
            .map(|letter| letter.range.start)
    }

    /// Where the letter at `offset` ends.
    pub fn letter_end(&self, offset: usize) -> usize {
        let (line, letter) = self.place(offset);
        self.line(line).letters[letter].range.end
    }
}

/// The inline roots under `node`, in document order, anonymous blocks
/// included.
fn inline_roots(doc: &BaseDocument, node: NodeId, found: &mut Vec<NodeId>) {
    let Some(element) = doc.get_node(node) else {
        return;
    };
    if element.flags.is_inline_root() {
        found.push(node);
        return;
    }
    let children = element.layout_children.borrow();
    let children = children.as_deref().unwrap_or(&element.children);
    for &child in children {
        inline_roots(doc, child, found);
    }
}

/// The inline boxes of inline root `node` that say what copying them
/// gives: where each stands in its text, and its [`COPY`].
fn box_copies(doc: &BaseDocument, node: NodeId) -> impl Iterator<Item = (usize, &str)> {
    let text = doc
        .get_node(node)
        .and_then(|node| node.element_data()?.inline_layout_data.as_ref());
    text.into_iter()
        .flat_map(|text| text.layout.inline_boxes())
        .filter(|ibox| ibox.kind == InlineBoxKind::InFlow)
        .filter_map(|ibox| {
            let element = doc.get_node(NodeId::from_u64(ibox.id))?.element_data()?;
            let copy = element
                .attrs
                .iter()
                .find(|attr| &*attr.name.local == COPY)?;
            Some((ibox.index, copy.value.as_str()))
        })
}

/// Where `node`'s text is drawn, and its lines.
fn drawn(doc: &BaseDocument, node: NodeId) -> Option<Drawn> {
    let element = doc.get_node(node)?;
    let text = element.element_data()?.inline_layout_data.as_ref()?;
    let starts: Vec<(usize, usize)> = text
        .layout
        .lines()
        .enumerate()
        .filter_map(|(index, line)| Some((first_letter(&line)?, index)))
        .collect();
    if starts.is_empty() {
        return None;
    }
    // Where the text's layout starts in the root's border box.
    let layout = element.final_layout();
    let top = layout.border.top
        + layout.padding.top
        + text.block_offset
        + text.content_box_subpixel_offset.y;
    let left = layout.border.left + layout.padding.left + text.content_box_subpixel_offset.x;
    Some(Drawn {
        width: layout.content_box_width(),
        origin: (left, top),
        lines: starts.iter().map(|_| OnceCell::new()).collect(),
        starts,
    })
}

/// Line `index` of the root `node`'s layout, where it shows in the
/// viewport.
fn placed(doc: &BaseDocument, node: NodeId, drawn: &Drawn, index: usize) -> Option<Line> {
    let text = doc
        .get_node(node)?
        .element_data()?
        .inline_layout_data
        .as_ref()?;
    let mut line = line(&text.layout.get(index)?, doc.viewport().scale())?;
    let (left, top) = drawn.origin;
    let shown = doc.get_client_rect_in(
        node,
        BoundingRect {
            x: f64::from(left),
            y: f64::from(top + line.top),
            width: f64::from(drawn.width),
            height: f64::from(line.bottom - line.top),
        },
    )?;
    line.top = shown.y as f32;
    line.bottom = (shown.y + shown.height) as f32;
    line.left = shown.x as f32;
    Some(line)
}

/// Whether `layout` draws a letter, as [`lines`] finds one: a cluster
/// with text and a glyph. A line with only an inline box, such as an
/// image, has a run with text, its U+FFFC, but no glyph for it. Each read
/// of the page asks it of every root, so it asks the runs as laid out,
/// and stops at the first letter, not positioning a line's glyph runs.
fn has_letter(layout: &Layout<TextBrush>) -> bool {
    layout.lines().any(|line| {
        line.runs().any(|run| {
            run.clusters().any(|cluster| {
                !cluster.text_range().is_empty() && cluster.glyphs().next().is_some()
            })
        })
    })
}

/// Where the first letter of `line` starts in the text, if it has one,
/// as [`line`] finds its letters: their clusters are each in text order
/// within a glyph run.
fn first_letter(line: &parley::Line<'_, TextBrush>) -> Option<usize> {
    line.items()
        .filter_map(|item| match item {
            PositionedLayoutItem::GlyphRun(run) => run
                .run()
                .clusters()
                .map(|cluster| cluster.text_range())
                .find(|range| !range.is_empty())
                .map(|range| range.start),
            PositionedLayoutItem::InlineBox(_) => None,
        })
        .min()
}

/// `line` if it has a letter, each letter where it is drawn, in CSS
/// pixels, its top and bottom in its layout's: the layout is in device
/// pixels, `scale` to one.
fn line(line: &parley::Line<'_, TextBrush>, scale: f32) -> Option<Line> {
    let mut letters = Vec::new();
    for item in line.items() {
        let PositionedLayoutItem::GlyphRun(run) = item else {
            continue;
        };
        let mut x = run.offset();
        for cluster in run.run().visual_clusters() {
            let range = cluster.text_range();
            if !range.is_empty() {
                letters.push(Letter {
                    range,
                    x: x / scale,
                });
            }
            x += cluster.advance();
        }
    }
    if letters.is_empty() {
        return None;
    }
    letters.sort_by_key(|letter| letter.range.start);
    let metrics = line.metrics();
    Some(Line {
        top: metrics.block_min_coord / scale,
        bottom: metrics.block_max_coord / scale,
        left: 0.0,
        letters,
    })
}

#[cfg(test)]
impl Page<'static> {
    /// A page of `regions`, each a list of roots, each root its drawn
    /// lines: every letter ten pixels wide, each line twenty high.
    pub fn of(regions: &[&[&[&str]]]) -> Self {
        let mut page = Page::default();
        let mut top: f32 = 0.0;
        for (region, roots) in regions.iter().enumerate() {
            let start = page.roots.len();
            for drawn in roots.iter() {
                let mut text = String::new();
                let mut lines = Vec::new();
                for (index, line) in drawn.iter().enumerate() {
                    let letters: Vec<Letter> = line
                        .char_indices()
                        .enumerate()
                        .map(|(column, (offset, c))| Letter {
                            range: text.len() + offset..text.len() + offset + c.len_utf8(),
                            x: column as f32 * 10.0,
                        })
                        .collect();
                    lines.push(Line {
                        top: top + index as f32 * 20.0,
                        bottom: top + index as f32 * 20.0 + 20.0,
                        left: 0.0,
                        letters,
                    });
                    text.push_str(line);
                }
                let height = lines.len() as f32 * 20.0;
                page.roots.push(Root {
                    node: NodeId::from_u64(page.roots.len() as u64 + 1),
                    region,
                    text: Box::leak(text.into_boxed_str()),
                    before: Vec::new(),
                    drawn: OnceCell::from(Drawn {
                        width: 100.0,
                        origin: (0.0, 0.0),
                        starts: lines
                            .iter()
                            .enumerate()
                            .map(|(index, line)| (line.letters[0].range.start, index))
                            .collect(),
                        lines: lines.into_iter().map(OnceCell::from).collect(),
                    }),
                    doc: None,
                });
                top += height;
            }
            page.regions.push(Region {
                key: format!("r{region}"),
                roots: start..page.roots.len(),
            });
        }
        page
    }
}

#[cfg(test)]
impl Root<'_> {
    /// Draws it at `top` and `left` instead.
    pub fn move_to(&mut self, top: f32, left: f32) {
        let drawn = self.drawn.get_mut().expect("a test root is drawn");
        let first = drawn.lines[0].get().expect("a test line is placed");
        let (down, across) = (top - first.top, left - first.left);
        for line in &mut drawn.lines {
            let line = line.get_mut().expect("a test line is placed");
            line.top += down;
            line.bottom += down;
            line.left += across;
        }
    }
}

#[cfg(test)]
mod tests {
    use blitz_dom::Document as _;
    use blitz_traits::shell::{ColorScheme, Viewport};
    use dioxus_native::prelude::*;
    use dioxus_native::{DioxusDocument, DocumentConfig};

    use super::Page;

    /// A paragraph that wraps, laid out on a screen of two device pixels
    /// to the CSS pixel.
    fn wrapped() -> Element {
        rsx! {
            p {
                id: "p",
                style: "margin: 0; padding-top: 7px; width: 60px; font-size: 16px; line-height: 20px",
                "aaa bbb ccc ddd eee fff"
            }
        }
    }

    /// A message with an image on a line of its own between its words,
    /// and one among them.
    fn pictured() -> Element {
        rsx! {
            div { id: "m",
                p { "before" }
                p { img { "data-copy": "![a chart](out/chart.png)", style: "display: inline-block; width: 100px; height: 50px" } }
                p {
                    "after "
                    img { "data-copy": "![small](small.png)", style: "display: inline-block; width: 10px; height: 10px" }
                    " and "
                    img { style: "display: inline-block; width: 10px; height: 10px" }
                    " done"
                }
            }
        }
    }

    /// An image alone on its line has no letter: the page has no root
    /// for it, and the point steps from the words above it to the words
    /// below.
    #[test]
    fn an_image_alone_on_its_line_is_not_a_root() {
        let mut doc = DioxusDocument::new(VirtualDom::new(pictured), DocumentConfig::default());
        doc.initial_build();
        doc.inner_mut().resolve(0.0);
        let doc = doc.inner();
        let m = doc.query_selector("#m").unwrap().unwrap();
        let page = Page::read(&doc, &[("m".to_owned(), m)]);
        let texts: Vec<&str> = page.roots.iter().map(|root| root.text).collect();
        assert_eq!(texts, ["before", "after \u{FFFC} and \u{FFFC} done"]);
        let end = page.root_end(0);
        assert_eq!(page.next(end), Some(page.root_start(1)));
    }

    /// Text, an image alone on a line or among words, a box that says
    /// nothing, spaces, a ligature, an emoji and an empty paragraph: a
    /// root has a letter just when its lines have one.
    fn mixed() -> Element {
        rsx! {
            div { id: "m",
                p { "before" }
                p { img { style: "display: inline-block; width: 100px; height: 50px" } }
                p { img { style: "display: inline-block; width: 10px; height: 10px" } " " }
                p { "after " img { style: "display: inline-block; width: 10px; height: 10px" } " done" }
                p { style: "white-space: pre", "   " }
                p { "office ffi" }
                p { "🦀 crab" }
                p { "" }
                pre { "a\n\nb" }
            }
        }
    }

    #[test]
    fn a_root_has_a_letter_just_when_its_lines_have_one() {
        let mut doc = DioxusDocument::new(VirtualDom::new(mixed), DocumentConfig::default());
        doc.initial_build();
        doc.inner_mut().resolve(0.0);
        let doc = doc.inner();
        let m = doc.query_selector("#m").unwrap().unwrap();
        let mut roots = Vec::new();
        super::inline_roots(&doc, m, &mut roots);
        assert!(roots.len() >= 8, "{roots:?}");
        let mut letters = Vec::new();
        for root in roots {
            let text = doc.get_node(root).unwrap().element_data().unwrap();
            let layout = &text.inline_layout_data.as_ref().unwrap().layout;
            let lettered = layout.lines().any(|line| super::line(&line, 1.0).is_some());
            assert_eq!(super::has_letter(layout), lettered, "{root:?}");
            letters.push(lettered);
        }
        // Not only one answer: the image alone has none, the words have.
        assert!(
            letters.contains(&true) && letters.contains(&false),
            "{letters:?}"
        );
    }

    /// Copied, an image is what it says copying it gives, in its place:
    /// one on a line of its own is a line between the words around it.
    /// A box that says nothing copies as nothing.
    #[test]
    fn an_image_copies_as_its_markdown() {
        let mut doc = DioxusDocument::new(VirtualDom::new(pictured), DocumentConfig::default());
        doc.initial_build();
        doc.inner_mut().resolve(0.0);
        let doc = doc.inner();
        let m = doc.query_selector("#m").unwrap().unwrap();
        let page = Page::read(&doc, &[("m".to_owned(), m)]);
        let (start, end) = (page.root_start(0), page.root_end(1));
        assert_eq!(
            page.text(start, end),
            "before\n![a chart](out/chart.png)\nafter ![small](small.png) and  done"
        );
        // Within one root, the image line above is not copied.
        assert_eq!(
            page.text(page.root_start(1), end),
            "after ![small](small.png) and  done"
        );
    }

    #[test]
    fn lines_and_letters_are_where_they_show_in_css_pixels() {
        let mut doc = DioxusDocument::new(
            VirtualDom::new(wrapped),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 2.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        doc.inner_mut().resolve(0.0);
        let doc = doc.inner();
        let p = doc.query_selector("#p").unwrap().unwrap();
        let rect = doc.get_client_bounding_rect(p).unwrap();
        let page = Page::read(&doc, &[("p".to_owned(), p)]);
        let root = &page.roots[0];
        assert!(root.line_count() >= 2, "{:?}", root.line(0));
        // The second line is a line-height below the padding, not two.
        let (top, bottom) = page.line_box((0, 1));
        assert_eq!((top, bottom), (rect.y as f32 + 27.0, rect.y as f32 + 47.0));
        // Every letter is inside the 60 pixels the paragraph is wide.
        let right = root.line(0).letters.last().unwrap().x;
        assert!(right > 0.0 && right < 60.0, "{right}");
    }

    /// A root places a line only when it is asked for, and answers where
    /// an offset is as though it had placed them all.
    #[test]
    fn a_root_places_only_the_lines_asked_for() {
        let mut doc = DioxusDocument::new(VirtualDom::new(wrapped), DocumentConfig::default());
        doc.initial_build();
        doc.inner_mut().resolve(0.0);
        let doc = doc.inner();
        let p = doc.query_selector("#p").unwrap().unwrap();
        let page = Page::read(&doc, &[("p".to_owned(), p)]);
        let root = &page.roots[0];
        let count = root.line_count();
        assert!(count >= 3, "{count}");
        let end = root.text.len();
        assert_eq!(root.letter_end(end - 1), end);
        let placed: Vec<bool> = root
            .drawn()
            .lines
            .iter()
            .map(|line| line.get().is_some())
            .collect();
        assert_eq!(
            placed.iter().filter(|placed| **placed).count(),
            1,
            "{placed:?}"
        );
        assert!(placed[count - 1], "{placed:?}");
        // All placed, each line starts where it was said to.
        let letters: Vec<(usize, usize, usize)> = (0..count)
            .flat_map(|line| {
                let letters = &root.line(line).letters;
                assert_eq!(letters[0].range.start, root.drawn().starts[line].0);
                (0..letters.len()).map(move |letter| (line, letter, letters[letter].range.start))
            })
            .collect();
        for offset in 0..=end {
            let before = letters
                .iter()
                .rev()
                .find(|(_, _, start)| *start <= offset)
                .map_or((0, 0), |(line, letter, _)| (*line, *letter));
            assert_eq!(
                Page::place(&page, super::At { root: 0, offset }),
                before,
                "{offset}"
            );
            let after = letters
                .iter()
                .map(|(_, _, start)| *start)
                .find(|start| *start >= offset);
            assert_eq!(root.letter_at(offset), after, "{offset}");
        }
    }

    /// A paragraph in a strip of columns 100 px wide and two 20 px lines
    /// high, 20 px apart, the strip 250 px wide.
    fn strip() -> Element {
        rsx! {
            div {
                id: "strip",
                style: "width: 250px; height: 40px; overflow-x: auto; overflow-y: hidden; font-size: 16px; line-height: 20px",
                div { style: "height: 100%; width: 220px; column-width: 100px; column-gap: 20px",
                    p { id: "p", style: "margin: 0",
                        "aaa bbb ccc ddd eee fff ggg hhh iii jjj kkk lll mmm nnn ooo ppp qqq rrr sss ttt"
                    }
                }
            }
        }
    }

    #[test]
    fn lines_in_later_columns_are_where_their_column_shows_them() {
        let mut doc = DioxusDocument::new(
            VirtualDom::new(strip),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        doc.inner_mut().resolve(0.0);
        let doc = doc.inner();
        let p = doc.query_selector("#p").unwrap().unwrap();
        let page = Page::read(&doc, &[("p".to_owned(), p)]);
        let root = &page.roots[0];
        let lines: Vec<_> = (0..root.line_count()).map(|line| root.line(line)).collect();
        assert!(lines.len() >= 5, "{lines:?}");
        // Two lines a column: lines 2 and 4 start the second and third.
        let first = &lines[0];
        for (line, column) in [(1, 0.0), (2, 1.0), (3, 1.0), (4, 2.0)] {
            let at = &lines[line];
            assert_eq!(at.left, first.left + column * 120.0, "line {line}");
            let row = if line % 2 == 0 { 0.0 } else { 20.0 };
            assert_eq!(at.top, first.top + row, "line {line}");
        }
    }

    /// Regions nested at different depths, under parents with more and
    /// fewer children.
    fn nested() -> Element {
        rsx! {
            div {
                p { "x" }
                div { p { "y" } p { id: "a", "a" } }
                p { id: "b", "b" }
                div { div { p { id: "c", "c" } } }
                p { id: "d", "d" }
            }
        }
    }

    #[test]
    fn regions_are_read_in_document_order_whatever_order_they_came_in() {
        let mut doc = DioxusDocument::new(VirtualDom::new(nested), DocumentConfig::default());
        doc.initial_build();
        doc.inner_mut().resolve(0.0);
        let doc = doc.inner();
        let node = |id: &str| doc.query_selector(&format!("#{id}")).unwrap().unwrap();
        let regions: Vec<(String, _)> = ["d", "c", "a", "b"]
            .into_iter()
            .map(|id| (id.to_owned(), node(id)))
            .collect();
        let page = Page::read(&doc, &regions);
        let keys: Vec<&str> = page.regions.iter().map(|region| &*region.key).collect();
        assert_eq!(keys, ["a", "b", "c", "d"]);
    }
}
