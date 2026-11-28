//! Dealer focus (`deal.Card.set dealer focus`): what the deal, the lamp
//! and the chime answer to for a while. Desk is one global glance and
//! never narrows; only what deals and what signals does.
//!
//! The focus itself is the dealer's (`rho_dealer::focus`); this is the
//! window's commands for it. The focus is this device's, kept with where the
//! user was (`place`), since it says how the user is working here and now and
//! not anything about a card.

use std::rc::Rc;

use jiff::Timestamp;
use rho_dealer::Address;
use rho_dealer::focus::{DealerFocus, Focusable, left, parse};
use rho_window::style::StyleClass;

use crate::command::{Command, Spelling};
use crate::frame::Frame;
use crate::minibuffer::Candidate;
use crate::system::Project;

pub static SET_DEALER_FOCUS: Spelling = Spelling {
    name: "set dealer focus",
    aliases: &[
        ("focus", 9),
        ("quiet", 9),
        ("dnd", 9),
        ("do not disturb", 8),
        ("focus on", 8),
        ("mute everything", 4),
    ],
    argument: Some("a project, quiet 45m, or off"),
};

pub static CLEAR_DEALER_FOCUS: Spelling = Spelling {
    name: "clear dealer focus",
    aliases: &[
        ("focus off", 9),
        ("unfocus", 9),
        ("focus all", 7),
        ("unquiet", 7),
    ],
    argument: None,
};

/// `set dealer focus` and `clear dealer focus`, with what each acts on
/// from where the user is.
pub(crate) fn commands(frame: &Frame, cx: &gpui::App) -> Vec<Command> {
    let now = Timestamp::now();
    let current = frame
        .focus_note(now, cx)
        .unwrap_or_else(|| "all".to_owned());
    // What it changes, as it stands: the words typed, or the project in
    // view when none are, say what it becomes.
    let set_target = format!("now {current}");
    vec![
        Command::new(
            &SET_DEALER_FOCUS,
            move |frame, argument, window, cx| match argument {
                Some(text) => {
                    let parsed = parse(&text, &frame.focusable(cx), Timestamp::now());
                    match parsed {
                        Ok(focus) => frame.set_dealer_focus(focus, cx),
                        Err(reason) => frame.echo(
                            &format!("{}: {reason}", SET_DEALER_FOCUS.name),
                            StyleClass::SystemInfo,
                            cx,
                        ),
                    }
                }
                None => match frame.context_project(cx) {
                    Some(project) => {
                        frame.set_dealer_focus(DealerFocus::Project(project.address), cx)
                    }
                    None => frame.prompt_dealer_focus(window, cx),
                },
            },
        )
        .target(set_target),
        Command::simple(&CLEAR_DEALER_FOCUS, |frame, _, cx| {
            frame.set_dealer_focus(DealerFocus::All, cx)
        })
        .target(match current.as_str() {
            "all" => "already all".to_owned(),
            _ => current,
        }),
    ]
}

impl Frame {
    /// The focus the deal, the lamp and the chime answer to now.
    pub fn dealer_focus(&self) -> &DealerFocus {
        self.dealer_focus.at(Timestamp::now())
    }

    /// Sets the dealer focus, keeps it on this device, and says so.
    pub(crate) fn set_dealer_focus(&mut self, focus: DealerFocus, cx: &mut gpui::Context<Self>) {
        let now = Timestamp::now();
        let said = match &focus {
            DealerFocus::All => "dealer focus: all".to_owned(),
            DealerFocus::Project(project) => {
                format!("dealer focus: {}", self.project_name(project, cx))
            }
            DealerFocus::QuietUntil(until) => {
                let zone = jiff::tz::TimeZone::system();
                let at = until.to_zoned(zone.clone());
                format!(
                    "quiet for {} · {}",
                    left(now, *until),
                    crate::when::until_said(&at, &now.to_zoned(zone))
                )
            }
        };
        self.place.write(crate::place::Write::Focus(focus.clone()));
        self.dealer_focus = focus;
        self.echo(&said, StyleClass::SystemInfo, cx);
        self.systems_changed(cx);
    }

    /// `focus tide` or `quiet 45m`, while a focus holds.
    pub(crate) fn focus_note(&self, now: Timestamp, cx: &gpui::App) -> Option<String> {
        self.dealer_focus
            .note(|project| self.project_name(project, cx), now)
    }

    /// What the user calls the project at `address` now, or its address
    /// when no system knows it any more.
    pub(crate) fn project_name(&self, address: &Address, cx: &gpui::App) -> String {
        self.project_of(address, cx)
            .map_or_else(|| address.key().to_owned(), |project| project.name)
    }

    /// The project the point is in, or the screen in view is.
    pub(crate) fn context_project(&self, cx: &gpui::App) -> Option<Project> {
        let point = self.point(cx);
        point
            .subject()
            .and_then(|subject| self.project_of(subject, cx))
            .or_else(|| self.project_of(&point.surface, cx))
    }

    /// Every project there is, by every name that finds it.
    pub(crate) fn focusable(&self, cx: &gpui::App) -> Vec<Focusable> {
        let mut projects: Vec<Focusable> = Vec::new();
        for system in &self.systems {
            for found in system.find(&self.attention.marks, cx) {
                let Some(project) = self
                    .project_of(&found.address, cx)
                    .filter(|project| project.address == found.address)
                else {
                    continue;
                };
                if projects
                    .iter()
                    .all(|known| known.address != project.address)
                {
                    projects.push(Focusable {
                        address: project.address,
                        name: project.name,
                        also: found.also,
                    });
                }
            }
        }
        projects
    }

    /// `set dealer focus:` with nothing typed and no project in view: every
    /// project, then quiet and all.
    fn prompt_dealer_focus(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
        self.open_prompt(
            "set dealer focus (a project, quiet 45m, or off):",
            Rc::new(|frame, needle, cx| {
                let needle = needle.trim().to_lowercase();
                frame
                    .focusable(cx)
                    .into_iter()
                    .map(|focusable| Candidate {
                        value: focusable.name,
                        description: "project".to_owned(),
                    })
                    .chain([
                        Candidate {
                            value: "quiet 1h".to_owned(),
                            description: "no lamp or chime".to_owned(),
                        },
                        Candidate {
                            value: "off".to_owned(),
                            description: "every card".to_owned(),
                        },
                    ])
                    .filter(|candidate| candidate.value.to_lowercase().contains(&needle))
                    .collect()
            }),
            Rc::new(|frame, input, _, cx| {
                match parse(&input, &frame.focusable(cx), Timestamp::now()) {
                    Ok(focus) => frame.set_dealer_focus(focus, cx),
                    Err(reason) => frame.echo(
                        &format!("{}: {reason}", SET_DEALER_FOCUS.name),
                        StyleClass::SystemInfo,
                        cx,
                    ),
                }
            }),
            window,
            cx,
        );
    }
}
