//! What the hosts offer the words, how each token reads against it, and
//! what `:` completes to.

use std::ops::Range;

use rho_agent_types::{LabelBinding, LabelName, RuntimeLabel};

use crate::opening::{LabelRef, read, resolve_host};
use crate::scan::{host_letter, label_letter, overlaps, starts_word, unplain};
use crate::{Directive, Token, TokenKind, scan};

/// What the words being written can name, and where they are written.
/// `H` is the window's own name for an attached host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog<H> {
    /// The hosts these words may go to, in the order they were attached:
    /// every attached host for a new thread, the thread's own for a reply.
    pub hosts: Vec<Host<H>>,
    /// The host of the thread the user started this one from, if any.
    pub opened_from: Option<H>,
    /// The workspace label of the thread the user started this one from,
    /// as the window shows it (`tide@lab`): a `:` offers it first, a bare
    /// `:` too, where nothing else is offered yet.
    pub origin_workspace: Option<String>,
    /// Whether the value directives act here: in a new thread, and in a
    /// reply to a start the host refused; once an agent runs they are
    /// words (`Message.reply`).
    pub directives: bool,
}

/// One attached host, as its chat log and `Hello` say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host<H> {
    pub id: H,
    /// What this window calls it: `:host lab`, `:rho@lab`.
    pub alias: String,
    /// Its labels and what each binds there.
    pub labels: Vec<(LabelName, LabelBinding)>,
    /// The runtimes it offers, in its order, its default first.
    pub runtimes: Vec<RuntimeLabel>,
}

impl<H: Copy + Eq> Catalog<H> {
    pub(crate) fn host(&self, id: H) -> Option<&Host<H>> {
        self.hosts.iter().find(|host| host.id == id)
    }

    /// The host called `alias`, in any case.
    pub(crate) fn named(&self, alias: &str) -> Option<&Host<H>> {
        self.hosts
            .iter()
            .find(|host| host.alias.eq_ignore_ascii_case(alias))
    }

    /// The hosts that have `label`: the one it names, if it names one.
    pub(crate) fn places(&self, label: &LabelRef) -> Vec<H> {
        self.hosts
            .iter()
            .filter(|host| {
                label
                    .host
                    .as_ref()
                    .is_none_or(|alias| host.alias.eq_ignore_ascii_case(alias))
            })
            .filter(|host| host.binding(&label.name).is_some())
            .map(|host| host.id)
            .collect()
    }

    /// Whether every host that has `label` has it as a plain tag, which
    /// says what a thread is about and not where it runs.
    pub(crate) fn tag_everywhere(&self, label: &LabelRef) -> bool {
        self.places(label).into_iter().all(|id| {
            self.host(id)
                .and_then(|host| host.binding(&label.name))
                .is_some_and(|binding| *binding == LabelBinding::Tag)
        })
    }
}

impl<H> Host<H> {
    pub(crate) fn binding(&self, name: &LabelName) -> Option<&LabelBinding> {
        self.labels
            .iter()
            .find(|(label, _)| label == name)
            .map(|(_, binding)| binding)
    }
}

/// How a token shows while it is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// It acts as written: `design.marked`.
    Known,
    /// Nothing knows it, or it is not done: `design.attention`.
    Unknown,
    /// Known, but it cannot act beside another token
    /// ([`crate::Conflict`]): `design.attention`, and nothing goes.
    Conflict,
}

/// The class of each token in `tokens`, by its range: a label is known
/// when a host in `catalog` has it (with `@host`, that host); `:repo` and
/// `:dir` with a value are known, as the host decides what they are;
/// `:host x` when `x` is a host's alias; `:model x` when the host the
/// words go to ([`resolve_host`]) offers `x`, or, while they go to no host,
/// when any host does. A directive with no value yet, or a `:model` or
/// `:host` written a second time, is unknown. Where work starts, a
/// workspace after another, or a workspace or `:model` beside a swarm's
/// label, is a conflict ([`crate::Conflict`]). Where directives do not act
/// ([`Catalog::directives`]) they have no class: they are words.
pub fn classify<H: Copy + Eq>(
    tokens: &[Token],
    catalog: &Catalog<H>,
) -> Vec<(Range<usize>, Class)> {
    read(tokens, catalog).1
}

