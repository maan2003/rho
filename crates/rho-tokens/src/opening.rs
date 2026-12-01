//! What an opening says beside its words, and which host it goes to.

use std::ops::Range;

use rho_agent_types::{Directives, LabelBinding, LabelName, RuntimeLabel};

use crate::catalog::{Catalog, Class, Host};
use crate::{Directive, Token, TokenKind, scan};

/// A label the words name and some host knows, as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabelRef {
    pub name: LabelName,
    /// The host it was qualified with, `:rho@lab`, as the window calls it.
    pub host: Option<String>,
}

/// What the words of an opening, or of a reply, say beside themselves.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Opening {
    /// Each known label once, in the order written.
    pub labels: Vec<LabelRef>,
    /// `:repo` and `:dir` as written, and `:model` when the host the words
    /// go to offers it.
    pub directives: Directives,
    /// What `:host` names, known or not: a name no host has is no host to
    /// send to ([`Unresolved::NoSuchHost`]).
    pub host: Option<String>,
    /// Each token nothing knows, as written (`:rhoo`, `:model fable-hgh`,
    /// `:repo` with no value): a fresh thread's first send holds on them
    /// (`unknown :rhoo · enter again sends as words`), and sent anyway
    /// they are words.
    pub unknown: Vec<String>,
}

/// What `text` says beside its words, read against what the hosts in
/// `catalog` offer, where `pasted` was pasted.
pub fn opening<H: Copy + Eq>(text: &str, pasted: &[Range<usize>], catalog: &Catalog<H>) -> Opening {
    read(&scan(text, pasted), catalog).0
}

/// The host an opening goes to, and why that one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved<H> {
    pub host: H,
    pub why: Why,
}

/// Why a start goes to its host, in the order that decides
/// (`concept Label`): the first that names one wins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// `:host` named it.
    Named,
    /// A swarm's label is there, and only there.
    Swarm(LabelName),
    /// A repository's or directory's label is there, and only there.
    Workspace(LabelName),
    /// A plain tag is there, and only there: a label lives on its host,
    /// so the words mean that host as surely.
    Tag(LabelName),
    /// The thread the user started from is there.
    OpenedFrom,
    /// It is the first host attached.
    FirstAttached,
}

/// Why an opening goes to no host. The window says [`Unresolved::words`]
/// on the echo line and sends nothing; it never picks another host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unresolved<H> {
    /// No host is attached.
    NoHost,
    /// `:host` names no attached host.
    NoSuchHost(String),
    /// A label the words name is not on the host the rest chose: two
    /// labels on different hosts, a label `:host` does not have, or a
    /// label several hosts have, none of them the one chosen.
    Elsewhere {
        label: LabelRef,
        /// The hosts that have it.
        on: Vec<H>,
        chosen: Resolved<H>,
    },
}

impl<H: Copy + Eq> Unresolved<H> {
    /// What the echo line says: `no host moon`, `:tide is on box, :roboman
    /// on lab`, `:rho is not on lab`, `:rho is on box and moon, not lab`.
    pub fn words(&self, catalog: &Catalog<H>) -> String {
        let alias = |host: H| catalog.host(host).map_or("?", |host| host.alias.as_str());
        match self {
            Self::NoHost => "no host attached".to_owned(),
            Self::NoSuchHost(name) => format!("no host {name}"),
            Self::Elsewhere { label, on, chosen } => {
                let on = on.iter().map(|&host| alias(host)).collect::<Vec<_>>();
                let on = on.join(" and ");
                let name = &label.name;
                let chosen_alias = alias(chosen.host);
                match &chosen.why {
                    Why::Swarm(other) | Why::Workspace(other) | Why::Tag(other) => {
                        format!(":{name} is on {on}, :{other} on {chosen_alias}")
                    }
                    Why::Named => format!(":{name} is not on {chosen_alias}"),
                    Why::OpenedFrom | Why::FirstAttached => {
                        format!(":{name} is on {on}, not {chosen_alias}")
                    }
                }
            }
        }
    }
}

