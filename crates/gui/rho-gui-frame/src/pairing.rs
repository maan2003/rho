//! Pairing this device (`hosts.Pair this device`): the question a new
//! device asks once, `pair device`, and `show secret phrase`. A device
//! holds the user's phrase or keeps what it says to itself; until it is
//! paired the status line says so.

use dioxus_native::prelude::*;
use rho_ledger::attention::PAIRED;
use rho_ledger::{Pairing, Secret};

use crate::command::{Command, Spelling, Target};
use crate::{Answer, Frame, Prompt};

pub(crate) static PAIR_DEVICE: Spelling = Spelling {
    name: "pair device",
    aliases: &[("pair", 9), ("sync", 6), ("link device", 6), ("phone", 4)],
    argument: None,
};

pub(crate) static SHOW_SECRET_PHRASE: Spelling = Spelling {
    name: "show secret phrase",
    aliases: &[
        ("secret", 8),
        ("phrase", 8),
        ("recovery words", 5),
        ("pairing words", 5),
    ],
    argument: None,
};

/// What the status line says while the device is not paired.
pub(crate) const UNPAIRED: &str = "verdicts stay on this device until it is paired";

/// What the status line says, in `attention`, once `new` said before the
/// hosts answered made a phrase, until `show secret phrase` shows it:
/// nothing opens a prompt the user did not ask for.
pub(crate) const MADE: &str = "secret phrase made · write it down with show secret phrase";

/// What the status line says, in `attention`, once `new` said before the
/// hosts answered met a host holding what the user's other devices wrote.
pub(crate) const OTHERS_HOLD: &str = "your other devices hold a phrase · pair device";

/// What the status line says about pairing, if anything, and whether it
/// wants the user's hand (`attention`) or is quiet.
pub(crate) fn notice(attention: &rho_ledger::attention::Attention) -> Option<(&'static str, bool)> {
    match attention.pairing() {
        Pairing::Paired if attention.phrase_unseen() => Some((MADE, true)),
        Pairing::Paired => None,
        Pairing::Unasked if attention.others_hold() => Some((OTHERS_HOLD, true)),
        Pairing::Unasked | Pairing::Unpaired | Pairing::Unverified | Pairing::New => {
            Some((UNPAIRED, false))
        }
    }
}

const UNVERIFIED: &str = "secret phrase kept · it is checked when the first host answers";

/// What the echo line says when `new` waits for a host's ledger.
const NEW_HELD: &str = "new secret phrase · it is made when the first host answers";

/// The question over a phrase just made, for the user to write down.
const WRITE_IT_DOWN: &str = "write down your secret phrase · it pairs your other devices · enter:";

pub(crate) fn commands(frame: Frame) -> Vec<Command> {
    let paired = frame.attention().peek().secret().is_some();
    vec![
        Command::new(&PAIR_DEVICE, |frame, _, _| {
            let attention = frame.attention();
            let attention = attention.peek();
            match (attention.secret(), attention.reads_others()) {
                (None, _) => ask(frame, String::new(), None),
                // A phrase that has opened nothing another device wrote,
                // such as one made before the hosts answered, may still
                // give way to theirs.
                (Some(_), false) => ask_again(frame, String::new(), None),
                (Some(_), true) => frame.echo(
                    "pair device: this device is paired · show secret phrase shows its words",
                ),
            }
        })
        .target(Target::Shown(
            if paired { "paired" } else { "not paired" }.to_owned(),
        )),
        Command::new(&SHOW_SECRET_PHRASE, |frame, _, _| {
            let secret = frame.attention().peek().secret();
            match secret {
                Some(secret) => {
                    let question = match frame.attention().peek().phrase_unseen() {
                        true => WRITE_IT_DOWN,
                        false => "your secret phrase · enter:",
                    };
                    show(frame, secret, question);
                    frame.attention().peek().phrase_shown();
                    reread(frame);
                }
                None => frame.echo("show secret phrase: this device is not paired"),
            }
        }),
    ]
}

/// A device the user has not said anything about yet asks, once.
pub(crate) fn ask_first(frame: Frame) {
    if frame.attention().peek().pairing() == Pairing::Unasked {
        ask(frame, String::new(), None);
    }
}

/// A phrase typed before the hosts answered, which the first host's
/// ledger did not open: asked again with its words, and why.
pub(crate) fn refused(frame: Frame, secret: Secret) {
    ask(
        frame,
        secret.to_words(),
        Some("it does not open what your other devices wrote".to_owned()),
    );
}

/// What a new user types for a phrase of their own. Never enter alone: a
/// stray enter must not start a second ledger beside the one the user's
/// other devices hold.
const NEW: &str = "new";

