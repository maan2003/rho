//! The text editor rho-gui types in: a note, the thread draft, the
//! prompt line.
//!
//! The text, selections, undo, IME composition and soft wrap are
//! [`parley_code_editor`]'s; this crate puts it in the page as a Blitz
//! custom widget (an `<object>` element) and gives it rho's keys. Its
//! font, size, weight, slant, line height, colour and caret colour are the
//! CSS of that element, so a draft is `color: var(--marked)` and a private
//! reply is `font-style: italic`, as any other text on the page. It wraps
//! at the element's width: give it `max-width: 80ch` for the prose
//! measure.
//!
//! The editor has no `onkeydown` of its own: the frame's root takes every
//! key first (`rho_gui_frame::keys`). In `INS` the element holds the DOM
//! focus and a key the screen passes reaches the widget as its default
//! action: typing, `ctrl-z`, `ctrl-shift-z`, word moves on `ctrl-arrow`,
//! selection on `shift`, and rho-gui's insert keys: `ctrl-c` back to
//! `NOR`, `ctrl-v` the next key as it is, `ctrl-shift-v` and
//! `shift-insert` paste, `ctrl-w` and `ctrl-u` delete back, and `ctrl-x`
//! nothing. In `NOR` the frame holds the focus, and the screen hands the
//! editor its keys with [`TextEditor::normal_key`].
//! The prompt's line ([`PromptLine`]) never takes the focus: the frame
//! hands it every key, and the focus stays on the screen under the
//! prompt.
//!
//! ```ignore
//! let editor = use_editor(|| Options::new(text, Height::Content));
//! rsx! { Editor { editor, caret: true, class: "draft" } }
//! ```

mod keys;
mod line;
mod look;
mod registers;
mod widget;

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

pub use blitz_traits::events::ClipboardImage;
use blitz_traits::shell::ShellProvider;
use dioxus_native::CustomWidgetAttr;
use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::{ModifiersInteraction as _, *};
use futures::StreamExt as _;
pub use keys::NormalKey;
pub use line::{PromptLine, use_prompt_line};
use parley_code_editor::Ghost;
pub use parley_code_editor::{
    Command, EditCommand, Movement, Rope, SpanStyle, StyledSpan, SyntaxHighlighter,
};
pub use registers::{Kept, Register, Registers, use_registers};
use rho_gui_frame::search::{self, Found};
use rho_gui_frame::{Frame, Next, Prompt};
use widget::{Ask, Core, EditorWidget};

/// How tall the editor is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Height {
    /// As tall as its text, a row at the least: it grows as the text
    /// wraps (the thread draft).
    Content,
    /// As tall as the element's own CSS makes it; it scrolls its text to
    /// keep the caret in view (a note).
    Fill,
    /// One row that never wraps and scrolls sideways (the prompt line).
    Line,
}

/// What an editor starts with.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub text: String,
    pub height: Height,
    /// Whether the wrapped rows of a list item or quote hang under the
    /// words after its marker (`design.Message`).
    pub hanging_indent: bool,
    /// The text is to read, not to write: a terminal's scrollback. Nothing
    /// types into it, and in `NOR` the keys that write start nothing but
    /// [`NormalKey::Insert`] for `i`, `a`, `I` and `A`.
    pub read_only: bool,
    /// The caret's row is shaded across the editor, as the reading views
    /// of rho-gui did: a terminal's copy in `NOR`.
    pub current_line: bool,
    /// The editor never takes the focus: the frame hands it its keys, so
    /// the focus stays where the screen had it. Its caret is the bar of
    /// writing all the same: the prompt's line ([`PromptLine`]).
    pub unfocused: bool,
}

impl Options {
    pub fn new(text: impl Into<String>, height: Height) -> Self {
        Self {
            text: text.into(),
            height,
            hanging_indent: height != Height::Line,
            read_only: false,
            current_line: false,
            unfocused: false,
        }
    }

    /// The same, to read only.
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    /// The same, shading the caret's row.
    pub fn current_line(mut self) -> Self {
        self.current_line = true;
        self
    }
}

