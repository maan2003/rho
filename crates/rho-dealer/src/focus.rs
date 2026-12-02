//! Dealer focus (`deal.Card.set dealer focus`): what the deal and the
//! chime answer to for a while. Desk is one global glance and never
//! narrows to a label; only what deals and what signals does. A quiet
//! holds what waits back from the Desk too, which says only how long it
//! holds.
//!
//! The focus is a device's, kept with where the user was, since it says
//! how the user is working here and now and not anything about a card.
//! It is known on disk by its type name, `DealerFocus`; a focus an older
//! build kept on a project no longer decodes, and its reader takes it as
//! all.

use jiff::{SignedDuration, Timestamp};
use senax_encoder::{Decode, Encode};

use crate::rank::{Card, CardKind};

/// What the deal and the chime answer to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub enum DealerFocus {
    /// Every card deals and signals.
    #[default]
    All,
    /// Only the cards of threads carrying this label deal and signal: the
    /// label as the window shows it, `rho`, or `rho@lab` for one host's.
    Label(String),
    /// Every card deals when the user asks, and none signals, until then.
    QuietUntil(Timestamp),
}

impl DealerFocus {
    /// The focus that holds at `now`: a quiet that has run out is all.
    pub fn at(&self, now: Timestamp) -> &Self {
        match self {
            Self::QuietUntil(until) if *until <= now => &Self::All,
            focus => focus,
        }
    }

    /// Whether `card` deals on `space-j` and may ring the chime. A label
    /// focus lets through the cards of threads carrying the label, the
    /// user's own due `🔒` local threads, and what needs the user outside
    /// every thread ([`CardKind::NeedsYou`]), which no label names; a quiet
    /// holds everything until it ends.
    pub fn admits(&self, card: &Card, now: Timestamp) -> bool {
        match self.at(now) {
            Self::All => true,
            Self::QuietUntil(_) => false,
            Self::Label(focus) => {
                card.address().as_note().is_some()
                    || card.kind() == CardKind::NeedsYou
                    || card.labels().iter().any(|label| same_label(focus, label))
            }
        }
    }

    /// What `space-j` says in a quiet in place of a deal: `quiet 32m`.
    pub fn quiet_left(&self, now: Timestamp) -> Option<String> {
        match self.at(now) {
            Self::QuietUntil(until) => Some(format!("quiet {}", left(now, *until))),
            Self::All | Self::Label(_) => None,
        }
    }

    /// The quiet note on the status line: `focus :rho` or `quiet 45m`;
    /// nothing while every card counts.
    pub fn note(&self, now: Timestamp) -> Option<String> {
        match self.at(now) {
            Self::All => None,
            Self::Label(label) => Some(format!("focus :{label}")),
            Self::QuietUntil(_) => self.quiet_left(now),
        }
    }

    /// When the focus next changes by itself, or its note says another
    /// time: a quiet's minutes count down, and it ends.
    pub fn next_change(&self, now: Timestamp) -> Option<Timestamp> {
        match self.at(now) {
            Self::QuietUntil(until) => Some((*until).min(now + SignedDuration::from_mins(1))),
            Self::All | Self::Label(_) => None,
        }
    }
}

/// Whether a focus on `focus` takes a thread's label shown as `label`:
/// the same name, and the same host when both say one. A bare `rho`
/// takes every host's `rho`; `rho@lab` takes lab's, which shows bare while
/// no other host has one.
fn same_label(focus: &str, label: &str) -> bool {
    let split = |shown: &str| match shown.rsplit_once('@') {
        Some((name, host)) => (name.to_owned(), Some(host.to_lowercase())),
        None => (shown.to_owned(), None),
    };
    let ((focus, focus_host), (label, label_host)) = (split(focus), split(label));
    focus == label
        && match (focus_host, label_host) {
            (Some(focus), Some(label)) => focus == label,
            _ => true,
        }
}

