//! Dealer focus (`deal.Card.set dealer focus`): what the deal, the lamp
//! and the chime answer to for a while. Desk is one global glance and
//! never narrows; only what deals and what signals does.
//!
//! The focus is a device's, kept with where the user was, since it says
//! how the user is working here and now and not anything about a card.
//! It is known on disk by its type name, `DealerFocus`.

use jiff::{SignedDuration, Timestamp};
use senax_encoder::{Decode, Encode};

use crate::Address;

/// What the deal, the lamp and the chime answer to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub enum DealerFocus {
    /// Every card deals and signals.
    #[default]
    All,
    /// Only the cards of the project at this address deal and signal.
    Project(Address),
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

    /// Whether the card at `card`, in `project`, deals on `space-j` and
    /// may light the lamp or ring the chime. A project focus lets the
    /// user's own due notes through, which belong to no project; a quiet
    /// holds everything until it ends.
    pub fn admits(&self, card: &Address, project: Option<&Address>, now: Timestamp) -> bool {
        match self.at(now) {
            Self::All => true,
            Self::QuietUntil(_) => false,
            Self::Project(focus) => card.as_note().is_some() || project == Some(focus),
        }
    }

    /// What `space-j` says in a quiet in place of a deal: `quiet 32m`.
    pub fn quiet_left(&self, now: Timestamp) -> Option<String> {
        match self.at(now) {
            Self::QuietUntil(until) => Some(format!("quiet {}", left(now, *until))),
            Self::All | Self::Project(_) => None,
        }
    }

    /// The quiet note beside the Desk count and on the status line:
    /// `focus tide` or `quiet 45m`; nothing while every card counts.
    /// `name` is what the user calls the project at an address now.
    pub fn note(&self, name: impl Fn(&Address) -> String, now: Timestamp) -> Option<String> {
        match self.at(now) {
            Self::All => None,
            Self::Project(project) => Some(format!("focus {}", name(project))),
            Self::QuietUntil(_) => self.quiet_left(now),
        }
    }

    /// When the focus next changes by itself, or its note says another
    /// time: a quiet's minutes count down, and it ends.
    pub fn next_change(&self, now: Timestamp) -> Option<Timestamp> {
        match self.at(now) {
            Self::QuietUntil(until) => Some((*until).min(now + SignedDuration::from_mins(1))),
            Self::All | Self::Project(_) => None,
        }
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

/// A project the user can focus on: its address, and every name that
/// finds it (`tide`, `tide@lab`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Focusable {
    /// The project's own address.
    pub address: Address,
    /// What the user calls it now.
    pub name: String,
    pub also: Vec<String>,
}

const HOW_LONG: &str = "say how long, such as 45m, 2h or 1d";

/// What the words typed after `set dealer focus` ask for, at `now`:
/// `off` or `all`; `quiet 45m`, or the time alone; a project by name,
/// with `project` before it or not. `projects` are the projects there are.
pub fn parse(text: &str, projects: &[Focusable], now: Timestamp) -> Result<DealerFocus, String> {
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
    let name = match rest.strip_prefix("project") {
        Some(name) if name.is_empty() || name.starts_with(' ') => name.trim(),
        _ => rest,
    };
    project_named(name, projects).map(|project| DealerFocus::Project(project.address.clone()))
}

/// `45m`, `2h`, `1 day`: a count and a unit of minutes, hours or days.
fn duration(text: &str) -> Option<SignedDuration> {
    let digits = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let count: i64 = text[..digits].parse().ok().filter(|count| *count > 0)?;
    let unit = match text[digits..].trim() {
        "m" | "min" | "mins" | "minute" | "minutes" => SignedDuration::from_mins(1),
        "h" | "hr" | "hrs" | "hour" | "hours" => SignedDuration::from_hours(1),
        "d" | "day" | "days" => SignedDuration::from_hours(24),
        _ => return None,
    };
    unit.checked_mul(i32::try_from(count).ok()?)
}

