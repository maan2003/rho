//! What the user said, as the frame asks for it and shows it.
//!
//! The ledger and the marks live in [`rho_ledger::attention`]; the frame
//! holds one [`Attention`] and keeps the verdicts `space u` takes back.

use std::rc::Rc;

use gpui::{Context, Window};
use rho_dealer::Marks;
pub use rho_ledger::attention::{Attention, PAIRED, Takeback, Verdict, Write};
use rho_ledger::stream::LedgerEvent;
use rho_ledger::{Pairing, Secret};
use rho_window::style::StyleClass;

use crate::frame::Frame;
use crate::minibuffer::{Candidate, token_start};

/// How the journal names a verdict.
pub fn journal_verdict(verdict: &Verdict) -> rho_journal::DealerVerdict {
    match verdict {
        Verdict::Done => rho_journal::DealerVerdict::Done,
        Verdict::Mute => rho_journal::DealerVerdict::Mute,
        Verdict::Unmute => rho_journal::DealerVerdict::Unmute,
        Verdict::Snooze(_) => rho_journal::DealerVerdict::Defer,
    }
}

/// What verdict undo takes back.
pub struct Undo {
    pub verb: String,
    pub takeback: Vec<Takeback>,
    pub address: rho_dealer::Address,
    pub verdict: rho_journal::DealerVerdict,
}

const UNVERIFIED: &str = "secret phrase kept · it is checked when the first host answers";
const REFUSED_PHRASE: &str = "this phrase does not open what your other devices wrote";

/// The pairing question the frame still owes the user: the words to put
/// back on the prompt, and why they were refused.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PairingAsk {
    pub(crate) typed: String,
    pub(crate) problem: Option<String>,
}

impl Frame {
    /// What the user said, as this device holds it: every fact, and each
    /// note's newest revision ([`Marks::note`]). A system whose things are
    /// the user's own (notes) reads them here and says new ones
    /// through [`Frame::write_marks`]; a note's revision carries only text
    /// the user typed.
    pub fn marks(&self) -> &Marks {
        &self.attention.marks
    }

    pub(crate) fn ledger_event(
        &mut self,
        event: LedgerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A phrase typed before any host answered opens nothing the first
        // host holds: ask for it again, with the words and the reason.
        if let LedgerEvent::PhraseRefused(secret) = &event {
            self.pairing_due = Some(PairingAsk {
                typed: secret.to_words(),
                problem: Some(REFUSED_PHRASE.to_owned()),
            });
            self.ask_pairing_when_free(window, cx);
        }
        let (touched, said) = self.attention.ledger_event(event);
        for line in said {
            self.echo(&line, StyleClass::SystemInfo, cx);
        }
        self.marks_moved(touched, cx);
        // Whether this device is paired shows on the status line.
        cx.notify();
    }

    /// Asks whether the user holds a phrase ([`Frame::prompt_pair`]) when
    /// the window starts on a device that has never asked. It waits while
    /// a prompt is open or an idea is being written, rather
    /// than take keys meant for them.
    pub fn ask_pairing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pairing_due = (self.attention.pairing() == Pairing::Unasked).then(PairingAsk::default);
        self.ask_pairing_when_free(window, cx);
    }

    /// Asks the question [`Frame::ask_pairing`] keeps, once nothing the
    /// user is in the middle of would lose keys to it.
    pub(crate) fn ask_pairing_when_free(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pairing_due.is_none() || self.is_asking() || self.current_surface().composes(cx) {
            return;
        }
        let Some(ask) = self.pairing_due.take() else {
            return;
        };
        if self.attention.pairing() == Pairing::Unasked {
            self.prompt_pair(ask.typed, ask.problem, window, cx);
        }
    }

    /// The phrase on the prompt line, for the user to write down: when a
    /// new user makes it, and by name (`show secret phrase`) on a device
    /// that holds it. Enter or escape puts it away. The phrase is a row
    /// under the question rather than the question itself, since the
    /// journal keeps every question asked.
    pub(crate) fn show_secret(
        &mut self,
        secret: Secret,
        question: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let phrase = Candidate {
            value: secret.to_words(),
            description: "your secret phrase".to_owned(),
        };
        self.open_prompt(
            question,
            Rc::new(move |_, _, _| vec![phrase.clone()]),
            Rc::new(|_, _, _, _| {}),
            window,
            cx,
        );
        if let Some(minibuffer) = self.minibuffer_mut() {
            minibuffer.set_secret();
        }
    }

    /// `pair device`, and what a new device asks once: the phrase another
    /// device made, word by word with completion, or nothing for a new
    /// user, who is given one to write down. A phrase that is wrong asks
    /// again with what was typed, and says what is wrong with it. Escape
    /// keeps the device to itself.
    pub(crate) fn prompt_pair(
        &mut self,
        typed: String,
        problem: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prompt = match problem {
            Some(problem) => format!("secret phrase ({problem}):"),
            None => "secret phrase · enter alone makes a new one:".to_owned(),
        };
        self.open_prompt_cancellable(
            prompt,
            Rc::new(|_, input, _| {
                let word = &input[token_start(input)..];
                if word.is_empty() {
                    return Vec::new();
                }
                Secret::words_starting(&word.to_lowercase())
                    .map(|word| Candidate {
                        value: word.to_owned(),
                        description: String::new(),
                    })
                    .collect()
            }),
            Rc::new(|frame, input, window, cx| {
                if input.trim().is_empty() {
                    match frame.attention.make_secret() {
                        Ok(secret) => frame.show_secret(
                            secret,
                            "write down your secret phrase · it pairs your other devices · enter:",
                            window,
                            cx,
                        ),
                        Err(problem) => {
                            frame.prompt_pair(input, Some(problem.to_string()), window, cx)
                        }
                    }
                    cx.notify();
                    return;
                }
                let paired = Secret::from_words(&input)
                    .and_then(|secret| frame.attention.pair(secret).map_err(|e| e.to_string()));
                match paired {
                    Ok(Pairing::Paired) => frame.echo(PAIRED, StyleClass::SystemInfo, cx),
                    Ok(_) => frame.echo(UNVERIFIED, StyleClass::SystemInfo, cx),
                    Err(problem) => frame.prompt_pair(input, Some(problem), window, cx),
                }
                cx.notify();
            }),
            Some(Rc::new(|frame, _, cx| {
                frame.attention.decline();
                cx.notify();
            })),
            window,
            cx,
        );
        if let Some(minibuffer) = self.minibuffer_mut() {
            minibuffer.set_secret();
            minibuffer.complete_last_word();
            minibuffer.set_input(typed, window, cx);
        }
    }
}
