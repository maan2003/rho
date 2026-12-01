//! What the window calls a label (`chat.Label`): its bare name, such as
//! `rho`, while one attached host alone has a label of that name, and
//! `rho@lab` with the host's alias once two do (`concept Label`, `:rho@lab`
//! on collision). A label's name is lowercase by construction, and a host's
//! alias is matched without case, as the user types it.
//!
//! The user may always write the qualified form; a bare name means every
//! host that has the label, which is one while it shows bare.

use std::collections::{BTreeMap, BTreeSet};

use rho_agent_types::{EndpointId, LabelName};

use crate::fold::HostChat;

/// Which held hosts have a label of each name, read off the hosts' logs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LabelNames {
    hosts_with: BTreeMap<LabelName, BTreeSet<EndpointId>>,
}

impl LabelNames {
    pub fn new<'a>(hosts: impl IntoIterator<Item = (EndpointId, &'a HostChat)>) -> Self {
        let mut hosts_with: BTreeMap<LabelName, BTreeSet<EndpointId>> = BTreeMap::new();
        for (endpoint, chat) in hosts {
            for (name, _) in chat.labels() {
                hosts_with.entry(name.clone()).or_default().insert(endpoint);
            }
        }
        Self { hosts_with }
    }

    /// Whether more than one held host has a label of this name.
    pub fn is_shared(&self, name: &LabelName) -> bool {
        self.hosts_with
            .get(name)
            .is_some_and(|hosts| hosts.len() > 1)
    }

    /// The label as the window shows it, without its colon: `rho`, or
    /// `rho@lab` on the host the window calls `lab` while another host
    /// has a `rho` too.
    pub fn display(&self, host_alias: &str, name: &LabelName) -> String {
        if self.is_shared(name) {
            qualified(name.as_str(), host_alias)
        } else {
            name.as_str().to_owned()
        }
    }

    /// Every held host's label `typed` names, with or without its colon:
    /// a bare `rho` on each host that has one, and `rho@lab` on the host
    /// whose alias in `aliases` is `lab`. None when no host has it, or
    /// what is typed is no label.
    pub fn resolve(
        &self,
        typed: &str,
        aliases: &[(EndpointId, String)],
    ) -> Vec<(EndpointId, LabelName)> {
        let typed = typed.trim();
        let (name, alias) = split(typed.strip_prefix(':').unwrap_or(typed));
        let Ok(name) = LabelName::parse(name) else {
            return Vec::new();
        };
        let Some(hosts) = self.hosts_with.get(&name) else {
            return Vec::new();
        };
        hosts
            .iter()
            .filter(|endpoint| {
                alias.is_none_or(|alias| {
                    aliases.iter().any(|(held, called)| {
                        held == *endpoint && called.eq_ignore_ascii_case(alias)
                    })
                })
            })
            .map(|endpoint| (*endpoint, name.clone()))
            .collect()
    }
}

/// The label with the host's alias, `rho@lab`, which always answers.
pub fn qualified(name: &str, host_alias: &str) -> String {
    format!("{name}@{host_alias}")
}

/// A typed label as its name and, when written, its host's alias. A label
/// never holds `@`, so the last one splits them.
pub fn split(typed: &str) -> (&str, Option<&str>) {
    match typed.rsplit_once('@') {
        Some((name, alias)) => (name.trim_end(), Some(alias.trim_start())),
        None => (typed, None),
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{ChatEvent, ChatRecord, ChatSeq, LabelBinding, UnixMs};

    use super::*;

    const LAB: EndpointId = EndpointId([1; 32]);
    const BOX: EndpointId = EndpointId([2; 32]);

    fn label(name: &str) -> LabelName {
        LabelName::parse(name).unwrap()
    }

    fn host(labels: &[&str]) -> HostChat {
        let mut chat = HostChat::default();
        for (seq, name) in (1..).zip(labels) {
            chat.tell(&ChatRecord {
                seq: ChatSeq(seq),
                at: UnixMs(seq),
                event: ChatEvent::Label {
                    name: label(name),
                    binding: Some(LabelBinding::Tag),
                },
            });
        }
        chat
    }

    fn aliases() -> Vec<(EndpointId, String)> {
        vec![(LAB, "lab".into()), (BOX, "Box".into())]
    }

    /// `rho` on one attached host reads bare; once a second host has a
    /// `rho`, each reads with its host's alias, and a bare `rho` means
    /// both while `rho@lab` means lab's alone.
    #[test]
    fn a_label_names_its_host_only_when_another_host_has_it_too() {
        let (lab, other) = (host(&["rho", "tide"]), host(&["kelp"]));
        let names = LabelNames::new([(LAB, &lab), (BOX, &other)]);
        assert_eq!(names.display("lab", &label("rho")), "rho");
        assert_eq!(names.resolve("rho", &aliases()), [(LAB, label("rho"))]);
        assert_eq!(names.resolve(":rho@lab", &aliases()), [(LAB, label("rho"))]);
        assert_eq!(names.resolve("rho@box", &aliases()), []);

        let other = host(&["kelp", "rho"]);
        let names = LabelNames::new([(LAB, &lab), (BOX, &other)]);
        assert_eq!(names.display("lab", &label("rho")), "rho@lab");
        assert_eq!(names.display("Box", &label("rho")), "rho@Box");
        assert_eq!(names.display("lab", &label("tide")), "tide");
        assert_eq!(
            names.resolve("rho", &aliases()),
            [(LAB, label("rho")), (BOX, label("rho"))]
        );
        assert_eq!(names.resolve("rho@BOX", &aliases()), [(BOX, label("rho"))]);
        assert_eq!(names.resolve("rho@reef", &aliases()), []);
        assert_eq!(names.resolve("Rho", &aliases()), [], "no label");
        // A label one host has twice, said again, is still that host's.
        let lab = host(&["rho", "rho"]);
        let names = LabelNames::new([(LAB, &lab)]);
        assert_eq!(names.display("lab", &label("rho")), "rho");
    }

    #[test]
    fn a_typed_label_splits_at_its_last_at() {
        assert_eq!(split("tide"), ("tide", None));
        assert_eq!(split("tide @ lab"), ("tide", Some("lab")));
        assert_eq!(split("tide@"), ("tide", Some("")));
        assert_eq!(qualified("tide", "lab"), "tide@lab");
    }
}
