//! The editor as Blitz sees it: a custom widget that takes the events of
//! its `<object>` element and paints the text.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyrender::{RenderContext, Scene};
use blitz_dom::Widget;
use blitz_dom::node::{ComputedStyles, TextInk};
use blitz_traits::events::{
    BlitzImeEvent, BlitzWheelDelta, ClipboardImage, KeyState, MouseEventButton, UiEvent,
};
use blitz_traits::shell::{ClipboardRequest, ShellProvider};
use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::{
    Key as DomKey, Modifiers as DomModifiers, NamedKey,
};
use futures::channel::mpsc::UnboundedSender;
use kurbo::{Affine, Point, Size, Vec2};
use parley::{FontContext, LayoutContext};
use parley_code_editor::{
    CaretShape, CodeEditor, Command, EditCommand, EditorInput, EditorResponse, EditorStyle,
    ImeInput, Key, KeyInput, Modifiers, PointerButton, ScrollDelta, StyledSpan, TextContext,
};
use rho_gui_frame::{Next, NextKey};

use crate::look::Look;
use crate::registers::Registers;
use crate::{Height, Options};

/// What the widget tells the component after an event.
pub(crate) struct Change {
    pub text: bool,
    /// The height the text takes, when the editor is as tall as it.
    pub height: Option<f64>,
    /// What the screen around the editor is asked to do.
    pub asks: Option<Ask>,
}

/// What the editor asks of the screen it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask {
    /// `ctrl-c` while writing: back to `NOR`.
    Normal,
    /// Say this on the echo line.
    Echo(&'static str),
    /// Attach this image the clipboard held, pasted where text would be
    /// ([`crate::TextEditor::attach_with`]).
    Attach(ClipboardImage),
}

/// The editor's state, shared by the widget (events, paint) and the
/// component's handle (API calls).
pub(crate) struct Core {
    pub editor: CodeEditor,
    pub cx: TextContext,
    pub height: Height,
    hanging_indent: bool,
    /// The caret's row is shaded (`Options::current_line`).
    current_line: bool,
    shell: Option<Arc<dyn ShellProvider>>,
    changes: UnboundedSender<Change>,
    /// The page's look the editor was last painted with.
    look: Option<Look>,
    /// The element's size in logical pixels, as last painted.
    pub size: Size,
    /// The element has the DOM focus: the keys and the IME reach it.
    dom_focused: bool,
    /// The screen wants the caret shown even without the focus (`NOR`).
    caret_shown: bool,
    /// The keys of `NOR` typed so far that wait for more: a count, `g`.
    pub keys: crate::keys::Keys,
    /// The window's registers, which `y`, `d`, `c` and `p` share.
    pub registers: Registers,
    /// Nothing writes into the text (`Options::read_only`).
    pub read_only: bool,
    /// The frame hands the editor its keys (`Options::unfocused`).
    unfocused: bool,
    /// The window's: whether `ctrl-v` asked for the next key to be typed
    /// as it is, or a key in `NOR` waits for the next.
    pub next_key: NextKey,
}

impl Core {
    pub fn new(
        options: &Options,
        shell: Option<Arc<dyn ShellProvider>>,
        fonts: Option<crate::Fonts>,
        registers: Registers,
        next_key: NextKey,
        changes: UnboundedSender<Change>,
    ) -> Self {
        let mut editor = CodeEditor::new(&options.text);
        editor.set_caret_blink(None);
        // The window's fonts when it shares them: a context of its own
        // scans the system's fonts.
        let cx = TextContext {
            font_cx: fonts.map_or_else(FontContext::new, |crate::Fonts(fonts)| fonts),
            layout_cx: LayoutContext::new(),
        };
        let mut core = Self {
            editor,
            cx,
            height: options.height,
            hanging_indent: options.hanging_indent,
            current_line: options.current_line,
            shell,
            changes,
            look: None,
            size: Size::ZERO,
            dom_focused: false,
            caret_shown: false,
            keys: Default::default(),
            registers,
            read_only: options.read_only,
            unfocused: options.unfocused,
            next_key,
        };
        core.apply_look(Look::default());
        core
    }

    fn apply_look(&mut self, look: Look) {
        if self.look.as_ref() == Some(&look) {
            return;
        }
        self.editor.set_style(EditorStyle {
            font_family: look.font_family.clone(),
            font_size: look.font_size,
            font_weight: look.font_weight,
            italic: look.italic,
            line_height: look.line_height / look.font_size,
            tab_size: 4,
            show_gutter: false,
            soft_wrap: self.height != Height::Line,
            text_margin: false,
            hanging_indent: self.hanging_indent,
        });
        self.editor.set_theme(look.theme(self.current_line));
        self.look = Some(look);
    }

