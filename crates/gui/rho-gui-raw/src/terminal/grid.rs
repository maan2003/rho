//! The terminal grid as a Blitz custom widget: cell backgrounds, glyphs
//! placed on the cell grid, decorations and the cursor, painted from the
//! wire screen on every frame the window draws.
//!
//! Glyphs come from Parley, one cell's text at a time, so a character the
//! terminal font lacks falls back to a system font yet still sits in its
//! cell; each cell's shaping is kept until the font size changes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use anyrender::{AntiAliasing, Glyph, Paint, PaintScene as _, Scene};
use blitz_traits::events::{BlitzWheelDelta, BlitzWheelEvent, UiEvent};
use blitz_traits::shell::ClipboardRequest;
use dioxus_native::Widget;
use dioxus_native::prelude::Signal;
use kurbo::{Affine, Rect, Stroke, Vec2};
use parley::{
    FontContext, FontData, FontFamily, FontStyle, FontWeight, LayoutContext, StyleProperty,
};
use peniko::{Color, Fill};
use rho_terminal::protocol::{TermCell, TermCellFlags, TermClientFrame, TermCursorShape, TermRow};
use rho_terminal::viewport::VisibleLine;

use super::Live;
use crate::theme::TerminalColors;

/// The grid's face: Lilex, the face rho-gui's terminal used (`.ZedMono`);
/// the window is set in it while a terminal is in view.
pub const FAMILY: &str = "Lilex, monospace";
/// Lilex, for the grid and for the window's fonts, which set a terminal's
/// copy in `NOR`.
pub const FONTS: [&[u8]; 4] = [
    include_bytes!("../../assets/fonts/lilex/Lilex-Regular.ttf"),
    include_bytes!("../../assets/fonts/lilex/Lilex-Bold.ttf"),
    include_bytes!("../../assets/fonts/lilex/Lilex-Italic.ttf"),
    include_bytes!("../../assets/fonts/lilex/Lilex-BoldItalic.ttf"),
];

/// `editor text` (product/design.md): 15.5 px on 24 px rows, in logical
/// pixels.
pub const FONT_SIZE: f32 = 15.5;
pub const ROW: f32 = 24.0;

/// The widget the terminal screen puts in its `<object>`.
pub struct Grid {
    live: Rc<RefCell<Live>>,
    colors: &'static TerminalColors,
    /// The screen's: bumped, it paints again.
    generation: Signal<u64>,
    /// A cell's width in logical pixels, once the grid has painted: where
    /// the wheel turns is told to the program in cells.
    cell_width: Option<f32>,
}

impl Grid {
    pub fn new(
        live: Rc<RefCell<Live>>,
        colors: &'static TerminalColors,
        generation: Signal<u64>,
    ) -> Self {
        Self {
            live,
            colors,
            generation,
            cell_width: None,
        }
    }

    /// The wheel moves through the scrollback, or, when the program asks
    /// for it (mouse reporting, or the alternate screen's scrolling), goes
    /// to the program at the cell under the pointer, back on the live
    /// screen.
    fn wheel(&mut self, wheel: &BlitzWheelEvent) {
        let lines = wheel_lines(&wheel.delta);
        let Some(cell_width) = self.cell_width else {
            return;
        };
        if lines == 0 {
            return;
        }
        let mut live = self.live.borrow_mut();
        let live = &mut *live;
        if live.screen.application_scroll {
            let (col, row) = cell_at(
                // Blitz gives the wheel's point from the target's corner.
                (wheel.element.x, wheel.element.y),
                cell_width,
                (live.screen.cols, live.screen.rows.len()),
            );
            live.viewport.show_live();
            live.send(TermClientFrame::Scroll {
                lines: lines.clamp(i16::MIN.into(), i16::MAX.into()) as i16,
                col,
                row,
                ctrl: wheel.mods.ctrl(),
                alt: wheel.mods.alt(),
                shift: wheel.mods.shift(),
            });
        } else if !live.viewport.scroll_by(lines, &live.screen) {
            return;
        }
        crate::place::repaint(self.generation);
    }
}

