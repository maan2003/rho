use std::time::Duration;

use floem_editor_core::{
    buffer::{Buffer, InvalLines, rope_text::RopeText},
    command::EditCommand,
    cursor::{ColPosition, Cursor, CursorAffinity, CursorMode},
    editor::{Action, EditConf, EditType},
    mode::{Mode, VisualMode},
    register::{Clipboard, Register, RegisterData},
    selection::{SelRegion, Selection},
    word::WordCursor,
    xi_rope::{DeltaElement, Rope, RopeDelta, Transformer},
};
use kurbo::{Point, Rect, Size, Vec2};
use peniko::Color;

use crate::highlight::{HighlightCache, LineSpans, StyledSpan, SyntaxHighlighter};
use crate::layout::{LayoutConfig, LineCache, Metrics, caret_point, col_at_point};
use crate::{
    CaretShape, EditorInput, EditorStyle, ImeInput, Key, KeyInput, Modifiers, PointerButton,
    ScrollDelta, TextContext, Theme,
};
pub use multi_selection::MultiSelectCommand;

mod multi_selection;

/// Lines scrolled per wheel "line" step
const WHEEL_LINES: f64 = 3.0;

/// How long the caret stays visible (or hidden) while blinking
const DEFAULT_CARET_BLINK: Duration = Duration::from_millis(530);

/// How often to scroll while drag-selecting with the pointer outside the editor
const AUTOSCROLL_INTERVAL: Duration = Duration::from_millis(16);

/// What the host should do after the editor handled an input
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EditorResponse {
    /// The editor used the input. If `false`, the host can apply its own default handling
    /// (e.g. scroll an ancestor, or move focus on Tab).
    pub handled: bool,
    /// The editor needs to be repainted
    pub redraw: bool,
    /// The text changed
    pub text_changed: bool,
    /// Put this text on the system clipboard
    pub set_clipboard: Option<String>,
    /// Read the system clipboard and send its text back as [`EditorInput::Paste`]
    pub request_clipboard: bool,
    /// Enable or disable the IME
    pub ime_enabled: Option<bool>,
    /// Where the IME candidate window should be placed (the caret), in editor coordinates
    pub ime_cursor_area: Option<Rect>,
    /// Send [`EditorInput::Timer`] after this delay, replacing any timer requested earlier
    pub timer: Option<Duration>,
}

/// Where a [`Command::Move`] takes each caret
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Movement {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    PageUp,
    PageDown,
    /// Move by this many visual rows, down when positive, keeping the column; a move past
    /// the first or last row stops on it, where [`Movement::Up`] and [`Movement::Down`]
    /// go on to the start or end of the text
    Rows(isize),
    LineStart,
    LineEnd,
    DocStart,
    DocEnd,
}

/// Something the editor does, which a key binding or a host's own keys ask for with
/// [`CodeEditor::run`]
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Move each caret, collapsing its selection
    Move(Movement),
    /// Move each caret, keeping the other end of its selection
    Extend(Movement),
    Edit(EditCommand),
    MultiSelect(MultiSelectCommand),
    SelectAll,
    /// Ask the host for the clipboard ([`EditorResponse::request_clipboard`])
    Paste,
    /// Collapse the selection to its primary caret
    Collapse,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Granularity {
    Char,
    Word,
    Line,
}

/// An in-progress pointer drag selection
#[derive(Clone, Copy, Debug)]
struct Drag {
    granularity: Granularity,
    /// The range selected by the initial click (a word or line for multi-clicks)
    anchor: (usize, usize),
    /// The latest pointer position
    pos: Point,
}

/// A short text drawn over the editor's own, as jump labels are: the letters it covers do not
/// show while it does
#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    /// The byte offset its left edge is drawn at, less `shift`
    pub at: usize,
    pub text: String,
    /// How far left of `at` it starts, in logical pixels
    pub shift: f64,
    /// Its font size, as a share of the editor's
    pub scale: f32,
    pub color: Color,
    /// The byte range of the letters it hides, on `at`'s line
    pub covers: std::ops::Range<usize>,
}

/// A quiet text drawn after the caret as if it were typed there, such as the rest of a
/// completion: it is not part of the text, and the caret stays before it
#[derive(Clone, Debug, PartialEq)]
pub struct Ghost {
    pub text: String,
    pub color: Color,
}

/// How an edit came about, which says what becomes of the host's ranges
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// A new edit: the ranges move with the text, and the history takes the result
    Edit,
    /// Undo and redo: the text goes back to one it had, and so do the ranges
    Undo,
    Redo,
}

/// IME composition text, shown at the primary caret but not yet part of the buffer
#[derive(Clone, Debug)]
pub(crate) struct Preedit {
    pub text: String,
    pub cursor: Option<(usize, usize)>,
}

/// Collects text put on the clipboard by editor-core commands, so it can be returned to the
/// host. Reads go through [`EditorResponse::request_clipboard`] instead, since system
/// clipboards are usually asynchronous.
#[derive(Default)]
struct CapturedClipboard(Option<String>);

impl Clipboard for CapturedClipboard {
    fn get_string(&mut self) -> Option<String> {
        None
    }

    fn put_string(&mut self, s: impl AsRef<str>) {
        self.0 = Some(s.as_ref().to_owned());
    }
}

/// A code editing control
pub struct CodeEditor {
    pub(crate) buffer: Buffer,
    cursor: Cursor,
    register: Register,
    pub(crate) style: EditorStyle,
    pub(crate) theme: Theme,
    pub(crate) cache: LineCache,
    pub(crate) metrics: Metrics,
    /// The style `metrics` were measured for
    measured_style: Option<EditorStyle>,
    pub(crate) size: Size,
    pub(crate) scroll: Vec2,
    pub(crate) focused: bool,
    pub(crate) preedit: Option<Preedit>,
    drag: Option<Drag>,
    caret_blink: Option<Duration>,
    pub(crate) caret_shape: CaretShape,
    /// Whether the caret is in the visible half of its blink cycle
    pub(crate) caret_visible: bool,
    /// The caret was to be brought into view before the editor had a size:
    /// the first use with one does it, unless a scroll came first.
    reveal_caret: bool,
    /// The host's byte offsets ([`CodeEditor::set_marks`]), moved with every edit
    marks: Vec<usize>,
    /// The host's ranges ([`CodeEditor::set_ranges`]): sorted, apart, none empty
    ranges: Vec<std::ops::Range<usize>>,
    /// Each text the edits left since the host first kept a range, with the ranges it had,
    /// and which of them the text is at: undo and redo find theirs here. Empty while the
    /// host keeps none, so an editor that never does pays nothing.
    range_history: Vec<(Rope, Vec<std::ops::Range<usize>>)>,
    range_at: usize,
    /// The text is from before `range_at`: an undo went back past the first text kept.
    range_before: bool,
    /// What the last edit wrote ([`CodeEditor::inserted`])
    inserted: Vec<std::ops::Range<usize>>,
    /// The ghost and the offset of the caret it follows ([`CodeEditor::set_ghost`])
    ghost: Option<(usize, Ghost)>,
    /// Drawn over the text until an edit ([`CodeEditor::set_labels`])
    pub(crate) labels: Vec<Label>,
    /// Each label as painted, worked out once for every paint while it shows: at the first
    /// paint after the labels or the layout settings change
    pub(crate) label_paint: Vec<crate::paint::LabelPaint>,
}