    pub(crate) fn set_line_spans(&mut self, spans: Vec<Vec<StyledSpan>>) {
        self.editor.set_line_spans(spans);
    }

    /// Whether the element holds the DOM focus.
    pub(crate) fn dom_focused(&self) -> bool {
        self.dom_focused
    }

    /// The element left the page, which tells its widget nothing: it no
    /// longer holds the focus, so a later [`crate::TextEditor::type_ahead`]
    /// types again.
    pub(crate) fn unmounted(&mut self) {
        self.dom_focused = false;
        self.sync_focus();
    }

    /// Types `text` in at the carets, as a paste would.
    pub(crate) fn type_in(&mut self, text: String) -> bool {
        let response = self
            .editor
            .handle_input(&mut self.cx, EditorInput::Paste(text));
        self.respond(&response);
        response.text_changed
    }

    pub fn run(&mut self, command: Command) -> bool {
        let response = self.editor.run(&mut self.cx, command);
        self.respond(&response);
        response.text_changed
    }

    /// Shows or hides the caret as the screen says. Returns whether that
    /// changed anything.
    pub fn set_caret_shown(&mut self, shown: bool) -> bool {
        if self.caret_shown == shown {
            return false;
        }
        self.caret_shown = shown;
        self.sync_focus();
        true
    }

    fn sync_focus(&mut self) {
        // Writing (`INS`) holds the DOM focus; the screen shows the caret
        // without it in `NOR`, where it covers a letter as rho's other
        // carets do.
        self.editor
            .set_caret_shape(match self.dom_focused || self.unfocused {
                true => CaretShape::Bar,
                false => CaretShape::Block,
            });
        let focused = self.caret_shown || self.dom_focused;
        if self.editor.is_focused() != focused {
            // The IME follows the DOM focus (Widget::focus_changed), not this.
            let _ = self
                .editor
                .handle_input(&mut self.cx, EditorInput::Focus(focused));
        }
    }

    /// Sizes the editor to its text when it is as tall as it, and returns
    /// that height.
    pub fn settle(&mut self) -> Option<f64> {
        let line_height = self.editor.line_height(&mut self.cx);
        let height = match self.height {
            Height::Fill => return None,
            Height::Line => line_height,
            Height::Content => self.editor.rows(&mut self.cx).max(1) as f64 * line_height,
        };
        self.editor.set_size(Size::new(self.size.width, height));
        if self.height == Height::Content {
            // All of it shows: nothing to scroll.
            self.editor.set_scroll_offset(Vec2::ZERO);
        }
        Some(height)
    }

    pub fn redraw(&self) {
        if let Some(shell) = &self.shell {
            shell.request_redraw();
        }
    }

    /// Does what the editor asks of the shell: the clipboard.
    pub(crate) fn respond(&mut self, response: &EditorResponse) {
        if let Some(text) = response.set_clipboard.clone()
            && let Some(shell) = &self.shell
        {
            let _ = shell.set_clipboard_text(text);
        }
        if response.request_clipboard {
            self.ask_clipboard(crate::keys::Paste::Typed);
        }
    }

    /// Asks the shell for the clipboard's text, which comes back as a
    /// `UiEvent::Paste` that answers the request ([`Core::paste`]).
    pub(crate) fn request_clipboard(&self) -> Option<ClipboardRequest> {
        self.shell.as_ref()?.request_clipboard().ok()
    }

    /// A key handed over without the focus (`TextEditor::write_key`), as
    /// the widget takes one with it; `None` when it is no key the editor
    /// takes, or would write into read only text.
    pub(crate) fn write_key(&mut self, key: &DomKey, mods: DomModifiers) -> Option<EditorResponse> {
        let response = self.key(key, mods, None)?;
        self.respond(&response);
        if response.text_changed {
            self.edited(true);
        }
        Some(response)
    }

    pub(crate) fn input(&mut self, input: EditorInput) {
        if self.read_only && writes(&input) {
            return;
        }
        let response = self.editor.handle_input(&mut self.cx, input);
        if response.text_changed {
            self.edited(true);
        }
        self.answered(&response);
    }

