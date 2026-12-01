//! Labels in the window (`chat.Label`): each a host's, a row of its own
//! in `Places` (`labeled:<endpoint>/<name>`) that narrows `Places` to the
//! threads it tags, and the commands that list, create, rename and remove
//! them and tag a thread with them. A label has no screen; what it is
//! lives in its host's log.

use std::rc::Rc;

use dioxus_native::prelude::*;
use rho_agent_types::{EndpointId, LabelBinding, LabelName};
use rho_chat::mailbox::Mailbox;
use rho_chat::{LocalThreadId, ThreadId};
use rho_dealer::{Address, Addressed};
use rho_gui_frame::{Answer, Command, Found, Frame, Label, Prompt, Spelling};

/// One host's label, as `Places` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LabelKey {
    pub(crate) host: EndpointId,
    pub(crate) name: LabelName,
}

impl Addressed for LabelKey {
    const KIND: &'static str = "labeled";

    fn rest(&self) -> String {
        format!("{}/{}", self.host, self.name)
    }

    fn from_rest(rest: &str) -> Option<Self> {
        let (host, name) = rest.split_once('/')?;
        Some(Self {
            host: host.parse().ok()?,
            name: LabelName::kept(name).ok()?,
        })
    }
}

pub static LIST_LABELS: Spelling = Spelling {
    name: "list labels",
    aliases: &[("labels", 9), ("show labels", 7)],
    argument: None,
};

pub static CREATE_LABEL: Spelling = Spelling {
    name: "create label",
    aliases: &[("new label", 9), ("make label", 7), ("bind label", 6)],
    argument: Some("label"),
};

pub static RENAME_LABEL: Spelling = Spelling {
    name: "rename label",
    aliases: &[("rename tag", 6)],
    argument: Some("label"),
};

pub static REMOVE_LABEL: Spelling = Spelling {
    name: "remove label",
    aliases: &[("delete label", 8), ("drop label", 6)],
    argument: Some("label"),
};

pub static TAG_THREAD: Spelling = Spelling {
    name: "tag thread",
    aliases: &[("tag", 9), ("label thread", 8), ("add label", 6)],
    argument: Some("label"),
};

pub static UNTAG_THREAD: Spelling = Spelling {
    name: "untag thread",
    aliases: &[("untag", 9), ("remove tag", 6)],
    argument: Some("label"),
};

/// The label as the frame narrows `Places` by it.
pub(crate) fn label(mailbox: &Mailbox, host: EndpointId, name: &LabelName) -> Label {
    Label {
        address: LabelKey {
            host,
            name: name.clone(),
        }
        .address(),
        name: mailbox.label_shown(host, name),
    }
}

/// The labels the place at `address` carries: a thread's, or a label
/// itself. A `🔒` thread's tags are sealed and narrow nothing.
pub(crate) fn labels_of(mailbox: &Mailbox, address: &Address) -> Vec<Label> {
    if let Some(key) = LabelKey::from_address(address) {
        return vec![label(mailbox, key.host, &key.name)];
    }
    let Some(thread) = ThreadId::from_address(address) else {
        return Vec::new();
    };
    let Some(chat) = mailbox.chat(thread.host) else {
        return Vec::new();
    };
    chat.labels_of(chat.thread_of(thread.message))
        .iter()
        .map(|name| label(mailbox, thread.host, name))
        .collect()
}

/// What a label binds, in a few words: `repo github.com/acme/tide`,
/// `dir ~/src/tide`, `swarm`, `tag`.
pub(crate) fn bound(binding: &LabelBinding) -> String {
    match binding {
        LabelBinding::Repo(repo) => format!("repo {repo}"),
        LabelBinding::Dir(dir) => format!("dir {dir}"),
        LabelBinding::Swarm(_) => "swarm".to_owned(),
        LabelBinding::Tag => "tag".to_owned(),
    }
}

/// Every held host's label as a row of `Places`: `:tide`, with what it
/// binds; `:tide@lab` finds what shows as `:tide`.
pub(crate) fn rows(mailbox: &Mailbox) -> Vec<Found> {
    mailbox
        .labels()
        .into_iter()
        .filter_map(|(host, name, shown)| {
            let binding = mailbox.chat(host)?.binding(&name)?;
            let qualified = format!(
                ":{}",
                rho_chat::names::qualified(name.as_str(), &mailbox.host_name(host))
            );
            let title = format!(":{shown}");
            Some(Found {
                address: LabelKey { host, name }.address(),
                also: (qualified != title)
                    .then_some(qualified)
                    .into_iter()
                    .collect(),
                title,
                description: bound(binding),
                thread: None,
                recency: 0,
            })
        })
        .collect()
}