/// The lines a wheel turn scrolls, positive towards the older lines: three
/// a notch, as rho-gui's terminal had it.
fn wheel_lines(delta: &BlitzWheelDelta) -> isize {
    let lines = match *delta {
        BlitzWheelDelta::Lines(_, y) => y,
        BlitzWheelDelta::Pixels(_, y) => y / f64::from(ROW),
    };
    (lines * 3.0).round() as isize
}

/// The cell at a point in the grid, in logical pixels from its corner,
/// kept inside a grid of `cols` by `rows`.
fn cell_at((x, y): (f32, f32), cell_width: f32, (cols, rows): (u16, usize)) -> (u16, u16) {
    let col = (x / cell_width)
        .floor()
        .clamp(0.0, f32::from(cols.saturating_sub(1)));
    let row = (y / ROW).floor().clamp(0.0, rows.saturating_sub(1) as f32);
    (col as u16, row as u16)
}

/// The cells that fill `size`, two each way at the least, of cells
/// `cell` in the same pixels.
fn cells((width, height): (f32, f32), (cell_width, row): (f32, f32)) -> (u16, u16) {
    let cols = (width / cell_width).floor().max(2.0) as u16;
    let rows = (height / row).floor().max(2.0) as u16;
    (cols, rows)
}

/// The grid a place of `width` by `height` logical pixels holds, before
/// the grid paints there: what a terminal is dialed at. `None` while the
/// place has no room for a cell, as before it is laid out.
pub(crate) fn fitting(width: f32, height: f32) -> Option<(u16, u16)> {
    let cell_width = SHAPER.with(|shaper| shaper.borrow_mut().measure(FONT_SIZE).0);
    (width >= cell_width && height >= ROW).then(|| cells((width, height), (cell_width, ROW)))
}

impl Widget for Grid {
    /// Clipboard text `ctrl-shift-v` asked for; the host brackets it.
    fn handle_event(&mut self, event: &UiEvent) {
        match event {
            UiEvent::Paste(paste) => {
                let mut live = self.live.borrow_mut();
                if paste.request.is_some() && paste.request != live.paste {
                    return;
                }
                live.paste = None;
                // The shell could not read the clipboard's text
                let Some(text) = paste.text() else {
                    return;
                };
                live.viewport.show_live();
                live.send(TermClientFrame::Paste(text.to_owned()));
                crate::place::repaint(self.generation);
            }
            UiEvent::Wheel(wheel) => self.wheel(wheel),
            _ => {}
        }
    }

    /// The answer to `ctrl-shift-v` comes here, though the page has the
    /// focus.
    fn awaits_paste(&self) -> Option<ClipboardRequest> {
        self.live.try_borrow().ok()?.paste
    }

    /// The wheel scrolls the terminal's history, or goes to its program.
    fn takes_wheel(&self) -> bool {
        true
    }

