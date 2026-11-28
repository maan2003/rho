use jiff::Timestamp;
use jiff::tz::TimeZone;
use rho_dealer::facts::{Device, Entry, Fact};
use rho_frame::when::SnoozeUnit;

use super::*;

const LAPTOP: Device = Device([1; 16]);

/// The user's marks, said one at a time a minute apart.
#[derive(Default)]
struct World {
    marks: Marks,
    minute: i64,
}

impl World {
    fn at(&mut self) -> jiff::Zoned {
        self.minute += 1;
        Timestamp::from_second(1_800_000_000 + self.minute * 60)
            .unwrap()
            .to_zoned(TimeZone::UTC)
    }

    fn say(&mut self, fact: Fact) {
        let at = self.at();
        self.marks.apply([Entry {
            device: LAPTOP,
            at,
            fact,
        }]);
    }

    fn note(&mut self, body: &str) -> NoteId {
        let note = NoteId(uuid::Uuid::new_v4());
        self.write(note, body, false);
        note
    }

    fn write(&mut self, note: NoteId, body: &str, deleted: bool) {
        let created = self.marks.get(&note.address()).created_ms.map_or_else(
            || self.at().timestamp(),
            |ms| Timestamp::from_millisecond(ms).unwrap(),
        );
        self.say(Fact::Wrote {
            note: note.0,
            text: body.to_owned(),
            created,
        });
        if deleted {
            self.say(Fact::Deleted { note: note.0 });
        }
    }
}

fn thread(n: u32) -> Address {
    Address::new("thread", format!("00000000000000ff/{n}"))
}