impl CodeEditor {
    pub fn new(text: &str) -> Self {
        Self {
            buffer: Buffer::new(text),
            cursor: Cursor::origin(false),
            register: Register::default(),
            style: EditorStyle::default(),
            theme: Theme::default(),
            cache: LineCache::new(),
            metrics: Metrics {
                line_height: 0.0,
                char_width: 0.0,
                em_width: 0.0,
            },
            measured_style: None,
            size: Size::ZERO,
            scroll: Vec2::ZERO,
            focused: false,
            preedit: None,
            drag: None,
            caret_blink: Some(DEFAULT_CARET_BLINK),
            caret_shape: CaretShape::Bar,
            caret_visible: true,
            reveal_caret: false,
            marks: Vec::new(),
            ranges: Vec::new(),
            range_history: Vec::new(),
            range_at: 0,
            range_before: false,
            inserted: Vec::new(),
            ghost: None,
            labels: Vec::new(),
            label_paint: Vec::new(),
        }
    }

    pub fn rope(&self) -> &Rope {
        self.buffer.text()
    }

    pub fn text(&self) -> String {
        // Sized once and filled chunk by chunk: `to_string` grows it through a formatter
        let rope = self.buffer.text();
        let mut text = String::with_capacity(rope.len());
        for chunk in rope.iter_chunks(..) {
            text.push_str(chunk);
        }
        text
    }

    /// Replaces the whole text, clearing the undo history and selection
    pub fn set_text(&mut self, text: &str) {
        self.set_rope(Rope::from(text));
    }

    /// [`Self::set_text`] with a text already in a rope, which can be built on another thread
    pub fn set_rope(&mut self, text: Rope) {
        self.buffer = Buffer::new(text);
        self.cursor = Cursor::origin(false);
        self.cache.reset(self.buffer.num_lines());
        self.scroll = Vec2::ZERO;
        self.preedit = None;
        self.drag = None;
        let len = self.buffer.len();
        for mark in &mut self.marks {
            *mark = (*mark).min(len);
        }
        self.ranges.clear();
        self.range_history.clear();
        self.inserted.clear();
        self.ghost = None;
        self.set_labels(Vec::new());
    }

    /// Draws `labels` over the text, each hiding the letters it covers, until they are set
    /// again or an edit moves the text from under them
    pub fn set_labels(&mut self, labels: Vec<Label>) {
        self.labels = labels;
        self.label_paint.clear();
    }

    /// The labels [`CodeEditor::set_labels`] drew, while they last
    pub fn labels(&self) -> &[Label] {
        &self.labels
    }

    /// How wide `text` is on one line in the editor's font, in logical pixels
    pub fn text_width(&mut self, cx: &mut TextContext, text: &str) -> f64 {
        self.prepare(cx);
        self.cache.text_layout(cx, text, 1.0, None).full_width() as f64
    }

    /// The byte range of the lines in view, from the start of the first to the end of the last
    /// (before its line ending). Lays them out.
    pub fn visible_range(&mut self, cx: &mut TextContext) -> std::ops::Range<usize> {
        self.prepare(cx);
        let lh = self.metrics.line_height;
        let (first, _) = self.cache.rows().line_at((self.scroll.y / lh) as usize);
        let mut last = first;
        for line in first..=self.buffer.last_line() {
            // Laying a line out may change its height, but not its top
            if self.line_top(line) - self.scroll.y >= self.size.height && line > first {
                break;
            }
            self.cache.line(cx, &self.buffer, line);
            last = line;
        }
        self.buffer.offset_of_line(first)..self.buffer.line_end_offset(last, true)
    }

    /// The offsets [`CodeEditor::set_marks`] kept, each moved by the edits since
    pub fn marks(&self) -> &[usize] {
        &self.marks
    }

    /// Keeps byte offsets in the text for the host, as editors keep positions that outlive
    /// a selection (a list of where edits were, say). Each edit moves them with the text
    /// around them: text written at a mark goes after it, and a mark in text taken away goes
    /// to where that text was. Replacing the whole text clamps them to its end. Offsets past
    /// the end are clamped to it.
    pub fn set_marks(&mut self, marks: Vec<usize>) {
        let len = self.buffer.len();
        self.marks = marks.into_iter().map(|mark| mark.min(len)).collect();
    }

    /// The ranges [`CodeEditor::set_ranges`] kept, as the edits since left them
    pub fn ranges(&self) -> &[std::ops::Range<usize>] {
        &self.ranges
    }

    /// Keeps byte ranges of the text apart for the host, as what was pasted rather than
    /// typed. Each edit moves them with their text: what is taken away leaves them, so they
    /// shrink, split or go, and what is written never joins them, not even inside one, which
    /// it splits. Undo and redo bring back the ranges the text had when it read as it does
    /// again. They are kept as a set of bytes: sorted, apart (ranges that touch merge) and
    /// none empty, clamped to the text. Replacing the whole text drops them.
    pub fn set_ranges(&mut self, ranges: Vec<std::ops::Range<usize>>) {
        let len = self.buffer.len();
        let ranges = ranges
            .into_iter()
            .map(|range| range.start.min(len)..range.end.min(len));
        self.ranges = normalized(ranges.collect());
        if self.range_history.is_empty() && self.ranges.is_empty() {
            return;
        }
        // The text as it is now holds these, for an undo that comes back to it.
        let text = self.buffer.text().clone();
        match self.range_history.get_mut(self.range_at) {
            Some((had, ranges)) if same_text(had, &text) => ranges.clone_from(&self.ranges),
            _ => self.push_ranges(),
        }
    }

