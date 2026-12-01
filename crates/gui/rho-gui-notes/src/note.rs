//! The `Note` screen: one note's title and whole text, to write in.

use std::rc::Rc;

use dioxus_native::prelude::*;
use jiff::Zoned;
use rho_dealer::facts::{Fact, Seen};
use rho_dealer::when::{CLEAR_SNOOZE, read_snooze, reminder_said, snooze_said};
use rho_dealer::{Address, Addressed as _};
use rho_gui_editor::{Editor, Height, NormalKey, Options, TextEditor, use_editor};
use rho_gui_frame::{
    Behaviour, CardHere, Command, Frame, Keyed, Mode, Prompt, ScreenProps, SearchPoint, Spelling,
    Target, use_frame, use_here, use_screen,
};
use rho_ledger::attention::{Said, Write};
use rho_notes::note::{NoteId, reminder, revision_of, title_of};

use crate::Notes;

/// What may follow `snooze note`.
const HOW_LONG: &str = "how long, such as 3h, tomorrow, mon 9am, or clear";

pub static SNOOZE_NOTE: Spelling = Spelling {
    name: "snooze note",
    aliases: &[
        ("snooze", 8),
        ("reminder", 8),
        ("remind me", 5),
        ("later", 6),
        ("defer", 6),
    ],
    argument: Some(HOW_LONG),
};

pub static UNSNOOZE_NOTE: Spelling = Spelling {
    name: "unsnooze note",
    aliases: &[
        ("unsnooze", 8),
        ("clear reminder", 9),
        ("remove reminder", 7),
        ("wake", 7),
    ],
    argument: None,
};

/// What an empty note reads.
const PLACEHOLDER: &str = "a note · its first line is its title";

/// The rules of both screens, which the frame puts in the document.
pub(crate) const CSS: &str = include_str!("notes.css");

#[allow(non_snake_case)]
pub fn NoteScreen(ScreenProps { address }: ScreenProps) -> Element {
    let frame = use_frame();
    let notes: Notes = use_hook(|| frame.published().expect("rho_gui_notes::make publishes it"));
    let note = NoteId::from_address(&address).expect("the notes system opens only notes");
    // Shared, not copied, as the screen is drawn again on every key.
    let started = use_hook(|| notes.take_started(note).map(Rc::<str>::from));
    let first = use_hook(|| match &started {
        Some(text) => text.clone(),
        None => notes.text(&frame.attention().peek().marks, note).into(),
    });
    let editor = use_editor(|| Options::new(first.to_string(), Height::Fill));
    let here = use_here();
    let mut mode = here.mode;
    use_screen(move || {
        Behaviour::new()
            .keys(move |event, keys| match keys {
                // Typed on before the editor has the keyboard, as straight
                // after `o`: it goes in all the same.
                Mode::Insert => {
                    let mut editor = editor;
                    match editor.type_ahead(event) {
                        true => Keyed::Handled,
                        false => Keyed::Passed,
                    }
                }
                // Only a thread's mock types in `MOCK`.
                Mode::Mock => Keyed::Passed,
                Mode::Normal => {
                    let (mut editor, mut mode) = (editor, mode);
                    match editor.normal_key(event) {
                        NormalKey::Handled => Keyed::Handled,
                        NormalKey::Insert => {
                            mode.set(Mode::Insert);
                            editor.focus();
                            Keyed::Handled
                        }
                        NormalKey::Passed => Keyed::Passed,
                        NormalKey::Select => {
                            frame.ask(Prompt::select_within(move |text| {
                                let mut editor = editor;
                                editor.select_within(text)
                            }));
                            Keyed::Handled
                        }
                    }
                }
            })
            .commands(move || commands(frame, notes, note))
            .selecting(move || editor.extending())
            .card(|| CardHere::Reminder)
    });
    use_synced(frame, notes, note, editor, started.is_some());
    // A note opens with the point after its last word, as rho-gui's
    // did; only one just started opens in `INS`.
    use_hook(move || {
        let mut editor = editor;
        editor.select(first.len(), first.len());
        if started.is_some() {
            mode.set(Mode::Insert);
            editor.focus();
        }
    });
    // Opened on a line `Places` found in the note: the caret lands on it.
    use_effect(move || {
        let mut at = here.at;
        let Some(point) = at() else {
            return;
        };
        at.set(None);
        if let SearchPoint::Line(row) = point {
            let start = line_start(&editor.text(), row);
            let mut editor = editor;
            editor.select(start, start);
        }
    });
    // Leaving the note, for `NOR` or another screen, writes it at once.
    // Shown, it is the note `Notes` picks next: a note made in the
    // background, as the window restores its places, was not viewed.
    use_effect(move || {
        let shown = here.shown();
        if !shown || mode() == Mode::Normal {
            notes.save(note);
        }
        if shown {
            notes.viewed(note);
        }
    });
    // Closed (`q`), it is gone before it is hidden.
    use_drop(move || notes.save(note));

    let minute = rho_gui_frame::use_minute(frame);
    // The first line is enough for the title, and is empty only when the
    // whole text is.
    let first_line = editor.first_line();
    let title = title_of(&first_line);
    let attention = frame.attention();
    // Drawn again each minute, so a reminder says when it is due, but
    // against the time it is drawn: `unsnooze note` makes it due now, not
    // at the minute.
    minute.read();
    let now = Zoned::now();
    let reminder = reminder(&attention.read().marks, &address)
        .map(|snooze| reminder_said(&snooze.until.to_zoned(now.time_zone().clone()), &now));
    rsx! {
        div { class: "notes",
        div { class: "notes-sheet",
            div { class: "heading",
                span { class: "title", "{title}" }
                if let Some(reminder) = reminder {
                    span { class: "marker", "{reminder}" }
                }
            }
            div { class: "note-text",
                Editor { editor, caret: true, class: "note-editor" }
                if first_line.is_empty() {
                    div { class: "placeholder", "{PLACEHOLDER}" }
                }
            }
        }
        }
    }
}