/// The one project `name` means: the one called that, or else the one
/// whose name starts with it.
fn project_named<'a>(name: &str, projects: &'a [Focusable]) -> Result<&'a Focusable, String> {
    if name.is_empty() {
        return Err("name a project, quiet 45m, or off".to_owned());
    }
    let names = |focusable: &'a Focusable| {
        std::iter::once(focusable.name.to_lowercase())
            .chain(focusable.also.iter().map(|also| also.to_lowercase()))
    };
    let pick = |fits: &dyn Fn(&str) -> bool| -> Vec<&'a Focusable> {
        projects
            .iter()
            .filter(|focusable| names(focusable).any(|known| fits(&known)))
            .collect()
    };
    let exact = pick(&|known| known == name);
    let fits = match exact.as_slice() {
        [] => pick(&|known| known.starts_with(name)),
        _ => exact,
    };
    match fits.as_slice() {
        [project] => Ok(project),
        [] => Err(format!("no project called {name}")),
        many => Err(format!(
            "{name} is more than one project: {}",
            many.iter()
                .map(|project| project.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noon() -> Timestamp {
        "2026-11-26T12:00:00Z".parse().unwrap()
    }

    fn project(key: &str, name: &str, also: &[&str]) -> Focusable {
        Focusable {
            address: Address::new("thread", key),
            name: name.to_owned(),
            also: also.iter().map(|word| (*word).to_owned()).collect(),
        }
    }

    fn projects() -> Vec<Focusable> {
        vec![
            project("lab/1", "tide", &["tide@lab"]),
            project("box/1", "tidepool", &[]),
            project("lab/9", "reef", &[]),
        ]
    }

    #[test]
    fn typed_words_name_a_focus() {
        let at = |key: &str| Ok(DealerFocus::Project(Address::new("thread", key)));
        let quiet = |mins| {
            Ok(DealerFocus::QuietUntil(
                noon() + SignedDuration::from_mins(mins),
            ))
        };
        for (typed, focus) in [
            ("tide", at("lab/1")),
            ("Tide", at("lab/1")),
            ("project tide", at("lab/1")),
            ("tide@lab", at("lab/1")),
            ("tidep", at("box/1")),
            ("re", at("lab/9")),
            ("45m", quiet(45)),
            ("quiet 45m", quiet(45)),
            ("quiet 2h", quiet(120)),
            ("1 day", quiet(24 * 60)),
            ("off", Ok(DealerFocus::All)),
            (" ALL ", Ok(DealerFocus::All)),
        ] {
            assert_eq!(parse(typed, &projects(), noon()), focus, "{typed:?}");
        }
    }

    #[test]
    fn words_that_name_no_one_focus_say_why() {
        for (typed, why) in [
            ("quiet", HOW_LONG.to_owned()),
            ("quiet soon", HOW_LONG.to_owned()),
            ("0m", HOW_LONG.to_owned()),
            ("45x", HOW_LONG.to_owned()),
            ("kelp", "no project called kelp".to_owned()),
            (
                "ti",
                "ti is more than one project: tide, tidepool".to_owned(),
            ),
            ("project ", "name a project, quiet 45m, or off".to_owned()),
            ("", "name a project, quiet 45m, or off".to_owned()),
        ] {
            assert_eq!(parse(typed, &projects(), noon()), Err(why), "{typed:?}");
        }
        // `quieter` is a project's name, not a quiet.
        let quieter = vec![project("lab/3", "quieter", &[])];
        assert_eq!(
            parse("quieter", &quieter, noon()),
            Ok(DealerFocus::Project(Address::new("thread", "lab/3")))
        );
    }

    /// A project focus admits only its own cards and the user's due
    /// notes, which are in no project; a quiet admits nothing, notes
    /// included, until it ends, then is all again.
    #[test]
    fn focus_decides_what_deals_and_signals() {
        let tide = Address::new("thread", "lab/1");
        let reef = Address::new("thread", "lab/9");
        let clock = Address::new("thread", "lab/2");
        let retry = Address::new("thread", "lab/10");
        let note = Address::note(uuid::Uuid::new_v4());
        let focus = DealerFocus::Project(tide.clone());
        for (card, project, admits) in [
            (&clock, Some(&tide), true),
            (&retry, Some(&reef), false),
            (&retry, None, false),
            (&note, None, true),
        ] {
            assert_eq!(focus.admits(card, project, noon()), admits, "{card:?}");
        }
        let until = noon() + SignedDuration::from_mins(45);
        let quiet = DealerFocus::QuietUntil(until);
        for (card, project) in [(&clock, Some(&tide)), (&note, None)] {
            assert!(!quiet.admits(card, project, noon()), "{card:?}");
            assert!(
                quiet.admits(card, project, until),
                "a quiet that ended is all"
            );
            assert!(DealerFocus::All.admits(card, project, noon()));
        }
        assert_eq!(quiet.at(until), &DealerFocus::All);
        assert_eq!(quiet.quiet_left(noon()).as_deref(), Some("quiet 45m"));
        assert_eq!(quiet.quiet_left(until), None);
        assert_eq!(focus.quiet_left(noon()), None);
    }

    #[test]
    fn the_note_says_the_focus_calmly() {
        let name = |_: &Address| "tide".to_owned();
        assert_eq!(DealerFocus::All.note(name, noon()), None);
        assert_eq!(
            DealerFocus::Project(Address::new("thread", "lab/1")).note(name, noon()),
            Some("focus tide".to_owned())
        );
        let quiet = |secs| DealerFocus::QuietUntil(noon() + SignedDuration::from_secs(secs));
        assert_eq!(
            quiet(45 * 60).note(name, noon()),
            Some("quiet 45m".to_owned())
        );
        assert_eq!(
            quiet(44 * 60 + 1).note(name, noon()),
            Some("quiet 45m".to_owned())
        );
        assert_eq!(quiet(20).note(name, noon()), Some("quiet 1m".to_owned()));
        assert_eq!(
            quiet(90 * 60).note(name, noon()),
            Some("quiet 1.5h".to_owned())
        );
        assert_eq!(quiet(0).note(name, noon()), None);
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
