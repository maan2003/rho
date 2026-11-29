//! Dealer focus in rho-gui (`deal.Card.set dealer focus`): what the deal,
//! the lamp and the chime answer to for a while. The focus itself is the
//! dealer's ([`rho_dealer::focus`]); this is where the window keeps it and
//! how the user sets it.
//!
//! It is this device's, in the row every rho-gui on this device kept it
//! in, so a focus set in one build holds in the next.

use dioxus_native::prelude::*;
use jiff::Timestamp;
use redb::{TableDefinition, TableHandle as _};
use rho_db::{RhoDb, Sen, SenValue};
use rho_dealer::focus::{DealerFocus, Focusable, left, parse};
use rho_gui_frame::{Answer, Command, Project, Prompt, Target};

use crate::spell::{CLEAR_DEALER_FOCUS, SET_DEALER_FOCUS};
use crate::system::Desk;

const FOCUS: TableDefinition<(), Sen<DealerFocus>> =
    TableDefinition::new("gui_frame_dealer_focus_v1");

/// The dealer focus this device was left with; all when none was set.
pub(crate) fn load(db: &RhoDb) -> DealerFocus {
    let read = db.read();
    if !read.has_table(FOCUS.name()) {
        return DealerFocus::All;
    }
    read.open_table(FOCUS)
        .get(())
        .map(|saved| saved.value().into_owned())
        .unwrap_or_default()
}

/// Keeps `focus` on this device, without the key that set it waiting for
/// the disk.
fn keep(db: RhoDb, runtime: &tokio::runtime::Handle, focus: DealerFocus) {
    runtime.spawn(async move {
        let mut write = db.write().await;
        write
            .open_table(FOCUS)
            .insert((), SenValue::borrowed(&focus));
        write.commit();
    });
}

impl Desk {
    /// The focus the deal, the lamp and the chime answer to now.
    pub(crate) fn focus_now(&self, now: Timestamp) -> DealerFocus {
        self.focus.peek().at(now).clone()
    }

    /// Whether the dealer focus lets `address` deal and signal.
    pub(crate) fn admits(&self, address: &rho_dealer::Address, now: Timestamp) -> bool {
        let focus = self.focus.peek();
        // Only a project focus asks which project the card is in.
        let project = match focus.at(now) {
            DealerFocus::Project(_) => self.project(address).map(|project| project.address),
            DealerFocus::All | DealerFocus::QuietUntil(_) => None,
        };
        focus.admits(address, project.as_ref(), now)
    }

    /// `focus tide` or `quiet 45m`, while a focus holds.
    pub(crate) fn focus_note(&self, now: Timestamp) -> Option<String> {
        self.focus
            .peek()
            .note(|project| self.project_name(project), now)
    }

    /// What the user calls the project at `address` now, or its address
    /// when no system knows it any more.
    pub(crate) fn project_name(&self, address: &rho_dealer::Address) -> String {
        self.project(address)
            .map_or_else(|| address.key().to_owned(), |project| project.name)
    }

    /// Sets the dealer focus, keeps it on this device, and says so.
    fn set_focus(self, focus: DealerFocus) {
        let now = Timestamp::now();
        let said = match &focus {
            DealerFocus::All => "dealer focus: all".to_owned(),
            DealerFocus::Project(project) => {
                format!("dealer focus: {}", self.project_name(project))
            }
            DealerFocus::QuietUntil(until) => {
                let zone = jiff::tz::TimeZone::system();
                format!(
                    "quiet for {} · {}",
                    left(now, *until),
                    rho_dealer::when::until_said(
                        &until.to_zoned(zone.clone()),
                        &now.to_zoned(zone)
                    )
                )
            }
        };
        keep(self.frame.db(), &self.frame.runtime(), focus.clone());
        let mut held = self.focus;
        held.set(focus);
        self.frame.echo(said);
    }

    /// The focus the words typed ask for, or the reason they name none.
    fn set_focus_typed(self, typed: &str) {
        match parse(typed, &self.focusable(), Timestamp::now()) {
            Ok(focus) => self.set_focus(focus),
            Err(reason) => self
                .frame
                .echo(format!("{}: {reason}", SET_DEALER_FOCUS.name)),
        }
    }