/// How [`line_spans`] marks a stretch of the words: `Marked` for a
/// `:token` that acts, `design.marked` with `design.emphasis` weight, as
/// the user's own words around it are `design.marked` too; `Attention`
/// for one that does not act (`design.attention`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    Marked,
    Attention,
}

/// The spans [`TextEditor::set_line_spans`] takes for `text`, a list for
/// each of its lines, colouring each byte range in `marks` with its ink.
/// A range across lines is coloured on each of them.
pub fn line_spans(text: &str, marks: &[(Range<usize>, Ink)]) -> Vec<Vec<StyledSpan>> {
    let mut lines: Vec<Vec<StyledSpan>> = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        let end = start + line.len();
        let spans = marks
            .iter()
            .filter(|(range, _)| range.start < end && range.end > start)
            .map(|(range, ink)| StyledSpan {
                range: range.start.max(start) - start..range.end.min(end) - start,
                style: SpanStyle {
                    foreground: Some(look::ink(*ink)),
                    bold: *ink == Ink::Marked,
                    ..SpanStyle::default()
                },
            });
        lines.push(spans.collect());
        start = end + 1;
    }
    lines
}

/// One editor, as the screen that shows it holds it. Cheap to copy.
#[derive(Clone, Copy, PartialEq)]
pub struct TextEditor {
    core: CopyValue<Rc<RefCell<Core>>>,
    /// Bumped on every change of the text, from the widget or the API.
    version: Signal<u64>,
    /// How tall the text is, for [`Height::Content`]; 0 until first laid
    /// out.
    height: Signal<f64>,
    mounted: Signal<Option<Rc<MountedData>>>,
    /// [`TextEditor::focus`] was asked before the element mounted.
    focus_on_mount: Signal<bool>,
    /// `v` is on in `NOR`: motions move the head alone.
    extending: Signal<bool>,
    /// The window it is in, which asks what `/` finds and says what was
    /// found; none outside one, where `/` is not the editor's.
    frame: CopyValue<Option<Frame>>,
    /// What `/`, `?` or `*` last searched for, which `n` and `N` find again.
    searched: Signal<Option<Searched>>,
    /// Accepts the completion open over the text, if one is: `enter`
    /// takes it rather than doing what it does otherwise, such as sending
    /// a draft. Set by whatever offers completions.
    completion: CopyValue<Option<Rc<dyn Fn() -> bool>>>,
    /// Takes an image pasted into the text ([`Self::attach_with`]); none
    /// where no image goes.
    attach: CopyValue<Option<Rc<dyn Fn(ClipboardImage)>>>,
}

/// A search `n` goes on with.
#[derive(Clone, Debug, PartialEq)]
struct Searched {
    query: String,
    /// `?`: `n` goes back and `N` on.
    backwards: bool,
}

/// The fonts the document is set in, given at the root so an editor's
/// text is in the window's font too: without it the editor sees only the
/// system's fonts, not those the window bundles.
#[derive(Clone)]
pub struct Fonts(pub blitz_dom::FontContext);