/// The labels a prompt offers, those that hold what is typed first.
fn choices(mailbox: &Mailbox, line: &str) -> Vec<Answer> {
    let typed = line.trim().trim_start_matches(':').to_lowercase();
    mailbox
        .labels()
        .into_iter()
        .filter(|(_, _, shown)| shown.contains(&typed))
        .filter_map(|(host, name, shown)| {
            let binding = mailbox.chat(host)?.binding(&name)?;
            Some(Answer {
                text: format!(":{shown}"),
                word: bound(binding),
                key: LabelKey { host, name }.address().to_string(),
                ..Default::default()
            })
        })
        .collect()
}

/// The label a line or a chosen row names: the row's, or the one label
/// the typed name means.
fn chosen(mailbox: &Mailbox, line: &str, answer: Option<&Answer>) -> Result<LabelKey, String> {
    if let Some(key) = answer
        .and_then(|answer| Address::parse(&answer.key))
        .and_then(|address| LabelKey::from_address(&address))
    {
        return Ok(key);
    }
    match mailbox.resolve_label(line).as_slice() {
        [(host, name)] => Ok(LabelKey {
            host: *host,
            name: name.clone(),
        }),
        [] => Err(format!("no label {}", line.trim())),
        _ => Err(format!(
            "{} is on several hosts: name one, as :name@host",
            line.trim()
        )),
    }
}

/// Asks which label `question` is about, unless `typed` names one, and
/// hands it on.
fn ask_label(
    frame: Frame,
    mailbox: Signal<Mailbox>,
    question: &'static str,
    typed: Option<String>,
    then: impl Fn(Frame, LabelKey) + 'static,
) {
    if let Some(typed) = typed.filter(|typed| !typed.trim().is_empty()) {
        return match chosen(&mailbox.peek(), &typed, None) {
            Ok(key) => then(frame, key),
            Err(why) => frame.echo(format!("{question}: {why}")),
        };
    }
    frame.ask(
        Prompt::new(
            format!("{question}:"),
            move |line| choices(&mailbox.peek(), line),
            move |frame, line, answer| match chosen(&mailbox.peek(), &line, answer.as_ref()) {
                Ok(key) => then(frame, key),
                Err(why) => frame.echo(format!("{question}: {why}")),
            },
        )
        .chooses_row(),
    );
}

/// Runs a call to a host, and says `done` once it answers, or why not.
fn called(
    frame: Frame,
    call: Option<impl Future<Output = anyhow::Result<()>> + Send + 'static>,
    what: &'static str,
    done: String,
) {
    let Some(call) = call else {
        return frame.echo(format!("{what}: its host is not attached"));
    };
    let answer = frame.runtime().spawn(call);
    spawn(async move {
        match answer.await {
            Ok(Ok(())) => frame.echo(done),
            Ok(Err(error)) => frame.echo(format!(
                "{what}: {}",
                rho_agent_types::one_line(&error.to_string())
            )),
            Err(_) => {}
        }
    });
}

/// `list labels`, `rename label`, `remove label`: everywhere.
pub(crate) fn commands(mailbox: Signal<Mailbox>) -> Vec<Command> {
    vec![
        Command::new(&LIST_LABELS, move |frame, _, _| {
            frame.ask(
                Prompt::new(
                    "labels:",
                    move |line| choices(&mailbox.peek(), line),
                    |frame, _, answer| {
                        if let Some(address) = answer.and_then(|answer| Address::parse(&answer.key))
                        {
                            frame.choose_place(address);
                        }
                    },
                )
                .chooses_row(),
            );
        }),
        Command::new(&RENAME_LABEL, move |frame, _, typed| {
            ask_label(
                frame,
                mailbox,
                RENAME_LABEL.name,
                typed,
                move |frame, key| {
                    let from = mailbox.peek().label_shown(key.host, &key.name);
                    frame.ask(Prompt::new(
                        format!("rename :{from} to:"),
                        |_| Vec::new(),
                        move |frame, line, _| {
                            let to = match LabelName::parse(line.trim().trim_start_matches(':')) {
                                Ok(to) => to,
                                Err(why) => {
                                    return frame.echo(format!("{}: {why}", RENAME_LABEL.name));
                                }
                            };
                            let done = format!("renamed :{from} to :{to}");
                            let call = mailbox.peek().rename_label(key.host, key.name.clone(), to);
                            called(frame, call, RENAME_LABEL.name, done);
                        },
                    ));
                },
            );
        }),
        Command::new(&REMOVE_LABEL, move |frame, _, typed| {
            ask_label(
                frame,
                mailbox,
                REMOVE_LABEL.name,
                typed,
                move |frame, key| remove_label(frame, mailbox, key),
            );
        }),
        Command::new(&CREATE_LABEL, move |frame, _, typed| {
            create_label(frame, mailbox, typed)
        }),
    ]
}