    /// A key typed while writing: rho's writing keys first ([`writing`]),
    /// then the editor's own. `text` is what the key types. `None` when it
    /// is no key the editor takes, or would write into read only text.
    fn key(
        &mut self,
        key: &DomKey,
        mods: DomModifiers,
        text: Option<&str>,
    ) -> Option<EditorResponse> {
        let handled = EditorResponse {
            handled: true,
            ..EditorResponse::default()
        };
        if !is_modifier(key) && self.next_key.get() == Next::Literal {
            self.next_key.take();
            let typed = literal(key, mods, text);
            return Some(match typed {
                Some(typed) => self
                    .editor
                    .handle_input(&mut self.cx, EditorInput::Ime(ImeInput::Commit(typed))),
                None => handled,
            });
        }
        if !is_modifier(key) && self.next_key.get() == Next::Register {
            self.next_key.take();
            // Any key but a letter, `escape` too, puts nothing and stays.
            return Some(match register_name(key, mods, text) {
                Some(name) => self.type_register(name),
                None => handled,
            });
        }
        if let Some(writing) = writing(key, mods) {
            if self.read_only && writing != Writing::Leave {
                return None;
            }
            return Some(match writing {
                Writing::Run(command) => self.editor.run(&mut self.cx, command),
                Writing::Literal => {
                    self.next_key.set(Next::Literal);
                    handled
                }
                Writing::Register => {
                    self.next_key.set(Next::Register);
                    handled
                }
                Writing::Leave => {
                    self.ask(Ask::Normal);
                    handled
                }
                Writing::Nothing => handled,
            });
        }
        let input = EditorInput::Key(key_input(key, mods, text)?);
        if self.read_only && writes(&input) {
            return None;
        }
        Some(self.editor.handle_input(&mut self.cx, input))
    }

    /// Asks the screen around the editor to do something.
    pub(crate) fn ask(&self, ask: Ask) {
        let _ = self.changes.unbounded_send(Change {
            text: false,
            height: None,
            asks: Some(ask),
        });
    }

    /// Does what `response` asks, and tells the component how the text and
    /// its height changed.
    pub(crate) fn answered(&mut self, response: &EditorResponse) {
        self.respond(response);
        let height = self.settle();
        let _ = self.changes.unbounded_send(Change {
            text: response.text_changed,
            height,
            asks: None,
        });
        if response.redraw {
            self.redraw();
        }
    }
}

/// The widget in the `<object>` element. The component that makes it
/// keeps the same [`Core`].
pub(crate) struct EditorWidget {
    core: Rc<RefCell<Core>>,
}

impl EditorWidget {
    pub fn new(core: Rc<RefCell<Core>>) -> Self {
        Self { core }
    }
}

impl Widget for EditorWidget {
    fn handle_event(&mut self, event: &UiEvent) {
        if let UiEvent::Paste(paste) = event {
            self.core.borrow_mut().paste(paste);
            return;
        }
        let mut core = self.core.borrow_mut();
        if let UiEvent::KeyDown(key) = event {
            if key.state == KeyState::Pressed
                && let Some(response) = core.key(&key.key, key.modifiers, key.text.as_deref())
            {
                if response.text_changed {
                    core.edited(true);
                }
                core.answered(&response);
            }
            return;
        }
        let Some(input) = editor_input(event) else {
            return;
        };
        core.input(input);
    }

    /// An editor of a set height scrolls its text; one as tall as its text
    /// leaves the wheel to the page around it.
    fn takes_wheel(&self) -> bool {
        self.core.borrow().height == Height::Fill
    }

    /// `p` in `NOR` asks for the clipboard while the page holds the focus.
    fn awaits_paste(&self) -> Option<ClipboardRequest> {
        self.core.borrow().keys.awaits_paste()
    }

    fn focus_changed(&mut self, focused: bool) -> bool {
        let mut core = self.core.borrow_mut();
        core.dom_focused = focused;
        core.sync_focus();
        core.redraw();
        // The IME follows the focus.
        true
    }

    fn paint(
        &mut self,
        _render_ctx: &mut dyn RenderContext,
        styles: &ComputedStyles,
        ink: &dyn TextInk,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Arc<Scene> {
        let mut core = self.core.borrow_mut();
        core.apply_look(Look::of(styles));
        let size = Size::new(width as f64 / scale, height as f64 / scale);
        if core.size != size {
            core.size = size;
            core.editor.set_size(size);
            // The text wraps at the new width: it may take more or fewer
            // rows.
            if let Some(height) = core.settle() {
                let _ = core.changes.unbounded_send(Change {
                    text: false,
                    height: Some(height),
                    asks: None,
                });
            }
            // Paint the element's whole box, whatever the text needs.
            core.editor.set_size(size);
            if core.height == Height::Content {
                core.editor.set_scroll_offset(Vec2::ZERO);
            }
        }
        let mut scene = Scene::new();
        let Core { editor, cx, .. } = &mut *core;
        editor.paint(cx, &mut scene, Affine::scale(scale), &DocumentInk(ink));
        Arc::new(scene)
    }
}

/// The document's text ink, for the editor's glyphs.
struct DocumentInk<'a>(&'a dyn TextInk);