/// Keeps `editor` and the model agreeing on `note`: what the user types
/// goes to the model, which writes it once they stop, and another
/// device's text shows unless the user is typing. The newest text wins
/// (`product/notes.md`): what is typed over another device's text is
/// written after it. `started`: the text is the user's words, not yet
/// written, so they are written as typed.
fn use_synced(frame: Frame, notes: Notes, note: NoteId, editor: TextEditor, started: bool) {
    // The version of the editor's text the ledger or the model last
    // agreed with. A version, not the text, so a key copies the text
    // once, to hand the model.
    let mut synced = use_signal(|| (!started).then(|| editor.version()));
    // The user typed: the model holds it until it is written.
    use_effect(move || {
        let version = editor.version();
        if *synced.peek() != Some(version) {
            synced.set(Some(version));
            notes.edited(note, editor.text());
        }
    });
    // Another device wrote: its text shows unless the user is typing, or
    // typed what the effect above has not handed the model yet.
    use_effect(move || {
        let attention = frame.attention();
        let attention = attention.read();
        if notes.typing(note) || *synced.peek() != Some(editor.version()) {
            return;
        }
        let mut editor = editor;
        editor.set_text(revision_of(&attention.marks, &note.address()));
        synced.set(Some(editor.version()));
    });
}

/// `snooze note` and `unsnooze note` on the note in view.
/// Where line `row` of `text` starts, as a byte offset; the end of the
/// text past its last line.
fn line_start(text: &str, row: u32) -> usize {
    text.split_inclusive('\n')
        .take(row as usize)
        .map(str::len)
        .sum()
}

fn commands(frame: Frame, notes: Notes, note: NoteId) -> Vec<Command> {
    let attention = frame.attention();
    let marks = &attention.peek().marks;
    let title = notes.title(marks, note);
    let reminded = reminder(marks, &note.address()).is_some();
    vec![
        Command::new(&SNOOZE_NOTE, move |frame, _, typed| {
            snooze(frame, notes, note, typed)
        })
        .keys("space s")
        .target(Target::Shown(title.clone()))
        .here(),
        Command::new(&UNSNOOZE_NOTE, move |frame, _, _| {
            unsnooze(frame, notes, note)
        })
        .target(Target::Shown(match reminded {
            true => title,
            false => "no reminder here".to_owned(),
        }))
        .here(),
    ]
}