    fn paint(
        &mut self,
        _render_ctx: &mut dyn anyrender::RenderContext,
        _styles: &blitz_dom::node::ComputedStyles,
        ink: &dyn blitz_dom::node::TextInk,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Arc<Scene> {
        let started = Instant::now();
        let mut scene = Scene::new();
        let mut live = self.live.borrow_mut();
        let colors = self.colors;
        SHAPER.with(|shaper| {
            let mut shaper = shaper.borrow_mut();
            let metrics = shaper.metrics(scale as f32);
            self.cell_width = Some(metrics.cell_width / scale as f32);
            // The pty takes the size of the terminal in view: only a
            // painted grid has one.
            let (cols, rows) = cells(
                (width as f32, height as f32),
                (metrics.cell_width, metrics.row),
            );
            live.resize(cols, rows);
            let typing = live.typing;
            let lines = live.viewport.lines(&live.screen);
            let mut painter = Painter {
                scene: &mut scene,
                shaper: &mut shaper,
                metrics,
                colors,
                scale: scale as f32,
                ink,
            };
            painter.background(width, height);
            for (index, line) in lines.iter().enumerate() {
                let top = index as f32 * metrics.row;
                match *line {
                    VisibleLine::Row { row, cursor } => painter.row(
                        row,
                        top,
                        cursor.map(|col| (col, live.screen.cursor.shape, typing)),
                    ),
                    VisibleLine::Gap(lost) => painter.gap(lost, top),
                }
            }
        });
        live.paint_times.record(started.elapsed());
        Arc::new(scene)
    }
}

/// Cell geometry in device pixels.
#[derive(Clone, Copy, Debug)]
struct Metrics {
    font_size: f32,
    cell_width: f32,
    row: f32,
    /// From the row's top to the baseline.
    baseline: f32,
}

/// A font a glyph is drawn from, with the variation and synthesis Parley
/// chose for it.
struct Face {
    font: FontData,
    coords: Vec<i16>,
    skew: Option<f32>,
    embolden: bool,
}

/// One glyph of a cell's text: its face, and where it sits from the cell's
/// left edge and the baseline.
#[derive(Clone, Copy)]
struct Placed {
    face: u16,
    id: u32,
    x: f32,
    y: f32,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum CellText {
    Char(char),
    /// A character with zero-width ones combined onto it.
    Cluster(String),
}

const BOLD: u8 = 1;
const ITALIC: u8 = 2;

struct Shaper {
    fonts: FontContext,
    layout: LayoutContext<()>,
    faces: Vec<Face>,
    cells: HashMap<(CellText, u8), Rc<[Placed]>>,
    metrics: Option<Metrics>,
}

thread_local! {
    /// The window's one shaper: every terminal shares its fonts and the
    /// shaping of the cells they have shown.
    static SHAPER: RefCell<Shaper> = RefCell::new(Shaper::new());
}

impl Shaper {
    fn new() -> Self {
        let mut fonts = FontContext::new();
        for font in FONTS {
            fonts
                .collection
                .register_fonts(parley::fontique::Blob::new(std::sync::Arc::new(font)), None);
        }
        Self {
            fonts,
            layout: LayoutContext::new(),
            faces: Vec::new(),
            cells: HashMap::new(),
            metrics: None,
        }
    }

    /// The grid's geometry at `scale`; a new scale starts the cell cache
    /// again.
    fn metrics(&mut self, scale: f32) -> Metrics {
        let font_size = FONT_SIZE * scale;
        if let Some(metrics) = self.metrics
            && metrics.font_size == font_size
        {
            return metrics;
        }
        self.cells.clear();
        self.faces.clear();
        let (cell_width, ascent, descent) = self.measure(font_size);
        let row = (ROW * scale).round();
        let metrics = Metrics {
            font_size,
            cell_width,
            row,
            baseline: ((row - (ascent + descent)) / 2.0 + ascent).round(),
        };
        self.metrics = Some(metrics);
        metrics
    }

    /// A cell's width, and the face's ascent and descent, at `font_size`.
    fn measure(&mut self, font_size: f32) -> (f32, f32, f32) {
        let mut builder = self.layout.ranged_builder(&mut self.fonts, "0", 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::from(FAMILY)));
        builder.push_default(StyleProperty::FontSize(font_size));
        let mut layout = builder.build("0");
        layout.break_all_lines(None);
        let line = layout.lines().next().expect("a line of one character");
        let run = line
            .items()
            .find_map(|item| match item {
                parley::PositionedLayoutItem::GlyphRun(run) => Some(run),
                _ => None,
            })
            .expect("the terminal font has a 0");
        let font = run.run().font_metrics();
        (run.advance(), font.ascent, font.descent)
    }

    /// A cell's glyphs, shaped once.
    fn cell(&mut self, text: CellText, style: u8) -> Rc<[Placed]> {
        if let Some(placed) = self.cells.get(&(text.clone(), style)) {
            return placed.clone();
        }
        let placed: Rc<[Placed]> = self.shape(&text, style).into();
        self.cells.insert((text, style), placed.clone());
        placed
    }