/// What a `:token` being written could become.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// What a candidate replaces: what is written of the name after the
    /// `:`, or of a directive's value.
    pub replace: Range<usize>,
    /// Best first: one already written in full, then the workspace of the
    /// thread this one was opened from ([`Catalog::origin_workspace`]),
    /// then labels before directives, then the shorter; a runtime or host
    /// in its host's
    /// order. A label several hosts have is offered once for each,
    /// `rho@box`, `rho@lab`, and bare only when written bare in full.
    pub candidates: Vec<String>,
}

impl Completion {
    /// What the best candidate adds to what is written of it in `text`,
    /// for the ghost after the caret; `None` when it adds nothing, as when
    /// the token is written in full, and then the completion is not open:
    /// `enter` sends.
    pub fn ghost<'a>(&'a self, text: &str) -> Option<&'a str> {
        let written = text.get(self.replace.clone())?;
        let rest = self.candidates.first()?.strip_prefix(written)?;
        (!rest.is_empty()).then_some(rest)
    }
}

/// What the token the caret ends in `text` could become, where `pasted`
/// was pasted: after `:` and the start of a name, at a place where a token
/// acts ([`scan`]), the labels and directives that start with it, and
/// after a bare `:` all of them while a workspace is offered first
/// ([`Catalog::origin_workspace`]); after
/// `:model ` or `:host ` and the start of a word, the runtimes of the host
/// the words go to (of any host while they go to none) or the hosts. The
/// caret must end the word it is in. `None` when there is nothing to
/// offer.
pub fn completion<H: Copy + Eq>(
    text: &str,
    caret: usize,
    pasted: &[Range<usize>],
    catalog: &Catalog<H>,
) -> Option<Completion> {
    let after = text.get(caret..)?;
    if after.chars().next().is_some_and(|c| !c.is_whitespace()) {
        return None;
    }
    name_completion(text, caret, pasted, catalog)
        .or_else(|| value_completion(text, caret, pasted, catalog))
        .filter(|completion| !completion.candidates.is_empty())
}

/// After `:` and the start of a label's or directive's name.
fn name_completion<H: Copy + Eq>(
    text: &str,
    caret: usize,
    pasted: &[Range<usize>],
    catalog: &Catalog<H>,
) -> Option<Completion> {
    let before = &text[..caret];
    let start = before
        .rfind(|c: char| !(label_letter(c) || host_letter(c) || c == '@'))
        .map_or(0, |at| {
            at + before[at..].chars().next().map_or(1, char::len_utf8)
        });
    let colon = start.checked_sub(1)?;
    if text.as_bytes()[colon] != b':'
        || !starts_word(text, colon)
        || crate::scan::inside(&unplain(text), colon)
        || overlaps(pasted, colon..caret.max(colon + 1))
    {
        return None;
    }
    let written = &text[start..caret];
    // Uppercase is a host's alone, after `@`.
    let (name, _) = written.split_once('@').unwrap_or((written, ""));
    // Under two letters it may be a face, `:p`, and `enter` must send it;
    // a bare `:` offers only where a workspace comes first.
    let offers = match written.is_empty() {
        true => catalog.origin_workspace.is_some(),
        false => name.len() >= LabelName::MIN_LEN && name.chars().all(label_letter),
    };
    if !offers {
        return None;
    }
    let mut candidates: Vec<(bool, String)> = Vec::new();
    let mut offer = |shown: String| {
        if shown.starts_with(written) && !candidates.iter().any(|(_, had)| *had == shown) {
            candidates.push((false, shown));
        }
    };
    // As the window showed it, even with the host that shares the label
    // away and not offered here.
    if let Some(workspace) = &catalog.origin_workspace {
        offer(workspace.clone());
    }
    for host in &catalog.hosts {
        for (label, _) in &host.labels {
            let shared = catalog
                .hosts
                .iter()
                .filter(|other| other.binding(label).is_some())
                .count()
                > 1;
            // A label several hosts have completes with the host it is
            // on, as the window shows it (`concept Label`: `:rho@lab` on
            // collision); bare, it names none of them. Written bare in
            // full it stays as written, so `enter` sends it.
            match shared {
                true if label.as_str() == written => offer(label.to_string()),
                true => {}
                false => offer(label.to_string()),
            }
            if shared {
                offer(format!("{label}@{}", host.alias));
            }
        }
    }
    if catalog.directives && !written.contains('@') {
        for which in Directive::ALL {
            if which.name().starts_with(written) {
                candidates.push((true, which.name().to_owned()));
            }
        }
    }
    candidates.sort_by(|(a_directive, a), (b_directive, b)| {
        let key = |directive: bool, shown: &String| {
            let first = catalog.origin_workspace.as_ref() == Some(shown);
            (shown != written, !first, directive, shown.len())
        };
        key(*a_directive, a)
            .cmp(&key(*b_directive, b))
            .then_with(|| a.cmp(b))
    });
    Some(Completion {
        replace: start..caret,
        candidates: candidates.into_iter().map(|(_, shown)| shown).collect(),
    })
}