    /// The byte ranges the last edit wrote, in the text as it is now: what a paste put in,
    /// for a host that keeps it apart ([`CodeEditor::set_ranges`])
    pub fn inserted(&self) -> &[std::ops::Range<usize>] {
        &self.inserted
    }

    /// Draws `ghost` after the primary caret, until an edit, or while the caret is elsewhere
    /// or more than one; `None` takes it away. It takes no room of its own: a ghost that runs
    /// past the end of a wrapped row is drawn on into the row below.
    pub fn set_ghost(&mut self, ghost: Option<Ghost>) {
        self.ghost = ghost.map(|ghost| (self.caret(), ghost));
    }

    /// The ghost, while it shows ([`CodeEditor::set_ghost`])
    pub fn ghost(&self) -> Option<&Ghost> {
        let (at, ghost) = self.ghost.as_ref()?;
        let selection = self.selection();
        let [region] = selection.regions() else {
            return None;
        };
        (region.is_caret() && region.end == *at && self.preedit.is_none()).then_some(ghost)
    }

    fn push_ranges(&mut self) {
        let entry = (self.buffer.text().clone(), self.ranges.clone());
        self.range_before = false;
        if self.range_history.is_empty() {
            self.range_history.push(entry);
            self.range_at = 0;
            return;
        }
        self.range_history.truncate(self.range_at + 1);
        self.range_history.push(entry);
        self.range_at = self.range_history.len() - 1;
    }

    /// After an edit: the ranges as `step` leaves them, and the history of them
    fn step_ranges(&mut self, step: Step) {
        if self.range_history.is_empty() {
            return;
        }
        let text = self.buffer.text();
        let found = match step {
            Step::Edit => None,
            Step::Undo => (0..self.range_at)
                .rev()
                .find(|&at| same_text(&self.range_history[at].0, text)),
            // From where the text was, which is before `range_at` after an undo past it.
            Step::Redo => (self.range_at + usize::from(!self.range_before)
                ..self.range_history.len())
                .find(|&at| same_text(&self.range_history[at].0, text)),
        };
        match (step, found) {
            (Step::Edit, _) => self.push_ranges(),
            (_, Some(at)) => {
                self.range_at = at;
                self.range_before = false;
                self.ranges.clone_from(&self.range_history[at].1);
            }
            // A text the history never had, from before the host kept a range: as an edit
            // moved them.
            (_, None) => self.range_before = true,
        }
    }

    pub fn style(&self) -> &EditorStyle {
        &self.style
    }

    pub fn set_style(&mut self, style: EditorStyle) {
        self.style = style;
    }

    /// Highlights the text with `highlighter`
    pub fn set_highlighter(&mut self, highlighter: impl SyntaxHighlighter + 'static) {
        let num_lines = self.buffer.num_lines();
        let highlights = HighlightCache::new(highlighter, num_lines);
        self.cache
            .set_highlights(Some(Box::new(highlights)), num_lines);
    }

    /// Styles each line with the spans given for it, `spans[n]` being line `n`'s, in place of a
    /// highlighter: for text whose look comes with it, such as a terminal's colours. An edit drops
    /// the spans of the lines it touches, and [`Self::set_text`] drops them all.
    pub fn set_line_spans(&mut self, spans: Vec<Vec<StyledSpan>>) {
        let num_lines = self.buffer.num_lines();
        self.cache
            .set_highlights(Some(Box::new(LineSpans::new(spans, num_lines))), num_lines);
    }