/// The phrase another device made, word by word with completion, or
/// `new` for a new user, who is given one to write down once a host has
/// answered and holds nothing (at once if one has, else when the first
/// one does). A phrase that is wrong asks again with
/// what was typed, and says what is wrong with it. Escape keeps the
/// device to itself.
fn ask(frame: Frame, typed: String, problem: Option<String>) {
    let question = match problem {
        Some(problem) => format!("secret phrase ({problem}):"),
        None => format!("secret phrase · or {NEW} if this is your first device:"),
    };
    frame.ask(
        Prompt::new(question, words, |frame, line, _| answer(frame, line))
            .line(typed)
            .completes_last_word()
            .on_cancel(|frame| frame.attention().peek().decline()),
    );
}

/// The phrase words the last word begun may be.
fn words(line: &str) -> Vec<Answer> {
    let begun = line.rsplit(' ').next().unwrap_or_default().to_lowercase();
    if begun.is_empty() {
        return Vec::new();
    }
    Secret::words_starting(&begun)
        .map(|word| Answer {
            text: word.to_owned(),
            word: String::new(),
            keys: String::new(),
            key: word.to_owned(),
            ..Default::default()
        })
        .collect()
}

/// `pair device` on a device whose phrase opens nothing the other devices
/// wrote: their phrase replaces it. Escape keeps it as it is.
fn ask_again(frame: Frame, typed: String, problem: Option<String>) {
    let question = match problem {
        Some(problem) => format!("your other devices' phrase ({problem}):"),
        None => "your other devices' phrase · this device's own gives way:".to_owned(),
    };
    frame.ask(
        Prompt::new(question, words, |frame, line, _| {
            let paired = Secret::from_words(&line).and_then(|secret| {
                frame
                    .attention()
                    .peek()
                    .pair_again(secret)
                    .map_err(|error| error.to_string())
            });
            match paired {
                Ok(()) => frame.echo(PAIRED),
                Err(problem) => ask_again(frame, line, Some(problem)),
            }
            reread(frame);
        })
        .line(typed)
        .completes_last_word(),
    );
}

fn answer(frame: Frame, line: String) {
    if line.trim().is_empty() {
        return ask(
            frame,
            line,
            Some(format!("type it, or {NEW} if this is your first device")),
        );
    }
    if line.trim().eq_ignore_ascii_case(NEW) {
        match frame.attention().peek().make_secret() {
            Ok(Some(secret)) => show(frame, secret, WRITE_IT_DOWN),
            Ok(None) => frame.echo(NEW_HELD),
            Err(problem) => ask(frame, String::new(), Some(problem.to_string())),
        }
        reread(frame);
        return;
    }
    let paired = Secret::from_words(&line).and_then(|secret| {
        frame
            .attention()
            .peek()
            .pair(secret)
            .map_err(|e| e.to_string())
    });
    match paired {
        Ok(Pairing::Paired) => frame.echo(PAIRED),
        Ok(_) => frame.echo(UNVERIFIED),
        Err(problem) => ask(frame, line, Some(problem)),
    }
    reread(frame);
}

/// Whether the device is paired is read from the ledger: what shows it
/// reads again.
fn reread(frame: Frame) {
    let mut attention = frame.attention();
    attention.with_mut(|_| {});
}

/// The phrase as a row under the question, for the user to write down.
/// Enter or escape puts it away.
fn show(frame: Frame, secret: Secret, question: &'static str) {
    let phrase = Answer {
        text: secret.to_words(),
        word: "your secret phrase".to_owned(),
        keys: String::new(),
        key: String::new(),
        ..Default::default()
    };
    frame.ask(Prompt::new(
        question,
        move |_| vec![phrase.clone()],
        |_, _, _| {},
    ));
}

#[cfg(test)]
mod tests {
    use rho_ledger::attention::Attention;
    use rho_ledger::{Ledger, Verified};

    use super::*;

    /// A phrase made when the first host answered is in the status line,
    /// in `attention`, until the user has been shown it; then the status
    /// line says nothing of pairing.
    #[test]
    fn a_phrase_made_unasked_waits_in_the_status_line_until_shown() {
        let db = rho_db::RhoDb::in_memory();
        futures::executor::block_on(async {
            let ledger = Ledger::open(db.clone()).await;
            ledger.hold_new().await.unwrap();
            let made = ledger.verify_unverified(&Default::default()).await.unwrap();
            assert!(matches!(made, Verified::Made(..)));
        });
        let (attention, _events) = Attention::open(db);
        assert_eq!(notice(&attention), Some((MADE, true)));
        attention.phrase_shown();
        assert_eq!(notice(&attention), None);
    }

    /// A device that has not answered, or keeps to itself, says so quietly.
    #[test]
    fn an_unpaired_device_says_so_quietly() {
        let (attention, _events) = Attention::open(rho_db::RhoDb::in_memory());
        assert_eq!(notice(&attention), Some((UNPAIRED, false)));
        attention.decline();
        assert_eq!(notice(&attention), Some((UNPAIRED, false)));
    }
}