/// Which host `opening` goes to, by the one order (`concept Label`):
/// `:host`, else the host a swarm's label is on, else a workspace's, else
/// a tag's, else the host of the thread it was opened from, else the first
/// attached. A label pins its host when it is qualified (`:rho@lab`) or
/// only one host has it; one several hosts have pins none, and goes where
/// the rest go. Then every label must be on the host chosen, or nothing is
/// sent ([`Unresolved::Elsewhere`]). A host that is away is chosen all the
/// same: the window queues the start to it.
pub fn resolve_host<H: Copy + Eq>(
    opening: &Opening,
    catalog: &Catalog<H>,
) -> Result<Resolved<H>, Unresolved<H>> {
    let chosen = choose(opening, catalog)?;
    for label in &opening.labels {
        if !catalog.places(label).contains(&chosen.host) {
            return Err(Unresolved::Elsewhere {
                label: label.clone(),
                on: catalog.places(label),
                chosen,
            });
        }
    }
    Ok(chosen)
}

fn choose<H: Copy + Eq>(
    opening: &Opening,
    catalog: &Catalog<H>,
) -> Result<Resolved<H>, Unresolved<H>> {
    if let Some(name) = &opening.host {
        return match catalog.named(name) {
            Some(host) => Ok(Resolved {
                host: host.id,
                why: Why::Named,
            }),
            None => Err(Unresolved::NoSuchHost(name.clone())),
        };
    }
    // The label that pins its host at the first level: a swarm's, then a
    // workspace's, then a tag's; the first written among equals.
    let pinned = opening
        .labels
        .iter()
        .enumerate()
        .filter_map(|(written, label)| {
            let [host] = catalog.places(label)[..] else {
                return None;
            };
            let name = label.name.clone();
            let (level, why) = match catalog.host(host)?.binding(&label.name)? {
                LabelBinding::Swarm(_) => (0, Why::Swarm(name)),
                LabelBinding::Repo(_) | LabelBinding::Dir(_) => (1, Why::Workspace(name)),
                LabelBinding::Tag => (2, Why::Tag(name)),
            };
            Some(((level, written), Resolved { host, why }))
        })
        .min_by_key(|(order, _)| *order);
    if let Some((_, pinned)) = pinned {
        return Ok(pinned);
    }
    if let Some(from) = catalog
        .opened_from
        .filter(|&from| catalog.host(from).is_some())
    {
        return Ok(Resolved {
            host: from,
            why: Why::OpenedFrom,
        });
    }
    match catalog.hosts.first() {
        Some(host) => Ok(Resolved {
            host: host.id,
            why: Why::FirstAttached,
        }),
        None => Err(Unresolved::NoHost),
    }
}

/// What `ctrl-alt-m` writes into the new thread from a remote one whose
/// labels are `labels`, as its host binds them: the labels that bind a
/// repository or a directory, `:rho :tide `, so a new thread works where
/// this one did. Never a swarm's, which would pull the swarm in, nor a
/// plain tag, which says what this thread is about and not where work
/// runs (`flow Start a thread`: "repo labels only"). From a local thread
/// the window carries nothing and does not call this.
pub fn carried_labels(labels: &[(LabelName, LabelBinding)]) -> String {
    labels
        .iter()
        .filter(|(_, binding)| matches!(binding, LabelBinding::Repo(_) | LabelBinding::Dir(_)))
        .map(|(name, _)| format!(":{name} "))
        .collect()
}