impl parley_code_editor::TextInk for DocumentInk<'_> {
    fn hint(&self) -> bool {
        self.0.hint()
    }

    fn embolden(&self, font_size: f64, color: peniko::Color, transform: Affine) -> Vec2 {
        self.0.embolden(font_size, color, transform)
    }
}

/// The editor's input for a Blitz event, if it takes it.
fn editor_input(event: &UiEvent) -> Option<EditorInput> {
    Some(match event {
        UiEvent::Ime(ime) => EditorInput::Ime(match ime {
            BlitzImeEvent::Enabled => ImeInput::Enabled,
            BlitzImeEvent::Preedit(text, cursor) => ImeInput::Preedit {
                text: text.clone(),
                cursor: *cursor,
            },
            BlitzImeEvent::Commit(text) => ImeInput::Commit(text.clone()),
            BlitzImeEvent::DeleteSurrounding {
                before_bytes,
                after_bytes,
            } => ImeInput::DeleteSurrounding {
                before_bytes: *before_bytes,
                after_bytes: *after_bytes,
            },
            BlitzImeEvent::Disabled => ImeInput::Disabled,
        }),
        // Both say a positive `y` scrolls up.
        UiEvent::Wheel(wheel) => EditorInput::Wheel {
            delta: match wheel.delta {
                BlitzWheelDelta::Lines(x, y) => ScrollDelta::Lines(x, y),
                BlitzWheelDelta::Pixels(x, y) => ScrollDelta::Pixels(x, y),
            },
        },
        // The coordinates are the element's own (Blitz moves them there).
        UiEvent::PointerDown(pointer) if pointer.button == MouseEventButton::Main => {
            EditorInput::PointerDown {
                pos: Point::new(
                    pointer.coords.client_x as f64,
                    pointer.coords.client_y as f64,
                ),
                button: PointerButton::Primary,
                mods: modifiers(pointer.mods),
                click_count: 1,
            }
        }
        UiEvent::PointerMove(pointer) => EditorInput::PointerMove {
            pos: Point::new(
                pointer.coords.client_x as f64,
                pointer.coords.client_y as f64,
            ),
        },
        UiEvent::PointerUp(pointer) => EditorInput::PointerUp {
            pos: Point::new(
                pointer.coords.client_x as f64,
                pointer.coords.client_y as f64,
            ),
            button: PointerButton::Primary,
        },
        _ => return None,
    })
}

/// What a key typed while writing does in rho's editors rather than the
/// editor's own, as rho-gui's insert mode had them.
#[derive(Debug, PartialEq)]
enum Writing {
    /// `ctrl-w` deletes the word before the caret, `ctrl-u` the line
    /// before it; `ctrl-shift-v` and `shift-insert` paste.
    Run(Command),
    /// `ctrl-v`: the next key is typed as it is.
    Literal,
    /// `ctrl-r`: the next key names a register to type.
    Register,
    /// `ctrl-c`: back to `NOR`, as `escape`.
    Leave,
    /// `ctrl-x`: nothing, rather than the editor's cut.
    Nothing,
}

fn writing(key: &DomKey, mods: DomModifiers) -> Option<Writing> {
    let ctrl = mods.contains(DomModifiers::CONTROL);
    let shift = mods.contains(DomModifiers::SHIFT);
    if mods.intersects(DomModifiers::ALT | DomModifiers::META) {
        return None;
    }
    match key {
        DomKey::Named(NamedKey::Insert) if shift && !ctrl => Some(Writing::Run(Command::Paste)),
        DomKey::Character(c) if ctrl => Some(match (c.to_lowercase().as_str(), shift) {
            ("w", false) => Writing::Run(Command::Edit(EditCommand::DeleteWordBackward)),
            ("u", false) => Writing::Run(Command::Edit(EditCommand::DeleteToBeginningOfLine)),
            ("v", true) => Writing::Run(Command::Paste),
            ("v", false) => Writing::Literal,
            ("r", false) => Writing::Register,
            ("c", false) => Writing::Leave,
            ("x", false) => Writing::Nothing,
            _ => return None,
        }),
        _ => None,
    }
}

/// The register a key typed after `ctrl-r` names: the letter it types.
fn register_name(key: &DomKey, mods: DomModifiers, text: Option<&str>) -> Option<char> {
    if mods.intersects(DomModifiers::CONTROL | DomModifiers::ALT | DomModifiers::META) {
        return None;
    }
    let DomKey::Character(c) = key else {
        return None;
    };
    let mut letters = text.unwrap_or(c).chars();
    letters.next().filter(|_| letters.next().is_none())
}

