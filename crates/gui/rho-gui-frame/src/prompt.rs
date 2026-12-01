//! The one line that asks (`window.Prompt`). `Places` and `Commands` are
//! prompts the frame builds; a system asks its own questions the same way.
//! While a prompt is open it takes every key (`window.a prompt takes the
//! keys`).

use std::ops::Range;
use std::rc::Rc;

use dioxus_native::prelude::{Element, KeyboardData};

use crate::Frame;

/// The line a prompt is typed on, which edits as rho-gui's minibuffer, an
/// editor, did. The window's binary gives the frame rho-gui-editor's
/// ([`crate::use_frame_root`]): that crate builds on the frame, so the
/// frame cannot build on it. The frame keeps the prompt's own keys
/// (`enter`, `escape`, `tab`, choosing) and hands the line the rest; the
/// keyboard focus stays on the screen under the prompt.
pub trait Line {
    /// What is typed so far; reading it follows it.
    fn text(&self) -> String;
    /// Starts the line again with `text`, the caret at its end and nothing
    /// to undo.
    fn start(&self, text: &str);
    /// A key that edits the line: whether the line took it.
    fn key(&self, key: &KeyboardData) -> bool;
    /// The line drawn, with its caret.
    fn view(&self) -> Element;
}

/// The answers that fit a line, best first.
pub type Answers = Rc<dyn Fn(&str) -> Vec<Answer>>;

/// One answer that fits what is typed, with a word on what it is.
/// Literals end in `..Default::default()`: most answers are a text and a
/// word.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    /// What the row says, and what `tab` puts on the line.
    pub text: String,
    /// More words may follow it on the line, as after a command that
    /// takes a value or a place: `tab` leaves a space after it.
    pub more: bool,
    /// The bytes of `text` the typed words matched, drawn `marked`.
    pub marks: Vec<Range<usize>>,
    /// The quiet word on what it is, shown after it.
    pub word: String,
    /// The keys that do the same without the prompt, flush right:
    /// `space d`. Empty for none.
    pub keys: String,
    /// What the asker knows it by, such as an address key.
    pub key: String,
    pub shape: Shape,
}

/// How an answer's row is laid out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Shape {
    /// The text, then its word, on one line.
    #[default]
    Row,
    /// A command, with the words typed after its name, which it takes:
    /// drawn between its name and its word.
    Given(String),
    /// The text, led by words that say what choosing it does, in the
    /// text's colour: `rename label kelp`. `tab` takes the text alone.
    Led(String),
    /// A place in `Places`: its name, `detail` (its card or status words),
    /// then its word (where it is), each in a column every place shares.
    Place {
        detail: String,
        detail_marks: Vec<Range<usize>>,
        word_marks: Vec<Range<usize>>,
        /// It waits as a card: the detail is its card words, in
        /// `attention`.
        waits: bool,
        /// The host it lives on is away: a quiet `away` follows its name,
        /// as on the desk.
        away: bool,
    },
    /// Words found in what a place remembers: the text names the place,
    /// and `line` is the matching line, under it.
    Found {
        line: String,
        line_marks: Vec<Range<usize>>,
    },
}

#[derive(Clone)]
pub struct Prompt {
    /// `detach host:`, `runtime (sol-medium):`.
    pub question: String,
    /// What the line starts with, such as `snooze thread `.
    pub line: String,
    /// The answers that fit the line, best first, asked on every keystroke.
    pub answers: Answers,
    /// Takes the typed line and the chosen answer, if any fits. The
    /// prompt is closed before it runs.
    pub answer: Rc<dyn Fn(Frame, String, Option<Answer>)>,
    /// What `escape` means beyond closing it, as declining to pair.
    pub cancel: Option<Rc<dyn Fn(Frame)>>,
    /// What answers it: the line, or one of the rows.
    pub takes: Takes,
    /// Whether rows for the line may still come in, so that none yet is
    /// not yet no match: `Places` while it searches remembered words.
    pub searching: Option<Rc<dyn Fn() -> bool>>,
    /// Told every line as it is typed, the first included: `Places` starts
    /// its search of remembered words, whose rows come in later.
    pub typed: Option<Rc<dyn Fn(Frame, &str)>>,
}

/// What answers a prompt, as rho-gui told its free text from its pickers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Takes {
    /// The line itself; the rows offer what to write.
    #[default]
    Line,
    /// The line, whose last word `tab` completes from the rows, which
    /// are words rather than whole lines.
    LastWord,
    /// One of the rows, which the line finds: the prompt counts them,
    /// `0/0` included, and says so when none answers (`Places`,
    /// `Commands`).
    Row,
}

impl Prompt {
    pub fn new(
        question: impl Into<String>,
        answers: impl Fn(&str) -> Vec<Answer> + 'static,
        answer: impl Fn(Frame, String, Option<Answer>) + 'static,
    ) -> Self {
        Self {
            question: question.into(),
            line: String::new(),
            answers: Rc::new(answers),
            answer: Rc::new(answer),
            cancel: None,
            takes: Takes::Line,
            searching: None,
            typed: None,
        }
    }

    /// `select:`, which `s` asks in an editor: `select` selects each
    /// match of the answer within the selections and says how many; with
    /// none, the echo line says so.
    pub fn select_within(select: impl Fn(&str) -> usize + 'static) -> Self {
        Self::new(
            "select:",
            |_| Vec::new(),
            move |frame, text, _| {
                if !text.is_empty() && select(&text) == 0 {
                    frame.echo(format!("select: no {text}"));
                }
            },
        )
    }

    pub fn on_cancel(mut self, cancel: impl Fn(Frame) + 'static) -> Self {
        self.cancel = Some(Rc::new(cancel));
        self
    }

    pub fn on_typed(mut self, typed: impl Fn(Frame, &str) + 'static) -> Self {
        self.typed = Some(Rc::new(typed));
        self
    }

    pub fn completes_last_word(mut self) -> Self {
        self.takes = Takes::LastWord;
        self
    }

    /// One of the rows answers it, not the line.
    pub fn chooses_row(mut self) -> Self {
        self.takes = Takes::Row;
        self
    }

    /// `searching` says whether rows for the line may still come in.
    pub fn searching(mut self, searching: impl Fn() -> bool + 'static) -> Self {
        self.searching = Some(Rc::new(searching));
        self
    }

    pub fn line(mut self, line: impl Into<String>) -> Self {
        self.line = line.into();
        self
    }
}

/// The rows that hold the typed words, in their key or what they are.
pub(crate) fn matching(rows: &[Answer], line: &str) -> Vec<Answer> {
    let needle = line.trim().to_lowercase();
    rows.iter()
        .filter(|row| {
            row.text.to_lowercase().contains(&needle) || row.word.to_lowercase().contains(&needle)
        })
        .cloned()
        .collect()
}