/// After `:model ` or `:host ` and the start of a word.
fn value_completion<H: Copy + Eq>(
    text: &str,
    caret: usize,
    pasted: &[Range<usize>],
    catalog: &Catalog<H>,
) -> Option<Completion> {
    if !catalog.directives {
        return None;
    }
    let tokens = scan(text, pasted);
    let (which, replace) = tokens.iter().find_map(|token| {
        let TokenKind::Directive { which, value } = &token.kind else {
            return None;
        };
        let replace = match value {
            Some((range, _)) if range.end == caret && !overlaps(pasted, range.clone()) => {
                range.clone()
            }
            None if caret > token.range.end
                && text[token.range.end..caret]
                    .chars()
                    .all(|c| c == ' ' || c == '\t') =>
            {
                caret..caret
            }
            _ => return None,
        };
        Some((*which, replace))
    })?;
    let written = &text[replace.clone()];
    let offered: Vec<String> = match which {
        Directive::Host => catalog
            .hosts
            .iter()
            .map(|host| host.alias.clone())
            .collect(),
        Directive::Model => {
            let opening = read(&tokens, catalog).0;
            let hosts: Vec<&Host<H>> = match resolve_host(&opening, catalog) {
                Ok(resolved) => catalog.host(resolved.host).into_iter().collect(),
                Err(_) => catalog.hosts.iter().collect(),
            };
            let mut offered: Vec<String> = Vec::new();
            for runtime in hosts.iter().flat_map(|host| &host.runtimes) {
                if !offered.iter().any(|had| had == runtime.as_str()) {
                    offered.push(runtime.as_str().to_owned());
                }
            }
            offered
        }
        Directive::Repo | Directive::Dir => return None,
    };
    let mut candidates: Vec<String> = offered
        .into_iter()
        .filter(|offered| offered.starts_with(written))
        .collect();
    // One written in full first; the rest keep their host's order.
    candidates.sort_by_key(|candidate| candidate != written);
    Some(Completion {
        replace,
        candidates,
    })
}

#[cfg(test)]
// A byte range alone is what these tests mean by `[0..4]`.
#[allow(clippy::single_range_in_vec_init)]
pub(crate) mod tests {
    use rho_agent_types::{AgentId, AgentIdDomain};

    use super::*;

    pub(crate) const LAB: u8 = 1;
    pub(crate) const BOX: u8 = 2;
    pub(crate) const MOON: u8 = 3;

    pub(crate) fn name(name: &str) -> LabelName {
        LabelName::parse(name).unwrap()
    }

    fn runtimes(labels: &[&str]) -> Vec<RuntimeLabel> {
        labels
            .iter()
            .map(|label| RuntimeLabel::parse(label).unwrap())
            .collect()
    }

    /// lab, attached first: `rho` (a repo), `roboman` (a swarm), `lab-only`
    /// (a repo), `flaky` (a tag), and fable. box: its own `rho`, and no
    /// fable. moon: `tide`.
    pub(crate) fn catalog() -> Catalog<u8> {
        let swarm = AgentId::from_counter(7, &AgentIdDomain(3)).unwrap();
        let repo = |at: &str| LabelBinding::Repo(at.into());
        Catalog {
            hosts: vec![
                Host {
                    id: LAB,
                    alias: "lab".into(),
                    labels: vec![
                        (name("rho"), repo("git@github.com:org/rho.git")),
                        (name("roboman"), LabelBinding::Swarm(swarm)),
                        (name("lab-only"), repo("/src/x")),
                        (name("flaky"), LabelBinding::Tag),
                    ],
                    runtimes: runtimes(&["opus-high", "fable-high", "sol-high"]),
                },
                Host {
                    id: BOX,
                    alias: "box".into(),
                    labels: vec![(name("rho"), repo("/src/rho"))],
                    runtimes: runtimes(&["sol-high", "opus-high"]),
                },
                Host {
                    id: MOON,
                    alias: "moon".into(),
                    labels: vec![(name("tide"), repo("git@github.com:org/tide.git"))],
                    runtimes: runtimes(&["opus-high"]),
                },
            ],
            opened_from: None,
            origin_workspace: None,
            directives: true,
        }
    }