    /// Stops highlighting the text
    pub fn clear_highlighter(&mut self) {
        self.cache.set_highlights(None, self.buffer.num_lines());
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    /// Sets the size of the editor in logical pixels
    pub fn set_size(&mut self, size: Size) {
        self.size = size;
        self.clamp_scroll();
    }

    pub fn scroll_offset(&self) -> Vec2 {
        self.scroll
    }

    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// Sets how long the caret stays visible (and hidden) while blinking. `None` disables
    /// blinking.
    pub fn set_caret_blink(&mut self, interval: Option<Duration>) {
        self.caret_blink = interval;
        self.caret_visible = true;
    }

    /// Sets how a collapsed caret shows
    pub fn set_caret_shape(&mut self, shape: CaretShape) {
        self.caret_shape = shape;
    }

    /// The selected byte ranges, as `(anchor, caret)` pairs in order through the text
    pub fn selections(&self) -> Vec<(usize, usize)> {
        self.selection()
            .regions()
            .iter()
            .map(|r| (r.start, r.end))
            .collect()
    }

    /// Which of [`CodeEditor::selections`] is the primary one: the one scrolled to, and where
    /// composition text goes
    pub fn primary(&self) -> usize {
        primary_index(&self.selection())
    }

    /// The byte offset of the primary caret
    pub fn caret(&self) -> usize {
        self.selection().get_cursor_offset()
    }

    /// Selects each `(anchor, caret)` byte range, in any order, replacing every selection;
    /// ranges that overlap merge into one. The range at index `primary` becomes the primary
    /// selection, or the one it merged into. Offsets past the end are clamped to it.
    ///
    /// Panics when `primary` is not an index of `selections`.
    pub fn set_selections(
        &mut self,
        cx: &mut TextContext,
        selections: &[(usize, usize)],
        primary: usize,
    ) {
        self.prepare(cx);
        let len = self.buffer.len();
        let region = |&(anchor, caret): &(usize, usize)| {
            SelRegion::new(
                anchor.min(len),
                caret.min(len),
                CursorAffinity::Backward,
                None,
            )
        };
        let mut selection = Selection::new();
        for (index, range) in selections.iter().enumerate() {
            if index != primary {
                selection.add_region(region(range));
            }
        }
        // Added last, so it is the last inserted: editor-core's primary.
        selection.add_region(region(&selections[primary]));
        self.buffer.reset_edit_type();
        self.set_selection(selection);
        self.scroll_to_caret(cx);
    }

    /// Selects from byte offset `anchor` to `caret` (a caret alone when they are equal),
    /// replacing every selection. Offsets past the end are clamped to it.
    pub fn select(&mut self, cx: &mut TextContext, anchor: usize, caret: usize) {
        self.prepare(cx);
        let len = self.buffer.len();
        let (anchor, caret) = (anchor.min(len), caret.min(len));
        self.buffer.reset_edit_type();
        self.set_selection(Selection::region(anchor, caret, CursorAffinity::Backward));
        self.scroll_to_caret(cx);
    }

    /// Replaces each byte range with its text, as one edit that undo takes back whole. The
    /// ranges are in the text as it is, on character boundaries, in any order, and must not
    /// overlap (overlapping ranges panic); the selections move with the text around them.
    pub fn replace(
        &mut self,
        cx: &mut TextContext,
        edits: &[(std::ops::Range<usize>, &str)],
    ) -> EditorResponse {
        self.prepare(cx);
        let mut resp = EditorResponse::default();
        let len = self.buffer.len();
        let edits: Vec<(Selection, &str)> = edits
            .iter()
            .map(|(range, text)| {
                let region = Selection::region(
                    range.start.min(len),
                    range.end.min(len),
                    CursorAffinity::Backward,
                );
                (region, *text)
            })
            .collect();
        self.keeping_primary(|this| {
            let delta = this.buffer.edit(
                edits.iter().map(|(region, text)| (region, *text)),
                EditType::Other,
            );
            this.cursor.apply_delta(&delta.1);
            this.apply_deltas(&[delta], &mut resp, Step::Edit);
        });
        resp.handled = true;
        resp.redraw = true;
        self.scroll_to_caret(cx);
        resp
    }

    /// The height of one row of text, in logical pixels
    pub fn line_height(&mut self, cx: &mut TextContext) -> f64 {
        self.prepare(cx);
        self.metrics.line_height
    }

    /// How many rows the whole text takes at the current size, counting each soft-wrapped
    /// row: the height that shows all of it is `rows * line_height`
    pub fn rows(&mut self, cx: &mut TextContext) -> usize {
        self.prepare(cx);
        for line in 0..self.buffer.num_lines() {
            self.cache.line(cx, &self.buffer, line);
        }
        self.cache.rows().total()
    }

    /// Scrolls to `offset` (clamped to the text)
    pub fn set_scroll_offset(&mut self, offset: Vec2) {
        // An explicit scroll wins over a reveal still waiting for a size.
        self.reveal_caret = false;
        self.scroll = offset;
        self.clamp_scroll();
    }

    pub fn handle_input(&mut self, cx: &mut TextContext, input: EditorInput) -> EditorResponse {
        self.prepare(cx);
        let mut resp = EditorResponse::default();
        // Scrolling doesn't move the caret, so it doesn't restart the blink cycle
        let restarts_blink = !matches!(input, EditorInput::Wheel { .. } | EditorInput::Timer);
        match input {
            EditorInput::Key(key) => self.handle_key(cx, key, &mut resp),
            EditorInput::Ime(ime) => self.handle_ime(cx, ime, &mut resp),
            EditorInput::PointerDown {
                pos,
                button: PointerButton::Primary,
                mods,
                click_count,
            } => self.pointer_down(cx, pos, mods, click_count, &mut resp),
            EditorInput::PointerDown { .. } => {}
            EditorInput::PointerMove { pos } => self.pointer_move(cx, pos, &mut resp),
            EditorInput::PointerUp { .. } => {
                resp.handled = self.drag.take().is_some();
            }
            EditorInput::Wheel { delta } => self.wheel(delta, &mut resp),
            EditorInput::Paste(text) => {
                self.paste(text, &mut resp);
                self.scroll_to_caret(cx);
            }
            EditorInput::Focus(focused) => {
                self.focused = focused;
                if !focused {
                    self.preedit = None;
                    self.drag = None;
                }
                resp.ime_enabled = Some(focused);
                resp.handled = true;
                resp.redraw = true;
            }
            EditorInput::Timer => {
                if !self.autoscroll(cx, &mut resp) {
                    self.blink(&mut resp);
                }
            }
        }
        if self.focused && resp.redraw && restarts_blink {
            resp.ime_cursor_area = Some(self.caret_rect(cx));
            // Show the caret straight away after it moves or the text changes
            self.caret_visible = true;
            resp.timer = self.caret_blink;
        }
        // Start scrolling when a drag selection moves the pointer outside the editor. The timer
        // keeps itself going from there (see `autoscroll`) until the scroll offset stops moving.
        if restarts_blink
            && let Some(drag) = self.drag
            && self.autoscroll_step(drag.pos) != Vec2::ZERO
        {
            resp.timer = Some(AUTOSCROLL_INTERVAL);
        }
        resp
    }

    fn blink(&mut self, resp: &mut EditorResponse) {
        let Some(interval) = self.caret_blink.filter(|_| self.focused) else {
            return;
        };
        // Keep the caret steady while composing or dragging a selection
        self.caret_visible = !self.caret_visible || self.preedit.is_some() || self.drag.is_some();
        resp.handled = true;
        resp.redraw = true;
        resp.timer = Some(interval);
    }

    /// Measures the font and syncs the layout cache with the current style and theme
    pub(crate) fn prepare(&mut self, cx: &mut TextContext) {
        if self.measured_style.as_ref() != Some(&self.style) {
            self.metrics = Metrics::measure(cx, &self.style);
            self.measured_style = Some(self.style.clone());
        }
        // Leave a column free at the right edge for the caret. Wrapping is off until the editor
        // has a size, rather than wrapping at every character.
        let wrap_width = (self.style.soft_wrap && self.size.width > 0.0)
            .then(|| {
                (self.text_area_width() - self.metrics.char_width).max(self.metrics.char_width)
            })
            .map(|width| width as f32);
        let config = LayoutConfig {
            style: self.style.clone(),
            metrics: self.metrics,
            color: self.theme.foreground,
            wrap_width,
        };
        if self.cache.configure(config, self.buffer.num_lines()) {
            self.label_paint.clear();
            self.clamp_scroll();
        }
        // Last, as it needs the cache configured.
        if self.reveal_caret && !self.size.is_zero_area() {
            self.scroll_to_caret(cx);
        }
    }

    pub(crate) fn selection(&self) -> Selection {
        match &self.cursor.mode {
            CursorMode::Insert(selection) => selection.clone(),
            mode => Selection::caret(mode.offset(), mode.affinity()),
        }
    }

    /// Replaces the selection. Unlike `Cursor::set_insert`, this doesn't record the previous
    /// selection in `history_selections`, which would otherwise grow on every caret move.
    fn set_selection(&mut self, selection: Selection) {
        self.cursor.mode = CursorMode::Insert(selection);
    }

    /// Runs `f`, which edits or moves every selection, and keeps the primary selection where
    /// it was among them: editor-core makes the last one primary whenever it builds the
    /// selection anew. When `f` merged selections or added some, editor-core's choice stands.
    fn keeping_primary<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let before = self.selection();
        let out = f(self);
        let after = self.selection();
        let primary = primary_index(&before);
        if after.len() == before.len() && primary_index(&after) != primary {
            self.set_selection(with_primary(&after, primary));
        }
        out
    }

