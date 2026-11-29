//! The list of worksets (`agents.Workset`): every piece of work the
//! attached hosts run, the most recently active first, each by its work
//! label with its host, folder and what its agents do. `enter` opens its
//! transcript.

use dioxus_native::prelude::*;
use rho_agent_types::AgentId;
use rho_agents_client::address::{Scope, ScopeAddress as _};
use rho_agents_client::runtimes::Runtimes;
use rho_gui_frame::{
    Address, Command, Heading, Keyed, Mode, ScreenProps, Spelling, use_frame, use_here, use_screen,
};

use crate::model::Model;
use crate::naming::Names;
use crate::screen::{Move, Scroller};

/// The list's address kind; it has one place, `worksets:`.
pub const KIND: &str = "worksets";
pub const TITLE: &str = "worksets";

pub fn address() -> Address {
    Address::new(KIND, "")
}

pub static OPEN_WORKSETS: Spelling = Spelling {
    name: "open worksets",
    aliases: &[
        ("worksets", 9),
        ("agents", 8),
        ("list agents", 7),
        ("work", 4),
    ],
    argument: None,
};

pub fn commands() -> Vec<Command> {
    vec![Command::new(&OPEN_WORKSETS, |frame, _, _| {
        frame.open(address())
    })]
}

/// One workset as the list shows it.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    lead: AgentId,
    label: String,
    /// `lab · /src/tide · working`, quiet after the label.
    about: String,
    failing: bool,
}

fn rows(names: &Names, runtimes: &Runtimes) -> Vec<Row> {
    let work = names.work();
    work.every_workset()
        .into_iter()
        .map(|lead| {
            let choice = work.workset_choice(lead);
            let agents = names
                .map
                .agent_workset(lead)
                .map(|workset| names.map.workset_agents(workset))
                .unwrap_or_else(|| vec![lead]);
            let activities: Vec<_> = agents
                .iter()
                .filter_map(|agent| runtimes.get(*agent))
                .map(|heard| heard.state.activity())
                .collect();
            let failing = activities.iter().any(|activity| {
                matches!(
                    activity,
                    rho_agent_types::Activity::Failed | rho_agent_types::Activity::Lost
                )
            });
            let mut words: Vec<&str> = activities.iter().map(|activity| activity.word()).collect();
            words.dedup();
            let mut about = vec![choice.about];
            if !words.is_empty() {
                about.push(words.join(", "));
            }
            Row {
                lead,
                label: choice.label,
                about: about.join(" · "),
                failing,
            }
        })
        .collect()
}

#[allow(non_snake_case)]
pub fn WorksetsScreen(_: ScreenProps) -> Element {
    let frame = use_frame();
    let model = use_hook(|| {
        frame
            .published::<Model>()
            .expect("the agents model is published")
    });
    let here = use_here();
    let mut last = use_hook(|| CopyValue::new(None));
    let rows = use_memo(move || {
        // Out of view, it reads nothing, so nothing it would read wakes
        // it; it is read again when it comes back.
        if !here.shown()
            && let Some(last) = &*last.peek()
        {
            return Clone::clone(last);
        }
        let map = model.map.read();
        let mail = crate::mailbox(frame);
        let mail = mail.as_ref().map(|mail| mail.read());
        let rows = rows(
            &Names {
                map: &map,
                mail: mail.as_deref(),
            },
            &model.runtimes.read(),
        );
        last.set(Some(rows.clone()));
        rows
    });
    let loading = use_memo(move || !model.map.read().unlisted_hosts().is_empty());
    let cursor = use_signal(|| 0usize);
    let scroller = Scroller::use_new();
    use_screen(move || {
        rho_gui_frame::Behaviour::new().keys(move |key, mode| {
            let mut cursor = cursor;
            if mode != Mode::Normal {
                return Keyed::Passed;
            }
            let count = rows.peek().len();
            if let Some(at) = Move::of(key, 10).and_then(|step| step.apply(cursor(), count)) {
                cursor.set(at);
                scroller.reveal(&format!("ws-{at}"));
                return Keyed::Handled;
            }
            if matches!(key.key(), Key::Named(NamedKey::Enter))
                || key.key() == Key::Character("l".into())
            {
                let rows = rows.peek();
                if let Some(row) = rows.get(cursor().min(count.saturating_sub(1)))
                    && let Some(workset) = model.map.peek().agent_workset(row.lead)
                {
                    frame.open(Scope::Workset(workset).address());
                }
                return Keyed::Handled;
            }
            Keyed::Passed
        })
    });
    let rows = rows.read().clone();
    let at = cursor().min(rows.len().saturating_sub(1));
    rsx! {
        style { {crate::CSS} }
        div { class: "agents-page",
            Heading { title: TITLE }
            div { class: "agents-sheet agents-scroll",
                onmounted: move |event| scroller.mounted(event.data()),
                if rows.is_empty() {
                    div { class: "agents-quiet",
                        if loading() { "loading worksets…" } else { "no worksets on the attached hosts" }
                    }
                }
                for (index, row) in rows.into_iter().enumerate() {
                    div {
                        key: "{row.lead.encoded()}",
                        class: if index == at { "agents-row current" } else { "agents-row" },
                        onmounted: move |event| scroller.item(format!("ws-{index}"), event.data()),
                        span { class: if row.failing { "label failed" } else { "label" }, "{row.label}" }
                        span { class: "about", "{row.about}" }
                    }
                }
            }
        }
    }
}