/// What a key typed after `ctrl-v` types, as rho-gui's vim did: the
/// control character a `ctrl` key or `escape`, `enter`, `tab`,
/// `backspace` and `delete` stand for, or what any other key types.
fn literal(key: &DomKey, mods: DomModifiers, text: Option<&str>) -> Option<String> {
    let control = |code: u8| Some(char::from(code).to_string());
    match key {
        DomKey::Named(NamedKey::Escape) => control(0x1b),
        DomKey::Named(NamedKey::Enter) => control(0x0d),
        DomKey::Named(NamedKey::Tab) => control(0x09),
        DomKey::Named(NamedKey::Backspace) => control(0x08),
        DomKey::Named(NamedKey::Delete) => control(0x7f),
        DomKey::Character(c) if mods.contains(DomModifiers::CONTROL) => {
            match c.chars().next()?.to_ascii_lowercase() {
                letter @ 'a'..='z' => control(letter as u8 - b'a' + 1),
                '@' => control(0),
                '[' => control(0x1b),
                '\\' => control(0x1c),
                ']' => control(0x1d),
                '^' => control(0x1e),
                '_' => control(0x1f),
                _ => None,
            }
        }
        DomKey::Character(c) => Some(text.unwrap_or(c).to_owned()),
        _ => None,
    }
}

/// A modifier pressed on its way to a key, as the `ctrl` of `ctrl-v
/// ctrl-x`: the key after `ctrl-v` is still to come.
fn is_modifier(key: &DomKey) -> bool {
    matches!(
        key,
        DomKey::Named(
            NamedKey::Shift
                | NamedKey::Control
                | NamedKey::Alt
                | NamedKey::AltGraph
                | NamedKey::Meta
                | NamedKey::CapsLock
        )
    )
}

/// Whether `input` would write into the text: typing, a paste, what the
/// IME commits, or a key that edits (`ctrl-x`, `ctrl-z`, `backspace`).
/// Moving, selecting and `ctrl-c` do not.
fn writes(input: &EditorInput) -> bool {
    match input {
        EditorInput::Paste(_) => true,
        // Only the IME turning on or off leaves the text as it was.
        EditorInput::Ime(ime) => !matches!(ime, ImeInput::Enabled | ImeInput::Disabled),
        EditorInput::Key(key) => {
            let moves = matches!(
                key.key,
                Key::ArrowLeft
                    | Key::ArrowRight
                    | Key::ArrowUp
                    | Key::ArrowDown
                    | Key::Home
                    | Key::End
                    | Key::PageUp
                    | Key::PageDown
                    | Key::Escape
            );
            let copies = key.mods.ctrl
                && matches!(&key.key, Key::Character(c) if c.eq_ignore_ascii_case("c") || c.eq_ignore_ascii_case("a"));
            !(moves || copies)
        }
        _ => false,
    }
}

pub(crate) fn modifiers(mods: DomModifiers) -> Modifiers {
    Modifiers {
        shift: mods.contains(DomModifiers::SHIFT),
        ctrl: mods.contains(DomModifiers::CONTROL),
        alt: mods.contains(DomModifiers::ALT),
        meta: mods.contains(DomModifiers::META),
    }
}

/// A key press as the editor takes it. `text` is what the key types.
pub(crate) fn key_input(key: &DomKey, mods: DomModifiers, text: Option<&str>) -> Option<KeyInput> {
    let key = match key {
        DomKey::Character(c) => Key::Character(c.to_string()),
        DomKey::Named(named) => match named {
            NamedKey::ArrowLeft => Key::ArrowLeft,
            NamedKey::ArrowRight => Key::ArrowRight,
            NamedKey::ArrowUp => Key::ArrowUp,
            NamedKey::ArrowDown => Key::ArrowDown,
            NamedKey::Home => Key::Home,
            NamedKey::End => Key::End,
            NamedKey::PageUp => Key::PageUp,
            NamedKey::PageDown => Key::PageDown,
            NamedKey::Backspace => Key::Backspace,
            NamedKey::Delete => Key::Delete,
            NamedKey::Enter => Key::Enter,
            NamedKey::Tab => Key::Tab,
            NamedKey::Escape => Key::Escape,
            _ => return None,
        },
    };
    // `alt` with a key is a chord (`alt-r`), not text, except on macOS,
    // where Option types letters of its own (`å`); `ctrl-alt` is AltGr.
    let chord = !cfg!(target_os = "macos")
        && mods.contains(DomModifiers::ALT)
        && !mods.contains(DomModifiers::CONTROL);
    let text = match (&key, text) {
        _ if chord => None,
        (_, Some(text)) => Some(text.to_owned()),
        // A character key types itself when the shell says nothing.
        (Key::Character(c), None) => Some(c.clone()),
        _ => None,
    };
    Some(KeyInput {
        key,
        mods: modifiers(mods),
        text,
    })
}

