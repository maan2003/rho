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
    /// The attached host `:host` names, as written; a name no host has is
    /// an unknown token, not a host.
    pub host: Option<String>,
    /// Each token nothing knows, as written (`:rhoo`, `:model fable-hgh`,
    /// `:host behave`, `:repo` with no place after it): a fresh thread's
    /// first send holds on them (`unknown :rhoo · enter again sends as
    /// words`), and sent anyway they are words.
    pub unknown: Vec<String>,
    /// Known tokens that cannot act together where work starts; nothing
    /// goes while there is one ([`Conflict::words`]).
    pub conflict: Option<Conflict>,
}

/// Two known tokens that cannot both act: a thread works in one
/// workspace, and a swarm in its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// A second workspace: `:rho :tide`, or `:repo …` beside `:dir …`.
    Workspaces { first: String, second: String },
    /// A workspace or a `:model` beside a swarm's label.
    Swarm { swarm: String, beside: String },
}

impl Conflict {
    /// What the echo line says: `pick one workspace: :rho or :tide`,
    /// `:roboman brings its own workspace and model · drop :rho`.
    pub fn words(&self) -> String {
        match self {
            Self::Workspaces { first, second } => {
                format!("pick one workspace: {first} or {second}")
            }
            Self::Swarm { swarm, beside } => {
                format!("{swarm} brings its own workspace and model · drop {beside}")
            }
        }
    }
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
    /// A label the words name that binds a workspace or a swarm somewhere
    /// is not on the host the rest chose: two labels on different hosts,
    /// a label `:host` does not have, or a label several hosts have, none
    /// of them the one chosen.
    Elsewhere {
        label: LabelRef,
        /// The hosts that have it.
        on: Vec<H>,
        chosen: Resolved<H>,
    },
}

