//! A thread's flashes (`chat.Flash`): each agent's newest fresh flash in
//! its place among the messages, quiet, with that agent's earlier fresh
//! flashes folded under it to one quiet line, `+2 earlier`, as rho-gui
//! showed them (`design.flash`). `enter` on the line shows the earlier
//! ones in their places and the line reads `−2 earlier`; again folds them.
//! The point steps over the line as over any other, a line of its own.

use std::collections::{BTreeSet, HashMap, HashSet};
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
pub(crate) fn earlier_at<'a>(
    shown: impl IntoIterator<Item = &'a Rc<Shown>>,
    key: &str,
) -> Option<AgentId> {
    key.strip_prefix(EARLIER_REGION)?;
    shown
        .into_iter()
        .filter_map(|shown| shown.flash)
        .find(|flash| flash.earlier.is_some() && earlier_region(flash.agent) == key)
        .map(|flash| flash.agent)
}

/// A thread's flashes as it shows them, kept as its messages come and
/// go: each agent's flashes by their places `P` in reading order, and
/// the agents whose earlier flashes are open. Every message that is not
/// a flash is shown; so is each agent's newest flash, which carries the
/// fold of that agent's earlier ones; those earlier flashes are shown
/// only while their agent is open.
pub(crate) struct Fold<P> {
    flashes: HashMap<AgentId, BTreeSet<P>>,
    open: HashSet<AgentId>,
}

impl<P> Default for Fold<P> {
    fn default() -> Self {
        Fold {
            flashes: HashMap::new(),
            open: HashSet::new(),
        }
    }
}

impl<P: Ord> Fold<P> {
    /// Notes that `agent`'s flash at `place` came (`true`) or went.
    pub(crate) fn put(&mut self, agent: AgentId, place: P, came: bool) {
        let places = self.flashes.entry(agent).or_default();
        if came {
            places.insert(place);
        } else {
            places.remove(&place);
            if places.is_empty() {
                self.flashes.remove(&agent);
            }
        }
    }

    /// Opens the earlier flashes of the agents `open` and folds every
    /// other's; says whose moved.
    pub(crate) fn open(&mut self, open: &HashSet<AgentId>) -> Vec<AgentId> {
        let moved: Vec<AgentId> = self.open.symmetric_difference(open).copied().collect();
        if !moved.is_empty() {
            self.open = open.clone();
        }
        moved
    }

    /// Where `agent`'s newest flash is.
    pub(crate) fn newest(&self, agent: AgentId) -> Option<&P> {
        self.flashes.get(&agent)?.last()
    }

    /// Where each of `agent`'s flashes is.
    pub(crate) fn places(&self, agent: AgentId) -> impl Iterator<Item = &P> {
        self.flashes.get(&agent).into_iter().flatten()
    }

    /// What `agent`'s flash at `place` folds under it: on its newest, its
    /// earlier ones, when it has any.
    pub(crate) fn earlier(&self, agent: AgentId, place: &P) -> Option<Earlier> {
        let places = self.flashes.get(&agent)?;
        (places.len() > 1 && places.last() == Some(place)).then(|| Earlier {
            count: places.len() - 1,
            open: self.open.contains(&agent),
        })
    }

    /// Whether `agent`'s flash at `place` is shown.
    pub(crate) fn shows(&self, agent: AgentId, place: &P) -> bool {
        self.open.contains(&agent) || self.newest(agent) == Some(place)
    }
}

/// The quiet line under an agent's newest flash: how many earlier ones
/// fold under it, `+` while folded and `−` while open.
#[component]
pub(crate) fn EarlierLine(agent: AgentId, earlier: Earlier) -> Element {
    let reader = use_context::<Reader>();
    let region = earlier_region(agent);
    let line = super::listing::earlier_line(earlier);
    rsx! {
        div {
            class: "earlier",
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
            version: 0,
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

    /// `thread` as its fold shows it, each message at its place in it.
    fn fold(thread: Vec<Rc<Shown>>, open: &HashSet<AgentId>) -> Vec<Rc<Shown>> {
        let mut fold = Fold::default();
        for (at, shown) in thread.iter().enumerate() {
            if let Some(flash) = shown.flash {
                fold.put(flash.agent, at, true);
            }
        }
        fold.open(open);
        thread
            .into_iter()
            .enumerate()
            .filter_map(|(at, mut shown)| {
                let Some(flash) = shown.flash else {
                    return Some(shown);
                };
                Rc::make_mut(&mut shown).flash = Some(Flash {
                    agent: flash.agent,
                    earlier: fold.earlier(flash.agent, &at),
                });
                fold.shows(flash.agent, &at).then_some(shown)
            })
            .collect()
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