#[cfg(test)]
mod tests {
    use peniko::Color;

    use super::*;

    fn core(text: &str, height: Height) -> Core {
        let (changes, _) = futures::channel::mpsc::unbounded();
        Core::new(
            &Options::new(text, height),
            None,
            None,
            Registers::default(),
            NextKey::default(),
            changes,
        )
    }

    #[test]
    fn a_content_editor_is_as_tall_as_its_wrapped_rows() {
        let mut core = core(&"word ".repeat(40), Height::Content);
        let line = core.editor.line_height(&mut core.cx);
        // Before it has a width it does not wrap: one row.
        assert_eq!(core.settle(), Some(line));
        core.size = Size::new(400.0, line);
        core.editor.set_size(core.size);
        let narrow = core.settle().expect("content height");
        assert!(narrow >= 3.0 * line, "{narrow} for 200 letters in 400 px");
        core.size = Size::new(800.0, line);
        core.editor.set_size(core.size);
        let wide = core.settle().expect("content height");
        assert!(wide < narrow && wide >= line);
        assert_eq!(wide % line, 0.0, "whole rows");
    }

    #[test]
    fn a_line_editor_is_one_row_and_a_note_its_box() {
        let mut line = core("a\nb\nc", Height::Line);
        let row = line.editor.line_height(&mut line.cx);
        assert_eq!(line.settle(), Some(row));
        let mut note = core("a\nb\nc", Height::Fill);
        assert_eq!(note.settle(), None);
    }

    #[test]
    fn only_an_editor_of_a_set_height_takes_the_wheel_from_the_page() {
        let takes =
            |height| EditorWidget::new(Rc::new(RefCell::new(core("a\nb", height)))).takes_wheel();
        assert!(takes(Height::Fill));
        assert!(!takes(Height::Content));
        assert!(!takes(Height::Line));
    }

    #[test]
    fn keys_type_what_they_say() {
        let typed = key_input(&DomKey::Character("é".into()), DomModifiers::empty(), None)
            .expect("a character");
        assert_eq!(typed.text.as_deref(), Some("é"));
        let undo = key_input(
            &DomKey::Character("z".into()),
            DomModifiers::CONTROL,
            Some("z"),
        )
        .expect("ctrl-z");
        assert!(undo.mods.ctrl && !undo.mods.shift);
        assert_eq!(
            key_input(&DomKey::Named(NamedKey::Enter), DomModifiers::empty(), None)
                .map(|key| key.key),
            Some(Key::Enter)
        );
        assert_eq!(
            key_input(&DomKey::Named(NamedKey::F20), DomModifiers::empty(), None),
            None,
            "the deal gesture is not the editor's"
        );
    }