    impl Catalog<u8> {
        pub(crate) fn from(mut self, host: u8) -> Self {
            self.opened_from = Some(host);
            self
        }
    }

    /// Each token of `text` as written, and its class.
    fn classes(text: &str, catalog: &Catalog<u8>) -> Vec<(String, Class)> {
        classify(&scan(text, &[]), catalog)
            .into_iter()
            .map(|(range, class)| (text[range].to_owned(), class))
            .collect()
    }

    use Class::{Conflict, Known, Unknown};

    fn class(words: &str, class: Class) -> (String, Class) {
        (words.to_owned(), class)
    }

    #[test]
    fn a_label_a_host_has_is_known_and_a_typo_is_not() {
        let catalog = catalog();
        assert_eq!(
            classes(":rho :rhoo :tide@lab :rho@mars :flaky", &catalog),
            [
                class(":rho", Known),
                class(":rhoo", Unknown),
                class(":tide@lab", Unknown),
                class(":rho@mars", Unknown),
                class(":flaky", Known),
            ]
        );
        assert_eq!(
            classes(":tide@moon", &catalog),
            [class(":tide@moon", Known)]
        );
    }

    #[test]
    fn a_model_is_known_where_the_words_go() {
        let catalog = catalog();
        // To lab, which offers fable; to box, which does not.
        assert_eq!(
            classes(":host lab :model fable-high", &catalog),
            [class(":host lab", Known), class(":model fable-high", Known)]
        );
        assert_eq!(
            classes(":host box :model fable-high", &catalog),
            [
                class(":host box", Known),
                class(":model fable-high", Unknown)
            ]
        );
        // The thread's host decides as well as :host does; going nowhere
        // (:host moon with a box label), any host's fable will do.
        assert_eq!(
            classes(":model fable-high", &catalog.clone().from(BOX)),
            [class(":model fable-high", Unknown)]
        );
        assert_eq!(
            classes(":rho@box :host moon :model fable-high", &catalog),
            [
                class(":rho@box", Known),
                class(":host moon", Known),
                class(":model fable-high", Known)
            ]
        );
    }

    #[test]
    fn a_host_is_known_by_its_alias_and_a_directive_needs_its_value() {
        let catalog = catalog();
        assert_eq!(classes(":host lab", &catalog), [class(":host lab", Known)]);
        assert_eq!(
            classes(":host mars", &catalog),
            [class(":host mars", Unknown)]
        );
        assert_eq!(
            classes(":repo git@x:y/z.git", &catalog),
            [class(":repo git@x:y/z.git", Known)]
        );
        assert_eq!(
            classes(":dir /tmp/a", &catalog),
            [class(":dir /tmp/a", Known)]
        );
        assert_eq!(classes(":repo", &catalog), [class(":repo", Unknown)]);
        assert_eq!(
            classes(":host lab :host box", &catalog),
            [class(":host lab", Known), class(":host box", Unknown)]
        );
    }

    fn offered(text: &str, catalog: &Catalog<u8>) -> Option<Vec<String>> {
        completion(text, text.len(), &[], catalog).map(|completion| completion.candidates)
    }