/// `remove label`: a plain tag goes at once; a label that binds a
/// workspace or a swarm only once the user picks `remove` over `keep`,
/// as the next thread that names it would start elsewhere.
fn remove_label(frame: Frame, mailbox: Signal<Mailbox>, key: LabelKey) {
    let (shown, binding) = {
        let held = mailbox.peek();
        let binding = held
            .chat(key.host)
            .and_then(|chat| chat.binding(&key.name).cloned());
        (held.label_shown(key.host, &key.name), binding)
    };
    let done = format!("removed :{shown}");
    let remove = move |frame: Frame| {
        let call = mailbox.peek().remove_label(key.host, key.name.clone());
        called(frame, call, REMOVE_LABEL.name, done.clone());
    };
    let Some(binding) = binding.filter(|binding| *binding != LabelBinding::Tag) else {
        return remove(frame);
    };
    let question = format!("remove :{shown}, which binds {}?", bound(&binding));
    frame.ask(
        Prompt::new(
            question,
            |line| {
                [
                    ("keep", "nothing changes"),
                    ("remove", "off every thread too"),
                ]
                .into_iter()
                .filter(|(text, _)| text.starts_with(line.trim()))
                .map(|(text, word)| Answer {
                    text: text.to_owned(),
                    word: word.to_owned(),
                    key: text.to_owned(),
                    ..Default::default()
                })
                .collect()
            },
            move |frame, _, answer| {
                if answer.is_some_and(|answer| answer.key == "remove") {
                    remove(frame);
                }
            },
        )
        .chooses_row(),
    );
}

/// What a label made by `create label` binds, as the user writes it:
/// `tag`, `dir <path>`, `repo <address>`, or `swarm`, the one agent of
/// the thread in view.
fn binding_of(
    line: &str,
    swarm: Result<rho_agent_types::AgentId, &'static str>,
) -> Result<LabelBinding, String> {
    let line = line.trim();
    let (word, value) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let value = value.trim();
    match (word, value.is_empty()) {
        ("tag", true) => Ok(LabelBinding::Tag),
        ("dir", false) => Ok(LabelBinding::Dir(value.to_owned())),
        ("repo", false) => Ok(LabelBinding::Repo(value.to_owned())),
        ("swarm", true) => swarm.map(LabelBinding::Swarm).map_err(str::to_owned),
        ("dir", true) => Err("dir needs a path: dir ~/src/docs".to_owned()),
        ("repo", true) => Err("repo needs an address: repo git@github.com:org/x.git".to_owned()),
        _ => Err(format!(
            "{line} binds nothing: tag, dir <path>, repo <address> or swarm"
        )),
    }
}

/// `create label`: a name, `docs` or `docs@lab`, then what it binds. It
/// is made on the host named, else the host of the thread in view, else
/// the only host attached.
fn create_label(frame: Frame, mailbox: Signal<Mailbox>, typed: Option<String>) {
    match typed.filter(|typed| !typed.trim().is_empty()) {
        Some(typed) => label_named(frame, mailbox, typed),
        None => ask_label_name(frame, mailbox, String::new()),
    }
}

/// `create label:`, its line starting with `line`.
fn ask_label_name(frame: Frame, mailbox: Signal<Mailbox>, line: String) {
    frame.ask(
        Prompt::new(
            format!("{}:", CREATE_LABEL.name),
            |_| Vec::new(),
            move |frame, line, _| label_named(frame, mailbox, line),
        )
        .line(line),
    );
}