/// Sets the note's reminder at the time `typed` says, asking for one when
/// it says none.
fn snooze(frame: Frame, notes: Notes, note: NoteId, typed: Option<String>) {
    let Some(typed) = typed.filter(|typed| !typed.trim().is_empty()) else {
        return frame.commands_prompt(&format!("{} ", SNOOZE_NOTE.name));
    };
    if typed.trim().eq_ignore_ascii_case(CLEAR_SNOOZE) {
        return unsnooze(frame, notes, note);
    }
    let now = Zoned::now();
    let until = match read_snooze(&typed, &now) {
        Ok(until) => until,
        Err(reason) => {
            // The line comes back as it was, for the user to fix.
            frame.commands_prompt(&format!("{} {typed}", SNOOZE_NOTE.name));
            return frame.echo(format!("{}: {reason}", SNOOZE_NOTE.name));
        }
    };
    // What is being typed is the note the reminder brings back.
    notes.save(note);
    let address = note.address();
    let title = notes.title(&frame.attention().peek().marks, note);
    if revision_of(&frame.attention().peek().marks, &address).is_empty() {
        return frame.echo(format!("{}: the note is empty", SNOOZE_NOTE.name));
    }
    let said = snooze_said(&until.resolve(&now).to_zoned(now.time_zone().clone()), &now);
    let fact = Fact::Snooze {
        node: address.clone(),
        until,
    };
    remember(frame, &SNOOZE_NOTE, address, fact);
    frame.echo(format!("{said}: {title}"));
}

/// Takes the note's reminder back: done clears it.
fn unsnooze(frame: Frame, notes: Notes, note: NoteId) {
    let address = note.address();
    let (reminded, title) = {
        let attention = frame.attention();
        let marks = &attention.peek().marks;
        (
            reminder(marks, &address).is_some(),
            notes.title(marks, note),
        )
    };
    if !reminded {
        return frame.echo(format!("{}: nothing snoozed here", UNSNOOZE_NOTE.name));
    }
    let fact = Fact::Settled {
        node: address.clone(),
        seen: Seen::Whole,
    };
    remember(frame, &UNSNOOZE_NOTE, address, fact);
    frame.echo(format!("reminder cleared: {title}"));
}

/// Says `fact` in the ledger, for `undo` to take back.
fn remember(frame: Frame, spelling: &Spelling, address: Address, fact: Fact) {
    let taken = frame.say(vec![Write::Fact(fact)]);
    frame
        .attention()
        .write()
        .said
        .push(Said::facts(spelling.name, address, taken));
}

#[cfg(test)]
mod tests {
    use dioxus_native::prelude::*;
    use rho_dealer::Addressed as _;
    use rho_gui_editor::{Height, Options, TextEditor, use_editor};
    use rho_gui_frame::{Font, Frame, Line, Start, Theme, use_frame_root};
    use rho_notes::note::{NoteId, notes_address, revision_of, write_for};

    use super::{line_start, use_synced};
    use crate::Notes;

    struct NoLine;

    impl Line for NoLine {
        fn text(&self) -> String {
            String::new()
        }

        fn start(&self, _text: &str) {}

        fn key(&self, _key: &KeyboardData) -> bool {
            false
        }

        fn view(&self) -> Element {
            rsx! {}
        }
    }

    /// The note in view: it says `one` when it opens.
    const NOTE: NoteId = NoteId(uuid::Uuid::from_u128(7));

    /// A window with the note's editor kept in step with the model as the
    /// `Note` screen keeps it.
    fn window() -> Element {
        let frame = use_frame_root(NoLine, || {
            let db = rho_db::RhoDb::in_memory();
            Start {
                attention: rho_ledger::attention::Attention::open(db.clone()),
                db,
                runtime: tokio::runtime::Handle::current(),
                systems: vec![crate::make],
                hosts: Vec::new(),
                first: notes_address(),
                font: Font {
                    family: "Rho Font".to_owned(),
                    weight: 400,
                },
                theme: Theme::OkSolarP3,
            }
        });
        let notes: Notes =
            use_hook(|| frame.published().expect("rho_gui_notes::make publishes it"));
        use_hook(|| write(frame, "one"));
        let editor = use_editor(|| {
            Options::new(
                notes.text(&frame.attention().peek().marks, NOTE),
                Height::Fill,
            )
        });
        use_synced(frame, notes, NOTE, editor, false);
        use_context_provider(|| editor);
        rsx! {}
    }

    /// `text` written into the note, as from another device.
    fn write(frame: Frame, text: &str) {
        let write = write_for(&frame.attention().peek().marks, NOTE, text.to_owned());
        frame.say(write.into_iter().collect());
    }

