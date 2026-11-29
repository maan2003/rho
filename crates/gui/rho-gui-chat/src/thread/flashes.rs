//! A thread's flashes (`chat.Flash`): each agent's newest fresh flash in
//! its place among the messages, quiet, with that agent's earlier fresh
//! flashes folded under it to one quiet line, `+2 earlier`, as rho-gui
//! showed them (`design.flash`). `enter` on the line shows the earlier
//! ones in their places and the line reads `−2 earlier`; again folds them.
//! The point steps over the line as over any other, a line of its own.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use dioxus_native::prelude::*;
use rho_agent_types::AgentId;
use rho_gui_reading::Reader;

use crate::view::Shown;

/// A reader region's key for an agent's fold line.
const EARLIER_REGION: &str = "earlier-";

/// What a shown flash is: whose now it says, and on that agent's newest
/// flash, the earlier ones folded under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flash {
    pub agent: AgentId,
    pub earlier: Option<Earlier>,
}

/// An agent's earlier fresh flashes, folded under its newest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Earlier {
    pub count: usize,
    /// Shown in their places, rather than folded.
    pub open: bool,
}

/// The reader region of `agent`'s fold line.
pub(crate) fn earlier_region(agent: AgentId) -> String {
    format!("{EARLIER_REGION}{}", agent.encoded())
}

/// The agent whose fold line the region `key` is, of those in `shown`.
pub(crate) fn earlier_at(shown: &[Rc<Shown>], key: &str) -> Option<AgentId> {
    key.strip_prefix(EARLIER_REGION)?;
    shown
        .iter()
        .filter_map(|shown| shown.flash)
        .find(|flash| flash.earlier.is_some() && earlier_region(flash.agent) == key)
        .map(|flash| flash.agent)
}

/// The thread's messages in reading order as it shows them: every one
/// that is not a flash; each agent's newest flash, which carries the
/// fold of that agent's earlier ones; and those earlier flashes only
/// while their agent is `open`.
pub fn fold(shown: Vec<Rc<Shown>>, open: &HashSet<AgentId>) -> Vec<Rc<Shown>> {
    // In reading order, an agent's last flash is its newest.
    let mut flashes = HashMap::<AgentId, (usize, usize)>::new();
    for (at, flash) in shown
        .iter()
        .enumerate()
        .filter_map(|(at, shown)| Some((at, shown.flash?)))
    {
        let (newest, count) = flashes.entry(flash.agent).or_insert((at, 0));
        *newest = at;
        *count += 1;
    }
    shown
        .into_iter()
        .enumerate()
        .filter_map(|(at, mut shown)| {
            let Some(flash) = shown.flash else {
                return Some(shown);
            };
            let (newest, count) = flashes[&flash.agent];
            let opened = open.contains(&flash.agent);
            if at == newest {
                let earlier = (count > 1).then_some(Earlier {
                    count: count - 1,
                    open: opened,
                });
                if flash.earlier != earlier {
                    let flash = Rc::make_mut(&mut shown).flash.as_mut().expect("a flash");
                    flash.earlier = earlier;
                }
                Some(shown)
            } else {
                opened.then_some(shown)
            }
        })
        .collect()
}

/// The quiet line under an agent's newest flash: how many earlier ones
/// fold under it, `+` while folded and `−` while open.
#[component]
pub(crate) fn EarlierLine(agent: AgentId, earlier: Earlier, selected: bool) -> Element {
    let reader = use_context::<Reader>();
    let region = earlier_region(agent);
    let line = super::listing::earlier_line(earlier);
    rsx! {
        div {
            class: if selected { "earlier selected" } else { "earlier" },
            onmounted: move |event: MountedEvent| reader.region(region.clone(), event.data()),
            "{line}"
        }
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{AgentIdDomain, UnixMs};

    use super::*;
    use crate::view::Standing;

    fn agent(counter: u64) -> AgentId {
        AgentId::from_counter(counter, &AgentIdDomain(0)).unwrap()
    }

    fn message(key: &str, flash: Option<AgentId>) -> Rc<Shown> {
        Rc::new(Shown {
            key: key.to_owned(),
            id: None,
            voice: None,
            from: match flash {
                Some(agent) => rho_agent_types::Address::Agent(agent),
                None => rho_agent_types::Address::User,
            },
            at: UnixMs(0),
            text: key.to_owned(),
            rows: 1,
            images: Vec::new(),
            standing: Standing::Logged,
            flash: flash.map(|agent| Flash {
                agent,
                earlier: None,
            }),
            tangent: None,
        })
    }

    fn keys(shown: &[Rc<Shown>]) -> Vec<(&str, Option<Earlier>)> {
        shown
            .iter()
            .map(|shown| {
                (
                    shown.key.as_str(),
                    shown.flash.and_then(|flash| flash.earlier),
                )
            })
            .collect()
    }

    /// Two agents' flashes interleaved with a message: each agent's
    /// newest stays where it is with the count of only its own earlier
    /// ones; an agent with one flash has no fold; opening one agent's
    /// fold shows its earlier flashes in their places and no other's.
    #[test]
    fn each_agents_earlier_flashes_fold_under_its_newest() {
        let (a, b) = (agent(1), agent(2));
        let thread = vec![
            message("a1", Some(a)),
            message("b1", Some(b)),
            message("ask", None),
            message("a2", Some(a)),
            message("b2", Some(b)),
            message("a3", Some(a)),
            message("c", Some(agent(3))),
        ];
        let folded = |count| Some(Earlier { count, open: false });
        assert_eq!(
            keys(&fold(thread.clone(), &HashSet::new())),
            [
                ("ask", None),
                ("b2", folded(1)),
                ("a3", folded(2)),
                ("c", None)
            ]
        );
        let open = HashSet::from([a]);
        assert_eq!(
            keys(&fold(thread, &open)),
            [
                ("a1", None),
                ("ask", None),
                ("a2", None),
                ("b2", folded(1)),
                (
                    "a3",
                    Some(Earlier {
                        count: 2,
                        open: true
                    })
                ),
                ("c", None),
            ]
        );
    }

    /// The fold line's region names its agent only while that agent has
    /// a fold; a message's key or another agent's region is no fold line.
    #[test]
    fn a_fold_line_is_found_by_its_region() {
        let (a, b) = (agent(1), agent(2));
        let shown = fold(
            vec![
                message("a1", Some(a)),
                message("a2", Some(a)),
                message("b1", Some(b)),
            ],
            &HashSet::new(),
        );
        assert_eq!(earlier_at(&shown, &earlier_region(a)), Some(a));
        assert_eq!(earlier_at(&shown, &earlier_region(b)), None);
        assert_eq!(earlier_at(&shown, "a2"), None);
    }
}
