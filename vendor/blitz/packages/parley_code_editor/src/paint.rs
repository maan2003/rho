use anyrender::{AntiAliasing, PaintScene};
use floem_editor_core::buffer::Buffer;
use floem_editor_core::buffer::rope_text::RopeText;
use floem_editor_core::selection::SelRegion;
use kurbo::{Affine, Point, Rect, Size, Vec2};
use parley::PositionedLayoutItem;
use peniko::{Color, Compose, Fill, Mix};

use crate::layout::{TextLayout, caret_point, line_range, range_rects};
use crate::{CaretShape, CodeEditor, StyledSpan, TextContext};

const CARET_WIDTH: f64 = 2.0;
/// The air between a bar caret and the letter before it, so that the bar
/// never touches the letter's last stroke (`kill|`).
const BAR_GAP: f64 = 2.0;

/// How an embedder adjusts glyph outlines before filling them, to imitate a
/// platform's text rendering, so that the editor's text weighs as the text
/// around it does.
pub trait TextInk {
    /// Whether outlines are hinted vertically.
    fn hint(&self) -> bool;

    /// How far glyphs of `font_size`, filled with `color` and drawn through
    /// `transform`, are emboldened, in the glyphs' own units.
    fn embolden(&self, font_size: f64, color: Color, transform: Affine) -> Vec2;
}

/// The outlines as they are: unhinted, not emboldened.
pub struct PlainInk;

impl TextInk for PlainInk {
    fn hint(&self) -> bool {
        false
    }

    fn embolden(&self, _font_size: f64, _color: Color, _transform: Affine) -> Vec2 {
        Vec2::ZERO
    }
}

/// A label as painted on its line: its text laid out, where on the line it starts, and the
/// rects of the letters it hides
pub(crate) struct LabelPaint {
    line: usize,
    text: TextLayout,
    origin: Point,
    covers: Vec<Rect>,
}

impl CodeEditor {
    /// Works out how the label at `index` paints, laying its line out
    fn label_paint(&mut self, cx: &mut TextContext, index: usize) -> LabelPaint {
        let label = &self.labels[index];
        let line = self.buffer.line_of_offset(label.at);
        let range = line_range(&self.buffer, line);
        let (at, covers, shift) = (label.at, label.covers.clone(), label.shift);
        let text = (self.cache).text_layout(cx, &label.text, label.scale, Some(label.color));
        let layout = self.cache.line(cx, &self.buffer, line);
        let origin = caret_point(layout, at.min(range.end) - range.start);
        let end = covers.end.min(range.end);
        let start = covers.start.clamp(range.start, end);
        let covers = range_rects(layout, start - range.start..end - range.start)
            .into_iter()
            .map(|rect| Rect::new(rect.x0, rect.y0, rect.x1, rect.y1))
            .collect();
        LabelPaint {
            line,
            text,
            origin: Point::new(origin.x - shift, origin.y),
            covers,
        }
    }

