//! The words of a `Draft` that act: `:labels` and the value directives
//! (`product/chat.md`, `concept Label`).
//!
//! The user writes `:rho fix the flaky clock test`, or `:roboman :rho
//! look at the queue`, or `:repo git@github.com:org/tide.git :model
//! fable-high audit retries`, in plain prose. This crate reads such words
//! the same way for every screen that writes an opening: which tokens act
//! ([`scan`]), which of them a host knows and so show `design.marked`
//! rather than `design.attention` ([`classify`]), what `:` completes to
//! ([`completion`]), what a send says ([`opening`]) and which host it goes
//! to ([`resolve_host`]). It knows nothing of the window, so its rules are
//! tested here, without one; the window says what the hosts offer in a
//! [`Catalog`].
//!
//! What highlights is what acts. A token acts only in typed plain prose:
//! never in a `>` quote line, a code span or fenced block, or anything
//! pasted. The sent words stay as they were typed; these functions only
//! read them.

mod catalog;
mod opening;
mod scan;

use std::ops::Range;

pub use catalog::{Catalog, Class, Completion, Host, classify, completion};
pub use opening::{
    Conflict, LabelRef, Opening, Resolved, Unresolved, Why, carried_labels, opening, resolve_host,
};
pub use scan::scan;

/// A `:token` that acts, where it is in the words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    /// From the `:` to the end of its name, or of its value for a
    /// directive that has one.
    pub range: Range<usize>,
    pub kind: TokenKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenKind {
    /// `:rho`, or `:rho@lab` for the `rho` of the host this window calls
    /// `lab`. The name has a label's letters, but no host may have it.
    Label { name: String, host: Option<String> },
    /// `:repo`, `:dir`, `:model` or `:host`, and the word after it on its
    /// line, with where that is; `None` while it has none (incomplete).
    Directive {
        which: Directive,
        value: Option<(Range<usize>, String)>,
    },
}

/// The four value directives ([`rho_agent_types::DIRECTIVES`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Directive {
    /// A repository to clone, its address or its path on the host.
    Repo,
    /// A directory on the host.
    Dir,
    /// The runtime a fresh agent starts on.
    Model,
    /// Which attached host the start goes to: the window's alone.
    Host,
}

impl Directive {
    pub const ALL: [Self; 4] = [Self::Repo, Self::Dir, Self::Model, Self::Host];

    /// What follows the `:`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Repo => "repo",
            Self::Dir => "dir",
            Self::Model => "model",
            Self::Host => "host",
        }
    }

    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|which| which.name() == name)
    }
}

impl Token {
    /// The token as the user wrote it, one space before a value: `:rhoo`,
    /// `:rho@lab`, `:model fable-hgh`.
    pub fn words(&self) -> String {
        match &self.kind {
            TokenKind::Label { name, host: None } => format!(":{name}"),
            TokenKind::Label {
                name,
                host: Some(host),
            } => format!(":{name}@{host}"),
            TokenKind::Directive { which, value: None } => format!(":{}", which.name()),
            TokenKind::Directive {
                which,
                value: Some((_, value)),
            } => format!(":{} {value}", which.name()),
        }
    }
}

/// What an opening is about: its words after the `:tokens` it starts
/// with, which act and say nothing of it. `:rho :repo org/tide fix the
/// clock` is about `fix the clock`. Words that are tokens alone are about
/// nothing (`""`). A token later in the words stays, as the words say it.
///
/// The host has no record of what was pasted, so a pasted token at the
/// start counts as typed here: it reads as one all the same.
pub fn subject(text: &str) -> &str {
    let mut at = 0;
    for token in scan(text, &[]) {
        if !text[at..token.range.start].trim().is_empty() {
            break;
        }
        at = token.range.end;
    }
    if at == 0 {
        return text;
    }
    // What may follow a token in its word: `:rho, fix it`; a colon that
    // starts the next word is that word's, `:rho :p`.
    text[at..]
        .trim_start_matches(|c: char| ",.;:".contains(c))
        .trim_start()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_subject_is_the_words_after_the_leading_tokens() {
        assert_eq!(subject(":rho fix the clock"), "fix the clock");
        assert_eq!(
            subject(
                "  :roboman :rho@lab\n:repo git@github.com:org/tide.git :model fable-high audit"
            ),
            "audit"
        );
        assert_eq!(subject(":rho, look at :tide too"), "look at :tide too");
        // A face after the tokens is a word, its colon its own.
        assert_eq!(subject(":tide :rho :p"), ":p");
        assert_eq!(subject(":rho  :) ok"), ":) ok");
        assert_eq!(subject(":rho\n\nfix it\nmore"), "fix it\nmore");
        // No token leads: the words are as written.
        assert_eq!(subject("fix :rho now"), "fix :rho now");
        assert_eq!(subject("Note: 12:30"), "Note: 12:30");
        assert_eq!(subject("`:rho` is a label"), "`:rho` is a label");
        // An incomplete directive is a token; its would-be value is not.
        assert_eq!(subject(":repo"), "");
        assert_eq!(subject(":rho :dir"), "");
        // A plain word after `:repo` is no place: the subject's.
        assert_eq!(subject(":repo why it clones"), "why it clones");
        assert_eq!(subject(":Rho fix"), ":Rho fix");
    }

    #[test]
    fn the_directives_are_the_reserved_names() {
        let names: Vec<_> = Directive::ALL.iter().map(|which| which.name()).collect();
        assert_eq!(names, rho_agent_types::DIRECTIVES);
    }
}