    /// The project the point is in, or the screen in view is.
    fn context_project(&self) -> Option<Project> {
        self.frame
            .point()
            .and_then(|point| self.project(&point))
            .or_else(|| self.project(&self.frame.here()?))
    }

    /// Every project a place is in, by every name that finds it: what the
    /// window calls it, and `tide@lab` for a `tide` on host `lab`.
    fn focusable(&self) -> Vec<Focusable> {
        let systems = self.frame.systems();
        let hosts = self.frame.hosts();
        let mut projects: Vec<Focusable> = Vec::new();
        for found in systems.iter().flat_map(|system| system.find()) {
            let Some(project) = self.project(&found.address) else {
                continue;
            };
            if projects
                .iter()
                .any(|known| known.address == project.address)
            {
                continue;
            }
            let host = systems
                .iter()
                .find_map(|system| system.host(&project.address))
                .and_then(|host| hosts.iter().find(|view| view.id == host));
            let also = match host {
                Some(host) if !project.name.contains('@') => {
                    vec![format!("{}@{}", project.name, host.name)]
                }
                _ => Vec::new(),
            };
            projects.push(Focusable {
                address: project.address,
                name: project.name,
                also,
            });
        }
        projects
    }

    /// `set dealer focus` and `clear dealer focus`, with what each acts on
    /// from where the user is.
    pub(crate) fn focus_commands(self) -> Vec<Command> {
        let current = self
            .focus_note(Timestamp::now())
            .unwrap_or_else(|| "all".to_owned());
        vec![
            Command::new(&SET_DEALER_FOCUS, move |_, _, typed| match typed {
                Some(typed) if !typed.trim().is_empty() => self.set_focus_typed(&typed),
                _ => match self.context_project() {
                    Some(project) => self.set_focus(DealerFocus::Project(project.address)),
                    None => self.ask_focus(),
                },
            })
            .target(Target::Shown(format!("now {current}"))),
            Command::new(&CLEAR_DEALER_FOCUS, move |_, _, _| {
                self.set_focus(DealerFocus::All)
            })
            .target(Target::Shown(match current.as_str() {
                "all" => "already all".to_owned(),
                _ => current.clone(),
            })),
        ]
    }

    /// `set dealer focus` with nothing typed and no project in view: every
    /// project, then quiet and all.
    fn ask_focus(self) {
        let answers = move |line: &str| {
            let needle = line.trim().to_lowercase();
            self.focusable()
                .into_iter()
                .map(|focusable| (focusable.name, "project"))
                .chain([
                    ("quiet 1h".to_owned(), "no lamp or chime"),
                    ("off".to_owned(), "every card"),
                ])
                .filter(|(text, _)| text.to_lowercase().contains(&needle))
                .map(|(text, word)| Answer {
                    key: text.clone(),
                    text,
                    word: word.to_owned(),
                    keys: String::new(),
                    ..Default::default()
                })
                .collect()
        };
        self.frame.ask(Prompt::new(
            "set dealer focus (a project, quiet 45m, or off):",
            answers,
            move |_, line, answer| {
                let typed = answer.map_or(line, |answer| answer.text);
                self.set_focus_typed(&typed);
            },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The focus comes back after a restart as it was set last: a quiet
    /// with its end, and a project by its address.
    #[test]
    fn the_dealer_focus_comes_back_as_it_was_last_set() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        let db = RhoDb::in_memory();
        assert_eq!(load(&db), DealerFocus::All, "nothing set yet");
        let until: Timestamp = "2026-11-26T12:45:00Z".parse().unwrap();
        let tide = rho_dealer::Address::new("thread", "lab/1");
        for focus in [
            DealerFocus::QuietUntil(until),
            DealerFocus::All,
            DealerFocus::Project(tide),
        ] {
            keep(db.clone(), runtime.handle(), focus.clone());
            runtime.block_on(async {
                for _ in 0..1_000 {
                    if load(&db) == focus {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            });
            assert_eq!(load(&db), focus);
        }
    }
}