/// Makes an editor, once, for the component calling it.
pub fn use_editor(options: impl FnOnce() -> Options) -> TextEditor {
    use_hook(|| {
        let options = options();
        let shell = try_consume_context::<Arc<dyn ShellProvider>>();
        let fonts = try_consume_context::<Fonts>();
        let registers = use_registers();
        let (changes, mut changed) = futures::channel::mpsc::unbounded();
        let core = Rc::new(RefCell::new(Core::new(
            &options,
            shell,
            fonts,
            registers,
            rho_gui_frame::NextKey::of_window(),
            changes,
        )));
        let mut version = Signal::new(0u64);
        // Before the first paint knows the width: a row per line.
        let first = core.borrow_mut().settle().unwrap_or_default();
        let mut height = Signal::new(first);
        let frame = try_consume_context::<Frame>();
        let editor = TextEditor {
            core: CopyValue::new(core.clone()),
            version,
            height,
            mounted: Signal::new(None),
            focus_on_mount: Signal::new(false),
            extending: Signal::new(false),
            frame: CopyValue::new(frame),
            searched: Signal::new(None),
            completion: CopyValue::new(None),
            attach: CopyValue::new(None),
        };
        let attach = editor.attach;
        // What the widget did while it had the keys or the mouse, told
        // here, where signals may be written.
        spawn(async move {
            while let Some(change) = changed.next().await {
                if change.text {
                    version += 1;
                }
                if let Some(rows) = change.height
                    && *height.peek() != rows
                {
                    height.set(rows);
                }
                let attach = attach.read().clone();
                match (change.asks, attach, frame) {
                    (Some(Ask::Attach(image)), Some(attach), _) => attach(image),
                    (Some(Ask::Attach(_)), None, Some(frame)) => {
                        frame.echo("paste: the clipboard holds no text")
                    }
                    (Some(Ask::Normal), _, Some(frame)) => frame.normal(),
                    (Some(Ask::Echo(words)), _, Some(frame)) => frame.echo(words),
                    _ => {}
                }
            }
        });
        editor
    })
}

impl TextEditor {
    /// The whole text. Reading it subscribes to its changes.
    pub fn text(&self) -> String {
        let _ = (self.version)();
        self.core.read().borrow().editor.text()
    }

    /// The first line, with its line break: empty only when the whole
    /// text is. Reading it subscribes to the text's changes.
    pub fn first_line(&self) -> String {
        let _ = (self.version)();
        let core = self.core.read();
        let core = core.borrow();
        let first = core.editor.rope().lines_raw(..).next();
        first.unwrap_or_default().into_owned()
    }

    /// Bumps on every change of the text, and of which of it was pasted
    /// ([`Self::pasted`]); read it to follow them.
    pub fn version(&self) -> u64 {
        (self.version)()
    }

    /// The byte ranges of the text that were pasted rather than typed, in
    /// order and apart: what the clipboard (`ctrl-shift-v`, `shift-insert`,
    /// a paste the window sends) or a register (`p`, `P`, `R`, `ctrl-r`)
    /// put in, less what was since deleted or typed inside it, as undo and
    /// redo leave it. A `:token` there never acts (`chat.Label`). Reading
    /// it subscribes to its changes.
    pub fn pasted(&self) -> Vec<Range<usize>> {
        let _ = (self.version)();
        self.core.read().borrow().editor.ranges().to_vec()
    }

    /// Says which of the text was pasted, as [`Self::pasted`] said it of a
    /// draft kept from before: after [`Self::set_text`], which forgets it.
    pub fn set_pasted(&mut self, pasted: Vec<Range<usize>>) {
        let core = self.core.read().clone();
        let changed = {
            let mut core = core.borrow_mut();
            let before = core.editor.ranges().to_vec();
            core.editor.set_ranges(pasted);
            core.editor.ranges() != before
        };
        self.after_change(&core, changed);
    }

    /// Shows `rest` after the caret, quiet, as the rest of what a
    /// completion would write: until the text changes, and while the caret
    /// stays where it is now. `None`, or nothing, shows nothing.
    pub fn set_ghost(&mut self, rest: Option<String>) {
        let core = self.core.read().clone();
        {
            let mut core = core.borrow_mut();
            let ghost = rest.filter(|rest| !rest.is_empty()).map(|text| Ghost {
                text,
                color: look::ghost(),
            });
            if core.editor.ghost() == ghost.as_ref() {
                return;
            }
            core.editor.set_ghost(ghost);
        }
        self.after_change(&core, false);
    }

    /// Types the ghost in at the caret, as typed rather than pasted, when
    /// one shows ([`Self::set_ghost`]): `tab` or `enter` taking a
    /// completion. Returns whether one did.
    pub fn accept_ghost(&mut self) -> bool {
        let core = self.core.read().clone();
        let changed = {
            let mut core = core.borrow_mut();
            let Some(rest) = core.editor.ghost().map(|ghost| ghost.text.clone()) else {
                return false;
            };
            core.type_in(rest)
        };
        self.after_change(&core, changed);
        true
    }