    /// The window, its effects run; in the runtime entered.
    struct Window {
        dom: VirtualDom,
        frame: Frame,
        notes: Notes,
        editor: TextEditor,
    }

    impl Window {
        fn open() -> Self {
            let mut dom = VirtualDom::new(window);
            dom.rebuild_in_place();
            let frame: Frame = dom.in_scope(ScopeId::APP, consume_context);
            let editor: TextEditor = dom.in_scope(ScopeId::APP, consume_context);
            let notes = dom.in_runtime(|| frame.published().expect("published"));
            let mut window = Self {
                dom,
                frame,
                notes,
                editor,
            };
            window.settle();
            window
        }

        /// Every effect the changes woke, then the render.
        fn settle(&mut self) {
            for _ in 0..4 {
                self.dom.process_events();
                self.dom.render_immediate_to_vec();
            }
        }

        /// The user types `text` at the end.
        fn key(&self, text: &str) {
            let mut editor = self.editor;
            self.dom
                .in_runtime(|| editor.insert(editor.text().len(), text));
        }

        fn another_device_writes(&self, text: &str) {
            self.dom.in_runtime(|| write(self.frame, text));
        }

        /// What the editor shows.
        fn shown(&self) -> String {
            self.dom.in_runtime(|| self.editor.text())
        }

        /// Whether the model holds typed text to write.
        fn typing(&self) -> bool {
            self.dom.in_runtime(|| self.notes.typing(NOTE))
        }

        /// What the ledger says the note is.
        fn written(&self) -> String {
            self.dom.in_runtime(|| {
                revision_of(&self.frame.attention().peek().marks, &NOTE.address()).to_owned()
            })
        }

        /// The user leaves the note, which writes what they typed.
        fn leave(&self) {
            self.dom.in_runtime(|| self.notes.save(NOTE));
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
    }

    /// Another device's text shows in the open note, and the change it
    /// makes in the editor is not taken for the user's typing and
    /// written back.
    #[test]
    fn another_devices_text_shows_and_is_not_written_back() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let mut window = Window::open();
        assert_eq!(window.shown(), "one");
        assert!(!window.typing());
        window.another_device_writes("two");
        window.settle();
        assert_eq!(window.shown(), "two");
        assert!(!window.typing(), "not handed to the model to write back");
        assert_eq!(window.written(), "two");
    }

    /// Another device's text while the user is typing, not yet written,
    /// does not replace what they typed; theirs, newest, is written over
    /// it once they leave.
    #[test]
    fn another_devices_text_does_not_replace_what_is_being_typed() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let mut window = Window::open();
        window.key("x");
        window.settle();
        assert!(window.typing());
        window.another_device_writes("two");
        window.settle();
        assert_eq!(window.shown(), "onex");
        window.leave();
        assert_eq!(window.written(), "onex");
    }

    /// A key and another device's text in one tick, the key first: the
    /// key stays, the other text does not replace it, and the typed text,
    /// newest, is written over it once the user leaves.
    #[test]
    fn a_key_then_another_devices_text_keeps_the_key() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let mut window = Window::open();
        window.key("x");
        window.another_device_writes("two");
        window.settle();
        assert_eq!(window.shown(), "onex");
        assert!(window.typing());
        assert_eq!(window.written(), "two", "the other device's, until left");
        window.leave();
        assert_eq!(window.written(), "onex", "the newest text wins");
    }

    /// The other order in one tick: the other device's text lands first,
    /// while the key is not yet the model's, so the model is not typing;
    /// the key stays all the same.
    #[test]
    fn another_devices_text_then_a_key_keeps_the_key() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let mut window = Window::open();
        window.another_device_writes("two");
        window.key("x");
        window.settle();
        assert_eq!(window.shown(), "onex");
        assert!(window.typing());
        window.leave();
        assert_eq!(window.written(), "onex");
    }

    #[test]
    fn a_row_starts_after_the_newlines_before_it() {
        let text = "title\n\nthird é line\nlast";
        assert_eq!(line_start(text, 0), 0);
        assert_eq!(line_start(text, 1), 6);
        assert_eq!(line_start(text, 2), 7);
        assert_eq!(line_start(text, 3), 21);
        assert_eq!(&text[line_start(text, 3)..], "last");
        assert_eq!(line_start(text, 9), text.len());
    }
}