    // --- Geometry

    pub(crate) fn gutter_width(&self) -> f64 {
        if !self.style.show_gutter {
            return 0.0;
        }
        let digits = self.buffer.num_lines().to_string().len().max(2);
        (digits + 3) as f64 * self.metrics.char_width
    }

    /// The x position of column 0 of the text, before scrolling
    pub(crate) fn text_x(&self) -> f64 {
        let margin = if self.style.text_margin {
            self.metrics.char_width
        } else {
            0.0
        };
        self.gutter_width() + margin
    }

    fn text_area_width(&self) -> f64 {
        (self.size.width - self.text_x()).max(0.0)
    }

    // Text coordinates have their origin at the start of the first line, before scrolling.
    // Lines are a whole number of rows tall: more than one when they soft wrap.

    /// The top of `line` in text coordinates
    pub(crate) fn line_top(&self, line: usize) -> f64 {
        self.cache.rows().before(line) as f64 * self.metrics.line_height
    }

    /// The top-left corner of the caret at `offset`, in text coordinates
    fn offset_point(&mut self, cx: &mut TextContext, offset: usize) -> Point {
        let line = self.buffer.line_of_offset(offset);
        let col = offset - self.buffer.offset_of_line(line);
        let point = caret_point(self.cache.line(cx, &self.buffer, line), col);
        Point::new(point.x, self.line_top(line) + point.y)
    }

    /// The row (counting from the top of the text) of the caret at `offset`
    fn offset_row(&mut self, cx: &mut TextContext, offset: usize) -> usize {
        (self.offset_point(cx, offset).y / self.metrics.line_height).round() as usize
    }

    /// The offset closest to a point in text coordinates
    fn offset_at_text_point(&mut self, cx: &mut TextContext, point: Point) -> usize {
        let lh = self.metrics.line_height;
        let (line, row) = self.cache.rows().line_at((point.y.max(0.0) / lh) as usize);
        let line_start = self.buffer.offset_of_line(line);
        let layout = self.cache.line(cx, &self.buffer, line);
        let col = col_at_point(layout, Point::new(point.x, (row as f64 + 0.5) * lh));
        (line_start + col).min(self.buffer.line_end_offset(line, true))
    }

    /// The offset closest to a point in editor coordinates
    fn offset_at_point(&mut self, cx: &mut TextContext, pos: Point) -> usize {
        let point = Point::new(pos.x - self.text_x(), pos.y) + self.scroll;
        self.offset_at_text_point(cx, point)
    }

    /// The primary caret's rectangle in view coordinates, after scrolling: within the
    /// editor's size when the caret is in view. Lays the text out first.
    pub fn caret_rect(&mut self, cx: &mut TextContext) -> Rect {
        self.prepare(cx);
        let offset = self.caret();
        let mut point = self.offset_point(cx, offset);
        if let Some(preedit) = &self.preedit {
            let line = self.buffer.line_of_offset(offset);
            let col = offset - self.buffer.offset_of_line(line);
            let ime_col = col + preedit.cursor.map_or(preedit.text.len(), |c| c.1);
            let text = preedit.text.clone();
            let layout = self
                .cache
                .line_with_preedit(cx, &self.buffer, line, col, &text, None);
            point = caret_point(&layout, ime_col) + Vec2::new(0.0, self.line_top(line));
        }
        let origin = Point::new(self.text_x() + point.x, point.y) - self.scroll;
        Rect::from_origin_size(origin, Size::new(1.0, self.metrics.line_height))
    }

    fn page_rows(&self) -> usize {
        ((self.size.height / self.metrics.line_height) as usize)
            .saturating_sub(1)
            .max(1)
    }

    // --- Scrolling

    fn max_scroll(&self) -> Vec2 {
        let lh = self.metrics.line_height;
        // Allow scrolling the last row to the top of the viewport
        let y = self.cache.rows().total().saturating_sub(1) as f64 * lh;
        let x = if self.style.soft_wrap {
            0.0
        } else {
            let content_width = self.cache.max_width() + 2.0 * self.metrics.char_width;
            (content_width - self.text_area_width()).max(0.0)
        };
        Vec2::new(x, y)
    }

    fn clamp_scroll(&mut self) {
        let max = self.max_scroll();
        self.scroll.x = self.scroll.x.clamp(0.0, max.x);
        self.scroll.y = self.scroll.y.clamp(0.0, max.y);
    }

    fn scroll_to_offset(&mut self, cx: &mut TextContext, offset: usize) {
        // Without a size nothing is in view, and any scroll would be a
        // guess: the caret is brought into view once there is one.
        if self.size.is_zero_area() {
            self.reveal_caret = true;
            return;
        }
        self.reveal_caret = false;
        let lh = self.metrics.line_height;
        let Point { x, y: top } = self.offset_point(cx, offset);
        if top < self.scroll.y {
            self.scroll.y = top;
        } else if top + lh > self.scroll.y + self.size.height {
            self.scroll.y = top + lh - self.size.height;
        }

        let margin = 2.0 * self.metrics.char_width;
        let width = self.text_area_width();
        if x - margin < self.scroll.x {
            self.scroll.x = x - margin;
        } else if x + margin > self.scroll.x + width {
            self.scroll.x = x + margin - width;
        }
        self.clamp_scroll();
    }

    fn scroll_to_caret(&mut self, cx: &mut TextContext) {
        self.scroll_to_offset(cx, self.caret());
    }

    fn wheel(&mut self, delta: ScrollDelta, resp: &mut EditorResponse) {
        let (dx, dy) = match delta {
            ScrollDelta::Lines(x, y) => (
                x * WHEEL_LINES * self.metrics.char_width,
                y * WHEEL_LINES * self.metrics.line_height,
            ),
            ScrollDelta::Pixels(x, y) => (x, y),
        };
        let before = self.scroll;
        self.reveal_caret = false;
        self.scroll -= Vec2::new(dx, dy);
        self.clamp_scroll();
        resp.handled = self.scroll != before;
        resp.redraw = resp.handled;
    }

    // --- Editing