    /// Replaces the whole text, as from elsewhere (another device): the
    /// undo history and selection start again.
    pub fn set_text(&mut self, text: &str) {
        let core = self.core.read().clone();
        {
            let mut core = core.borrow_mut();
            if reads(core.editor.rope(), text) {
                return;
            }
            core.editor.set_text(text);
        }
        self.after_change(&core, true);
    }

    /// Replaces the whole text with one built off the window's thread,
    /// as [`Self::set_text`] does but without comparing: a reader's copy
    /// of a long scrollback.
    pub fn set_rope(&mut self, text: Rope) {
        let core = self.core.read().clone();
        core.borrow_mut().editor.set_rope(text);
        self.after_change(&core, true);
    }

    /// The caret, as a byte offset into [`TextEditor::text`].
    pub fn caret(&self) -> usize {
        self.core.read().borrow().editor.caret()
    }

    /// Puts the caret at `offset` (clamped to the text), selecting from
    /// `anchor`.
    pub fn select(&mut self, anchor: usize, caret: usize) {
        let core = self.core.read().clone();
        {
            let Core { editor, cx, .. } = &mut *core.borrow_mut();
            editor.select(cx, anchor, caret);
        }
        self.after_change(&core, false);
    }

    /// Types `text` in at byte `at` (held to the text), as one edit the
    /// user can undo, with the caret after it.
    pub fn insert(&mut self, at: usize, text: &str) {
        let core = self.core.read().clone();
        let changed = {
            let mut core = core.borrow_mut();
            let Core { editor, cx, .. } = &mut *core;
            editor.select(cx, at, at);
            core.type_in(text.to_owned())
        };
        self.after_change(&core, changed);
    }

    /// Runs `command` as a key binding of the editor would.
    pub fn run(&mut self, command: Command) {
        let core = self.core.read().clone();
        let changed = core.borrow_mut().run(command);
        self.after_change(&core, changed);
    }

    /// Gives the element the keyboard: call it as the screen sets
    /// `Insert`. Typing then reaches the widget. Asked before the element
    /// mounts, it takes the keyboard as it mounts.
    pub fn focus(&self) {
        match self.mounted.peek().clone() {
            Some(element) => focus(element),
            None => {
                let mut focus_on_mount = self.focus_on_mount;
                focus_on_mount.set(true);
            }
        }
    }