    /// An `alt` chord is a command; written in an editor, it must not
    /// type its letter as well. AltGr (`ctrl-alt`) still types.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn an_alt_chord_types_nothing() {
        let r = DomKey::Character("r".into());
        let chord = key_input(&r, DomModifiers::ALT, Some("r")).expect("a key");
        assert_eq!(chord.text, None);
        let bare = key_input(&r, DomModifiers::ALT, None).expect("a key");
        assert_eq!(bare.text, None, "nor from the key itself");
        let at = DomKey::Character("@".into());
        let alt_gr = key_input(&at, DomModifiers::ALT | DomModifiers::CONTROL, Some("@"));
        assert_eq!(alt_gr.and_then(|key| key.text).as_deref(), Some("@"));
    }

    #[test]
    fn normal_a_writes_after_the_caret_and_o_on_a_new_line() {
        let mut core = core("ab", Height::Content);
        let data = |key: &str| DomKey::Character(key.to_owned());
        assert_eq!(
            core.normal_key(&data("a"), DomModifiers::empty(), &mut false)
                .0,
            crate::NormalKey::Insert
        );
        assert_eq!(core.editor.caret(), 1);
        let (answer, changed) = core.normal_key(&data("o"), DomModifiers::empty(), &mut false);
        assert_eq!(answer, crate::NormalKey::Insert);
        assert!(changed);
        assert_eq!(core.editor.text(), "ab\n");
        assert_eq!(
            core.normal_key(&data("u"), DomModifiers::empty(), &mut false),
            (crate::NormalKey::Handled, true)
        );
        assert_eq!(core.editor.text(), "ab");
        assert_eq!(
            core.normal_key(&data(" "), DomModifiers::empty(), &mut false)
                .0,
            crate::NormalKey::Passed
        );
    }

    #[test]
    fn only_an_editor_that_asks_shades_the_caret_s_row_in_its_text_colour() {
        let (changes, _) = futures::channel::mpsc::unbounded();
        let options = Options::new("a\nb", Height::Fill);
        let plain = Core::new(
            &options,
            None,
            None,
            Registers::default(),
            NextKey::default(),
            changes.clone(),
        );
        assert_eq!(plain.editor.theme().current_line, Color::TRANSPARENT);

        let mut shaded = Core::new(
            &options.current_line(),
            None,
            None,
            Registers::default(),
            NextKey::default(),
            changes,
        );
        let green = Color::from_rgb8(0x20, 0xc0, 0x40);
        shaded.apply_look(Look {
            color: green,
            ..Look::default()
        });
        let row = shaded.editor.theme().current_line;
        assert_eq!(
            row.to_rgba8().to_u8_array()[..3],
            green.to_rgba8().to_u8_array()[..3]
        );
        let alpha = row.components[3];
        assert!(alpha > 0.0 && alpha < 0.1, "a faint shade, not {alpha}");
    }

    #[test]
    fn insert_keys_go_as_rho_gui_s_did() {
        let (changes, mut changed) = futures::channel::mpsc::unbounded();
        let shell = Arc::new(Clipboard::default());
        let mut core = Core::new(
            &Options::new("", Height::Content),
            Some(shell.clone()),
            None,
            Registers::default(),
            NextKey::default(),
            changes,
        );
        let ctrl = DomModifiers::CONTROL;
        let none = DomModifiers::empty();
        let letter = |c: &str| DomKey::Character(c.into());
        let press = |core: &mut Core, key: DomKey, mods, text: Option<&str>| {
            if let Some(response) = core.key(&key, mods, text) {
                core.answered(&response);
            }
        };
        press(&mut core, letter("a"), none, Some("a"));
        // `ctrl-v` then a `ctrl` key, the `ctrl` pressed on its own
        // between: its control character. Then `escape`, and a letter.
        press(&mut core, letter("v"), ctrl, None);
        press(&mut core, DomKey::Named(NamedKey::Control), ctrl, None);
        press(&mut core, letter("x"), ctrl, None);
        press(&mut core, letter("v"), ctrl, None);
        press(&mut core, DomKey::Named(NamedKey::Escape), none, None);
        press(&mut core, letter("v"), ctrl, None);
        press(&mut core, letter("b"), none, Some("b"));
        assert_eq!(core.editor.text(), "a\u{18}\u{1b}b");
        // `ctrl-x` cuts nothing, and `ctrl-c` copies nothing but leaves.
        press(&mut core, letter("a"), ctrl, None);
        press(&mut core, letter("x"), ctrl, None);
        assert_eq!(core.editor.text(), "a\u{18}\u{1b}b");
        while changed.try_recv().is_ok() {}
        press(&mut core, letter("c"), ctrl, None);
        let leaves = std::iter::from_fn(|| changed.try_recv().ok())
            .any(|change| change.asks == Some(Ask::Normal));
        assert!(leaves, "ctrl-c leaves INS");
        assert!(
            shell.set.lock().unwrap().is_empty(),
            "nothing copied or cut"
        );
        // `ctrl-shift-v` and `shift-insert` ask for the clipboard.
        assert_eq!(core.keys.awaits_paste(), None);
        press(&mut core, letter("V"), ctrl | DomModifiers::SHIFT, None);
        let first = core.keys.awaits_paste();
        assert!(first.is_some(), "ctrl-shift-v pastes");
        press(
            &mut core,
            DomKey::Named(NamedKey::Insert),
            DomModifiers::SHIFT,
            None,
        );
        let second = core.keys.awaits_paste();
        assert!(second.is_some() && second != first, "shift-insert pastes");
    }

    /// `ctrl-r` and a register's name type what it holds at each caret, a
    /// piece each when the pieces match the carets; `escape`, `_` or a
    /// name no register has type nothing, and the key after is typed.
    #[test]
    fn ctrl_r_types_the_register_its_next_key_names() {
        let (changes, _changed) = futures::channel::mpsc::unbounded();
        let registers = Registers::default();
        let piece = |texts: &[&str]| texts.iter().map(|text| text.to_string()).collect();
        let named = |name| crate::Register::named(name).unwrap();
        registers.write(named('a'), piece(&["one"]), true, false);
        registers.write(named('b'), piece(&["L", "R"]), true, false);
        registers.write(named('c'), piece(&["p", "q", "r"]), true, false);
        let shell = Arc::new(Clipboard::default());
        let mut core = Core::new(
            &Options::new("x-y", Height::Content),
            Some(shell),
            None,
            registers,
            NextKey::default(),
            changes,
        );
        let ctrl = DomModifiers::CONTROL;
        let none = DomModifiers::empty();
        let letter = |c: &str| DomKey::Character(c.into());
        let press = |core: &mut Core, key: DomKey, mods, text: Option<&str>| {
            if let Some(response) = core.key(&key, mods, text) {
                core.answered(&response);
            }
        };
        let carets = |core: &mut Core, at: &[usize]| {
            let carets: Vec<_> = at.iter().map(|&at| (at, at)).collect();
            core.editor.set_selections(&mut core.cx, &carets, 0);
        };
        carets(&mut core, &[1, 3]);
        press(&mut core, letter("r"), ctrl, None);
        press(&mut core, letter("b"), none, Some("b"));
        assert_eq!(core.editor.text(), "xL-yR");
        assert_eq!(core.editor.selections(), [(2, 2), (5, 5)]);
        // Three pieces for two carets: all of them at each.
        carets(&mut core, &[0, 5]);
        press(&mut core, letter("r"), ctrl, None);
        press(&mut core, letter("c"), none, Some("c"));
        assert_eq!(core.editor.text(), "p\nq\nrxL-yRp\nq\nr");

        core.editor.set_text("");
        carets(&mut core, &[0]);
        // A capital names its letter; the caret goes after what it typed.
        press(&mut core, letter("r"), ctrl, None);
        press(&mut core, letter("A"), none, Some("A"));
        press(&mut core, letter("!"), none, Some("!"));
        assert_eq!(core.editor.text(), "one!");
        for stop in [
            (DomKey::Named(NamedKey::Escape), None),
            (letter("_"), Some("_")),
            (letter("%"), Some("%")),
            (letter("z"), Some("z")),
        ] {
            press(&mut core, letter("r"), ctrl, None);
            press(&mut core, stop.0, none, stop.1);
            assert_eq!(core.next_key.get(), Next::Any);
        }
        press(&mut core, letter("a"), none, Some("a"));
        assert_eq!(core.editor.text(), "one!a", "nothing typed, then `a`");

        // `"` waits on the clipboard: what this window put there comes
        // back a piece per caret.
        core.registers
            .write(crate::Register::Clipboard, piece(&["1", "2"]), true, false);
        carets(&mut core, &[0, 5]);
        press(&mut core, letter("r"), ctrl, None);
        press(&mut core, letter("\""), none, Some("\""));
        let request = core.keys.awaits_paste();
        assert!(request.is_some(), "the clipboard is asked for");
        core.paste(&blitz_traits::events::BlitzPasteEvent {
            request,
            content: Some(blitz_traits::events::Pasted::Text("1\n2".into())),
        });
        assert_eq!(core.editor.text(), "1one!a2");
    }

    /// A shell whose clipboard keeps what is set on it.
    #[derive(Default)]
    struct Clipboard {
        set: std::sync::Mutex<Vec<String>>,
    }

    impl ShellProvider for Clipboard {
        fn set_clipboard_text(
            &self,
            text: String,
        ) -> Result<(), blitz_traits::shell::ClipboardError> {
            self.set.lock().unwrap().push(text);
            Ok(())
        }

        fn request_clipboard(
            &self,
        ) -> Result<ClipboardRequest, blitz_traits::shell::ClipboardError> {
            Ok(ClipboardRequest::next())
        }
    }

    #[test]
    fn read_only_text_takes_moves_and_copy_but_not_typing() {
        let key = |key: DomKey, mods| EditorInput::Key(key_input(&key, mods, None).expect("a key"));
        let letter = |c: &str| DomKey::Character(c.into());
        assert!(writes(&key(letter("x"), DomModifiers::empty())));
        assert!(writes(&key(letter("z"), DomModifiers::CONTROL)));
        assert!(writes(&key(
            DomKey::Named(NamedKey::Backspace),
            DomModifiers::empty()
        )));
        assert!(writes(&EditorInput::Paste("x".into())));
        assert!(writes(&EditorInput::Ime(ImeInput::Commit("x".into()))));
        assert!(writes(&EditorInput::Ime(ImeInput::DeleteSurrounding {
            before_bytes: 1,
            after_bytes: 0
        })));
        assert!(!writes(&EditorInput::Ime(ImeInput::Enabled)));
        assert!(!writes(&key(letter("c"), DomModifiers::CONTROL)));
        assert!(!writes(&key(
            DomKey::Named(NamedKey::ArrowDown),
            DomModifiers::SHIFT
        )));
        assert!(!writes(&EditorInput::Wheel {
            delta: ScrollDelta::Lines(0.0, 1.0)
        }));
    }
}