    fn edit_conf(&self) -> EditConf<'static> {
        EditConf {
            comment_token: "//",
            modal: false,
            smart_tab: true,
            keep_indent: true,
            auto_indent: true,
        }
    }

    fn apply_deltas(
        &mut self,
        deltas: &[(Rope, RopeDelta, InvalLines)],
        resp: &mut EditorResponse,
        step: Step,
    ) {
        let num_lines = self.buffer.num_lines();
        let mut inserted = Vec::new();
        for (_, delta, inval) in deltas {
            self.cache.invalidate(inval, num_lines);
            let mut moved = Transformer::new(delta);
            for mark in &mut self.marks {
                *mark = moved.transform(*mark, false);
            }
            self.ranges = carried(&self.ranges, delta);
            inserted = carried(&inserted, delta);
            inserted.extend(written(delta));
            inserted = normalized(inserted);
        }
        if !deltas.is_empty() {
            // Earlier selections refer to offsets in the old text, and so do labels
            self.cursor.history_selections.clear();
            self.set_labels(Vec::new());
            self.ghost = None;
            self.inserted = inserted;
            self.step_ranges(step);
            resp.text_changed = true;
        }
    }

    fn run_command(&mut self, cmd: EditCommand, resp: &mut EditorResponse) {
        // Undo and redo bring back the selection the history holds, its primary too.
        if matches!(cmd, EditCommand::Undo | EditCommand::Redo) {
            return self.run_on_selections(cmd, resp);
        }
        self.keeping_primary(|this| this.run_on_selections(cmd, resp))
    }

    fn run_on_selections(&mut self, cmd: EditCommand, resp: &mut EditorResponse) {
        let mut clipboard = CapturedClipboard::default();
        let conf = self.edit_conf();
        let deltas = Action::do_edit(
            &mut self.cursor,
            &mut self.buffer,
            &cmd,
            &mut clipboard,
            &mut self.register,
            conf,
        );
        let step = match cmd {
            EditCommand::Undo => Step::Undo,
            EditCommand::Redo => Step::Redo,
            _ => Step::Edit,
        };
        self.apply_deltas(&deltas, resp, step);
        resp.set_clipboard = clipboard.0;
    }

    fn insert(&mut self, text: &str, resp: &mut EditorResponse) {
        self.keeping_primary(|this| {
            let deltas = Action::insert(
                &mut this.cursor,
                &mut this.buffer,
                text,
                &|buffer, c, offset| WordCursor::new(buffer.text(), offset).previous_unmatched(c),
                false,
                false,
            );
            this.apply_deltas(&deltas, resp, Step::Edit);
        })
    }

    fn paste(&mut self, content: String, resp: &mut EditorResponse) {
        self.keeping_primary(|this| {
            let mode = if content.ends_with('\n') {
                VisualMode::Linewise
            } else {
                VisualMode::Normal
            };
            let data = RegisterData { content, mode };
            let deltas = Action::do_paste(&mut this.cursor, &mut this.buffer, &data);
            this.apply_deltas(&deltas, resp, Step::Edit);
            resp.handled = true;
            resp.redraw = true;
        })
    }

    fn selection_spans_lines(&self) -> bool {
        self.selection().regions().iter().any(|r| {
            !r.is_caret()
                && self.buffer.line_of_offset(r.min()) != self.buffer.line_of_offset(r.max())
        })
    }

    // --- Keyboard

    fn key_action(&self, key: &Key, mods: Modifiers) -> Option<Command> {
        use Command::{Edit, Move, MultiSelect};
        use Movement::*;
        let mac = cfg!(target_os = "macos");
        let primary = if mac { mods.meta } else { mods.ctrl };
        let word = if mac { mods.alt } else { mods.ctrl };
        Some(match key {
            Key::ArrowUp if primary && mods.alt => MultiSelect(MultiSelectCommand::CursorAbove),
            Key::ArrowDown if primary && mods.alt => MultiSelect(MultiSelectCommand::CursorBelow),
            Key::ArrowLeft if mac && mods.meta => Move(LineStart),
            Key::ArrowLeft if word => Move(WordLeft),
            Key::ArrowLeft => Move(Left),
            Key::ArrowRight if mac && mods.meta => Move(LineEnd),
            Key::ArrowRight if word => Move(WordRight),
            Key::ArrowRight => Move(Right),
            Key::ArrowUp if mac && mods.meta => Move(DocStart),
            Key::ArrowUp if mods.alt => Edit(EditCommand::MoveLineUp),
            Key::ArrowUp => Move(Up),
            Key::ArrowDown if mac && mods.meta => Move(DocEnd),
            Key::ArrowDown if mods.alt => Edit(EditCommand::MoveLineDown),
            Key::ArrowDown => Move(Down),
            Key::Home if mods.ctrl => Move(DocStart),
            Key::Home => Move(LineStart),
            Key::End if mods.ctrl => Move(DocEnd),
            Key::End => Move(LineEnd),
            Key::PageUp => Move(PageUp),
            Key::PageDown => Move(PageDown),
            Key::Backspace if mac && mods.meta => Edit(EditCommand::DeleteToBeginningOfLine),
            Key::Backspace if word => Edit(EditCommand::DeleteWordBackward),
            Key::Backspace => Edit(EditCommand::DeleteBackward),
            Key::Delete if word => Edit(EditCommand::DeleteWordForward),
            Key::Delete => Edit(EditCommand::DeleteForward),
            Key::Enter => Edit(EditCommand::InsertNewLine),
            Key::Tab if mods.shift => Edit(EditCommand::OutdentLine),
            Key::Tab if self.selection_spans_lines() => Edit(EditCommand::IndentLine),
            Key::Tab => Edit(EditCommand::InsertTab),
            Key::Escape => Command::Collapse,
            Key::Character(c) if primary => match c.to_lowercase().as_str() {
                "z" if mods.shift => Edit(EditCommand::Redo),
                "z" => Edit(EditCommand::Undo),
                "y" if !mac => Edit(EditCommand::Redo),
                "a" => Command::SelectAll,
                "c" => Edit(EditCommand::ClipboardCopy),
                "x" => Edit(EditCommand::ClipboardCut),
                "v" => Command::Paste,
                "d" => MultiSelect(MultiSelectCommand::SelectNextOccurrence),
                "l" if mods.shift => MultiSelect(MultiSelectCommand::SelectAllOccurrences),
                "l" => MultiSelect(MultiSelectCommand::SelectLine),
                "u" => MultiSelect(MultiSelectCommand::Undo),
                _ => return None,
            },
            // Emacs-style line navigation, as in other macOS text views
            Key::Character(c) if mac && mods.ctrl => match c.to_lowercase().as_str() {
                "a" => Move(LineStart),
                "e" => Move(LineEnd),
                _ => return None,
            },
            _ => return None,
        })
    }

    fn handle_key(&mut self, cx: &mut TextContext, input: KeyInput, resp: &mut EditorResponse) {
        let KeyInput { key, mods, text } = input;
        match self.key_action(&key, mods) {
            Some(Command::Move(movement)) if mods.shift => {
                self.apply_command(cx, Command::Extend(movement), resp)
            }
            Some(command) => self.apply_command(cx, command, resp),
            None => {
                // Ctrl+Alt is AltGr on Windows, which produces text
                let is_shortcut = mods.meta || (mods.ctrl && !mods.alt);
                match text {
                    Some(text)
                        if !is_shortcut
                            && self.preedit.is_none()
                            && !text.is_empty()
                            && !text.chars().any(char::is_control) =>
                    {
                        self.insert(&text, resp)
                    }
                    _ => return,
                }
            }
        }
        resp.handled = true;
        resp.redraw = true;
        self.scroll_to_caret(cx);
    }

    /// Runs `command` as its key binding would, without a key
    pub fn run(&mut self, cx: &mut TextContext, command: Command) -> EditorResponse {
        self.prepare(cx);
        let mut resp = EditorResponse::default();
        self.apply_command(cx, command, &mut resp);
        resp.handled = true;
        resp.redraw = true;
        self.scroll_to_caret(cx);
        if self.focused {
            resp.ime_cursor_area = Some(self.caret_rect(cx));
            self.caret_visible = true;
            resp.timer = self.caret_blink;
        }
        resp
    }

    fn apply_command(&mut self, cx: &mut TextContext, command: Command, resp: &mut EditorResponse) {
        match command {
            Command::Move(movement) => self.move_selection(cx, movement, false),
            Command::Extend(movement) => self.move_selection(cx, movement, true),
            Command::Edit(cmd) => self.run_command(cmd, resp),
            Command::MultiSelect(cmd) => self.multi_select(cx, cmd),
            Command::SelectAll => {
                self.set_selection(Selection::region(
                    0,
                    self.buffer.len(),
                    CursorAffinity::Backward,
                ));
            }
            Command::Paste => resp.request_clipboard = true,
            Command::Collapse => {
                let selection = self.selection();
                if selection.len() <= 1 && selection.is_caret() {
                    return;
                }
                let caret = selection.get_cursor_offset();
                self.set_selection(Selection::caret(caret, selection.get_cursor_affinity()));
            }
        }
    }

    fn move_selection(&mut self, cx: &mut TextContext, movement: Movement, extend: bool) {
        self.keeping_primary(|this| {
            this.buffer.reset_edit_type();
            let selection = this.selection();
            let mut new_selection = Selection::new();
            for region in selection.regions() {
                new_selection.add_region(this.move_region(cx, region, movement, extend));
            }
            this.set_selection(new_selection);
        })
    }

    fn move_region(
        &mut self,
        cx: &mut TextContext,
        region: &SelRegion,
        movement: Movement,
        extend: bool,
    ) -> SelRegion {
        // Without shift, Left/Right collapse a selection to its start/end
        if !extend && !region.is_caret() {
            match movement {
                Movement::Left => return SelRegion::caret(region.min(), region.affinity),
                Movement::Right => return SelRegion::caret(region.max(), region.affinity),
                _ => {}
            }
        }

        let offset = region.end;
        let line = self.buffer.line_of_offset(offset);
        let mut horiz = None;
        let end = match movement {
            Movement::Left => self.buffer.move_left(offset, Mode::Insert, 1),
            Movement::Right => self.buffer.move_right(offset, Mode::Insert, 1),
            Movement::WordLeft => self.buffer.move_n_words_backward(offset, 1, Mode::Insert),
            Movement::WordRight => self.buffer.move_n_wordends_forward(offset, 1, true),
            Movement::LineStart => {
                // Toggle between the first non-blank character and the start of the line
                let first = self.buffer.first_non_blank_character_on_line(line);
                if offset == first {
                    self.buffer.offset_of_line(line)
                } else {
                    first
                }
            }
            Movement::LineEnd => self.buffer.line_end_offset(line, true),
            Movement::DocStart => 0,
            Movement::DocEnd => self.buffer.len(),
            Movement::Up
            | Movement::Down
            | Movement::PageUp
            | Movement::PageDown
            | Movement::Rows(_) => {
                // Move by visual rows, so the caret steps through wrapped lines
                let point = self.offset_point(cx, offset);
                let x = match region.horiz {
                    Some(ColPosition::Col(x)) => x,
                    _ => point.x,
                };
                horiz = Some(ColPosition::Col(x));
                let delta = match movement {
                    Movement::Up => -1,
                    Movement::Down => 1,
                    Movement::PageUp => -(self.page_rows() as isize),
                    Movement::Rows(rows) => rows,
                    _ => self.page_rows() as isize,
                };
                let lh = self.metrics.line_height;
                let mut target = (point.y / lh).round() as isize + delta;
                if let Movement::Rows(_) = movement {
                    let last = self.cache.rows().total().saturating_sub(1) as isize;
                    target = target.clamp(0, last);
                }
                if target < 0 {
                    0
                } else if target as usize >= self.cache.rows().total() {
                    self.buffer.len()
                } else {
                    self.offset_at_text_point(cx, Point::new(x, target as f64 * lh))
                }
            }
        };
        let start = if extend { region.start } else { end };
        SelRegion::new(start, end, region.affinity, horiz)
    }

    // --- Pointer

    fn granular_range(&self, offset: usize, granularity: Granularity) -> (usize, usize) {
        match granularity {
            Granularity::Char => (offset, offset),
            Granularity::Word => self.buffer.select_word(offset),
            Granularity::Line => {
                let line = self.buffer.line_of_offset(offset);
                (
                    self.buffer.offset_of_line(line),
                    self.buffer.offset_of_line(line + 1),
                )
            }
        }
    }

    fn pointer_down(
        &mut self,
        cx: &mut TextContext,
        pos: Point,
        mods: Modifiers,
        click_count: u8,
        resp: &mut EditorResponse,
    ) {
        self.buffer.reset_edit_type();
        let offset = self.offset_at_point(cx, pos);
        let granularity = match click_count {
            // Clicking line numbers selects whole lines
            _ if pos.x < self.gutter_width() => Granularity::Line,
            0 | 1 => Granularity::Char,
            2 => Granularity::Word,
            _ => Granularity::Line,
        };
        let (start, end) = self.granular_range(offset, granularity);
        let mut selection = self.selection();
        let affinity = selection.get_cursor_affinity();
        let anchor = if mods.shift && granularity == Granularity::Char {
            let anchor = selection.last_inserted().map_or(offset, |r| r.start);
            selection.replace_last_inserted_region(SelRegion::new(anchor, offset, affinity, None));
            (anchor, anchor)
        } else if mods.alt {
            selection.add_region(SelRegion::new(start, end, affinity, None));
            (start, end)
        } else {
            selection = Selection::region(start, end, affinity);
            (start, end)
        };
        self.set_selection(selection);
        self.drag = Some(Drag {
            granularity,
            anchor,
            pos,
        });
        resp.handled = true;
        resp.redraw = true;
    }

    fn pointer_move(&mut self, cx: &mut TextContext, pos: Point, resp: &mut EditorResponse) {
        let Some(drag) = &mut self.drag else {
            return;
        };
        drag.pos = pos;
        self.extend_drag(cx);
        resp.handled = true;
        resp.redraw = true;
    }

    /// Moves the end of the dragged selection to the pointer
    fn extend_drag(&mut self, cx: &mut TextContext) {
        let Some(drag) = self.drag else {
            return;
        };
        let offset = self.offset_at_point(cx, drag.pos);
        let (start, end) = self.granular_range(offset, drag.granularity);
        let (anchor, focus) = if start < drag.anchor.0 {
            (drag.anchor.1, start)
        } else {
            (drag.anchor.0, end.max(drag.anchor.1))
        };
        let mut selection = self.selection();
        let affinity = selection.get_cursor_affinity();
        selection.replace_last_inserted_region(SelRegion::new(anchor, focus, affinity, None));
        self.set_selection(selection);
    }

    /// How far to scroll per [`AUTOSCROLL_INTERVAL`] while drag-selecting with the pointer at
    /// `pos`: faster the further the pointer is outside the text area
    fn autoscroll_step(&self, pos: Point) -> Vec2 {
        let max = 4.0 * self.metrics.line_height;
        let speed = |overshoot: f64| (overshoot / 2.0).clamp(1.0, max);
        let axis = |pos: f64, min: f64, max: f64| {
            if pos < min {
                -speed(min - pos)
            } else if pos > max {
                speed(pos - max)
            } else {
                0.0
            }
        };
        Vec2::new(
            axis(pos.x, self.gutter_width(), self.size.width),
            axis(pos.y, 0.0, self.size.height),
        )
    }

    /// Scrolls towards the pointer during a drag selection. Returns whether it scrolled.
    fn autoscroll(&mut self, cx: &mut TextContext, resp: &mut EditorResponse) -> bool {
        let Some(drag) = self.drag else {
            return false;
        };
        let before = self.scroll;
        self.scroll += self.autoscroll_step(drag.pos);
        self.clamp_scroll();
        if self.scroll == before {
            return false;
        }
        self.extend_drag(cx);
        resp.handled = true;
        resp.redraw = true;
        resp.timer = Some(AUTOSCROLL_INTERVAL);
        true
    }

    // --- IME

    fn handle_ime(&mut self, cx: &mut TextContext, ime: ImeInput, resp: &mut EditorResponse) {
        match ime {
            ImeInput::Enabled => {}
            ImeInput::Disabled => self.preedit = None,
            ImeInput::Preedit { text, cursor } => {
                self.preedit = (!text.is_empty()).then_some(Preedit { text, cursor });
            }
            ImeInput::Commit(text) => {
                self.preedit = None;
                self.insert(&text, resp);
            }
            ImeInput::DeleteSurrounding {
                before_bytes,
                after_bytes,
            } => {
                let caret = self.caret();
                let start = caret.saturating_sub(before_bytes);
                let end = (caret + after_bytes).min(self.buffer.len());
                let selection = Selection::region(start, end, CursorAffinity::Backward);
                let delta = self.buffer.edit([(&selection, "")], EditType::Delete);
                self.apply_deltas(&[delta], resp, Step::Edit);
                self.set_selection(Selection::caret(start, CursorAffinity::Backward));
            }
        }
        resp.handled = true;
        resp.redraw = true;
        self.scroll_to_caret(cx);
    }
}