    /// Paints the editor. `transform` maps editor coordinates (logical pixels, origin at the
    /// editor's top-left corner) to the scene, e.g. `Affine::scale(scale_factor)`.
    pub fn paint(
        &mut self,
        cx: &mut TextContext,
        scene: &mut impl PaintScene,
        transform: Affine,
        ink: &dyn TextInk,
    ) {
        self.prepare(cx);
        // Every change of the labels or of the layout settings clears `label_paint`, so a
        // length that differs is the only way it can be out of date
        if self.label_paint.len() != self.labels.len() {
            self.label_paint = (0..self.labels.len())
                .map(|index| self.label_paint(cx, index))
                .collect();
        }
        let lh = self.metrics.line_height;
        let bounds = Rect::from_origin_size(Point::ZERO, self.size);
        let gutter_width = self.gutter_width();
        let text_x = self.text_x() - self.scroll.x;
        let theme = self.theme.clone();
        let selection = self.selection();

        scene.fill(
            Fill::NonZero,
            transform,
            theme.background,
            None,
            &bounds,
            AntiAliasing::Enabled,
        );
        scene.push_clip_layer(Fill::NonZero, transform, &bounds);

        let last_line = self.buffer.last_line();
        let (first_visible, _) = self.cache.rows().line_at((self.scroll.y / lh) as usize);
        let caret_line = self.buffer.line_of_offset(selection.get_cursor_offset());
        // The visible lines, with their tops in editor coordinates and whether a caret is on them
        let mut visible = Vec::new();

        for line in first_visible..=last_line {
            // Laying the line out may change its height, but not its top
            let y = self.line_top(line) - self.scroll.y;
            if y >= self.size.height {
                break;
            }
            let range = line_range(&self.buffer, line);
            let next_line_start = self.buffer.offset_of_line(line + 1);
            let line_transform = transform * Affine::translate(Vec2::new(text_x, y));

            // Lay out the line, splicing in IME composition text at the primary caret
            let preedit = self
                .preedit
                .as_ref()
                .filter(|_| self.focused && line == caret_line)
                .map(|p| (selection.get_cursor_offset() - range.start, p.clone()));
            // Else the ghost after the caret, in its own colour
            let ghost = (preedit.is_none() && self.focused && line == caret_line)
                .then(|| self.ghost())
                .flatten()
                .map(|ghost| (selection.get_cursor_offset() - range.start, ghost.clone()));
            let preedit_layout = match (&preedit, &ghost) {
                (Some((col, p)), _) => Some(self.cache.line_with_preedit(
                    cx,
                    &self.buffer,
                    line,
                    *col,
                    &p.text,
                    None,
                )),
                (None, Some((col, ghost))) => Some(self.cache.line_with_preedit(
                    cx,
                    &self.buffer,
                    line,
                    *col,
                    &ghost.text,
                    Some(ghost.color),
                )),
                (None, None) => None,
            };
            // Composition text moves the columns after it: its line goes without backgrounds
            let (layout, spans): (&TextLayout, &[StyledSpan]) = match &preedit_layout {
                Some(layout) => (layout, &[]),
                None => self.cache.line_with_spans(cx, &self.buffer, line),
            };

            let regions_on_line = selection
                .regions()
                .iter()
                .filter(|r| r.min() <= range.end && r.max() >= range.start);
            // The carets on this line (in layout coordinates): where each starts, for a block how
            // wide it is, and its colour: its letter's, as in Zed, else the theme's caret
            let carets: Vec<(Point, f64, Color)> = regions_on_line
                .clone()
                .map(|region| (region, drawn_caret(&self.buffer, self.caret_shape, region)))
                .filter(|&(_, at)| at >= range.start && at <= range.end)
                .map(|(region, at)| {
                    let mut col = at - range.start;
                    // In composition text, the caret's letter is not in the buffer
                    let mut composing = false;
                    if let Some((preedit_col, p)) = &preedit
                        && region.end == selection.get_cursor_offset()
                    {
                        col = preedit_col + p.cursor.map_or(p.text.len(), |c| c.1);
                        composing = true;
                    }
                    let mut origin = caret_point(layout, col);
                    let width = match self.caret_shape {
                        CaretShape::Bar => {
                            origin.x += BAR_GAP;
                            CARET_WIDTH
                        }
                        CaretShape::Block if composing => self.metrics.em_width,
                        CaretShape::Block => {
                            let next = self.buffer.next_grapheme_offset(at, 1, range.end);
                            block_width(layout, origin, col, next - range.start)
                                .unwrap_or(self.metrics.em_width)
                        }
                    };
                    let colour = if composing || at >= range.end {
                        theme.caret
                    } else {
                        spans
                            .iter()
                            .rev()
                            .find(|span| span.range.contains(&col))
                            .and_then(|span| span.style.foreground)
                            .unwrap_or(theme.foreground)
                    };
                    (origin, width, colour)
                })
                .collect();

            // Highlight the row of each collapsed caret
            let has_caret = regions_on_line.clone().any(|r| r.is_caret());
            for region in regions_on_line.clone().filter(|r| r.is_caret()) {
                let row_y = caret_point(layout, region.end - range.start).y + y;
                let rect = Rect::new(gutter_width, row_y, self.size.width, row_y + lh);
                scene.fill(
                    Fill::NonZero,
                    transform,
                    theme.current_line,
                    None,
                    &rect,
                    AntiAliasing::Enabled,
                );
            }

            // Text backgrounds, under the selection
            for span in spans {
                let Some(background) = span.style.background else {
                    continue;
                };
                for rect in range_rects(layout, span.range.clone()) {
                    let rect = Rect::new(rect.x0, rect.y0, rect.x1, rect.y1);
                    scene.fill(
                        Fill::NonZero,
                        line_transform,
                        background,
                        None,
                        &rect,
                        AntiAliasing::Enabled,
                    );
                }
            }

            // Selection highlights
            for region in regions_on_line.filter(|r| !r.is_caret()) {
                let start = region.min().max(range.start) - range.start;
                let end = region.max().min(range.end) - range.start;
                for rect in range_rects(layout, start..end) {
                    let rect = Rect::new(rect.x0, rect.y0, rect.x1, rect.y1);
                    scene.fill(
                        Fill::NonZero,
                        line_transform,
                        theme.selection,
                        None,
                        &rect,
                        AntiAliasing::Enabled,
                    );
                }
                // Show a selected line ending as a space-wide block
                if region.max() >= next_line_start && next_line_start > range.end {
                    let origin = caret_point(layout, end);
                    let size = Size::new(self.metrics.char_width, lh);
                    let rect = Rect::from_origin_size(origin, size);
                    scene.fill(
                        Fill::NonZero,
                        line_transform,
                        theme.selection,
                        None,
                        &rect,
                        AntiAliasing::Enabled,
                    );
                }
            }

            // The letters labels cover are left out, glyph by glyph as Zed fades them: what is
            // behind the editor shows there
            let labels: Vec<&LabelPaint> = (self.label_paint.iter())
                .filter(|label| label.line == line)
                .collect();
            let covered: Vec<Rect> = (labels.iter())
                .flat_map(|label| label.covers.iter().copied())
                .collect();
            // A transparent `caret_text` cuts the letter out of the block, so what is behind the
            // editor shows through it: clear the line's own glyphs under each block first, or the
            // letter drawn below shows back through the block's cut-out in the block's own colour.
            let cut = self.focused
                && self.caret_visible
                && self.caret_shape == CaretShape::Block
                && theme.caret_text.components[3] == 0.0;
            if cut && !carets.is_empty() {
                scene.push_layer(
                    Fill::NonZero,
                    Mix::Normal,
                    1.0,
                    transform,
                    &bounds,
                    None,
                    None,
                );
                draw_layout(scene, layout, line_transform, None, &covered, ink);
                for &(origin, width, _) in &carets {
                    let rect = Rect::from_origin_size(origin, Size::new(width, lh));
                    scene.push_layer(
                        Fill::NonZero,
                        Compose::DestOut,
                        1.0,
                        line_transform,
                        &rect,
                        None,
                        None,
                    );
                    scene.fill(
                        Fill::NonZero,
                        line_transform,
                        Color::BLACK,
                        None,
                        &rect,
                        AntiAliasing::Enabled,
                    );
                    scene.pop_layer();
                }
                scene.pop_layer();
            } else {
                draw_layout(scene, layout, line_transform, None, &covered, ink);
            }

            if let Some((col, p)) = &preedit {
                let end = col + p.text.len();
                for rect in range_rects(layout, *col..end) {
                    let rect = Rect::new(rect.x0, rect.y1 - 2.0, rect.x1, rect.y1 - 1.0);
                    scene.fill(
                        Fill::NonZero,
                        line_transform,
                        theme.foreground,
                        None,
                        &rect,
                        AntiAliasing::Enabled,
                    );
                }
            }

            if self.focused && self.caret_visible {
                for (origin, width, colour) in carets {
                    let rect = Rect::from_origin_size(origin, Size::new(width, lh));
                    // A transparent `caret_text` cuts the letter out of the block, so what is
                    // behind the editor shows through it: the block and its cut are a group of
                    // their own.
                    if cut {
                        scene.push_layer(
                            Fill::NonZero,
                            Mix::Normal,
                            1.0,
                            line_transform,
                            &rect,
                            None,
                            None,
                        );
                    }
                    scene.fill(
                        Fill::NonZero,
                        line_transform,
                        colour,
                        None,
                        &rect,
                        AntiAliasing::Enabled,
                    );
                    if cut {
                        scene.push_layer(
                            Fill::NonZero,
                            Compose::DestOut,
                            1.0,
                            line_transform,
                            &rect,
                            None,
                            None,
                        );
                        let black = Some(Color::BLACK);
                        draw_layout(scene, layout, line_transform, black, &covered, ink);
                        scene.pop_layer();
                        scene.pop_layer();
                    } else if self.caret_shape == CaretShape::Block {
                        // The letter shows through the block
                        scene.push_clip_layer(Fill::NonZero, line_transform, &rect);
                        let letter = Some(theme.caret_text);
                        draw_layout(scene, layout, line_transform, letter, &covered, ink);
                        scene.pop_layer();
                    }
                }
            }
            for label in labels {
                let at = line_transform * Affine::translate(label.origin.to_vec2());
                draw_layout(scene, &label.text, at, None, &[], ink);
            }
            visible.push((line, y, has_caret));
        }

        if gutter_width > 0.0 {
            let rect = Rect::new(0.0, 0.0, gutter_width, self.size.height);
            scene.fill(
                Fill::NonZero,
                transform,
                theme.gutter_background,
                None,
                &rect,
                AntiAliasing::Enabled,
            );
            let right = gutter_width - 2.0 * self.metrics.char_width;
            for &(line, y, has_caret) in &visible {
                let color = if has_caret {
                    theme.gutter_active_foreground
                } else {
                    theme.gutter_foreground
                };
                let layout = self.cache.number(cx, line + 1);
                let x = right - layout.full_width() as f64;
                draw_layout(
                    scene,
                    layout,
                    transform * Affine::translate(Vec2::new(x, y)),
                    Some(color),
                    &[],
                    ink,
                );
            }
        }

        scene.pop_layer();

        // Keep a screen's worth of layouts either side of the viewport for scrolling
        let last_visible = visible.last().map_or(first_visible, |v| v.0);
        let margin = last_visible - first_visible + 1;
        self.cache
            .evict_outside(first_visible.saturating_sub(margin)..last_visible + margin + 1);
    }
}