/// How long is left until `until`, in the words every age is said in,
/// rounded up so the last minute still says `1m`.
pub fn left(now: Timestamp, until: Timestamp) -> String {
    let remaining = now.duration_until(until).max(SignedDuration::ZERO);
    let whole_minutes = (remaining.as_secs() + 59) / 60;
    let shown = SignedDuration::from_mins(whole_minutes.max(1));
    crate::curve::age(now, now + shown)
}

/// A label the user can focus on: what the window shows it as (`rho`,
/// `rho@lab`), and every other name that finds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Focusable {
    pub name: String,
    pub also: Vec<String>,
}

const HOW_LONG: &str = "say how long, such as 45m, 2h or 1d";

/// What the words typed after `set dealer focus` ask for, at `now`:
/// `off` or `all`; `quiet 45m`, or the time alone; a label, `rho` or
/// `:rho`. `labels` are the labels there are; a name two hosts' labels
/// share focuses on both.
pub fn parse(text: &str, labels: &[Focusable], now: Timestamp) -> Result<DealerFocus, String> {
    let text = text.trim().to_lowercase();
    if matches!(text.as_str(), "off" | "all" | "none" | "everything") {
        return Ok(DealerFocus::All);
    }
    let (quiet, rest) = match text.strip_prefix("quiet") {
        Some(rest) if rest.is_empty() || rest.starts_with(' ') => (true, rest.trim()),
        _ => (false, text.as_str()),
    };
    if quiet || rest.starts_with(|c: char| c.is_ascii_digit()) {
        let quiet_for = duration(rest).ok_or(HOW_LONG)?;
        return Ok(DealerFocus::QuietUntil(now + quiet_for));
    }
    let name = rest.strip_prefix(':').unwrap_or(rest).trim();
    label_named(name, labels).map(DealerFocus::Label)
}
/// `45m`, `2h`, `1 day`, `1h30m`, `1 hour 30 minutes`: one or more counts,
/// each with its unit of minutes, hours or days, added up.
pub fn duration(text: &str) -> Option<SignedDuration> {
    let mut rest = text.trim();
    let mut total = SignedDuration::ZERO;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let count: i64 = rest[..digits].parse().ok()?;
        let after = rest[digits..].trim_start();
        let letters = after
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after.len());
        let unit = match &after[..letters] {
            "m" | "min" | "mins" | "minute" | "minutes" => SignedDuration::from_mins(1),
            "h" | "hr" | "hrs" | "hour" | "hours" => SignedDuration::from_hours(1),
            "d" | "day" | "days" => SignedDuration::from_hours(24),
            _ => return None,
        };
        total = total.checked_add(unit.checked_mul(i32::try_from(count).ok()?)?)?;
        rest = after[letters..].trim_start();
    }
    (total > SignedDuration::ZERO).then_some(total)
}