    /// A key the screen got in `INS` before the element holds the focus,
    /// as when the user types on straight after opening it: a letter (or,
    /// unless the editor is one line, `enter`) is typed in as if the focus
    /// were there. Returns whether it was; once the element has the focus
    /// it never is, and the key reaches the widget itself.
    pub fn type_ahead(&mut self, key: &KeyboardData) -> bool {
        let modifiers = key.modifiers();
        if modifiers.intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META) {
            return false;
        }
        let core = self.core.read().clone();
        if core.borrow().dom_focused() {
            return false;
        }
        let text = match key.key() {
            Key::Character(text) => text,
            Key::Named(NamedKey::Enter) if core.borrow().height != Height::Line => "\n".to_owned(),
            _ => return false,
        };
        let changed = core.borrow_mut().type_in(text);
        self.after_change(&core, changed);
        true
    }

    /// Colours the text, line by line, in place of the look's own: a
    /// terminal's colours over its scrollback, `spans[n]` being line `n`'s.
    /// Set it after [`Self::set_text`], which drops it.
    pub fn set_line_spans(&mut self, spans: Vec<Vec<StyledSpan>>) {
        let core = self.core.read().clone();
        core.borrow_mut().set_line_spans(spans);
        self.after_change(&core, false);
    }

    /// Selects the match of `query` after the selection, or before it
    /// when `backwards`, going round the end if it must. A query with no
    /// capital matches either case. `None` when the text has no match.
    pub fn search(&mut self, query: &str, backwards: bool) -> Option<Found> {
        let core = self.core.read().clone();
        let found = {
            let Core { editor, cx, .. } = &mut *core.borrow_mut();
            let point = editor
                .selections()
                .get(editor.primary())
                .map_or(editor.caret(), |&(a, b)| a.min(b));
            let matches = search::matches(&editor.text(), query);
            let (at, wrapped) = search::next(&matches, point, backwards)?;
            editor.select(cx, matches[at].start, matches[at].end);
            Found {
                at,
                of: matches.len(),
                wrapped,
            }
        };
        self.after_change(&core, false);
        Some(found)
    }

    /// `s`, once the screen has asked what (on [`NormalKey::Select`]):
    /// selects each match of `query` within the selections, as
    /// [`TextEditor::search`] matches. Returns how many it selected; with
    /// none, the selections stay.
    pub fn select_within(&mut self, query: &str) -> usize {
        let core = self.core.read().clone();
        let found = core.borrow_mut().select_within(query);
        self.after_change(&core, false);
        found
    }

    /// A key in `NOR`, from the screen's `Behaviour::keys`. The screen
    /// sets `Insert` and calls [`TextEditor::focus`] on
    /// [`NormalKey::Insert`].
    pub fn normal_key(&mut self, key: &KeyboardData) -> NormalKey {
        let answer = self.take_normal_key(key);
        // While a key waits for the next, the frame hands that one here
        // whatever it is.
        let core = self.core.read().clone();
        let core = core.borrow();
        core.next_key.set(match core.keys.waiting() {
            true => Next::Awaited,
            false => Next::Any,
        });
        answer
    }

    fn take_normal_key(&mut self, key: &KeyboardData) -> NormalKey {
        if let Some(answer) = self.search_key(key).or_else(|| self.link_key(key)) {
            return answer;
        }
        let core = self.core.read().clone();
        let mut extending = *self.extending.peek();
        let (answer, changed) =
            core.borrow_mut()
                .normal_key(&key.key(), key.modifiers(), &mut extending);
        if *self.extending.peek() != extending {
            self.extending.set(extending);
        }
        if answer != NormalKey::Passed {
            self.after_change(&core, changed);
        }
        answer
    }

    /// A key for an editor written without the focus
    /// ([`Options::unfocused`]): it takes it as its element would with the
    /// focus, typing, moving, deleting, undoing or pasting. Returns whether
    /// it did; `alt` with a letter types nothing.
    fn write_key(&mut self, key: &KeyboardData) -> bool {
        let core = self.core.read().clone();
        let response = core.borrow_mut().write_key(&key.key(), key.modifiers());
        let Some(response) = response else {
            return false;
        };
        self.after_change(&core, response.text_changed);
        response.handled
    }

    /// `g x`: opens the web address under the point as a page, as
    /// rho-gui's `g x` opened it (`browser.Page.open`). `None` for any
    /// other key.
    fn link_key(&mut self, key: &KeyboardData) -> Option<NormalKey> {
        if key.key() != Key::Character("x".into())
            || key
                .modifiers()
                .intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META)
        {
            return None;
        }
        let frame = (*self.frame.peek())?;
        let link = {
            let core = self.core.read().clone();
            let mut core = core.borrow_mut();
            if !core.keys.take_goto() {
                return None;
            }
            core.link_at_head()
        };
        if let Some(link) = link {
            rho_gui_frame::open_link(frame, &link);
        }
        Some(NormalKey::Handled)
    }

    /// `/` and `?` ask what to find, selecting the match as it is typed;
    /// `n` and `N` find it again, a count of times; `*` searches for what
    /// the selection takes, and `#` back for the word the point is in, as
    /// rho-gui's vim `#` went (`window.Screen`), `g*` and `g#` forward and
    /// back for it as its `g*` and `g#` did. `None` for any
    /// other key, and for `n` and `N` before a search, which a screen may
    /// take for a search of its own.
    fn search_key(&mut self, key: &KeyboardData) -> Option<NormalKey> {
        let modifiers = key.modifiers();
        if modifiers.intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META) {
            return None;
        }
        let Key::Character(c) = key.key() else {
            return None;
        };
        let frame = (*self.frame.peek())?;
        // `g*` and `g#`: forward and back for the word the point is in.
        let word =
            matches!(c.as_str(), "*" | "#") && self.core.read().borrow_mut().keys.take_goto();
        if self.waiting() {
            return None;
        }
        match (c.as_str(), word) {
            ("/" | "?", _) => {
                self.core.read().borrow_mut().keys.take_count();
                self.ask_search(frame, c == "?");
            }
            ("n" | "N" | "#", _) | ("*", true) => {
                let count = self.core.read().borrow_mut().keys.take_count();
                if c == "#" || word {
                    let word = self.core.read().borrow().word_at_head();
                    if word.trim().is_empty() {
                        return Some(NormalKey::Handled);
                    }
                    self.searched.set(Some(Searched {
                        query: word,
                        backwards: c == "#",
                    }));
                }
                let searched = self.searched.peek().clone()?;
                let backwards = searched.backwards != (c == "N");
                let mut found = None;
                for _ in 0..count.unwrap_or(1) {
                    found = self.search(&searched.query, backwards);
                }
                frame.echo(search::said(&searched.query, found));
            }
            ("*", false) => {
                let query = {
                    let core = self.core.read().clone();
                    let mut core = core.borrow_mut();
                    core.keys.take_count();
                    core.primary_letters()
                };
                self.searched.set(Some(Searched {
                    query,
                    backwards: false,
                }));
            }
            _ => return None,
        }
        Some(NormalKey::Handled)
    }

    /// `/` (`?`, `backwards`): asks `search:` (`rsearch:`), selecting
    /// the match as the line is typed from where the selections were,
    /// which `escape` puts back.
    fn ask_search(&self, frame: Frame, backwards: bool) {
        let editor = *self;
        let before = self.held();
        let find = {
            let before = before.clone();
            move |line: &str| {
                let mut editor = editor;
                editor.hold(&before);
                editor.search(line, backwards)
            }
        };
        let question = if backwards { "rsearch:" } else { "search:" };
        let typed = find.clone();
        frame.ask(
            Prompt::new(
                question,
                |_| Vec::new(),
                move |frame, line, _| {
                    if line.is_empty() {
                        return;
                    }
                    let found = find(&line);
                    frame.echo(search::said(&line, found));
                    let mut searched = editor.searched;
                    searched.set(Some(Searched {
                        query: line,
                        backwards,
                    }));
                },
            )
            .on_typed(move |_, line| {
                typed(line);
            })
            .on_cancel(move |_| {
                let mut editor = editor;
                editor.hold(&before);
            }),
        );
    }

    /// The selections, as `(anchor, caret)`, and which is the primary.
    pub fn held(&self) -> (Vec<(usize, usize)>, usize) {
        let core = self.core.read().clone();
        let core = core.borrow();
        (core.editor.selections(), core.editor.primary())
    }

    /// Selects what [`TextEditor::held`] gave.
    pub fn hold(&mut self, (selections, primary): &(Vec<(usize, usize)>, usize)) {
        let core = self.core.read().clone();
        {
            let Core { editor, cx, .. } = &mut *core.borrow_mut();
            editor.set_selections(cx, selections, *primary);
        }
        self.after_change(&core, false);
    }

    /// Whether the next key in `NOR` ends one that waits, such as the
    /// letter after `f`: the editor's whatever the key is.
    pub fn waiting(&self) -> bool {
        self.core.read().borrow().keys.waiting()
    }

    /// Sets what accepts a completion open over the text: `accept` takes
    /// the one open, returning whether there was one.
    pub fn complete_with(&mut self, accept: impl Fn() -> bool + 'static) {
        self.completion.set(Some(Rc::new(accept)));
    }

    /// Sets what takes an image pasted into the text, as text would be
    /// pasted: the clipboard holds an image and no text. Without it, the
    /// editor says the clipboard holds no text.
    pub fn attach_with(&mut self, attach: impl Fn(ClipboardImage) + 'static) {
        self.attach.set(Some(Rc::new(attach)));
    }

    /// Accepts the completion open over the text, as `enter` does before
    /// anything else; whether one was open.
    pub fn complete(&self) -> bool {
        let accept = self.completion.read().clone();
        accept.is_some_and(|accept| accept())
    }

    /// Whether `v` is on, for the frame's `SEL`
    /// (`Behaviour::selecting`).
    pub fn extending(&self) -> bool {
        (self.extending)()
    }

    fn after_change(&mut self, core: &Rc<RefCell<Core>>, text: bool) {
        let height = core.borrow_mut().settle();
        if text {
            self.version += 1;
        }
        if let Some(height) = height
            && *self.height.peek() != height
        {
            self.height.set(height);
        }
        core.borrow().redraw();
    }
}

