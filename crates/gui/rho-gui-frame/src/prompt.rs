//! The one line that asks (`window.Prompt`). `Places` and `Commands` are
//! prompts the frame builds; a system asks its own questions the same way.
//! While a prompt is open it takes every key (`window.a prompt takes the
//! keys`).

use std::ops::Range;
use std::rc::Rc;

use crate::Frame;

/// The answers that fit a line, best first.
pub type Answers = Rc<dyn Fn(&str) -> Vec<Answer>>;

/// One answer that fits what is typed, with a word on what it is.
/// Literals end in `..Default::default()`: most answers are a text and a
/// word.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    /// What the row says, and what `tab` puts on the line.
    pub text: String,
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
    /// text's colour: `new project kelp`. `tab` takes the text alone.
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
    /// The answers are words for the last word on the line, which `tab`
    /// completes, rather than whole lines.
    pub completes_last_word: bool,
    /// Told every line as it is typed, the first included: `Places` starts
    /// its search of remembered words, whose rows come in later.
    pub typed: Option<Rc<dyn Fn(Frame, &str)>>,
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
            completes_last_word: false,
            typed: None,
        }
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
        self.completes_last_word = true;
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