/// The label `name` means, as a focus holds it: the one called that, or
/// else the one whose name starts with it; a name several hosts' labels
/// share is all of them.
fn label_named(name: &str, labels: &[Focusable]) -> Result<String, String> {
    if name.is_empty() {
        return Err("name a label, quiet 45m, or off".to_owned());
    }
    let names = |focusable: &Focusable| {
        std::iter::once(focusable.name.to_lowercase())
            .chain(focusable.also.iter().map(|also| also.to_lowercase()))
            .collect::<Vec<_>>()
    };
    let pick = |fits: &dyn Fn(&str) -> bool| -> Vec<&Focusable> {
        labels
            .iter()
            .filter(|focusable| names(focusable).iter().any(|known| fits(known)))
            .collect()
    };
    let exact = pick(&|known| known == name);
    let fits = match exact.as_slice() {
        [] => pick(&|known| known.starts_with(name)),
        _ => exact,
    };
    let bare = |focusable: &Focusable| {
        let name = focusable.name.as_str();
        name.rsplit_once('@')
            .map_or(name, |(name, _)| name)
            .to_owned()
    };
    match fits.as_slice() {
        [label] => Ok(label.name.clone()),
        [] => Err(format!("no label called {name}")),
        [first, rest @ ..] if rest.iter().all(|label| bare(label) == bare(first)) => {
            Ok(bare(first))
        }
        many => Err(format!(
            "{name} is more than one label: {}",
            many.iter()
                .map(|label| label.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Address;

    fn noon() -> Timestamp {
        "2026-11-26T12:00:00Z".parse().unwrap()
    }

    fn label(name: &str, also: &[&str]) -> Focusable {
        Focusable {
            name: name.to_owned(),
            also: also.iter().map(|word| (*word).to_owned()).collect(),
        }
    }

    fn labels() -> Vec<Focusable> {
        vec![
            label("tide", &["tide@lab"]),
            label("tidepool", &[]),
            label("rho@lab", &["rho"]),
            label("rho@box", &["rho"]),
            label("reef", &[]),
        ]
    }

    #[test]
    fn typed_words_name_a_focus() {
        let on = |name: &str| Ok(DealerFocus::Label(name.to_owned()));
        let quiet = |mins| {
            Ok(DealerFocus::QuietUntil(
                noon() + SignedDuration::from_mins(mins),
            ))
        };
        for (typed, focus) in [
            ("tide", on("tide")),
            ("Tide", on("tide")),
            (":tide", on("tide")),
            ("tide@lab", on("tide")),
            ("tidep", on("tidepool")),
            ("re", on("reef")),
            ("rho@box", on("rho@box")),
            (":rho", on("rho")),
            ("rh", on("rho")),
            ("45m", quiet(45)),
            ("quiet 45m", quiet(45)),
            ("quiet 2h", quiet(120)),
            ("1 day", quiet(24 * 60)),
            ("1h30m", quiet(90)),
            ("quiet 1h 30m", quiet(90)),
            ("1 hour 30 minutes", quiet(90)),
            ("2d1h", quiet(49 * 60)),
            ("off", Ok(DealerFocus::All)),
            (" ALL ", Ok(DealerFocus::All)),
        ] {
            assert_eq!(parse(typed, &labels(), noon()), focus, "{typed:?}");
        }
    }

    #[test]
    fn words_that_name_no_one_focus_say_why() {
        for (typed, why) in [
            ("quiet", HOW_LONG.to_owned()),
            ("quiet soon", HOW_LONG.to_owned()),
            ("0m", HOW_LONG.to_owned()),
            ("45x", HOW_LONG.to_owned()),
            ("1h30", HOW_LONG.to_owned()),
            ("1h x", HOW_LONG.to_owned()),
            ("0h0m", HOW_LONG.to_owned()),
            ("kelp", "no label called kelp".to_owned()),
            ("ti", "ti is more than one label: tide, tidepool".to_owned()),
            (":", "name a label, quiet 45m, or off".to_owned()),
            ("", "name a label, quiet 45m, or off".to_owned()),
        ] {
            assert_eq!(parse(typed, &labels(), noon()), Err(why), "{typed:?}");
        }
        // `quieter` is a label, not a quiet.
        assert_eq!(
            parse("quieter", &[label("quieter", &[])], noon()),
            Ok(DealerFocus::Label("quieter".to_owned()))
        );
    }

    /// A card at `address` of `kind`, on a thread carrying `labels`.
    fn card(address: &Address, kind: CardKind, labels: &[&str]) -> Card {
        let mut claim = crate::Claim::new(
            address.clone(),
            crate::curve::Curve::Waiting {
                head_start: 1.0,
                since: noon(),
            },
            kind,
            "",
        );
        claim.labels = labels.iter().map(|label| (*label).to_owned()).collect();
        Card::new(std::sync::Arc::new(claim), 1.0, noon())
    }

    /// A label focus admits only the cards of threads carrying it, the
    /// user's due notes, which carry none, and what needs the user outside
    /// any thread, which no label names; a quiet admits nothing, notes and
    /// needs-you included, until it ends, then is all again.
    #[test]
    fn focus_decides_what_deals_and_signals() {
        let clock = Address::new("thread", "lab/2");
        let note = Address::note(uuid::Uuid::new_v4());
        let allowance = Address::new("allowance", "claude/max");
        let rho = DealerFocus::Label("rho".to_owned());
        let lab = DealerFocus::Label("rho@lab".to_owned());
        let waits = CardKind::Waits;
        let failed = CardKind::Stop("failed");
        let needs = CardKind::NeedsYou;
        for (focus, at, kind, labels, admits) in [
            (&rho, &clock, waits, &["flaky", "rho"][..], true),
            (&rho, &clock, waits, &["rho@box"], true),
            (&rho, &clock, waits, &["tide"], false),
            (&rho, &clock, waits, &["rhombus"], false),
            (&rho, &clock, waits, &[], false),
            (&rho, &clock, failed, &["tide"], false),
            (&rho, &note, waits, &[], true),
            (&rho, &allowance, needs, &[], true),
            (&rho, &clock, needs, &["tide"], true),
            (&rho, &allowance, waits, &[], false),
            (&lab, &clock, waits, &["rho@lab"], true),
            (&lab, &clock, waits, &["rho@LAB"], true),
            (&lab, &clock, waits, &["rho@box"], false),
            (&lab, &clock, waits, &["rho"], true),
        ] {
            assert_eq!(
                focus.admits(&card(at, kind, labels), noon()),
                admits,
                "{focus:?} {at} {kind:?} {labels:?}"
            );
        }
        let until = noon() + SignedDuration::from_mins(45);
        let quiet = DealerFocus::QuietUntil(until);
        for card in [
            card(&clock, waits, &["rho"]),
            card(&note, waits, &[]),
            card(&allowance, needs, &[]),
        ] {
            assert!(!quiet.admits(&card, noon()), "{card:?}");
            assert!(quiet.admits(&card, until), "a quiet that ended is all");
            assert!(DealerFocus::All.admits(&card, noon()));
        }
        assert_eq!(quiet.at(until), &DealerFocus::All);
        assert_eq!(quiet.quiet_left(noon()).as_deref(), Some("quiet 45m"));
        assert_eq!(quiet.quiet_left(until), None);
        assert_eq!(rho.quiet_left(noon()), None);
    }

    /// A focus an older build kept on a project no longer decodes: it is
    /// no focus this build has, so its reader takes it as all.
    #[test]
    fn an_old_project_focus_no_longer_decodes() {
        mod old {
            use senax_encoder::{Decode, Encode};

            #[derive(Encode, Decode)]
            pub enum DealerFocus {
                All,
                Project(crate::Address),
                QuietUntil(jiff::Timestamp),
            }
        }
        let encode = |focus: &old::DealerFocus| senax_encoder::encode(focus).unwrap();
        let decode = |bytes: bytes::Bytes| senax_encoder::decode::<DealerFocus>(&mut &bytes[..]);
        let project = encode(&old::DealerFocus::Project(Address::new("thread", "lab/1")));
        assert!(decode(project).is_err());
        assert_eq!(
            decode(encode(&old::DealerFocus::All)).unwrap(),
            DealerFocus::All
        );
        let until = noon();
        assert_eq!(
            decode(encode(&old::DealerFocus::QuietUntil(until))).unwrap(),
            DealerFocus::QuietUntil(until)
        );
    }

    #[test]
    fn the_note_says_the_focus_calmly() {
        assert_eq!(DealerFocus::All.note(noon()), None);
        assert_eq!(
            DealerFocus::Label("rho".to_owned()).note(noon()),
            Some("focus :rho".to_owned())
        );
        let quiet = |secs| DealerFocus::QuietUntil(noon() + SignedDuration::from_secs(secs));
        assert_eq!(quiet(45 * 60).note(noon()), Some("quiet 45m".to_owned()));
        assert_eq!(
            quiet(44 * 60 + 1).note(noon()),
            Some("quiet 45m".to_owned())
        );
        assert_eq!(quiet(20).note(noon()), Some("quiet 1m".to_owned()));
        assert_eq!(quiet(90 * 60).note(noon()), Some("quiet 1.5h".to_owned()));
        assert_eq!(quiet(0).note(noon()), None);
        assert_eq!(
            quiet(45 * 60).next_change(noon()),
            Some(noon() + SignedDuration::from_mins(1))
        );
        assert_eq!(
            quiet(20).next_change(noon()),
            Some(noon() + SignedDuration::from_secs(20))
        );
    }
}