/// The opening `tokens` make, and the class of each that a highlight
/// shows.
pub(crate) fn read<H: Copy + Eq>(
    tokens: &[Token],
    catalog: &Catalog<H>,
) -> (Opening, Vec<(Range<usize>, Class)>) {
    let mut opening = Opening::default();
    let mut classes = Vec::new();
    let mut seen = Vec::new();
    let mut model = None;
    let mut mark = |opening: &mut Opening, token: &Token, class: Class| {
        if class == Class::Unknown {
            opening.unknown.push(token.words());
        }
        classes.push((token.range.clone(), class));
    };
    for token in tokens {
        match &token.kind {
            TokenKind::Label { name, host } => {
                let label = LabelName::parse(name).ok().map(|name| LabelRef {
                    name,
                    host: host.clone(),
                });
                match label.filter(|label| !catalog.places(label).is_empty()) {
                    Some(label) => {
                        if !opening.labels.contains(&label) {
                            opening.labels.push(label);
                        }
                        mark(&mut opening, token, Class::Known);
                    }
                    None => mark(&mut opening, token, Class::Unknown),
                }
            }
            // Plain words where directives do not act.
            TokenKind::Directive { .. } if !catalog.directives => {}
            TokenKind::Directive { which, value } => {
                // A second of one is no telling which the user meant.
                if seen.contains(which) {
                    mark(&mut opening, token, Class::Unknown);
                    continue;
                }
                seen.push(*which);
                let Some((_, value)) = value else {
                    mark(&mut opening, token, Class::Unknown);
                    continue;
                };
                match which {
                    Directive::Repo => opening.directives.repo = Some(value.clone()),
                    Directive::Dir => opening.directives.dir = Some(value.clone()),
                    Directive::Host => opening.host = Some(value.clone()),
                    // Known once the host is: below.
                    Directive::Model => {
                        model = Some((token, value.clone()));
                        continue;
                    }
                }
                let known = *which != Directive::Host || catalog.named(value).is_some();
                mark(
                    &mut opening,
                    token,
                    if known { Class::Known } else { Class::Unknown },
                );
            }
        }
    }
    if let Some((token, value)) = model {
        // The host the words go to offers it; while they go to none, any
        // host that offers it will do for now.
        let offered = match resolve_host(&opening, catalog) {
            Ok(resolved) => catalog
                .host(resolved.host)
                .and_then(|host| host.runtime(&value)),
            Err(_) => catalog.hosts.iter().find_map(|host| host.runtime(&value)),
        };
        let class = match offered {
            Some(runtime) => {
                opening.directives.model = Some(runtime.clone());
                Class::Known
            }
            None => Class::Unknown,
        };
        mark(&mut opening, token, class);
        classes.sort_by_key(|(range, _)| range.start);
    }
    (opening, classes)
}

