//! Dealer focus in rho-gui (`deal.Card.set dealer focus`): what the deal,
//! the lamp and the chime answer to for a while. The focus itself is the
//! dealer's ([`rho_dealer::focus`]); this is where the window keeps it and
//! how the user sets it.
//!
//! It is this device's, in the row every rho-gui on this device kept it
//! in, so a focus set in one build holds in the next; one an older build
//! set on a project no longer decodes, and holds as all.

use dioxus_native::prelude::*;
use jiff::Timestamp;
use redb::{TableDefinition, TableHandle as _};
use rho_db::{Lenient, RhoDb, Sen, SenValue};
use rho_dealer::focus::{DealerFocus, Focusable, left, parse};
use rho_gui_frame::{Answer, Command, Label, Prompt, Target};

use crate::spell::{CLEAR_DEALER_FOCUS, SET_DEALER_FOCUS};
use crate::system::Desk;

const FOCUS: TableDefinition<(), Sen<DealerFocus>> =
    TableDefinition::new("gui_frame_dealer_focus_v1");
/// [`FOCUS`] as it is read: a focus this build has no word for is all.
const FOCUS_READ: TableDefinition<(), Lenient<DealerFocus>> =
    TableDefinition::new("gui_frame_dealer_focus_v1");

/// The dealer focus this device was left with; all when none was set, or
/// when it was one this build no longer has.
pub(crate) fn load(db: &RhoDb) -> DealerFocus {
    let read = db.read();
    if !read.has_table(FOCUS_READ.name()) {
        return DealerFocus::All;
    }
    read.open_table(FOCUS_READ)
        .get(())
        .and_then(|saved| saved.value())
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

    /// Whether the dealer focus lets `card` deal and signal.
    pub(crate) fn admits(&self, card: &rho_dealer::Card, now: Timestamp) -> bool {
        self.focus.peek().admits(card, now)
    }

    /// `focus :rho` or `quiet 45m`, while a focus holds.
    pub(crate) fn focus_note(&self, now: Timestamp) -> Option<String> {
        self.focus.peek().note(now)
    }

    /// Sets the dealer focus, keeps it on this device, and says so.
    fn set_focus(self, focus: DealerFocus) {
        let now = Timestamp::now();
        let said = match &focus {
            DealerFocus::All => "dealer focus: all".to_owned(),
            DealerFocus::Label(label) => format!("dealer focus: :{label}"),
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

    /// The focus the words typed ask for; when they name none, the line
    /// comes back as it was, for the user to fix, and the echo says why.
    fn set_focus_typed(self, typed: &str) {
        match parse(typed, &self.focusable(), Timestamp::now()) {
            Ok(focus) => self.set_focus(focus),
            Err(reason) => {
                self.frame
                    .commands_prompt(&format!("{} {}", SET_DEALER_FOCUS.name, typed.trim()));
                self.frame
                    .echo(format!("{}: {reason}", SET_DEALER_FOCUS.name));
            }
        }
    }

    /// The first label of the thread the point is on, or of the screen
    /// in view.
    fn context_label(&self) -> Option<Label> {
        let first =
            |address: rho_dealer::Address| self.frame.labels_of(&address).into_iter().next();
        self.frame
            .point()
            .and_then(first)
            .or_else(|| first(self.frame.here()?))
    }

    /// Every label a place carries, by every name that finds it: what the
    /// window calls it, and `tide@lab` for a `tide` on host `lab`.
    fn focusable(&self) -> Vec<Focusable> {
        let systems = self.frame.systems();
        let hosts = self.frame.hosts();
        let mut labels: Vec<Label> = Vec::new();
        for found in self.frame.listed() {
            for label in self.frame.labels_of(&found.address) {
                if !labels.iter().any(|known| known.address == label.address) {
                    labels.push(label);
                }
            }
        }
        labels
            .into_iter()
            .map(|label| {
                let host = systems
                    .iter()
                    .find_map(|system| system.host(&label.address))
                    .and_then(|host| hosts.iter().find(|view| view.id == host));
                let also = match host {
                    Some(host) if !label.name.contains('@') => {
                        vec![format!("{}@{}", label.name, host.name)]
                    }
                    _ => Vec::new(),
                };
                Focusable {
                    name: label.name,
                    also,
                }
            })
            .collect()
    }

    /// `set dealer focus` and `clear dealer focus`, with what each acts on
    /// from where the user is.
    pub(crate) fn focus_commands(self) -> Vec<Command> {
        let current = self
            .focus_note(Timestamp::now())
            .unwrap_or_else(|| "all".to_owned());
        vec![
            // With nothing typed (`:quiet`, `:dnd`), the prompt asks: the
            // label in view first, then a quiet and off.
            Command::new(&SET_DEALER_FOCUS, move |_, _, typed| match typed {
                Some(typed) if !typed.trim().is_empty() => self.set_focus_typed(&typed),
                _ => self.ask_focus(),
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

    /// `set dealer focus` with nothing typed: the label in view first,
    /// then every other label, then quiet and all.
    fn ask_focus(self) {
        let answers = move |line: &str| {
            let needle = line.trim().to_lowercase();
            let here = self.context_label().map(|label| label.name);
            let mut labels = self.focusable();
            if let Some(here) = &here {
                labels.sort_by_key(|focusable| focusable.name != *here);
            }
            labels
                .into_iter()
                .map(|focusable| {
                    let word = match Some(&focusable.name) == here.as_ref() {
                        true => "label here",
                        false => "label",
                    };
                    (format!(":{}", focusable.name), word)
                })
                .chain([
                    ("quiet 1h".to_owned(), "holds every card"),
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
            "set dealer focus (a :label, quiet 45m, or off):",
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
    /// with its end, and a label by its name.
    #[test]
    fn the_dealer_focus_comes_back_as_it_was_last_set() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        let db = RhoDb::in_memory();
        assert_eq!(load(&db), DealerFocus::All, "nothing set yet");
        let until: Timestamp = "2026-11-26T12:45:00Z".parse().unwrap();
        for focus in [
            DealerFocus::QuietUntil(until),
            DealerFocus::All,
            DealerFocus::Label("rho@lab".to_owned()),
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

    /// A focus an older build set on a project comes back as all, and a
    /// focus set since is kept over it.
    #[test]
    fn an_old_project_focus_comes_back_as_all() {
        mod old {
            #[derive(Debug, senax_encoder::Encode, senax_encoder::Decode)]
            pub enum DealerFocus {
                All,
                Project(rho_dealer::Address),
                QuietUntil(jiff::Timestamp),
            }
        }
        const OLD: TableDefinition<(), Sen<old::DealerFocus>> =
            TableDefinition::new("gui_frame_dealer_focus_v1");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        let db = RhoDb::in_memory();
        runtime.block_on(async {
            let mut write = db.write().await;
            write.open_table(OLD).insert(
                (),
                SenValue::Owned(old::DealerFocus::Project(rho_dealer::Address::new(
                    "thread", "lab/1",
                ))),
            );
            write.commit();
        });
        assert_eq!(load(&db), DealerFocus::All);
        let rho = DealerFocus::Label("rho".to_owned());
        keep(db.clone(), runtime.handle(), rho.clone());
        runtime.block_on(async {
            for _ in 0..1_000 {
                if load(&db) == rho {
                    break;
                }
                tokio::task::yield_now().await;
            }
        });
        assert_eq!(load(&db), rho);
    }
}