/// `create label` with the name `typed`: what it binds is asked next. A
/// name that cannot be one says why and is asked again, as typed, to be
/// put right.
fn label_named(frame: Frame, mailbox: Signal<Mailbox>, typed: String) {
    let what = CREATE_LABEL.name;
    let again = typed.clone();
    let refuse = move |frame: Frame, why: String| {
        frame.echo(format!("{what}: {why}"));
        ask_label_name(frame, mailbox, again.clone());
    };
    {
        let line = typed.trim().trim_start_matches(':');
        let (name, alias) = line.split_once('@').unwrap_or((line, ""));
        let name = match LabelName::parse(name) {
            Ok(name) => name,
            Err(why) => return refuse(frame, why),
        };
        let here = frame
            .here()
            .and_then(|here| ThreadId::from_address(&here))
            .filter(|thread| mailbox.peek().chat(thread.host).is_some());
        let host = {
            let held = mailbox.peek();
            let hosts = held.hosts();
            match (alias, here) {
                ("", Some(thread)) => Ok(thread.host),
                ("", None) => match hosts.as_slice() {
                    [(host, _)] => Ok(*host),
                    [] => Err("no host attached".to_owned()),
                    _ => Err(format!("name its host, as :{name}@lab")),
                },
                (alias, _) => hosts
                    .iter()
                    .find(|(_, name)| name.eq_ignore_ascii_case(alias))
                    .map(|(host, _)| *host)
                    .ok_or_else(|| format!("no host {alias}")),
            }
        };
        let host = match host {
            Ok(host) => host,
            Err(why) => return refuse(frame, why),
        };
        if mailbox
            .peek()
            .chat(host)
            .is_some_and(|chat| chat.binding(&name).is_some())
        {
            return refuse(frame, format!("the label :{name} exists"));
        }
        // A swarm is the one agent of the thread in view, on its host.
        let swarm = move || -> Result<rho_agent_types::AgentId, &'static str> {
            let thread = here
                .filter(|thread| thread.host == host)
                .ok_or("swarm binds the agent of a thread: open the thread first")?;
            let held = mailbox.peek();
            let chat = held.chat(host).ok_or("its host is not attached")?;
            match chat.members_under(Some(chat.thread_of(thread.message)))[..] {
                [agent] => Ok(agent),
                [] => Err("no agent in this thread"),
                _ => Err("this thread has several agents"),
            }
        };
        let rows = [
            ("tag", "a plain tag"),
            ("dir ", "a directory: dir ~/src/docs"),
            (
                "repo ",
                "a repository to clone: repo git@github.com:org/x.git",
            ),
            (
                "swarm",
                "the agent of this thread joins every thread it tags",
            ),
        ];
        frame.ask(Prompt::new(
            format!(":{name} binds:"),
            move |line| {
                rows.into_iter()
                    .filter(|(text, _)| {
                        text.trim().starts_with(line.trim()) || line.starts_with(text)
                    })
                    .map(|(text, word)| Answer {
                        text: text.trim().to_owned(),
                        word: word.to_owned(),
                        ..Default::default()
                    })
                    .collect()
            },
            move |frame, line, answer| {
                // A row with a value to write takes the line as written.
                let line = match answer {
                    Some(answer) if !line.trim().starts_with(&answer.text) => answer.text,
                    _ => line,
                };
                let binding = match binding_of(&line, swarm()) {
                    Ok(binding) => binding,
                    Err(why) => return frame.echo(format!("{what}: {why}")),
                };
                let shown = format!("created :{name} · {}", bound(&binding));
                let call = mailbox.peek().create_label(host, name.clone(), binding);
                called(frame, call, what, shown);
            },
        ));
    }
}