/// `Places` lists every note that has text, by its first line, a
/// private reply as one, with a later revision newer; a deleted note is
/// not there.
#[test]
fn places_find_every_note_by_its_first_line() {
    let mut world = World::default();
    let older = world.note("older\nand more");
    let reply = world.note("a reply");
    world.say(Fact::About {
        node: reply.address(),
        about: Some(thread(7)),
    });
    let untitled = world.note("\nits first line is intentionally empty");
    let gone = world.note("gone");
    world.write(gone, "gone", true);
    world.write(older, "older, edited last", false);
    let mut found = super::found(&world.marks, |note| {
        note_title(&world.marks, &note.address())
    });
    found.sort_by_key(|found| std::cmp::Reverse(found.recency));
    let seen: Vec<(Address, &str, &str)> = found
        .iter()
        .map(|found| {
            (
                found.address.clone(),
                found.title.as_str(),
                found.description.as_str(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            (older.address(), "older, edited last", "note"),
            (untitled.address(), UNTITLED, "note"),
            (reply.address(), "a reply", "private reply"),
        ]
    );
}

#[test]
fn a_reply_shows_its_mails_words_and_its_notes_age_not_just_the_thread() {
    let now = Timestamp::from_second(1_800_000_000)
        .unwrap()
        .to_zoned(TimeZone::UTC);
    let written = Timestamp::from_second(1_800_000_000 - 7 * 60).unwrap();
    let mut listed = Listed {
        note: NoteId(uuid::Uuid::new_v4()),
        title: "verify on CI too".into(),
        preview: "it failed last night".into(),
        written,
        reply: Some(ReplyContext {
            mail: Some("Can this ship before noon on Friday?".into()),
            thread: Some("Fix the flaky test".into()),
        }),
        reminder: None,
    };
    let (text, styles) = list::row(&listed, &now, 0, &chars);
    assert_eq!(
        text,
        "verify on CI too  it failed last night  ↳ Can this ship before noon on Friday? · Fix the flaky test  7m"
    );
    assert_eq!(&text[styles[0].1.clone()], "verify on CI too");
    assert_eq!(styles[1].0, list::Class::Muted);
    assert_eq!(
        &text[styles[1].1.clone()],
        &text["verify on CI too".len()..]
    );

    listed.reply = Some(ReplyContext::default());
    assert!(
        list::row(&listed, &now, 0, &chars)
            .0
            .contains("↳ private reply")
    );
    listed.reply = None;
    assert_eq!(
        list::row(&listed, &now, 0, &chars).0,
        "verify on CI too  it failed last night  7m"
    );
}

/// On the sheet a row's age sits at its right edge, and a long row is cut
/// before it rather than running into it or wrapping under it.
#[test]
fn a_rows_age_is_flush_right_and_a_long_row_is_cut_before_it() {
    let now = Timestamp::from_second(1_800_000_000)
        .unwrap()
        .to_zoned(TimeZone::UTC);
    let mut listed = Listed {
        note: NoteId(uuid::Uuid::new_v4()),
        title: "verify on CI too".into(),
        preview: "it failed last night".into(),
        written: Timestamp::from_second(1_800_000_000 - 7 * 60).unwrap(),
        reply: None,
        reminder: None,
    };
    let (text, _) = list::row(&listed, &now, 60, &chars);
    assert_eq!(text.chars().count(), 60);
    assert!(text.starts_with("verify on CI too  it failed last night  "));
    assert!(text.ends_with(" 7m"), "{text:?}");

    listed.preview = "words ".repeat(20);
    let (text, styles) = list::row(&listed, &now, 40, &chars);
    assert_eq!(text.chars().count(), 40, "{text:?}");
    assert!(text.ends_with("…  7m"), "{text:?}");
    assert_eq!(&text[styles[0].1.clone()], "verify on CI too");

    // Cut inside the title, the title's colour stops at the cut.
    listed.title = "é".repeat(30);
    let (text, styles) = list::row(&listed, &now, 20, &chars);
    assert_eq!(text.chars().count(), 20, "{text:?}");
    assert_eq!(&text[styles[0].1.clone()], "é".repeat(15));
}

/// Every character one column wide.
fn chars(text: &str) -> f32 {
    text.chars().count() as f32
}

/// The list's font is not monospace: a row is padded and cut by how wide
/// its letters are, not by how many there are.
#[test]
fn a_row_of_narrow_letters_is_padded_and_cut_by_their_width() {
    let now = Timestamp::from_second(1_800_000_000)
        .unwrap()
        .to_zoned(TimeZone::UTC);
    let narrow = |text: &str| -> f32 {
        text.chars()
            .map(|character| if character == 'i' { 0.5 } else { 1. })
            .sum()
    };
    let mut listed = Listed {
        note: NoteId(uuid::Uuid::new_v4()),
        title: "iiii".into(),
        preview: String::new(),
        written: Timestamp::from_second(1_800_000_000 - 7 * 60).unwrap(),
        reply: None,
        reminder: None,
    };
    let (text, _) = list::row(&listed, &now, 20, &narrow);
    assert_eq!(narrow(&text), 20., "{text:?}");
    assert_eq!(text.chars().count(), 22, "{text:?}");

    listed.title = "i".repeat(60);
    let (text, styles) = list::row(&listed, &now, 20, &narrow);
    assert_eq!(narrow(&text), 20., "{text:?}");
    assert_eq!(&text[styles[0].1.clone()], "i".repeat(30));
}

/// A row says when its reminder comes due, on the user's clock: the hour
/// today, the day and hour after, and that it is due once it is.
#[test]
fn a_row_says_when_its_reminder_is_due() {
    // Friday 15 January 2027, 08:00 UTC.
    let now = Timestamp::from_second(1_800_000_000)
        .unwrap()
        .to_zoned(TimeZone::UTC);
    let mut listed = Listed {
        note: NoteId(uuid::Uuid::new_v4()),
        title: "Call the dentist".into(),
        preview: String::new(),
        written: now.timestamp() - jiff::SignedDuration::from_mins(7),
        reply: None,
        reminder: None,
    };
    let row = |listed: &Listed| list::row(listed, &now, 0, &chars).0;
    let in_mins = |mins| Some(now.timestamp() + jiff::SignedDuration::from_mins(mins));
    listed.reminder = in_mins(90);
    assert_eq!(row(&listed), "Call the dentist  reminder 09:30  7m");
    listed.reminder = in_mins(25 * 60);
    assert_eq!(
        row(&listed),
        "Call the dentist  reminder Sat 16 Jan 09:00  7m"
    );
    listed.reminder = in_mins(-1);
    assert_eq!(row(&listed), "Call the dentist  reminder due  7m");
    let styles = list::row(&listed, &now, 0, &chars).1;
    assert_eq!(styles[1].0, list::Class::Muted, "the reminder is quiet");
}

/// A window over the notes alone.
fn notes_window(cx: &mut gpui::TestAppContext) -> gpui::WindowHandle<Frame> {
    use std::rc::Rc;

    use gpui::AppContext as _;
    use rho_frame::AnySystem;

    cx.update(|cx| {
        assets::Assets.load_test_fonts(cx);
        let settings = settings::SettingsStore::test(cx);
        cx.set_global(settings);
        theme_settings::init(theme::LoadThemes::JustBase, cx);
        release_channel::init(semver::Version::new(0, 0, 0), cx);
        editor::init(cx);
    });
    cx.add_window(|window, cx| {
        let frame = FrameLink::new(window.window_handle().downcast::<Frame>().unwrap());
        let notes = cx.new(|cx| NoteSystem::new(frame, cx));
        let db = rho_db::RhoDb::in_memory();
        Frame::new(
            db,
            vec![AnySystem::new(notes)],
            Vec::new(),
            Rc::new(|| {}),
            window,
            cx,
        )
    })
}

/// `space s` on an open note sets its reminder and leaves the note on
/// screen, its status line saying when; it is no card until then.
#[gpui::test]
fn a_reminder_set_on_an_open_note_shows_on_its_status_line(cx: &mut gpui::TestAppContext) {
    let window = notes_window(cx);
    cx.run_until_parked();
    let note = window
        .update(cx, |frame, window, cx| {
            start_note(frame, "Call the dentist".into(), window, cx);
            NoteId::from_address(frame.current_address()).expect("a note in view")
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |frame, window, cx| {
            assert_eq!(frame.current_surface().status(cx), None, "no reminder yet");
            frame.snooze(&note.address(), SnoozeUnit::Hours, Some(2), window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |frame, _, cx| {
            assert_eq!(
                frame.current_address(),
                &note.address(),
                "still on the note"
            );
            let status = frame.current_surface().status(cx).expect("the reminder");
            assert!(status.starts_with("reminder "), "{status}");
            assert!(frame.hand().cards.is_empty(), "not yet due");
        })
        .unwrap();
}

/// The find line takes the prompt's editing keys: `ctrl-w` takes only the
/// last word, `ctrl-a` goes to the start without changing the text, and
/// `ctrl-u` clears it.
#[gpui::test]
fn the_find_line_edits_like_a_prompt(cx: &mut gpui::TestAppContext) {
    use gpui::{Focusable as _, VisualTestContext};

    let window = notes_window(cx);
    cx.run_until_parked();
    let list = window
        .update(cx, |frame, window, cx| {
            frame.open(notes_address(), window, cx);
            frame
                .current_surface()
                .view()
                .downcast::<NotesView>()
                .expect("the list of notes")
        })
        .unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let query = list.read_with(&cx, |list, _| list.query.clone());
    cx.update(|window, cx| {
        query.update(cx, |query, cx| query.set_text("find the  milk", window, cx));
        let find = list.read(cx).query.focus_handle(cx);
        window.focus(&find, cx);
        query.update(cx, |query, cx| {
            query.move_to_end(&editor::actions::MoveToEnd, window, cx)
        });
    });
    let text = |cx: &mut VisualTestContext| query.read_with(cx, |query, cx| query.text(cx));

    cx.simulate_keystrokes("ctrl-w");
    assert_eq!(text(&mut cx), "find the  ");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("now ");
    assert_eq!(text(&mut cx), "now find the  ", "ctrl-a moved to the start");
    cx.simulate_keystrokes("ctrl-u");
    assert_eq!(text(&mut cx), "");
}