impl<H: Copy + Eq> Host<H> {
    fn runtime(&self, value: &str) -> Option<&RuntimeLabel> {
        self.runtimes
            .iter()
            .find(|runtime| runtime.as_str().eq_ignore_ascii_case(value))
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{AgentId, AgentIdDomain};

    use super::*;
    use crate::catalog::tests::{BOX, LAB, MOON, catalog, name};

    fn resolved(text: &str, catalog: &Catalog<u8>) -> Result<Resolved<u8>, Unresolved<u8>> {
        resolve_host(&opening(text, &[], catalog), catalog)
    }

    #[test]
    fn an_opening_names_known_labels_and_directives_and_lists_the_unknown() {
        let catalog = catalog();
        let opening = opening(
            ":roboman :rho@lab :rhoo fix :rho@lab :repo git@github.com:org/tide.git \
             :dir ~/src :model fable-high :host lab :model sol-high",
            &[],
            &catalog,
        );
        assert_eq!(
            opening.labels,
            [
                LabelRef {
                    name: name("roboman"),
                    host: None
                },
                LabelRef {
                    name: name("rho"),
                    host: Some("lab".into())
                },
            ]
        );
        assert_eq!(
            opening.directives,
            Directives {
                repo: Some("git@github.com:org/tide.git".into()),
                dir: Some("~/src".into()),
                model: Some(RuntimeLabel::parse("fable-high").unwrap()),
            }
        );
        assert_eq!(opening.host.as_deref(), Some("lab"));
        assert_eq!(opening.unknown, [":rhoo", ":model sol-high"]);
    }

    #[test]
    fn where_directives_do_not_act_they_are_words() {
        let mut catalog = catalog();
        catalog.directives = false;
        let opening = opening(":rho :model nope :repo", &[], &catalog);
        assert_eq!(opening.labels.len(), 1);
        assert_eq!(opening.directives, Directives::default());
        assert!(opening.unknown.is_empty());
    }

    /// Each level of the order decides when every level before it is
    /// missing, and gives way to the one before it when it is not.
    #[test]
    fn the_host_is_the_first_the_order_names() {
        let catalog = catalog();
        // :host > the swarm's host (roboman is lab's).
        assert_eq!(
            resolved(":host moon go", &catalog),
            Ok(Resolved {
                host: MOON,
                why: Why::Named
            })
        );
        // The swarm's host > the workspace's host.
        assert_eq!(
            resolved(":roboman :lab-only go", &catalog),
            Ok(Resolved {
                host: LAB,
                why: Why::Swarm(name("roboman"))
            })
        );
        // The workspace's host > the thread it was opened from (box).
        assert_eq!(
            resolved(":tide go", &catalog.clone().from(BOX)),
            Ok(Resolved {
                host: MOON,
                why: Why::Workspace(name("tide"))
            })
        );
        // The thread it was opened from > the first attached.
        assert_eq!(
            resolved(":rho go", &catalog.clone().from(BOX)),
            Ok(Resolved {
                host: BOX,
                why: Why::OpenedFrom
            })
        );
        // The first attached, at last; a qualified label pins too.
        assert_eq!(
            resolved("plain words", &catalog),
            Ok(Resolved {
                host: LAB,
                why: Why::FirstAttached
            })
        );
        assert_eq!(
            resolved(":rho@box", &catalog),
            Ok(Resolved {
                host: BOX,
                why: Why::Workspace(name("rho"))
            })
        );
        // A tag only one host has pins it before the thread's host.
        assert_eq!(
            resolved(":flaky", &catalog.clone().from(BOX)),
            Ok(Resolved {
                host: LAB,
                why: Why::Tag(name("flaky"))
            })
        );
        let none = Catalog::<u8> {
            hosts: Vec::new(),
            opened_from: None,
            directives: true,
        };
        assert_eq!(resolved("words", &none), Err(Unresolved::NoHost));
    }

    #[test]
    fn labels_on_two_hosts_or_a_host_without_them_send_nowhere() {
        let catalog = catalog();
        let roboman_tide = resolved(":roboman :tide go", &catalog);
        assert_eq!(
            roboman_tide,
            Err(Unresolved::Elsewhere {
                label: LabelRef {
                    name: name("tide"),
                    host: None
                },
                on: vec![MOON],
                chosen: Resolved {
                    host: LAB,
                    why: Why::Swarm(name("roboman"))
                }
            })
        );
        assert_eq!(
            roboman_tide.unwrap_err().words(&catalog),
            ":tide is on moon, :roboman on lab"
        );
        let named = resolved(":host box :roboman", &catalog).unwrap_err();
        assert_eq!(named.words(&catalog), ":roboman is not on box");
        // rho is on lab and box; opened from moon, neither is chosen.
        let neither = resolved(":rho", &catalog.clone().from(MOON)).unwrap_err();
        assert_eq!(neither.words(&catalog), ":rho is on lab and box, not moon");
        let unknown = resolved(":host mars :rho", &catalog).unwrap_err();
        assert_eq!(unknown, Unresolved::NoSuchHost("mars".into()));
        assert_eq!(unknown.words(&catalog), "no host mars");
    }

    #[test]
    fn a_new_thread_carries_only_where_work_ran() {
        let labels = [
            (
                name("roboman"),
                LabelBinding::Swarm(AgentId::from_counter(7, &AgentIdDomain(3)).unwrap()),
            ),
            (name("rho"), LabelBinding::Repo("git@x:org/rho.git".into())),
            (name("flaky"), LabelBinding::Tag),
            (name("scratch"), LabelBinding::Dir("/tmp/s".into())),
        ];
        assert_eq!(carried_labels(&labels), ":rho :scratch ");
        assert_eq!(carried_labels(&labels[..1]), "");
    }
}