/// `tag thread` and `untag thread` on a host's thread: its labels whole,
/// with one more or one less. Tagged with a name its host has no label
/// of, the thread makes it a plain tag there.
pub(crate) fn tag_remote(
    frame: Frame,
    mailbox: Signal<Mailbox>,
    thread: ThreadId,
    typed: Option<String>,
    add: bool,
) {
    let what = if add {
        TAG_THREAD.name
    } else {
        UNTAG_THREAD.name
    };
    let act = move |frame: Frame, line: String, answer: Option<Answer>| {
        let name = match on_host(&mailbox.peek(), thread.host, &line, answer.as_ref()) {
            Ok(name) => name,
            Err(why) => return frame.echo(format!("{what}: {why}")),
        };
        let mailbox = mailbox.peek();
        let Some(chat) = mailbox.chat(thread.host) else {
            return frame.echo(format!("{what}: its host is not attached"));
        };
        let mut labels = chat.labels_of(chat.thread_of(thread.message)).to_vec();
        let shown = mailbox.label_shown(thread.host, &name);
        let new = chat.binding(&name).is_none();
        if add && let Some(why) = second_workspace(&mailbox, thread.host, &labels, &name) {
            return frame.echo(format!("{what}: {why}"));
        }
        let done = match add {
            true if labels.contains(&name) => return frame.echo(format!("already :{shown}")),
            true if new => {
                labels.push(name);
                format!("tagged :{shown} · a new tag")
            }
            true => {
                labels.push(name);
                format!("tagged :{shown}")
            }
            false if !labels.contains(&name) => return frame.echo(format!("not :{shown}")),
            false => {
                labels.retain(|label| *label != name);
                format!("untagged :{shown}")
            }
        };
        let root = ThreadId {
            host: thread.host,
            message: chat.thread_of(thread.message),
        };
        called(frame, mailbox.tag_thread(root, labels), what, done);
    };
    if let Some(typed) = typed.filter(|typed| !typed.trim().is_empty()) {
        return act(frame, typed, None);
    }
    frame.ask(Prompt::new(
        format!("{what}:"),
        move |line| {
            choices(&mailbox.peek(), line)
                .into_iter()
                .filter(|answer| {
                    LabelKey::from_address(&Address::parse(&answer.key).expect("a label's"))
                        .is_some_and(|key| key.host == thread.host)
                })
                .collect()
        },
        act,
    ));
}

/// Why a host's thread labelled `labels` cannot be tagged `name` as well:
/// it works in one workspace (`concept Label`), so a second label that
/// binds a repository or a directory does not go on it.
pub(crate) fn second_workspace(
    mailbox: &Mailbox,
    host: EndpointId,
    labels: &[LabelName],
    name: &LabelName,
) -> Option<String> {
    let chat = mailbox.chat(host)?;
    let workspace = |label: &LabelName| {
        matches!(
            chat.binding(label),
            Some(LabelBinding::Repo(_) | LabelBinding::Dir(_))
        )
    };
    if !workspace(name) {
        return None;
    }
    let had = labels
        .iter()
        .find(|label| *label != name && workspace(label))?;
    Some(format!(
        "one workspace per thread · this one works in :{}",
        mailbox.label_shown(host, had)
    ))
}

/// Why a `🔒` thread cannot be tagged `name`: its tags are plain names
/// sealed with it, so a name an attached host binds to a workspace or a
/// swarm, which would read as working there, is that host's.
pub(crate) fn host_bound(mailbox: &Mailbox, name: &LabelName) -> Option<String> {
    let what = mailbox.hosts().into_iter().find_map(|(host, _)| {
        match mailbox.chat(host)?.binding(name)? {
            LabelBinding::Repo(_) | LabelBinding::Dir(_) => Some("workspace"),
            LabelBinding::Swarm(_) => Some("swarm"),
            LabelBinding::Tag => None,
        }
    })?;
    Some(format!(
        ":{name} is a host's {what} · a 🔒 thread takes plain tags"
    ))
}

/// The label of `host` a line or a chosen row names; a name `host` has
/// no label of is a plain tag to make, as tagging with it makes it.
fn on_host(
    mailbox: &Mailbox,
    host: EndpointId,
    line: &str,
    answer: Option<&Answer>,
) -> Result<LabelName, String> {
    if let Some(key) = answer
        .and_then(|answer| Address::parse(&answer.key))
        .and_then(|address| LabelKey::from_address(&address))
    {
        return match key.host == host {
            true => Ok(key.name),
            false => Err("that label is another host's".to_owned()),
        };
    }
    let typed = line.trim().trim_start_matches(':');
    let (name, alias) = typed.split_once('@').unwrap_or((typed, ""));
    if !alias.is_empty() && !alias.eq_ignore_ascii_case(&mailbox.host_name(host)) {
        return Err("that label is another host's".to_owned());
    }
    let name = LabelName::kept(name)?;
    let held = mailbox
        .chat(host)
        .is_some_and(|chat| chat.binding(&name).is_some());
    match held {
        true => Ok(name),
        false => LabelName::parse(name.as_str()),
    }
}