    #[test]
    fn a_name_completes_labels_first_then_directives() {
        let catalog = catalog();
        // `rho` is on two hosts: once for each, never bare, so `tab`
        // writes which one.
        assert_eq!(
            offered("fix :rh", &catalog).unwrap(),
            ["rho@box", "rho@lab"]
        );
        let rh = completion(":rh", 3, &[], &catalog).unwrap();
        assert_eq!(rh.ghost(":rh"), Some("o@box"));
        assert_eq!(offered("fix :ro", &catalog).unwrap(), ["roboman"]);
        assert_eq!(offered(":re", &catalog).unwrap(), ["repo"]);
        assert_eq!(
            offered(":rho", &catalog).unwrap(),
            ["rho", "rho@box", "rho@lab"]
        );
        // Written in full, it adds nothing: `enter` sends it as a
        // mid-sentence `:rho` goes, not as `:rho@box`.
        let rho = completion(":rho", 4, &[], &catalog).unwrap();
        assert_eq!(rho.ghost(":rho"), None);
        assert_eq!(offered(":rho@l", &catalog).unwrap(), ["rho@lab"]);
        assert_eq!(offered(":ti", &catalog).unwrap(), ["tide"]);
        // Shorter first; directives after.
        assert_eq!(offered("x :la", &catalog).unwrap(), ["lab-only"]);
        assert_eq!(offered(":mo", &catalog).unwrap(), ["model"]);
        // Written in full: first, and then nothing is left to add.
        let mut catalog = catalog;
        catalog.hosts[0]
            .labels
            .push((name("tidex"), LabelBinding::Tag));
        let written = completion(":tide", 5, &[], &catalog).unwrap();
        assert_eq!(written.candidates, ["tide", "tidex"]);
        assert_eq!(written.ghost(":tide"), None);
        let some = completion(":ti", 3, &[], &catalog).unwrap();
        assert_eq!(
            (some.replace.clone(), some.ghost(":ti")),
            (1..3, Some("de"))
        );
        // No directive where directives are words.
        catalog.directives = false;
        assert_eq!(offered(":r", &catalog), None, "one letter may be a face");
        assert_eq!(offered(":ro", &catalog).unwrap(), ["roboman"]);
        assert_eq!(offered(":re", &catalog), None);
    }

    /// Opened from a thread working in `:rho@lab`, a bare `:` offers it
    /// first and everything else after it, and so does any `:` it starts
    /// with, though `box` sorts before `lab`; written in full, a bare
    /// `:rho` still comes first, and one letter is still a face.
    #[test]
    fn the_workspace_opened_from_is_offered_first() {
        let mut catalog = catalog();
        catalog.origin_workspace = Some("rho@lab".into());
        let bare = offered(":", &catalog).unwrap();
        assert_eq!(bare[0], "rho@lab");
        assert!(bare.contains(&"tide".to_owned()) && bare.contains(&"model".to_owned()));
        assert_eq!(
            completion(":", 1, &[], &catalog).unwrap().ghost(":"),
            Some("rho@lab")
        );
        assert_eq!(offered("fix it :", &catalog).unwrap()[0], "rho@lab");
        assert_eq!(offered("fix it:", &catalog), None, "not a token's place");
        assert_eq!(offered(":rh", &catalog).unwrap(), ["rho@lab", "rho@box"]);
        assert_eq!(
            offered(":rho", &catalog).unwrap(),
            ["rho", "rho@lab", "rho@box"]
        );
        assert_eq!(offered(":ti", &catalog).unwrap(), ["tide"]);
        assert_eq!(offered(":r", &catalog), None, "one letter may be a face");
        // Shown with its host while another host that has it is away,
        // so absent here: still offered first, as shown.
        catalog.origin_workspace = Some("tide@moon".into());
        assert_eq!(offered(":ti", &catalog).unwrap(), ["tide@moon", "tide"]);
        assert_eq!(offered(":", &catalog).unwrap()[0], "tide@moon");
    }

    /// `:p` and `:d` are faces and `:tada:` an emoji: none acts, and none
    /// completes, so `enter` after one sends it as words.
    #[test]
    fn faces_and_emoji_are_words() {
        let mut catalog = catalog();
        catalog.hosts[0]
            .labels
            .push((name("prod"), LabelBinding::Tag));
        catalog.hosts[0]
            .labels
            .push((name("tada"), LabelBinding::Tag));
        for text in ["nice :p", "ok :d", "", ":"] {
            assert_eq!(offered(text, &catalog), None, "{text:?}");
        }
        assert_eq!(offered(":pr", &catalog).unwrap(), ["prod"]);
        assert!(classes("done :tada: :p :d", &catalog).is_empty());
        assert_eq!(classes("done :tada", &catalog), [class(":tada", Known)]);
    }