impl<H: Copy + Eq> Unresolved<H> {
    /// What the echo line says: `:tide is on box, :roboman on lab`, `:rho
    /// is not on lab`, `:rho is on box and moon, not lab`.
    pub fn words(&self, catalog: &Catalog<H>) -> String {
        let alias = |host: H| catalog.host(host).map_or("?", |host| host.alias.as_str());
        match self {
            Self::NoHost => "no host attached".to_owned(),
            Self::Elsewhere { label, on, chosen } => {
                let on = on.iter().map(|&host| alias(host)).collect::<Vec<_>>();
                let on = on.join(" and ");
                let name = &label.name;
                let chosen_alias = alias(chosen.host);
                match &chosen.why {
                    Why::Swarm(other) | Why::Workspace(other) => {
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
/// the host of the thread it was opened from, else the first attached. A
/// label pins its host when it is qualified (`:rho@lab`) or only one host
/// has it; one several hosts have pins none, and goes where the rest go.
/// A plain tag never pins: it tags the thread wherever it starts, and a
/// host that has no such label makes it. Every other label must be on
/// the host chosen, or nothing is sent ([`Unresolved::Elsewhere`]). A host
/// that is away is chosen all the same: the window queues the start to it.
pub fn resolve_host<H: Copy + Eq>(
    opening: &Opening,
    catalog: &Catalog<H>,
) -> Result<Resolved<H>, Unresolved<H>> {
    let chosen = choose(opening, catalog)?;
    for label in &opening.labels {
        if catalog.tag_everywhere(label) {
            continue;
        }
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
    if let Some(host) = opening.host.as_deref().and_then(|name| catalog.named(name)) {
        return Ok(Resolved {
            host: host.id,
            why: Why::Named,
        });
    }
    // The label that pins its host at the first level: a swarm's, then a
    // workspace's; the first written among equals. A tag pins none.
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
                LabelBinding::Tag => return None,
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
/// labels are `labels`, each as the window shows it (`tide`, or
/// `tide@lab` while another host has a `tide` too) with what its host
/// binds: the labels that bind a repository or a directory, `:rho
/// :tide@lab `, so a new thread works where this one did. Never a swarm's,
/// which would pull the swarm in, nor a plain tag, which says what this
/// thread is about and not where work runs (`flow Start a thread`: "repo
/// labels only"). From a local thread the window carries nothing and does
/// not call this.
pub fn carried_labels(labels: &[(String, LabelBinding)]) -> String {
    labels
        .iter()
        .filter(|(_, binding)| matches!(binding, LabelBinding::Repo(_) | LabelBinding::Dir(_)))
        .map(|(shown, _)| format!(":{shown} "))
        .collect()
}

/// The opening `tokens` make, and the class of each that a highlight
/// shows: one reading for both, so what highlights is what acts.
pub(crate) fn read<H: Copy + Eq>(
    tokens: &[Token],
    catalog: &Catalog<H>,
) -> (Opening, Vec<(Range<usize>, Class)>) {
    let mut opening = Opening::default();
    // Each token's class, by where it is in `tokens`; none for words.
    let mut classes: Vec<Option<Class>> = vec![None; tokens.len()];
    let mut seen = Vec::new();
    let mut model = None;
    for (at, token) in tokens.iter().enumerate() {
        match &token.kind {
            TokenKind::Label { name, host } => {
                let label = LabelName::parse(name).ok().map(|name| LabelRef {
                    name,
                    host: host.clone(),
                });
                classes[at] = Some(
                    match label.filter(|label| !catalog.places(label).is_empty()) {
                        Some(label) => {
                            if !opening.labels.contains(&label) {
                                opening.labels.push(label);
                            }
                            Class::Known
                        }
                        None => Class::Unknown,
                    },
                );
            }
            // Plain words where directives do not act.
            TokenKind::Directive { .. } if !catalog.directives => {}
            TokenKind::Directive { which, value } => {
                // A second `:model` or `:host` is no telling which the user
                // meant; a second workspace is a conflict ([`conflicts`]).
                let workspace = matches!(which, Directive::Repo | Directive::Dir);
                // A name no host has is words, `how should :host behave`,
                // and no host to send to.
                if let (Directive::Host, Some((_, value))) = (which, value)
                    && catalog.named(value).is_none()
                {
                    classes[at] = Some(Class::Unknown);
                    continue;
                }
                let again = seen.contains(which);
                seen.push(*which);
                let value = match value {
                    Some((_, value)) if workspace || !again => value,
                    _ => {
                        classes[at] = Some(Class::Unknown);
                        continue;
                    }
                };
                match which {
                    Directive::Repo => {
                        opening.directives.repo.get_or_insert_with(|| value.clone());
                    }
                    Directive::Dir => {
                        opening.directives.dir.get_or_insert_with(|| value.clone());
                    }
                    Directive::Host => opening.host = Some(value.clone()),
                    // Known once the host is: below.
                    Directive::Model => {
                        model = Some((at, value.clone()));
                        continue;
                    }
                }
                classes[at] = Some(Class::Known);
            }
        }
    }
    if let Some((at, value)) = model {
        // The host the words go to offers it; while they go to none, any
        // host that offers it will do for now.
        let offered = match resolve_host(&opening, catalog) {
            Ok(resolved) => catalog
                .host(resolved.host)
                .and_then(|host| host.runtime(&value)),
            Err(_) => catalog.hosts.iter().find_map(|host| host.runtime(&value)),
        };
        classes[at] = Some(match offered {
            Some(runtime) => {
                opening.directives.model = Some(runtime.clone());
                Class::Known
            }
            None => Class::Unknown,
        });
    }
    if catalog.directives {
        opening.conflict = conflicts(tokens, catalog, &opening, &mut classes);
    }
    let mut shown = Vec::new();
    for (token, class) in tokens.iter().zip(classes) {
        let Some(class) = class else {
            continue;
        };
        if class == Class::Unknown {
            opening.unknown.push(token.words());
        }
        shown.push((token.range.clone(), class));
    }
    (opening, shown)
}

/// What a known token decides of a fresh agent's work.
enum Decides<H> {
    /// A swarm's label: the swarm works where it works, on its runtime.
    Swarm,
    /// A workspace, by what names it.
    Workspace(Workspace<H>),
    /// The runtime.
    Model,
}

/// What names a workspace: two tokens that name the same one are one
/// workspace, written twice.
#[derive(PartialEq, Eq)]
enum Workspace<H> {
    /// A label, on the one host that has it or that it names (`:tide@lab`),
    /// or, while several have it and it names none, on no host in
    /// particular: a bare `:tide` that `lab` and `box` both have is not
    /// `:tide@box`.
    Label(LabelName, Option<H>),
    /// `:repo` or `:dir` with its value, as written.
    Directive(String),
}

/// Where the words start work, the known tokens that cannot act together
/// turn [`Class::Conflict`], and the first such pair is the conflict: a
/// workspace after another (`:rho :tide`, `:repo` and `:dir`, or a bare
/// `:tide` several hosts have beside `:tide@box`), or, beside
/// a swarm's label, any workspace or `:model`, as the swarm brings its own.
/// A plain tag never conflicts.
fn conflicts<H: Copy + Eq>(
    tokens: &[Token],
    catalog: &Catalog<H>,
    opening: &Opening,
    classes: &mut [Option<Class>],
) -> Option<Conflict> {
    let chosen = resolve_host(opening, catalog)
        .ok()
        .map(|resolved| resolved.host);
    let decides = |token: &Token| -> Option<Decides<H>> {
        match &token.kind {
            TokenKind::Label { name, host } => {
                let label = LabelRef {
                    name: LabelName::parse(name).ok()?,
                    host: host.clone(),
                };
                let places = catalog.places(&label);
                let on = chosen
                    .filter(|chosen| places.contains(chosen))
                    .or_else(|| places.first().copied())?;
                match catalog.host(on)?.binding(&label.name)? {
                    LabelBinding::Swarm(_) => Some(Decides::Swarm),
                    LabelBinding::Repo(_) | LabelBinding::Dir(_) => {
                        let pinned = match places[..] {
                            [host] => Some(host),
                            _ => None,
                        };
                        Some(Decides::Workspace(Workspace::Label(label.name, pinned)))
                    }
                    LabelBinding::Tag => None,
                }
            }
            TokenKind::Directive {
                which: Directive::Repo | Directive::Dir,
                ..
            } => Some(Decides::Workspace(Workspace::Directive(token.words()))),
            TokenKind::Directive {
                which: Directive::Model,
                ..
            } => Some(Decides::Model),
            TokenKind::Directive {
                which: Directive::Host,
                ..
            } => None,
        }
    };
    let known: Vec<(usize, Decides<H>)> = tokens
        .iter()
        .enumerate()
        .filter(|(at, _)| classes[*at] == Some(Class::Known))
        .filter_map(|(at, token)| Some((at, decides(token)?)))
        .collect();
    let mut conflict = None;
    if let Some(swarm) = known
        .iter()
        .find(|(_, decides)| matches!(decides, Decides::Swarm))
    {
        let swarm = tokens[swarm.0].words();
        for (at, decides) in &known {
            if matches!(decides, Decides::Swarm) {
                continue;
            }
            classes[*at] = Some(Class::Conflict);
            conflict.get_or_insert_with(|| Conflict::Swarm {
                swarm: swarm.clone(),
                beside: tokens[*at].words(),
            });
        }
        return conflict;
    }
    let mut first: Option<(usize, &Workspace<H>)> = None;
    for (at, decides) in &known {
        let Decides::Workspace(workspace) = decides else {
            continue;
        };
        match first {
            None => first = Some((*at, workspace)),
            Some((_, had)) if had == workspace => {}
            Some((was, _)) => {
                classes[*at] = Some(Class::Conflict);
                conflict.get_or_insert_with(|| Conflict::Workspaces {
                    first: tokens[was].words(),
                    second: tokens[*at].words(),
                });
            }
        }
    }
    conflict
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
        // A tag pins no host, even one only lab has: it tags the thread
        // where the rest send it, which makes the tag if it has none.
        assert_eq!(
            resolved(":flaky go", &catalog.clone().from(BOX)),
            Ok(Resolved {
                host: BOX,
                why: Why::OpenedFrom
            })
        );
        assert_eq!(
            resolved(":flaky :tide go", &catalog),
            Ok(Resolved {
                host: MOON,
                why: Why::Workspace(name("tide"))
            })
        );
        assert_eq!(
            resolved(":host box :flaky@lab", &catalog),
            Ok(Resolved {
                host: BOX,
                why: Why::Named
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
    }

    /// `:host` naming no attached host, or `:repo` and `:dir` before a
    /// plain word, are prose: unknown tokens, which choose nothing, so a
    /// second send goes as words where the rest of the words go.
    #[test]
    fn a_directive_in_prose_is_an_unknown_token_that_chooses_nothing() {
        let catalog = catalog().from(BOX);
        let how = opening("how should :host behave on :rho", &[], &catalog);
        assert_eq!(how.host, None);
        assert_eq!(how.unknown, [":host behave"]);
        assert_eq!(
            resolve_host(&how, &catalog),
            Ok(Resolved {
                host: BOX,
                why: Why::OpenedFrom
            })
        );
        // An unknown `:host` is no first one: a known one after it acts.
        let then = opening(":host mars :host moon go", &[], &catalog);
        assert_eq!(then.host.as_deref(), Some("moon"));
        assert_eq!(then.unknown, [":host mars"]);
        for text in ["why does :repo register a label", "so :dir works"] {
            let why = opening(text, &[], &catalog);
            assert_eq!(why.directives, Directives::default(), "{text}");
            assert_eq!(why.unknown.len(), 1, "{text}");
            assert!(why.unknown[0] == ":repo" || why.unknown[0] == ":dir");
            assert_eq!(why.conflict, None);
        }
        // Not prose: a place, which conflicts with a workspace label.
        let place = opening(":rho :repo ~/src/tide go", &[], &catalog);
        assert_eq!(place.directives.repo.as_deref(), Some("~/src/tide"));
        assert!(place.unknown.is_empty());
        assert!(place.conflict.is_some());
    }

    /// The conflict is the first pair that cannot act together, said in
    /// the words they were written with; none where no work starts.
    #[test]
    fn a_conflict_names_the_tokens_to_pick_between() {
        let catalog = catalog().from(LAB);
        let conflict = |text: &str, catalog: &Catalog<u8>| {
            opening(text, &[], catalog)
                .conflict
                .map(|conflict| conflict.words())
        };
        assert_eq!(
            conflict(":rho fix :lab-only and :dir /x", &catalog).as_deref(),
            Some("pick one workspace: :rho or :lab-only")
        );
        assert_eq!(
            conflict(":repo git@x:o/t.git :rho", &catalog).as_deref(),
            Some("pick one workspace: :repo git@x:o/t.git or :rho")
        );
        assert_eq!(
            conflict(":model fable-high :roboman go", &catalog).as_deref(),
            Some(":roboman brings its own workspace and model · drop :model fable-high")
        );
        assert_eq!(
            conflict(":roboman :flaky :rho", &catalog).as_deref(),
            Some(":roboman brings its own workspace and model · drop :rho")
        );
        assert_eq!(conflict(":roboman :flaky go", &catalog), None);
        assert_eq!(conflict(":rho :flaky :rhoo go", &catalog), None);
        let mut reply = catalog;
        reply.directives = false;
        assert_eq!(conflict(":roboman :rho :tide", &reply), None);
        // A conflict is no unknown token: it never goes as words.
        assert!(
            opening(
                ":rho :lab-only",
                &[],
                &super::super::catalog::tests::catalog()
            )
            .unknown
            .is_empty()
        );
    }

    #[test]
    fn a_new_thread_carries_only_where_work_ran() {
        let labels = [
            (
                "roboman".to_owned(),
                LabelBinding::Swarm(AgentId::from_counter(7, &AgentIdDomain(3)).unwrap()),
            ),
            (
                "rho@lab".to_owned(),
                LabelBinding::Repo("git@x:org/rho.git".into()),
            ),
            ("flaky".to_owned(), LabelBinding::Tag),
            ("scratch".to_owned(), LabelBinding::Dir("/tmp/s".into())),
        ];
        // A label another host has too is carried as shown, with its host.
        assert_eq!(carried_labels(&labels), ":rho@lab :scratch ");
        assert_eq!(carried_labels(&labels[..1]), "");
    }
}