/// Where `region`'s caret is drawn: at its end, but a block caret covers the last letter a
/// forward selection takes, as a modal editor draws the head of a selection that takes the
/// letters at both its ends.
pub(crate) fn drawn_caret(buffer: &Buffer, shape: CaretShape, region: &SelRegion) -> usize {
    match shape {
        CaretShape::Block if region.start < region.end => {
            buffer.prev_grapheme_offset(region.end, 1, region.start)
        }
        _ => region.end,
    }
}

/// How wide a block caret over bytes `col..next` of a line layout, starting at `origin`, is: as
/// wide as the letter it covers, or `None` at a line end or where the next letter wraps
fn block_width(layout: &TextLayout, origin: Point, col: usize, next: usize) -> Option<f64> {
    if next <= col {
        return None;
    }
    let end = caret_point(layout, next);
    (end.y == origin.y && end.x > origin.x).then(|| end.x - origin.x)
}

fn draw_layout(
    scene: &mut impl PaintScene,
    layout: &TextLayout,
    transform: Affine,
    brush_override: Option<Color>,
    hidden: &[Rect],
    ink: &dyn TextInk,
) {
    // A glyph starts where its cluster's rect does, so one starting in a rect is its letters'
    let shown = |glyph: &parley::Glyph| {
        let (x, y) = (glyph.x as f64, glyph.y as f64);
        !hidden
            .iter()
            .any(|rect| x >= rect.x0 - 0.01 && x < rect.x1 - 0.01 && y >= rect.y0 && y <= rect.y1)
    };
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue;
            };
            let run = glyph_run.run();
            let color = brush_override.unwrap_or(glyph_run.style().brush.0);
            let glyph_transform = run
                .synthesis()
                .skew()
                .map(|angle| Affine::skew(-angle.to_radians().tan() as f64, 0.0));
            let normalized_coords: &[i16] = bytemuck::cast_slice(run.normalized_coords());
            scene.draw_glyphs(
                run.font(),
                run.font_size(),
                ink.hint(),
                normalized_coords,
                ink.embolden(run.font_size() as f64, color, transform),
                Fill::NonZero,
                &anyrender::Paint::from(color),
                1.0,
                transform,
                glyph_transform,
                glyph_run.positioned_glyphs().filter(shown).map(|glyph| anyrender::Glyph {
                    id: glyph.id as _,
                    x: glyph.x,
                    y: glyph.y,
                }),
                AntiAliasing::Enabled,
            );

            // Underlines and strikethroughs, where the font puts them unless the style says
            let style = glyph_run.style();
            let metrics = run.font_metrics();
            let decorations = [
                (
                    &style.underline,
                    metrics.underline_offset,
                    metrics.underline_size,
                ),
                (
                    &style.strikethrough,
                    metrics.strikethrough_offset,
                    metrics.strikethrough_size,
                ),
            ];
            for (decoration, offset, size) in decorations {
                let Some(decoration) = decoration else {
                    continue;
                };
                // Offsets run up from the baseline
                let top = (glyph_run.baseline() - decoration.offset.unwrap_or(offset)) as f64;
                let x = glyph_run.offset() as f64;
                let rect = Rect::new(
                    x,
                    top,
                    x + glyph_run.advance() as f64,
                    top + decoration.size.unwrap_or(size) as f64,
                );
                scene.fill(
                    Fill::NonZero,
                    transform,
                    brush_override.unwrap_or(decoration.brush.0),
                    None,
                    &rect,
                    AntiAliasing::Enabled,
                );
            }
        }
    }
}