/// `ranges` as a set of bytes: sorted, apart, none empty
fn normalized(mut ranges: Vec<std::ops::Range<usize>>) -> Vec<std::ops::Range<usize>> {
    ranges.retain(|range| range.start < range.end);
    ranges.sort_by_key(|range| range.start);
    let mut out: Vec<std::ops::Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match out.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => out.push(range),
        }
    }
    out
}

/// What of `ranges` the text `delta` makes keeps, where it lands: nothing it writes joins
/// them
fn carried(ranges: &[std::ops::Range<usize>], delta: &RopeDelta) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    for element in &delta.els {
        match element {
            DeltaElement::Copy(start, end) => {
                for range in ranges {
                    let (from, to) = (range.start.max(*start), range.end.min(*end));
                    if from < to {
                        out.push(at + from - start..at + to - start);
                    }
                }
                at += end - start;
            }
            DeltaElement::Insert(text) => at += text.len(),
        }
    }
    normalized(out)
}

/// The ranges `delta` writes, in the text it makes
fn written(delta: &RopeDelta) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    for element in &delta.els {
        match element {
            DeltaElement::Copy(start, end) => at += end - start,
            DeltaElement::Insert(text) => {
                out.push(at..at + text.len());
                at += text.len();
            }
        }
    }
    out
}

/// Whether two ropes hold the same text
fn same_text(a: &Rope, b: &Rope) -> bool {
    a.len() == b.len() && a.slice_to_cow(..) == b.slice_to_cow(..)
}

/// The index of editor-core's primary selection, the last inserted, among its selections
fn primary_index(selection: &Selection) -> usize {
    selection
        .last_inserted()
        .and_then(|last| {
            selection
                .regions()
                .iter()
                .position(|region| std::ptr::eq(region, last))
        })
        .unwrap_or(0)
}

/// `selection` with the selection at `primary` as its primary one
fn with_primary(selection: &Selection, primary: usize) -> Selection {
    let regions = selection.regions();
    let mut out = Selection::new();
    for (index, region) in regions.iter().enumerate() {
        if index != primary {
            out.add_region(*region);
        }
    }
    if let Some(region) = regions.get(primary) {
        out.add_region(*region);
    }
    out
}

#[cfg(test)]
mod tests;