    fn shape(&mut self, text: &CellText, style: u8) -> Vec<Placed> {
        let font_size = self.metrics.expect("metrics come first").font_size;
        let mut buffer = [0; 4];
        let text = match text {
            CellText::Char(c) => &*c.encode_utf8(&mut buffer),
            CellText::Cluster(text) => text.as_str(),
        };
        let mut builder = self.layout.ranged_builder(&mut self.fonts, text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::from(FAMILY)));
        builder.push_default(StyleProperty::FontSize(font_size));
        if style & BOLD != 0 {
            builder.push_default(StyleProperty::FontWeight(FontWeight::BOLD));
        }
        if style & ITALIC != 0 {
            builder.push_default(StyleProperty::FontStyle(FontStyle::Italic));
        }
        let mut layout = builder.build(text);
        layout.break_all_lines(None);
        let mut placed = Vec::new();
        for line in layout.lines() {
            let baseline = line.metrics().baseline;
            for item in line.items() {
                let parley::PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                    continue;
                };
                let run = glyph_run.run();
                let coords = run
                    .normalized_coords()
                    .iter()
                    .map(|coord| coord.to_bits())
                    .collect();
                let face = self.face(run.font(), coords, run.synthesis());
                placed.extend(glyph_run.positioned_glyphs().map(|glyph| Placed {
                    face,
                    id: glyph.id,
                    x: glyph.x,
                    y: glyph.y - baseline,
                }));
            }
        }
        placed
    }

    fn face(
        &mut self,
        font: &FontData,
        coords: Vec<i16>,
        synthesis: parley::fontique::Synthesis,
    ) -> u16 {
        let skew = synthesis.skew();
        let embolden = synthesis.embolden();
        if let Some(index) = self.faces.iter().position(|face| {
            face.font.data.id() == font.data.id()
                && face.font.index == font.index
                && face.coords == coords
                && face.skew == skew
                && face.embolden == embolden
        }) {
            return index as u16;
        }
        self.faces.push(Face {
            font: font.clone(),
            coords,
            skew,
            embolden,
        });
        (self.faces.len() - 1) as u16
    }
}

/// A cell's colours and attributes as painted.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    fg: Color,
    /// `None` on the surface's own background.
    bg: Option<Color>,
    style: u8,
    underline: bool,
    strikeout: bool,
    hidden: bool,
}

impl Look {
    fn of(cell: &TermCell, colors: &TerminalColors) -> Self {
        let flags = cell.flags;
        let mut fg = colors.fg(cell.fg);
        let mut bg = colors.bg(cell.bg);
        if flags & TermCellFlags::INVERSE != 0 {
            let old = fg;
            fg = bg.unwrap_or(colors.background);
            bg = Some(old);
        }
        if flags & TermCellFlags::DIM != 0 {
            fg = fg.multiply_alpha(0.7);
        }
        let mut style = 0;
        if flags & TermCellFlags::BOLD != 0 {
            style |= BOLD;
        }
        if flags & TermCellFlags::ITALIC != 0 {
            style |= ITALIC;
        }
        Self {
            fg,
            bg,
            style,
            underline: flags & TermCellFlags::UNDERLINE != 0,
            strikeout: flags & TermCellFlags::STRIKEOUT != 0,
            hidden: flags & TermCellFlags::HIDDEN != 0,
        }
    }
}

struct Painter<'a> {
    scene: &'a mut Scene,
    shaper: &'a mut Shaper,
    metrics: Metrics,
    colors: &'a TerminalColors,
    scale: f32,
    /// How the document draws its glyphs, which the grid's take too so
    /// that they weigh as the window's text does.
    ink: &'a dyn blitz_dom::node::TextInk,
}

/// Glyphs of one face and colour, drawn in one call.
struct Batch {
    face: u16,
    color: Color,
    glyphs: Vec<Glyph>,
}