    /// One workspace a thread: a second one, whatever names it, does not
    /// act, and says so on its own token, while the first and a plain tag
    /// still do. The same workspace named twice is one.
    #[test]
    fn a_second_workspace_conflicts() {
        let catalog = catalog().from(LAB);
        assert_eq!(
            classes(":rho :flaky :lab-only fix", &catalog),
            [
                class(":rho", Known),
                class(":flaky", Known),
                class(":lab-only", Conflict)
            ]
        );
        assert_eq!(
            classes(":repo git@x:y/z.git :dir /tmp/a", &catalog),
            [
                class(":repo git@x:y/z.git", Known),
                class(":dir /tmp/a", Conflict)
            ]
        );
        assert_eq!(
            classes(":dir /a :rho :dir /a", &catalog),
            [
                class(":dir /a", Known),
                class(":rho", Conflict),
                class(":dir /a", Known)
            ]
        );
        // `:tide` is on moon alone: bare or with its host, one workspace.
        assert_eq!(
            classes(":tide :tide@moon", &catalog),
            [class(":tide", Known), class(":tide@moon", Known)]
        );
        // `:rho` is on lab and box: bare it names neither, so beside a
        // host's it is a second workspace, as are lab's and box's.
        assert_eq!(
            classes(":rho :rho@box", &catalog),
            [class(":rho", Known), class(":rho@box", Conflict)]
        );
        assert_eq!(
            classes(":rho@lab :rho@box", &catalog),
            [class(":rho@lab", Known), class(":rho@box", Conflict)]
        );
        assert_eq!(
            crate::opening(":rho@lab :rho@box", &[], &catalog).conflict,
            Some(crate::Conflict::Workspaces {
                first: ":rho@lab".into(),
                second: ":rho@box".into()
            })
        );
        assert_eq!(
            classes(":rho@lab fix :rho@lab", &catalog),
            [class(":rho@lab", Known), class(":rho@lab", Known)]
        );
        // A reply that starts no work tags with both.
        let mut reply = catalog.clone();
        reply.directives = false;
        assert_eq!(
            classes(":rho :lab-only", &reply),
            [class(":rho", Known), class(":lab-only", Known)]
        );
    }

    /// Beside a swarm's label, what the swarm decides itself does not act
    /// wherever it is written: a workspace, a directive's or a label's,
    /// and `:model`. A plain tag and `:host` do.
    #[test]
    fn a_swarm_brings_its_own_workspace_and_model() {
        let catalog = catalog();
        assert_eq!(
            classes(
                ":rho :roboman :flaky :host lab :model fable-high :dir /x",
                &catalog
            ),
            [
                class(":rho", Conflict),
                class(":roboman", Known),
                class(":flaky", Known),
                class(":host lab", Known),
                class(":model fable-high", Conflict),
                class(":dir /x", Conflict),
            ]
        );
    }

    #[test]
    fn completion_opens_only_where_a_token_would_act() {
        let catalog = catalog();
        for text in ["Note:r", "> :r", "`:r", "```\n:r", "a :R", "12:r"] {
            // "`:r" has no closing tick: the span needs one, so it is prose.
            if text == "`:r" {
                continue;
            }
            assert_eq!(offered(text, &catalog), None, "{text:?}");
        }
        assert_eq!(offered("`x` :ro", &catalog).unwrap(), ["roboman"]);
        assert_eq!(
            completion(":ro", 3, &[0..1], &catalog),
            None,
            "a pasted colon"
        );
        assert_eq!(
            completion(":ro", 3, &[2..3], &catalog),
            None,
            "a pasted letter"
        );
        assert_eq!(completion(":ro x", 2, &[], &catalog), None, "inside a word");
        assert!(completion(":ro x", 3, &[], &catalog).is_some());
        assert_eq!(offered(":zz", &catalog), None, "nothing to offer");
    }

    #[test]
    fn a_value_completes_the_runtimes_or_the_hosts() {
        let catalog = catalog();
        assert_eq!(
            offered(":host lab :model ", &catalog).unwrap(),
            ["opus-high", "fable-high", "sol-high"]
        );
        assert_eq!(
            offered(":model s", &catalog.clone().from(BOX)).unwrap(),
            ["sol-high"]
        );
        // Going nowhere yet (no such host): every host's, once.
        assert_eq!(
            offered(":host mars :model ", &catalog).unwrap(),
            ["opus-high", "fable-high", "sol-high"]
        );
        assert_eq!(
            offered("go :host ", &catalog).unwrap(),
            ["lab", "box", "moon"]
        );
        let partial = completion(":host bo", 8, &[], &catalog).unwrap();
        assert_eq!(
            (partial.replace.clone(), partial.ghost(":host bo")),
            (6..8, Some("x"))
        );
        assert_eq!(offered(":repo ", &catalog), None);
        assert_eq!(offered(":host\n", &catalog), None, "not on its line");
    }
}