/// `tag thread` and `untag thread` on a `🔒` thread: its tags are plain
/// names, sealed with it, which no host's labels are.
pub(crate) fn tag_local(
    frame: Frame,
    mailbox: Signal<Mailbox>,
    thread: LocalThreadId,
    typed: Option<String>,
    add: bool,
) {
    let what = if add {
        TAG_THREAD.name
    } else {
        UNTAG_THREAD.name
    };
    let tags = Rc::new(move || {
        let attention = frame.attention();
        let marks = &attention.peek().marks;
        rho_local::thread(marks, thread).map_or_else(Vec::new, |thread| thread.tags)
    });
    let offered = tags.clone();
    let act = move |frame: Frame, line: String| {
        // Untagging names a tag the thread has, made perhaps when one
        // letter was a name.
        let line = line.trim().trim_start_matches(':');
        if add && line.contains('@') {
            return frame.echo(format!("{what}: a 🔒 thread takes plain tags, no host's"));
        }
        let name = match if add {
            LabelName::parse(line)
        } else {
            LabelName::kept(line)
        } {
            Ok(name) => name,
            Err(why) => return frame.echo(format!("{what}: {why}")),
        };
        if add && let Some(why) = host_bound(&mailbox.peek(), &name) {
            return frame.echo(format!("{what}: {why}"));
        }
        let mut now = tags();
        match add {
            true if now.contains(&name) => return frame.echo(format!("already :{name}")),
            true => now.push(name.clone()),
            false if !now.contains(&name) => return frame.echo(format!("not :{name}")),
            false => now.retain(|tag| *tag != name),
        }
        frame.say(vec![rho_local::tag(thread, now)]);
        frame.echo(match add {
            true => format!("tagged :{name}"),
            false => format!("untagged :{name}"),
        });
    };
    if let Some(typed) = typed.filter(|typed| !typed.trim().is_empty()) {
        return act(frame, typed);
    }
    frame.ask(Prompt::new(
        format!("{what}:"),
        move |line| match add {
            true => Vec::new(),
            false => offered()
                .into_iter()
                .map(|tag| format!(":{tag}"))
                .filter(|tag| tag.contains(line.trim()))
                .map(|text| Answer {
                    text,
                    ..Default::default()
                })
                .collect(),
        },
        move |frame, line, answer| act(frame, answer.map_or(line, |answer| answer.text)),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A label row's address names its host and its name, and comes back
    /// as them; a name that is no label is no address of one.
    #[test]
    fn a_label_row_is_addressed_by_host_and_name() {
        let key = LabelKey {
            host: EndpointId([5; 32]),
            name: LabelName::parse("tide").unwrap(),
        };
        let address = key.address();
        assert_eq!(address.kind(), "labeled");
        assert_eq!(LabelKey::from_address(&address), Some(key.clone()));
        let rest = format!("{}/Not A Label", key.host);
        assert_eq!(LabelKey::from_rest(&rest), None);
    }

    /// `create label` binds what the user writes after the name; `swarm`
    /// takes the thread's one agent, or says why there is none.
    #[test]
    fn a_created_label_binds_what_is_written() {
        let agent =
            rho_agent_types::AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(0)).unwrap();
        assert_eq!(binding_of("tag", Ok(agent)), Ok(LabelBinding::Tag));
        assert_eq!(
            binding_of(" dir  ~/src/docs ", Ok(agent)),
            Ok(LabelBinding::Dir("~/src/docs".into()))
        );
        assert_eq!(
            binding_of("repo git@github.com:org/x.git", Ok(agent)),
            Ok(LabelBinding::Repo("git@github.com:org/x.git".into()))
        );
        assert_eq!(
            binding_of("swarm", Ok(agent)),
            Ok(LabelBinding::Swarm(agent))
        );
        assert_eq!(
            binding_of("swarm", Err("no agent in this thread")),
            Err("no agent in this thread".into())
        );
        assert!(binding_of("dir", Ok(agent)).is_err());
        assert!(binding_of("tag x", Ok(agent)).is_err());
        assert!(binding_of("folder ~/x", Ok(agent)).is_err());
    }
}