impl Painter<'_> {
    fn background(&mut self, width: u32, height: u32) {
        self.scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            self.colors.background,
            None,
            &Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
            AntiAliasing::Disabled,
        );
    }

    /// Paints columns `start..end` of a row in `color`.
    fn cells(&mut self, color: Color, start: usize, end: usize, top: f32) {
        let cw = self.metrics.cell_width;
        self.rect(
            color,
            start as f32 * cw,
            top,
            end as f32 * cw,
            top + self.metrics.row,
        );
    }

    fn rect(&mut self, color: Color, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            color,
            None,
            &Rect::new(
                f64::from(x0.round()),
                f64::from(y0),
                f64::from(x1.round()),
                f64::from(y1),
            ),
            AntiAliasing::Disabled,
        );
    }

    /// One row; `cursor` is the cursor's column, shape and whether the user
    /// types (a block then, an outline while reading).
    fn row(&mut self, row: &TermRow, top: f32, cursor: Option<(u16, TermCursorShape, bool)>) {
        let cw = self.metrics.cell_width;
        let colors = self.colors;
        let mut batches: Vec<Batch> = Vec::new();
        let mut decorations: Vec<(Color, f32, f32, f32)> = Vec::new();
        // The background run being painted: its colour and its columns.
        let mut run: Option<(Color, usize, usize)> = None;
        let block_at = cursor.and_then(|(col, shape, typing)| {
            (typing && shape == TermCursorShape::Block).then_some(usize::from(col))
        });
        for (column, cell) in row.cells.iter().enumerate() {
            if cell.flags & TermCellFlags::WIDE_SPACER != 0 {
                continue;
            }
            let wide = cell.flags & TermCellFlags::WIDE != 0;
            let span = if wide { 2 } else { 1 };
            let mut look = Look::of(cell, colors);
            if block_at.is_some_and(|col| col == column || (wide && col == column + 1)) {
                look.bg = Some(colors.foreground);
                look.fg = colors.background;
            }
            // A background runs on while its colour holds.
            run = match (run, look.bg) {
                (Some((color, start, end)), Some(bg)) if color == bg && end == column => {
                    Some((color, start, column + span))
                }
                (run, bg) => {
                    if let Some((color, start, end)) = run {
                        self.cells(color, start, end, top);
                    }
                    bg.map(|bg| (bg, column, column + span))
                }
            };
            let x = column as f32 * cw;
            if look.underline {
                decorations.push((
                    look.fg,
                    x,
                    span as f32 * cw,
                    self.metrics.baseline + 2.0 * self.scale,
                ));
            }
            if look.strikeout {
                decorations.push((look.fg, x, span as f32 * cw, self.metrics.baseline * 0.65));
            }
            if look.hidden || (cell.c == ' ' && cell.extra.is_none()) {
                continue;
            }
            let text = match &cell.extra {
                None => CellText::Char(cell.c),
                Some(extra) => CellText::Cluster(format!("{}{extra}", cell.c)),
            };
            for placed in self.shaper.cell(text, look.style).iter() {
                let glyph = Glyph {
                    id: placed.id,
                    x: x + placed.x,
                    y: placed.y,
                };
                match batches
                    .iter_mut()
                    .find(|batch| batch.face == placed.face && batch.color == look.fg)
                {
                    Some(batch) => batch.glyphs.push(glyph),
                    None => batches.push(Batch {
                        face: placed.face,
                        color: look.fg,
                        glyphs: vec![glyph],
                    }),
                }
            }
        }
        if let Some((color, start, end)) = run {
            self.cells(color, start, end, top);
        }
        if let Some((col, shape, typing)) = cursor {
            self.cursor(row, top, usize::from(col), shape, typing);
        }
        let baseline = top + self.metrics.baseline;
        for batch in batches {
            self.glyphs(batch, baseline);
        }
        let thickness = self.scale.round().max(1.0);
        for (color, x, width, y) in decorations {
            self.rect(color, x, top + y, x + width, top + y + thickness);
        }
    }

    /// A cursor that is not the typing block, which [`Self::row`] paints
    /// as an inverted cell. Past the row's end it is a block too.
    fn cursor(
        &mut self,
        row: &TermRow,
        top: f32,
        col: usize,
        shape: TermCursorShape,
        typing: bool,
    ) {
        let Metrics {
            cell_width: cw,
            row: height,
            ..
        } = self.metrics;
        let x = col as f32 * cw;
        let wide = row
            .cells
            .get(col)
            .is_some_and(|cell| cell.flags & TermCellFlags::WIDE != 0);
        let width = if wide { 2.0 * cw } else { cw };
        let color = self.colors.foreground;
        let bar = (2.0 * self.scale).round();
        match (typing, shape) {
            (true, TermCursorShape::Block) if col >= row.cells.len() => {
                self.rect(color, x, top, x + width, top + height)
            }
            (true, TermCursorShape::Block) => {}
            (true, TermCursorShape::Beam) => self.rect(color, x, top, x + bar, top + height),
            (true, TermCursorShape::Underline) => {
                self.rect(color, x, top + height - bar, x + width, top + height)
            }
            // Reading: where the cursor is, without the look of typing.
            (false, _) => self.scene.stroke(
                &Stroke::new(f64::from(self.scale)),
                Affine::IDENTITY,
                color,
                None,
                &Rect::new(
                    f64::from(x.round()) + 0.5 * f64::from(self.scale),
                    f64::from(top) + 0.5 * f64::from(self.scale),
                    f64::from((x + width).round()) - 0.5 * f64::from(self.scale),
                    f64::from(top + height) - 0.5 * f64::from(self.scale),
                ),
                AntiAliasing::Enabled,
            ),
        }
    }

    /// `· · · 120 lines lost · · ·` where old lines were too many to keep.
    fn gap(&mut self, lost: u64, top: f32) {
        let words = format!("· · · {lost} lines lost · · ·");
        let color = self.colors.foreground.multiply_alpha(0.5);
        let cw = self.metrics.cell_width;
        let mut batches: Vec<Batch> = Vec::new();
        for (column, c) in words.chars().enumerate() {
            if c == ' ' {
                continue;
            }
            for placed in self.shaper.cell(CellText::Char(c), 0).iter() {
                let glyph = Glyph {
                    id: placed.id,
                    x: column as f32 * cw + placed.x,
                    y: placed.y,
                };
                match batches.iter_mut().find(|batch| batch.face == placed.face) {
                    Some(batch) => batch.glyphs.push(glyph),
                    None => batches.push(Batch {
                        face: placed.face,
                        color,
                        glyphs: vec![glyph],
                    }),
                }
            }
        }
        for batch in batches {
            self.glyphs(batch, top + self.metrics.baseline);
        }
    }

    fn glyphs(&mut self, batch: Batch, baseline: f32) {
        let face = &self.shaper.faces[usize::from(batch.face)];
        let glyph_transform = face
            .skew
            .map(|angle| Affine::skew(-f64::from(angle.to_radians().tan()), 0.0));
        let transform = Affine::translate((0.0, f64::from(baseline)));
        let synthetic = if face.embolden {
            Vec2::new(f64::from(self.scale) * 0.5, 0.0)
        } else {
            Vec2::ZERO
        };
        let embolden = synthetic
            + self
                .ink
                .embolden(f64::from(self.metrics.font_size), batch.color, transform);
        self.scene.draw_glyphs(
            &face.font,
            self.metrics.font_size,
            self.ink.hint(),
            &face.coords,
            embolden,
            Fill::NonZero,
            &Paint::from(batch.color),
            1.0,
            transform,
            glyph_transform,
            batch.glyphs.into_iter(),
            AntiAliasing::Enabled,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notch_scrolls_three_lines_and_up_is_older() {
        assert_eq!(wheel_lines(&BlitzWheelDelta::Lines(0.0, 1.0)), 3);
        assert_eq!(wheel_lines(&BlitzWheelDelta::Lines(0.0, -2.0)), -6);
        // Pixels count by the row: two rows down is six lines.
        assert_eq!(wheel_lines(&BlitzWheelDelta::Pixels(0.0, -48.0)), -6);
        // A sideways turn scrolls nothing.
        assert_eq!(wheel_lines(&BlitzWheelDelta::Lines(4.0, 0.0)), 0);
    }

    #[test]
    fn the_wheel_is_told_at_the_cell_under_it_inside_the_grid() {
        // 10 px cells on 24 px rows: (35, 50) is column 3, row 2.
        assert_eq!(cell_at((35.0, 50.0), 10.0, (80, 24)), (3, 2));
        // Past the edges, the last cell; above and left, the first.
        assert_eq!(cell_at((5000.0, 5000.0), 10.0, (80, 24)), (79, 23));
        assert_eq!(cell_at((-3.0, -1.0), 10.0, (80, 24)), (0, 0));
    }

    /// Lilex's cells are 600 units of its 1000 a side: 9.3 px at 15.5 px.
    /// A place 100 cells and a little wide by ten rows is dialed so; one
    /// not laid out yet has no size, never the smallest grid.
    #[test]
    fn a_place_fits_the_grid_its_room_holds_and_none_before_layout() {
        assert_eq!(fitting(930.5, 24.0 * 10.0 + 5.0), Some((100, 10)));
        assert_eq!(fitting(929.0, 240.0), Some((99, 10)));
        assert_eq!(fitting(0.0, 0.0), None);
        assert_eq!(fitting(800.0, 0.0), None);
    }
}