/// Whether `rope` holds `text`, compared in place rather than copied:
/// [`TextEditor::set_text`] is handed a long note's text on every change
/// to the ledger.
fn reads(rope: &Rope, text: &str) -> bool {
    rope.len() == text.len()
        && rope
            .iter_chunks(..)
            .try_fold(text, |rest, chunk| rest.strip_prefix(chunk))
            == Some("")
}

fn focus(element: Rc<MountedData>) {
    spawn(async move {
        let _ = element.set_focus(true).await;
    });
}

#[derive(Props, Clone, PartialEq)]
pub struct EditorProps {
    pub editor: TextEditor,
    /// Whether the caret shows. In `INS` it shows while the element has
    /// the focus anyway; in `NOR` the screen says whether the editor is
    /// where its point is.
    #[props(default)]
    pub caret: bool,
    #[props(default)]
    pub class: String,
}

/// The editor in the page.
#[component]
pub fn Editor(props: EditorProps) -> Element {
    let EditorProps {
        editor,
        caret,
        class,
    } = props;
    let mut mounted = editor.mounted;
    let mut focus_on_mount = editor.focus_on_mount;
    {
        let core = editor.core.read().clone();
        if core.borrow_mut().set_caret_shown(caret) {
            core.borrow().redraw();
        }
    }
    let height = match editor.core.read().borrow().height {
        Height::Content | Height::Line => {
            let rows = (editor.height)();
            (rows > 0.0).then(|| format!("height: {rows}px;"))
        }
        Height::Fill => None,
    };
    let style = format!("display: block; {}", height.unwrap_or_default());
    // An editor may outlive its element, shown again later (a private
    // reply under a message): the next element takes the focus anew.
    {
        let core = editor.core;
        use_drop(move || {
            if let Ok(mut mounted) = mounted.try_write() {
                *mounted = None;
            }
            if let Ok(core) = core.try_read() {
                core.borrow_mut().unmounted();
            }
        });
    }
    // Blitz takes the widget out of the attribute once, as the element
    // mounts.
    let widget = use_hook(|| CustomWidgetAttr::new(EditorWidget::new(editor.core.read().clone())));
    rsx! {
        object {
            class: "rho-editor {class}",
            style,
            tabindex: "0",
            "data": widget,
            onmounted: move |event: MountedEvent| {
                let element = event.data();
                mounted.set(Some(element.clone()));
                if focus_on_mount() {
                    focus_on_mount.set(false);
                    focus(element);
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use dioxus_native::prelude::*;

    use super::{Height, Ink, Options, Rope, TextEditor, line_spans, reads, use_editor};

    /// Compared chunk by chunk: a long text is in many, and a difference
    /// in the last of them, or one of length alone, is still a difference.
    #[test]
    fn a_rope_reads_only_its_own_text() {
        let long = "milk and eggs\n".repeat(400);
        let rope = Rope::from(long.as_str());
        assert!(rope.iter_chunks(..).count() > 2, "many chunks");
        assert!(reads(&rope, &long));
        let mut last = long.clone();
        last.replace_range(long.len() - 2.., "s.");
        assert!(!reads(&rope, &last));
        assert!(!reads(&rope, &long[..long.len() - 1]));
        assert!(!reads(&rope, &format!("{long}x")));
        assert!(reads(&Rope::from(""), ""));
        assert!(!reads(&Rope::from(""), "x"));
    }

    fn window() -> Element {
        let editor = use_editor(|| Options::new("title\nbody", Height::Fill));
        use_context_provider(|| editor);
        rsx! {}
    }

    /// The first line keeps its break, so it is empty only when the text
    /// is; the same text set again is no change.
    #[test]
    fn the_first_line_and_an_unchanged_text() {
        let mut dom = VirtualDom::new(window);
        dom.rebuild_in_place();
        let mut editor: TextEditor = dom.in_scope(ScopeId::APP, consume_context);
        dom.in_runtime(|| {
            assert_eq!(editor.first_line(), "title\n");
            let version = editor.version();
            editor.set_text("title\nbody");
            assert_eq!(editor.version(), version, "the same text is no change");
            editor.set_text("\nbody");
            assert_eq!(editor.version(), version + 1);
            assert_eq!(editor.first_line(), "\n");
            editor.set_text("one line");
            assert_eq!(editor.first_line(), "one line");
            editor.set_text("");
            assert_eq!(editor.first_line(), "");
        });
    }

    /// A draft kept from before says which of it was pasted, which moves
    /// the version; the ghost after the caret is typed in, not pasted, and
    /// goes once it is.
    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn a_kept_draft_s_pastes_and_a_ghost_typed_in() {
        let mut dom = VirtualDom::new(window);
        dom.rebuild_in_place();
        let mut editor: TextEditor = dom.in_scope(ScopeId::APP, consume_context);
        dom.in_runtime(|| {
            editor.set_text("see :rh and :tide");
            assert!(editor.pasted().is_empty());
            let version = editor.version();
            editor.set_pasted(vec![12..17]);
            assert_eq!(editor.pasted(), [12..17]);
            assert_eq!(editor.version(), version + 1);
            editor.set_pasted(vec![12..17]);
            assert_eq!(editor.version(), version + 1, "the same is no change");

            assert!(!editor.accept_ghost(), "no ghost");
            editor.select(7, 7);
            editor.set_ghost(Some("o".into()));
            editor.select(3, 3);
            assert!(!editor.accept_ghost(), "the caret moved off it");
            editor.select(7, 7);
            assert!(editor.accept_ghost());
            assert_eq!(editor.text(), "see :rho and :tide");
            assert_eq!(editor.caret(), 8);
            assert_eq!(editor.pasted(), [13..18], "typed, and before the paste");
            assert!(!editor.accept_ghost(), "typed in, it is gone");
            editor.set_ghost(Some(String::new()));
            assert!(!editor.accept_ghost(), "nothing is no ghost");
            editor.set_text("new");
            assert!(editor.pasted().is_empty(), "a new text forgets them");
        });
    }

    /// Each line gets the part of each mark on it, at its own offsets.
    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn marks_colour_the_lines_they_are_on() {
        let text = "go :rho\n:rhoo x\n\nlast";
        let spans = line_spans(text, &[(3..7, Ink::Marked), (8..13, Ink::Attention)]);
        assert_eq!(spans.len(), 4);
        let ranges: Vec<Vec<_>> = spans
            .iter()
            .map(|line| line.iter().map(|span| span.range.clone()).collect())
            .collect();
        assert_eq!(ranges, [vec![3..7], vec![0..5], vec![], vec![]]);
        assert_ne!(
            spans[0][0].style.foreground, spans[1][0].style.foreground,
            "known and unknown differ"
        );
        // The Draft's own words are marked too: a token that acts stands
        // out from them by its weight.
        assert!(spans[0][0].style.bold, "a known token has emphasis");
        assert!(!spans[1][0].style.bold);
        // One across a line break is on both.
        let across = line_spans("ab\ncd", &[(1..4, Ink::Marked)]);
        let ranges: Vec<Vec<_>> = across
            .iter()
            .map(|line| line.iter().map(|span| span.range.clone()).collect())
            .collect();
        assert_eq!(ranges, [vec![1..2], vec![0..1]]);
    }
}
